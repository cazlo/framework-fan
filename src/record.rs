//! Deterministic, observe-only telemetry recording to a versioned JSON Lines
//! trace (design §17, Slice 3.5).
//!
//! This module deliberately has no EC transport, transaction, `SET`, or
//! `AUTO_FAN_CTRL` import or capability. [`RecordSource`] exposes only a
//! telemetry-to-trace conversion result (a [`crate::trace::TraceSample`] or a
//! typed conversion failure); nothing in this module can construct or call a
//! write executor, so [`run_record`] can only ever emit
//! [`crate::trace::TraceRecord::Metadata`],
//! [`crate::trace::TraceRecord::Sample`], and
//! [`crate::trace::TraceRecord::Error`] records. A `ProposedAction`/
//! `CompletedAction` record requires a policy decision this module never
//! computes (Phase 4), so it never constructs either variant.
//!
//! Output ownership: [`open_record_output`] refuses to overwrite an existing
//! destination (`create_new`) and creates it owner-only (`0600`), mirroring
//! [`crate::snapshot`]'s established convention. On any mid-recording error
//! or cancellation, the destination is deliberately left in place rather than
//! deleted: every record already written is a complete, independently
//! replayable JSON Lines prefix (metadata, followed by zero or more sample
//! records, followed at most by one trailing error record explaining why
//! recording stopped), so removing it would destroy debugging evidence at
//! exactly the moment it is most valuable.
//!
//! Bounded buffering: [`run_record`] never accumulates a growing collection
//! of records. Each tick converts, encodes, and writes exactly one record
//! before the next is even sampled; memory use does not grow with recording
//! duration.

use std::fmt::{self, Write as _};
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

use crate::config;
use crate::host::IdentityError;
use crate::platform::{PlatformIdentity, ProfilePolicy, SUPPORTED_PLATFORM};
use crate::sampler::TelemetryIssue;
use crate::status::{ExitCode, exit_code, identity_error_category};
use crate::trace::{
    self, ConfigurationDigest, TraceContext, TraceConversionError, TraceEncodeError, TraceError,
    TraceIssue, TraceIssueMapper, TracePlatformFingerprint, TraceRecord, TraceSample,
};
use crate::watch::{Cancellation, ScheduleClock, ScheduleError, SleepOutcome, Sleeper};

#[cfg(not(test))]
use crate::host::SecureRoot;
#[cfg(not(test))]
use crate::hwmon::{HwmonDevice, SampleEpoch};
#[cfg(not(test))]
use crate::sampler::{FilesystemObserver, MonotonicClock, TelemetrySampler};
#[cfg(not(test))]
use std::time::Instant;

/// The only observation capability [`run_record`] requires.
///
/// A source owns both telemetry sampling and its conversion into the
/// on-disk schema (via [`TraceSample::from_telemetry`] and a caller-chosen
/// [`TraceIssueMapper`]), so this module never needs to see the internal
/// sampler domain types directly. There is no EC/write-executor capability
/// reachable from this trait or its only implementations below.
pub trait RecordSource {
    /// Produces this tick's already-converted trace sample.
    ///
    /// # Errors
    ///
    /// Returns the exact typed conversion failure when this tick's telemetry
    /// cannot be safely represented in the bounded on-disk schema.
    fn sample(&mut self, epoch: u64) -> Result<TraceSample, TraceConversionError>;
}

/// [`run_record`] finished without error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordOutcome {
    /// Cancellation was observed; the current record (if any was in
    /// progress) already finished and the stream is a valid prefix.
    Cancelled,
}

/// Why recording stopped before ordinary cancellation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordError {
    /// The scheduling clock or sleeper failed; see [`ScheduleError`].
    Schedule(ScheduleError),
    /// Writing or flushing a record to the output failed.
    Sink(io::ErrorKind),
    /// A later sample's context (platform fingerprint or configuration
    /// digest) differs from the context captured in the metadata record.
    /// Recording stops rather than silently changing the replay context a
    /// prior line already committed to.
    ContextChanged,
    /// This tick's telemetry could not be converted into the bounded
    /// on-disk schema.
    Conversion(TraceConversionError),
    /// A converted sample could not be encoded (for example, a non-finite
    /// CPU percentage or a record exceeding the size limit).
    Encode(TraceEncodeError),
}

impl fmt::Display for RecordError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Schedule(error) => write!(formatter, "{error}"),
            Self::Sink(kind) => write!(formatter, "record output write failed: {kind:?}"),
            Self::ContextChanged => formatter.write_str("recording context changed mid-recording"),
            Self::Conversion(error) => {
                write!(
                    formatter,
                    "sample could not be converted for recording: {error:?}"
                )
            }
            Self::Encode(error) => {
                write!(
                    formatter,
                    "sample could not be encoded for recording: {error:?}"
                )
            }
        }
    }
}

/// A record could not be encoded or could not be delivered to the sink.
/// Internal to this module: every call site maps it into [`RecordError`],
/// optionally after attempting one trailing [`TraceRecord::Error`] write.
enum RecordEmitError {
    Encode(TraceEncodeError),
    Sink(io::ErrorKind),
}

impl From<RecordEmitError> for RecordError {
    fn from(error: RecordEmitError) -> Self {
        match error {
            RecordEmitError::Encode(error) => Self::Encode(error),
            RecordEmitError::Sink(kind) => Self::Sink(kind),
        }
    }
}

/// Encodes one record and writes it as a complete line, flushing before
/// returning success. The full line is built in memory first and delivered
/// with one `write_all` call, so a failure never leaves a torn/partial JSON
/// line reported as a successfully recorded line: either the whole line is
/// accepted by the sink, or nothing new is.
fn emit(sink: &mut impl Write, record: &TraceRecord) -> Result<(), RecordEmitError> {
    let mut text = trace::encode_record(record).map_err(RecordEmitError::Encode)?;
    text.push('\n');
    sink.write_all(text.as_bytes())
        .and_then(|()| sink.flush())
        .map_err(|error| RecordEmitError::Sink(error.kind()))
}

fn error_record(
    context: &TraceContext,
    monotonic_ns: u64,
    category: &str,
    message: &str,
) -> TraceRecord {
    TraceRecord::Error(TraceError {
        context: context.clone(),
        monotonic_ns,
        category: category.to_owned(),
        message: message.to_owned(),
    })
}

/// Attempts one trailing [`TraceRecord::Error`] describing why recording is
/// about to stop, then returns the error [`run_record`] should report.
///
/// If the sink is already broken, the attempted write also fails; in that
/// case this returns [`RecordError::Sink`] instead of `primary` so a broken
/// sink is never silently masked by the failure that triggered cleanup. An
/// encode failure while encoding this module's own small, bounded error
/// record would indicate a bug here rather than a new distinct failure the
/// caller needs to see, so that case still reports `primary`.
fn stop_with_error_record(
    sink: &mut impl Write,
    context: &TraceContext,
    monotonic_ns: u64,
    category: &str,
    message: &str,
    primary: RecordError,
) -> RecordError {
    match emit(
        sink,
        &error_record(context, monotonic_ns, category, message),
    ) {
        Err(RecordEmitError::Sink(kind)) => RecordError::Sink(kind),
        // An encode failure while encoding this module's own small, bounded
        // error record would indicate a bug here rather than a new distinct
        // failure the caller needs to see, so it still reports `primary`,
        // exactly like a successful write does.
        Ok(()) | Err(RecordEmitError::Encode(_)) => primary,
    }
}

/// Records a deterministic, observe-only trace through injected source,
/// scheduling, and sink seams.
///
/// The metadata record is written first and exactly once, using the context
/// captured at the start of this call. Every subsequent record is written in
/// the deterministic order it was produced, using the monotonic timestamp
/// [`RecordSource`] supplied. Bounded buffering: at most one record is ever
/// held in memory before it is written; nothing accumulates across ticks.
///
/// # Errors
///
/// Returns a [`RecordError`] for a scheduling failure, a sink write/flush
/// failure, a mid-recording context change, or a conversion/encode failure.
/// On every error other than a sink failure, this function first attempts to
/// write one trailing [`TraceRecord::Error`] describing what happened; if
/// that attempt also fails, the underlying sink error is returned instead so
/// a broken sink is never masked.
pub fn run_record(
    context: &TraceContext,
    source: &mut impl RecordSource,
    clock: &mut impl ScheduleClock,
    sleeper: &mut impl Sleeper,
    cancellation: &mut impl Cancellation,
    sink: &mut impl Write,
) -> Result<RecordOutcome, RecordError> {
    emit(sink, &TraceRecord::Metadata(context.clone()))?;
    let interval = Duration::from_secs(1);
    let mut epoch = 0_u64;
    let mut scheduled_at = clock.now().map_err(RecordError::Schedule)?;
    let mut last_timestamp = 0_u64;
    loop {
        if cancellation.is_cancelled() {
            return Ok(RecordOutcome::Cancelled);
        }
        let sample = match source.sample(epoch) {
            Ok(sample) => sample,
            Err(error) => {
                let message = format!("{error:?}");
                return Err(stop_with_error_record(
                    sink,
                    context,
                    last_timestamp,
                    "conversion",
                    &message,
                    RecordError::Conversion(error),
                ));
            }
        };
        if sample.context != *context {
            last_timestamp = sample.monotonic_ns;
            return Err(stop_with_error_record(
                sink,
                context,
                last_timestamp,
                "context_changed",
                "recording context changed mid-recording; stopping rather than silently \
                 changing replay context",
                RecordError::ContextChanged,
            ));
        }
        last_timestamp = sample.monotonic_ns;
        if let Err(error) = emit(sink, &TraceRecord::Sample(sample)) {
            return Err(match error {
                RecordEmitError::Sink(kind) => RecordError::Sink(kind),
                RecordEmitError::Encode(encode_error) => {
                    let message = format!("{encode_error:?}");
                    stop_with_error_record(
                        sink,
                        context,
                        last_timestamp,
                        "encode",
                        &message,
                        RecordError::Encode(encode_error),
                    )
                }
            });
        }
        epoch = next_epoch(epoch).map_err(RecordError::Schedule)?;
        let finished_at = clock.now().map_err(RecordError::Schedule)?;
        if finished_at < scheduled_at {
            return Err(RecordError::Schedule(ScheduleError::ClockBackwards));
        }
        let deadline =
            next_deadline(scheduled_at, finished_at, interval).map_err(RecordError::Schedule)?;
        loop {
            if cancellation.is_cancelled() {
                return Ok(RecordOutcome::Cancelled);
            }
            match sleeper.sleep_until(deadline) {
                Ok(SleepOutcome::Slept) => break,
                Ok(SleepOutcome::Interrupted) => {}
                Err(error) => return Err(RecordError::Schedule(error)),
            }
        }
        scheduled_at = deadline;
    }
}

/// Selects the first fixed deadline after `finished_at`, `O(1)` even across a
/// large or maximal clock jump.
///
/// Duplicated verbatim from [`crate::watch`]'s own `next_deadline` (private
/// there) rather than widening that already-complete, mutation-tested
/// module's public surface for this slice: the arithmetic is the exact fix
/// for the Slice 3.3 runaway incident (see the phase log), and this module
/// carries its own direct `Duration::MAX` regression test below rather than
/// trusting the duplication silently.
fn next_deadline(
    scheduled_at: crate::telemetry::MonotonicTime,
    finished_at: crate::telemetry::MonotonicTime,
    interval: Duration,
) -> Result<crate::telemetry::MonotonicTime, ScheduleError> {
    let elapsed = finished_at
        .get()
        .checked_sub(scheduled_at.get())
        .ok_or(ScheduleError::ClockBackwards)?;
    let interval_nanos = interval.as_nanos();
    if interval_nanos == 0 {
        return Err(ScheduleError::ClockOverflow);
    }
    let slots = elapsed
        .as_nanos()
        .checked_div(interval_nanos)
        .and_then(|value| value.checked_add(1))
        .ok_or(ScheduleError::ClockOverflow)?;
    let step_nanos = slots
        .checked_mul(interval_nanos)
        .ok_or(ScheduleError::ClockOverflow)?;
    let target_nanos = scheduled_at
        .get()
        .as_nanos()
        .checked_add(step_nanos)
        .ok_or(ScheduleError::ClockOverflow)?;
    let seconds =
        u64::try_from(target_nanos / 1_000_000_000).map_err(|_| ScheduleError::ClockOverflow)?;
    let nanoseconds = u32::try_from(target_nanos % 1_000_000_000)
        .expect("a remainder below one billion fits u32");
    Ok(crate::telemetry::MonotonicTime::new(Duration::new(
        seconds,
        nanoseconds,
    )))
}

fn next_epoch(epoch: u64) -> Result<u64, ScheduleError> {
    epoch.checked_add(1).ok_or(ScheduleError::ClockOverflow)
}

/// Production issue-to-trace-schema mapping.
///
/// Detail text is exactly the existing typed error's own `Display` output.
/// Every underlying error already carries only root-confined relative paths
/// (never an absolute host path) or a bounded typed description, matching
/// this module's "no unrelated system information" requirement.
#[derive(Debug, Default)]
pub struct StandardIssueMapper;

impl TraceIssueMapper for StandardIssueMapper {
    fn map_issue(&self, issue: &TelemetryIssue) -> Result<TraceIssue, TraceConversionError> {
        let (category, context, detail) = match issue {
            TelemetryIssue::Hwmon(error) => ("hwmon", "cros_ec", error.to_string()),
            TelemetryIssue::Cpu(error) => ("cpu", "proc_stat", error.to_string()),
            TelemetryIssue::Power(error) => ("power", "power_supply", error.to_string()),
            TelemetryIssue::CpuDelta(error) => ("cpu_delta", "proc_stat", error.to_string()),
            TelemetryIssue::Interval(error) => ("interval", "monotonic", error.to_string()),
            TelemetryIssue::EpochMismatch {
                source,
                expected,
                actual,
            } => (
                "epoch",
                *source,
                format!("expected {expected:?}, found {actual:?}"),
            ),
        };
        Ok(TraceIssue {
            category: category.to_owned(),
            detail,
            context: context.to_owned(),
        })
    }
}

/// Output ownership policy: refuses to overwrite an existing destination and
/// creates a fresh file owner-only (`0600`), mirroring
/// [`crate::snapshot`]'s established convention. This operates on a
/// caller-supplied path (never a fixed host root), so unlike this crate's
/// `/proc`/`/sys`/DMI/`/dev/cros_ec` production openers it is ordinary,
/// always-compiled, directly testable code -- the same convention
/// [`crate::snapshot::capture_original_snapshot`] already established for
/// real-temp-directory-backed tests.
///
/// # Errors
///
/// Returns [`RecordOpenError::AlreadyExists`] when the destination already
/// exists, or [`RecordOpenError::Io`] for any other failure to create it.
pub fn open_record_output(path: &Path) -> Result<std::fs::File, RecordOpenError> {
    use std::os::unix::fs::OpenOptionsExt as _;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(file) => Ok(file),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            Err(RecordOpenError::AlreadyExists)
        }
        Err(error) => Err(RecordOpenError::Io(error.kind())),
    }
}

/// [`open_record_output`] failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordOpenError {
    /// The destination already exists; recording never overwrites it.
    AlreadyExists,
    /// Another I/O failure prevented creating the destination.
    Io(io::ErrorKind),
}

impl fmt::Display for RecordOpenError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyExists => {
                formatter.write_str("record output already exists; refusing to overwrite it")
            }
            Self::Io(kind) => write!(formatter, "cannot create record output: {kind:?}"),
        }
    }
}

fn record_open_error_code(error: RecordOpenError) -> ExitCode {
    match error {
        RecordOpenError::AlreadyExists => ExitCode::PolicyRefusal,
        RecordOpenError::Io(io::ErrorKind::PermissionDenied) => ExitCode::Permission,
        RecordOpenError::Io(_) => ExitCode::Transport,
    }
}

fn record_error_code(error: &RecordError) -> ExitCode {
    match error {
        RecordError::Schedule(_)
        | RecordError::ContextChanged
        | RecordError::Conversion(_)
        | RecordError::Encode(_) => ExitCode::Verification,
        RecordError::Sink(_) => ExitCode::Transport,
    }
}

fn io_error_code(error: &io::Error) -> ExitCode {
    if error.kind() == io::ErrorKind::PermissionDenied {
        ExitCode::Permission
    } else {
        ExitCode::Transport
    }
}

fn write_text_or_exit(output: &mut impl Write, text: &str, code: ExitCode) -> ExitCode {
    match output.write_all(text.as_bytes()) {
        Ok(()) => code,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::Success,
        Err(_) => ExitCode::Presentation,
    }
}

fn usage_error(output: &mut impl Write) -> ExitCode {
    write_text_or_exit(
        output,
        "usage: framework-fanctl record OUTPUT.jsonl --config FILE\n",
        ExitCode::Usage,
    )
}

/// Parses the fixed `record OUTPUT.jsonl --config FILE` argument shape.
fn parse_record_arguments<S: AsRef<str>>(arguments: &[S]) -> Option<(String, String)> {
    match arguments {
        [command, output, flag, config]
            if command.as_ref() == "record" && flag.as_ref() == "--config" =>
        {
            Some((output.as_ref().to_owned(), config.as_ref().to_owned()))
        }
        _ => None,
    }
}

/// Resolves the recording context (platform fingerprint + configuration
/// digest) shared by [`run_cli`] and [`run_production_cli`]: reads and
/// validates configuration, then reads and matches platform identity against
/// [`SUPPORTED_PLATFORM`]. Returns a stable exit code and complete
/// presentation text on the first failure.
fn resolve_context<R>(
    config_path: &str,
    read_config: R,
    policy: &ProfilePolicy,
    read_identity: impl FnOnce() -> Result<PlatformIdentity, IdentityError>,
) -> Result<TraceContext, (ExitCode, String)>
where
    R: FnOnce(&str) -> io::Result<String>,
{
    let source = read_config(config_path).map_err(|error| {
        (
            io_error_code(&error),
            format!("record: error\nerror: failed to read configuration: {error}\n"),
        )
    })?;
    let document = config::parse(&source).map_err(|error| {
        (
            ExitCode::InvalidConfigSyntax,
            format!("record: error\nerror: invalid configuration syntax at {error}\n"),
        )
    })?;
    let configuration = config::validate(&document, policy).map_err(|errors| {
        let code = config::semantic_error_code(&errors);
        let mut text = String::from("record: error\nerror: invalid configuration:\n");
        for violation in errors.violations() {
            writeln!(text, "  - {violation}").expect("string write");
        }
        (code, text)
    })?;
    let digest = ConfigurationDigest::from_configuration(&configuration);
    let identity = read_identity().map_err(|error| {
        (
            exit_code(identity_error_category(&error)),
            format!("record: error\nerror: {error}\n"),
        )
    })?;
    let fingerprint = SUPPORTED_PLATFORM
        .match_identity(&identity)
        .map_err(|mismatch| {
            (
                ExitCode::Unsupported,
                format!("record: error\nerror: {mismatch}\n"),
            )
        })?;
    Ok(TraceContext {
        platform: TracePlatformFingerprint::from(&fingerprint),
        configuration_digest: digest,
    })
}

/// Validates `record OUTPUT.jsonl --config FILE` and orchestrates recording
/// through fully injected seams. Argument validation completes -- including
/// reading and validating configuration and platform identity -- before the
/// output is ever opened or [`RecordSource`] is ever sampled.
#[allow(clippy::too_many_arguments)]
pub fn run_cli<A, S, R>(
    arguments: A,
    read_config: R,
    policy: &ProfilePolicy,
    read_identity: impl FnOnce() -> Result<PlatformIdentity, IdentityError>,
    source: &mut impl RecordSource,
    clock: &mut impl ScheduleClock,
    sleeper: &mut impl Sleeper,
    cancellation: &mut impl Cancellation,
    output: &mut impl Write,
) -> ExitCode
where
    A: IntoIterator<Item = S>,
    S: AsRef<str>,
    R: FnOnce(&str) -> io::Result<String>,
{
    let arguments: Vec<S> = arguments.into_iter().collect();
    let Some((output_path, config_path)) = parse_record_arguments(&arguments) else {
        return usage_error(output);
    };
    let context = match resolve_context(&config_path, read_config, policy, read_identity) {
        Ok(context) => context,
        Err((code, message)) => return write_text_or_exit(output, &message, code),
    };
    let mut file = match open_record_output(Path::new(&output_path)) {
        Ok(file) => file,
        Err(error) => {
            return write_text_or_exit(
                output,
                &format!("record: error\nerror: {error}\n"),
                record_open_error_code(error),
            );
        }
    };
    match run_record(&context, source, clock, sleeper, cancellation, &mut file) {
        Ok(RecordOutcome::Cancelled) => {
            write_text_or_exit(output, "record: cancelled\n", ExitCode::Success)
        }
        Err(error) => write_text_or_exit(
            output,
            &format!("record: error\nerror: {error}\n"),
            record_error_code(&error),
        ),
    }
}

/// Production-only, observe-only `record` adapter used by
/// `framework-fanctl`.
///
/// It opens only `/proc`, power-supply sysfs, and the established read-only
/// cros-EC hwmon tree to sample telemetry, plus the caller-named output
/// path. It neither opens `/dev/cros_ec` nor accepts any EC capability, so
/// it cannot emit thermal `SET` or `AUTO_FAN_CTRL` commands.
#[cfg(not(test))]
pub fn run_production_cli<A, S>(arguments: A, output: &mut impl Write) -> ExitCode
where
    A: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let arguments: Vec<S> = arguments.into_iter().collect();
    let Some((output_path, config_path)) = parse_record_arguments(&arguments) else {
        return usage_error(output);
    };
    let policy = crate::platform::direct_apu_profile_policy();
    let context = match resolve_context(
        &config_path,
        |path: &str| std::fs::read_to_string(path),
        &policy,
        crate::host::read_default_platform_identity,
    ) {
        Ok(context) => context,
        Err((code, message)) => return write_text_or_exit(output, &message, code),
    };
    let mut source = match LiveRecordSource::open(context.clone()) {
        Ok(source) => source,
        Err(error) => {
            return write_text_or_exit(
                output,
                &format!("record: error\nerror: {error}\n"),
                error.code,
            );
        }
    };
    let mut file = match open_record_output(Path::new(&output_path)) {
        Ok(file) => file,
        Err(error) => {
            return write_text_or_exit(
                output,
                &format!("record: error\nerror: {error}\n"),
                record_open_error_code(error),
            );
        }
    };
    let mut clock = ProductionScheduleClock::new();
    let mut sleeper = ProductionSleeper {
        origin: clock.origin,
    };
    let mut cancellation = ProcessCancellation;
    match run_record(
        &context,
        &mut source,
        &mut clock,
        &mut sleeper,
        &mut cancellation,
        &mut file,
    ) {
        Ok(RecordOutcome::Cancelled) => {
            write_text_or_exit(output, "record: cancelled\n", ExitCode::Success)
        }
        Err(error) => write_text_or_exit(
            output,
            &format!("record: error\nerror: {error}\n"),
            record_error_code(&error),
        ),
    }
}

#[cfg(not(test))]
struct LiveRecordSource {
    hwmon: SecureRoot,
    device: HwmonDevice,
    proc_root: SecureRoot,
    power_root: SecureRoot,
    sampler: TelemetrySampler<ProductionTelemetryClock>,
    context: TraceContext,
}

#[cfg(not(test))]
impl LiveRecordSource {
    fn open(context: TraceContext) -> Result<Self, LiveOpenError> {
        let (hwmon, device) =
            crate::hwmon::discover_default_cros_ec().map_err(|error| LiveOpenError {
                code: exit_code(crate::status::hwmon_error_category(&error)),
                message: format!("cannot open read-only hwmon telemetry: {error}"),
            })?;
        let proc_root =
            SecureRoot::open("/proc").map_err(|error| LiveOpenError::from_io(&error))?;
        let mut power_root = SecureRoot::open("/sys/class/power_supply")
            .map_err(|error| LiveOpenError::from_io(&error))?;
        // Power-supply class children are kernel symlinks into
        // `/sys/devices`. Allow precisely that canonical target, matching
        // `watch::LiveWatchSource`'s identical confinement.
        power_root
            .allow_canonical_target("/sys/devices")
            .map_err(|error| LiveOpenError::from_io(&error))?;
        Ok(Self {
            hwmon,
            device,
            proc_root,
            power_root,
            sampler: TelemetrySampler::new(ProductionTelemetryClock::new()),
            context,
        })
    }
}

#[cfg(not(test))]
impl RecordSource for LiveRecordSource {
    fn sample(&mut self, epoch: u64) -> Result<TraceSample, TraceConversionError> {
        let mut observer =
            FilesystemObserver::new(&self.hwmon, &self.device, &self.proc_root, &self.power_root);
        let converted = self.sampler.sample(&mut observer, SampleEpoch::new(epoch));
        TraceSample::from_telemetry(
            self.context.clone(),
            &converted.sample,
            &StandardIssueMapper,
        )
    }
}

#[cfg(not(test))]
struct LiveOpenError {
    code: ExitCode,
    message: String,
}

#[cfg(not(test))]
impl LiveOpenError {
    fn from_io(error: &io::Error) -> Self {
        Self {
            code: if error.kind() == io::ErrorKind::PermissionDenied {
                ExitCode::Permission
            } else {
                ExitCode::Transport
            },
            message: format!("cannot open read-only telemetry root: {error}"),
        }
    }
}

#[cfg(not(test))]
impl fmt::Display for LiveOpenError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

#[cfg(not(test))]
struct ProductionTelemetryClock {
    origin: Instant,
}

#[cfg(not(test))]
impl ProductionTelemetryClock {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

#[cfg(not(test))]
impl MonotonicClock for ProductionTelemetryClock {
    fn now(&mut self) -> crate::telemetry::MonotonicTime {
        crate::telemetry::MonotonicTime::new(self.origin.elapsed())
    }
}

#[cfg(not(test))]
struct ProductionScheduleClock {
    origin: Instant,
}

#[cfg(not(test))]
impl ProductionScheduleClock {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

#[cfg(not(test))]
impl ScheduleClock for ProductionScheduleClock {
    fn now(&mut self) -> Result<crate::telemetry::MonotonicTime, ScheduleError> {
        Ok(crate::telemetry::MonotonicTime::new(self.origin.elapsed()))
    }
}

#[cfg(not(test))]
struct ProductionSleeper {
    origin: Instant,
}

#[cfg(not(test))]
impl Sleeper for ProductionSleeper {
    fn sleep_until(
        &mut self,
        deadline: crate::telemetry::MonotonicTime,
    ) -> Result<SleepOutcome, ScheduleError> {
        let now = self.origin.elapsed();
        if let Some(remaining) = deadline.get().checked_sub(now) {
            std::thread::sleep(remaining);
        }
        Ok(SleepOutcome::Slept)
    }
}

#[cfg(not(test))]
struct ProcessCancellation;

#[cfg(not(test))]
impl Cancellation for ProcessCancellation {
    fn is_cancelled(&mut self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::{CpuCounterDeltaError, CpuDeltaError};
    use crate::host::ReadFailureKind;
    use crate::hwmon::{HwmonError, SampleEpoch};
    use crate::platform::{EcVersion, direct_apu_profile_policy};
    use crate::sampler::{CpuObservationError, IntervalError, PowerError};
    use crate::status::ExitCode;
    use crate::trace::{TraceCpuUtilization, TraceValidity};
    use std::collections::VecDeque;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    // ---- Fixtures ----------------------------------------------------

    fn platform_fingerprint() -> TracePlatformFingerprint {
        TracePlatformFingerprint {
            sys_vendor: "Framework".into(),
            product_name: "Laptop 13 (AMD Ryzen 7040Series)".into(),
            product_version: "A7".into(),
            board_vendor: "Framework".into(),
            board_name: "FRANMDCP07".into(),
            board_version: "A7".into(),
            bios_vendor: "INSYDE Corp.".into(),
            bios_version: "03.20".into(),
            ec_build: "e0a4f2".into(),
            ec_board_version: 10,
        }
    }

    fn context(seed: u64) -> TraceContext {
        TraceContext {
            platform: platform_fingerprint(),
            configuration_digest: ConfigurationDigest::parse(&format!("fnv1a64:{seed:016x}"))
                .expect("fixture digest"),
        }
    }

    fn sample(ctx: &TraceContext, monotonic_ns: u64) -> TraceSample {
        TraceSample {
            context: ctx.clone(),
            monotonic_ns,
            elapsed_ns: Some(1_000_000_000),
            age_ns: 0,
            temperatures_millicelsius: Some([40_000, 45_000, 50_000, 55_000]),
            fan_actual_rpm: Some(3_000),
            fan_target_rpm: Some(3_500),
            cpu_utilization: None,
            power: None,
            apu_rise: None,
            validity: TraceValidity {
                valid: true,
                issues: Vec::new(),
            },
        }
    }

    fn identity() -> PlatformIdentity {
        PlatformIdentity {
            sys_vendor: "Framework".into(),
            product_name: "Laptop 13 (AMD Ryzen 7040Series)".into(),
            product_version: "A7".into(),
            board_vendor: "Framework".into(),
            board_name: "FRANMDCP07".into(),
            board_version: "A7".into(),
            bios_vendor: "INSYDE Corp.".into(),
            bios_version: "03.20".into(),
            ec_version: EcVersion::new("e0a4f2".into(), 10, "raw report".into()),
        }
    }

    fn mismatched_identity() -> PlatformIdentity {
        let mut value = identity();
        value.sys_vendor = "Other".into();
        value
    }

    fn policy() -> ProfilePolicy {
        direct_apu_profile_policy()
    }

    fn minimal_config_source() -> &'static str {
        "version = 1\n\
         baseline_profile = \"responsive\"\n\
         \n\
         [profiles.responsive.apu]\n\
         fan_off_c = 55\n\
         fan_max_c = 85\n"
    }

    fn decode(bytes: &[u8]) -> Vec<TraceRecord> {
        trace::decode_json_lines(std::str::from_utf8(bytes).expect("utf8 trace"))
            .expect("well-formed trace")
    }

    fn time(seconds: u64) -> crate::telemetry::MonotonicTime {
        crate::telemetry::MonotonicTime::new(Duration::from_secs(seconds))
    }

    struct FakeSource {
        results: VecDeque<Result<TraceSample, TraceConversionError>>,
        epochs: Vec<u64>,
    }
    impl FakeSource {
        fn new(
            results: impl IntoIterator<Item = Result<TraceSample, TraceConversionError>>,
        ) -> Self {
            Self {
                results: results.into_iter().collect(),
                epochs: Vec::new(),
            }
        }
    }
    impl RecordSource for FakeSource {
        fn sample(&mut self, epoch: u64) -> Result<TraceSample, TraceConversionError> {
            self.epochs.push(epoch);
            self.results.pop_front().expect("source exhausted")
        }
    }

    struct NeverSource;
    impl RecordSource for NeverSource {
        fn sample(&mut self, _: u64) -> Result<TraceSample, TraceConversionError> {
            panic!("source must not be sampled before output ownership is resolved")
        }
    }

    struct FakeScheduleClock {
        values: VecDeque<Result<crate::telemetry::MonotonicTime, ScheduleError>>,
    }
    impl FakeScheduleClock {
        fn new(values: impl IntoIterator<Item = u64>) -> Self {
            Self {
                values: values.into_iter().map(|value| Ok(time(value))).collect(),
            }
        }
    }
    impl ScheduleClock for FakeScheduleClock {
        fn now(&mut self) -> Result<crate::telemetry::MonotonicTime, ScheduleError> {
            self.values.pop_front().expect("clock exhausted")
        }
    }

    #[derive(Default)]
    struct FakeSleeper {
        outcomes: VecDeque<Result<SleepOutcome, ScheduleError>>,
    }
    impl Sleeper for FakeSleeper {
        fn sleep_until(
            &mut self,
            _: crate::telemetry::MonotonicTime,
        ) -> Result<SleepOutcome, ScheduleError> {
            self.outcomes.pop_front().unwrap_or(Ok(SleepOutcome::Slept))
        }
    }

    struct FakeCancellation {
        values: VecDeque<bool>,
    }
    impl Cancellation for FakeCancellation {
        fn is_cancelled(&mut self) -> bool {
            self.values.pop_front().unwrap_or(false)
        }
    }

    struct FailingWriter {
        succeed_writes: usize,
        buffer: Vec<u8>,
    }
    impl Write for FailingWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.succeed_writes == 0 {
                return Err(io::Error::from(io::ErrorKind::Other));
            }
            self.succeed_writes -= 1;
            self.buffer.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct FlushFailsWriter {
        succeed_flushes: usize,
        buffer: Vec<u8>,
    }
    impl Write for FlushFailsWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.buffer.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            if self.succeed_flushes == 0 {
                return Err(io::Error::from(io::ErrorKind::Other));
            }
            self.succeed_flushes -= 1;
            Ok(())
        }
    }

    // ---- run_record: ordering, cancellation, scheduling ----------------

    #[test]
    fn metadata_is_written_first_exactly_once_then_samples_follow_in_deterministic_order() {
        let ctx = context(1);
        let mut source = FakeSource::new([Ok(sample(&ctx, 1)), Ok(sample(&ctx, 2))]);
        // Each written sample costs one `clock.now()` call for its
        // `finished_at` read, on top of the one initial `scheduled_at` read.
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: [false, false, false, false, true].into(),
        };
        let mut sink = Vec::new();
        let outcome = run_record(
            &ctx,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut sink,
        );
        assert_eq!(outcome, Ok(RecordOutcome::Cancelled));
        assert_eq!(source.epochs, [0, 1]);
        let records = decode(&sink);
        assert_eq!(
            records,
            [
                TraceRecord::Metadata(ctx.clone()),
                TraceRecord::Sample(sample(&ctx, 1)),
                TraceRecord::Sample(sample(&ctx, 2)),
            ]
        );
    }

    #[test]
    fn cancellation_before_the_first_sample_leaves_only_metadata_written() {
        let ctx = context(1);
        let mut source = NeverSource;
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: [true].into(),
        };
        let mut sink = Vec::new();
        let outcome = run_record(
            &ctx,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut sink,
        );
        assert_eq!(outcome, Ok(RecordOutcome::Cancelled));
        assert_eq!(decode(&sink), [TraceRecord::Metadata(ctx)]);
    }

    #[test]
    fn interrupted_sleep_retries_the_same_deadline_then_cleanly_cancels() {
        let ctx = context(1);
        let mut source = FakeSource::new([Ok(sample(&ctx, 1))]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper {
            outcomes: [Ok(SleepOutcome::Interrupted), Ok(SleepOutcome::Slept)].into(),
        };
        let mut cancel = FakeCancellation {
            values: [false, false, false, true].into(),
        };
        let mut sink = Vec::new();
        let outcome = run_record(
            &ctx,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut sink,
        );
        assert_eq!(outcome, Ok(RecordOutcome::Cancelled));
        assert_eq!(source.epochs, [0]);
    }

    #[test]
    fn backwards_clock_and_sleep_failure_are_schedule_errors() {
        let ctx = context(1);
        let mut source = FakeSource::new([Ok(sample(&ctx, 1))]);
        let mut clock = FakeScheduleClock::new([2, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut sink = Vec::new();
        assert_eq!(
            run_record(
                &ctx,
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                &mut sink,
            ),
            Err(RecordError::Schedule(ScheduleError::ClockBackwards))
        );

        let mut source = FakeSource::new([Ok(sample(&ctx, 1))]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper {
            outcomes: [Err(ScheduleError::SleepFailed)].into(),
        };
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut sink = Vec::new();
        assert_eq!(
            run_record(
                &ctx,
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                &mut sink
            ),
            Err(RecordError::Schedule(ScheduleError::SleepFailed))
        );
    }

    #[test]
    fn epoch_and_clock_overflow_at_the_scheduler_boundary_stop_with_a_structured_error() {
        assert_eq!(next_epoch(u64::MAX), Err(ScheduleError::ClockOverflow));
        assert_eq!(
            next_deadline(
                crate::telemetry::MonotonicTime::new(Duration::MAX),
                crate::telemetry::MonotonicTime::new(Duration::MAX),
                Duration::from_nanos(1),
            ),
            Err(ScheduleError::ClockOverflow)
        );
        assert_eq!(
            next_deadline(time(2), time(1), Duration::from_secs(1)),
            Err(ScheduleError::ClockBackwards)
        );
        assert_eq!(
            next_deadline(time(0), time(0), Duration::ZERO),
            Err(ScheduleError::ClockOverflow)
        );

        // Direct regression for the Slice 3.3 runaway class of bug: a fake
        // clock jump to `Duration::MAX` must resolve in O(1), not loop once
        // per missed nanosecond-scale interval.
        let ctx = context(1);
        let mut source = FakeSource::new([Ok(sample(&ctx, 1))]);
        let mut clock = FakeScheduleClock {
            values: [
                Ok(crate::telemetry::MonotonicTime::new(Duration::MAX)),
                Ok(crate::telemetry::MonotonicTime::new(Duration::MAX)),
            ]
            .into(),
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut sink = Vec::new();
        assert_eq!(
            run_record(
                &ctx,
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                &mut sink
            ),
            Err(RecordError::Schedule(ScheduleError::ClockOverflow))
        );
    }

    // ---- run_record: failure surfaces -----------------------------------

    #[test]
    fn write_failure_mid_stream_stops_immediately_and_leaves_no_silent_partial_record() {
        let ctx = context(1);
        let mut source = FakeSource::new([Ok(sample(&ctx, 1)), Ok(sample(&ctx, 2))]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        // Only the metadata line is allowed to succeed; the first sample's
        // write must fail.
        let mut sink = FailingWriter {
            succeed_writes: 1,
            buffer: Vec::new(),
        };
        let outcome = run_record(
            &ctx,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut sink,
        );
        assert_eq!(outcome, Err(RecordError::Sink(io::ErrorKind::Other)));
        // Exactly one attempt reached the source (the failed write is never
        // retried as a second record), and the sink holds only the complete
        // metadata line -- never a torn/partial sample line reported as
        // written.
        assert_eq!(source.epochs, [0]);
        assert_eq!(decode(&sink.buffer), [TraceRecord::Metadata(ctx)]);
    }

    #[test]
    fn flush_failure_is_also_surfaced_as_a_structured_sink_error() {
        let ctx = context(1);
        let mut source = FakeSource::new([Ok(sample(&ctx, 1))]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut sink = FlushFailsWriter {
            succeed_flushes: 1,
            buffer: Vec::new(),
        };
        let outcome = run_record(
            &ctx,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut sink,
        );
        assert_eq!(outcome, Err(RecordError::Sink(io::ErrorKind::Other)));
    }

    #[test]
    fn context_change_mid_recording_stops_with_a_clear_error_using_the_original_context() {
        let original = context(1);
        let changed = context(2);
        let mut source = FakeSource::new([Ok(sample(&original, 1)), Ok(sample(&changed, 2))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut sink = Vec::new();
        let outcome = run_record(
            &original,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut sink,
        );
        assert_eq!(outcome, Err(RecordError::ContextChanged));
        let records = decode(&sink);
        let [
            TraceRecord::Metadata(metadata_context),
            TraceRecord::Sample(recorded),
            TraceRecord::Error(error),
        ] = records.as_slice()
        else {
            panic!("expected metadata, one sample, then a trailing error record: {records:?}");
        };
        assert_eq!(metadata_context, &original);
        assert_eq!(recorded, &sample(&original, 1));
        // The trailing error record never adopts the differing context: it
        // stays tied to the context every prior line already committed to.
        assert_eq!(error.context, original);
        assert_eq!(error.category, "context_changed");
    }

    #[test]
    fn conversion_failure_stops_and_records_a_structured_error_before_returning() {
        let ctx = context(1);
        let mut source = FakeSource::new([Err(TraceConversionError::TooManyIssues)]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut sink = Vec::new();
        let outcome = run_record(
            &ctx,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut sink,
        );
        assert_eq!(
            outcome,
            Err(RecordError::Conversion(TraceConversionError::TooManyIssues))
        );
        let records = decode(&sink);
        let [TraceRecord::Metadata(_), TraceRecord::Error(error)] = records.as_slice() else {
            panic!("expected metadata then a trailing error record: {records:?}");
        };
        assert_eq!(error.context, ctx);
        assert_eq!(error.category, "conversion");
    }

    #[test]
    fn conversion_failure_when_the_sink_is_already_broken_propagates_the_sink_error() {
        let ctx = context(1);
        let mut source = FakeSource::new([Err(TraceConversionError::TooManyIssues)]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        // Metadata succeeds; the attempted trailing error record does not.
        let mut sink = FailingWriter {
            succeed_writes: 1,
            buffer: Vec::new(),
        };
        let outcome = run_record(
            &ctx,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut sink,
        );
        assert_eq!(outcome, Err(RecordError::Sink(io::ErrorKind::Other)));
    }

    #[test]
    fn encode_failure_mid_stream_stops_and_records_a_structured_error() {
        let ctx = context(1);
        let mut broken = sample(&ctx, 1);
        broken.cpu_utilization = Some(TraceCpuUtilization {
            aggregate_percent: Some(f64::NAN),
            cores: Vec::new(),
        });
        let mut source = FakeSource::new([Ok(broken)]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut sink = Vec::new();
        let outcome = run_record(
            &ctx,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut sink,
        );
        assert_eq!(
            outcome,
            Err(RecordError::Encode(TraceEncodeError::NonFiniteNumber))
        );
        let records = decode(&sink);
        let [TraceRecord::Metadata(_), TraceRecord::Error(error)] = records.as_slice() else {
            panic!("expected metadata then a trailing error record: {records:?}");
        };
        assert_eq!(error.context, ctx);
        assert_eq!(error.category, "encode");
    }

    #[test]
    fn many_samples_stream_in_order_without_reordering_or_batching() {
        const COUNT: usize = 200;
        let ctx = context(1);
        let results = (1..=COUNT)
            .map(|n| {
                Ok(sample(
                    &ctx,
                    u64::try_from(n).expect("fixture count fits u64"),
                ))
            })
            .collect::<Vec<_>>();
        let mut source = FakeSource::new(results);
        // One initial `scheduled_at` read plus one `finished_at` read per
        // written sample.
        let clock_values: Vec<u64> =
            (0..=u64::try_from(COUNT).expect("fixture count fits u64")).collect();
        let mut clock = FakeScheduleClock::new(clock_values);
        let mut sleeper = FakeSleeper::default();
        // Two `is_cancelled` checks per completed iteration (before sampling
        // and before sleeping), then one more `true` to stop cleanly.
        let mut cancel_values: VecDeque<bool> = std::iter::repeat_n(false, 2 * COUNT).collect();
        cancel_values.push_back(true);
        let mut cancel = FakeCancellation {
            values: cancel_values,
        };
        let mut sink = Vec::new();
        let outcome = run_record(
            &ctx,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut sink,
        );
        assert_eq!(outcome, Ok(RecordOutcome::Cancelled));
        let records = decode(&sink);
        assert_eq!(records.len(), COUNT + 1);
        for (index, record) in records.iter().enumerate() {
            match (index, record) {
                (0, TraceRecord::Metadata(recorded_context)) => {
                    assert_eq!(recorded_context, &ctx);
                }
                (position, TraceRecord::Sample(recorded)) => {
                    assert_eq!(
                        recorded.monotonic_ns,
                        u64::try_from(position).expect("fixture position fits u64")
                    );
                }
                other => panic!("unexpected record at {index}: {other:?}"),
            }
        }
    }

    #[test]
    fn run_record_never_emits_a_proposed_or_completed_action_or_decision_record() {
        // Structural/data-level proof over every scenario this suite
        // exercises: nothing this module can do ever produces a record
        // shaped like a hardware write or a policy decision, matching the
        // module's complete absence of any EC transport/transaction import.
        let ctx = context(1);
        let mut source = FakeSource::new([Ok(sample(&ctx, 1)), Ok(sample(&ctx, 2))]);
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: [false, false, false, false, true].into(),
        };
        let mut sink = Vec::new();
        run_record(
            &ctx,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut sink,
        )
        .expect("fixture run completes");
        for record in decode(&sink) {
            assert!(
                matches!(
                    record,
                    TraceRecord::Metadata(_) | TraceRecord::Sample(_) | TraceRecord::Error(_)
                ),
                "unexpected record shape: {record:?}"
            );
        }
    }

    // ---- StandardIssueMapper --------------------------------------------

    #[test]
    fn standard_issue_mapper_covers_every_telemetry_issue_variant_with_a_stable_category() {
        let mapper = StandardIssueMapper;
        let cases: Vec<(TelemetryIssue, &str)> = vec![
            (TelemetryIssue::Hwmon(HwmonError::CrosEcNotFound), "hwmon"),
            (
                TelemetryIssue::Cpu(CpuObservationError::Read {
                    path: PathBuf::from("stat"),
                    kind: ReadFailureKind::Missing,
                }),
                "cpu",
            ),
            (
                TelemetryIssue::Power(PowerError::MissingAttribute {
                    path: PathBuf::from("AC/online"),
                }),
                "power",
            ),
            (
                TelemetryIssue::EpochMismatch {
                    source: "hwmon",
                    expected: SampleEpoch::new(0),
                    actual: SampleEpoch::new(1),
                },
                "epoch",
            ),
            (
                TelemetryIssue::CpuDelta(CpuDeltaError::Aggregate(
                    CpuCounterDeltaError::TotalDecreased {
                        previous: 10,
                        current: 5,
                    },
                )),
                "cpu_delta",
            ),
            (TelemetryIssue::Interval(IntervalError::Zero), "interval"),
        ];
        for (issue, expected_category) in cases {
            let trace_issue = mapper.map_issue(&issue).expect("every issue maps");
            assert_eq!(trace_issue.category, expected_category, "{issue:?}");
            assert!(!trace_issue.detail.is_empty(), "{issue:?}");
            assert!(!trace_issue.context.is_empty(), "{issue:?}");
            // Detail text is derived only from the typed error's own
            // `Display`, never an absolute host path or unrelated system
            // data.
            assert!(
                !trace_issue.detail.starts_with('/'),
                "{issue:?}: {trace_issue:?}"
            );
        }
    }

    // ---- open_record_output: ownership policy ---------------------------

    static NEXT_RECORD_FIXTURE: AtomicU64 = AtomicU64::new(0);

    struct OutputFixture {
        dir: PathBuf,
        file: PathBuf,
    }
    impl OutputFixture {
        fn new() -> Self {
            let sequence = NEXT_RECORD_FIXTURE.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "framework-fan-record-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir(&dir).expect("fixture directory");
            let file = dir.join("trace.jsonl");
            Self { dir, file }
        }
    }
    impl Drop for OutputFixture {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700));
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn open_record_output_creates_an_owner_only_file_and_refuses_to_overwrite_it() {
        let fixture = OutputFixture::new();
        let file = open_record_output(&fixture.file).expect("first open succeeds");
        let meta = file.metadata().expect("fixture metadata");
        assert_eq!(meta.mode() & 0o777, 0o600);
        drop(file);

        assert_eq!(
            open_record_output(&fixture.file).err(),
            Some(RecordOpenError::AlreadyExists)
        );
    }

    #[test]
    fn open_record_output_maps_permission_denied_and_other_io_failures() {
        let fixture = OutputFixture::new();
        fs::set_permissions(&fixture.dir, fs::Permissions::from_mode(0o500))
            .expect("fixture chmod");
        assert_eq!(
            open_record_output(&fixture.file).err(),
            Some(RecordOpenError::Io(io::ErrorKind::PermissionDenied))
        );
        fs::set_permissions(&fixture.dir, fs::Permissions::from_mode(0o700))
            .expect("fixture chmod restore");

        let missing_parent = fixture.dir.join("missing").join("trace.jsonl");
        assert!(matches!(
            open_record_output(&missing_parent),
            Err(RecordOpenError::Io(_))
        ));
    }

    // ---- error Display and exit-code mapping ----------------------------

    #[test]
    fn record_error_display_messages_are_stable() {
        assert_eq!(
            RecordError::Schedule(ScheduleError::ClockBackwards).to_string(),
            "watch scheduler clock moved backwards"
        );
        assert_eq!(
            RecordError::Sink(io::ErrorKind::BrokenPipe).to_string(),
            "record output write failed: BrokenPipe"
        );
        assert_eq!(
            RecordError::ContextChanged.to_string(),
            "recording context changed mid-recording"
        );
        assert_eq!(
            RecordError::Conversion(TraceConversionError::TooManyIssues).to_string(),
            "sample could not be converted for recording: TooManyIssues"
        );
        assert_eq!(
            RecordError::Encode(TraceEncodeError::NonFiniteNumber).to_string(),
            "sample could not be encoded for recording: NonFiniteNumber"
        );
    }

    #[test]
    fn record_emit_error_converts_into_the_matching_record_error_variant() {
        assert_eq!(
            RecordError::from(RecordEmitError::Encode(TraceEncodeError::RecordTooLarge)),
            RecordError::Encode(TraceEncodeError::RecordTooLarge)
        );
        assert_eq!(
            RecordError::from(RecordEmitError::Sink(io::ErrorKind::BrokenPipe)),
            RecordError::Sink(io::ErrorKind::BrokenPipe)
        );
    }

    #[test]
    fn record_open_error_display_messages_are_stable() {
        assert_eq!(
            RecordOpenError::AlreadyExists.to_string(),
            "record output already exists; refusing to overwrite it"
        );
        assert_eq!(
            RecordOpenError::Io(io::ErrorKind::PermissionDenied).to_string(),
            "cannot create record output: PermissionDenied"
        );
    }

    #[test]
    fn record_open_error_code_maps_each_variant_to_the_expected_exit_code() {
        assert_eq!(
            record_open_error_code(RecordOpenError::AlreadyExists),
            ExitCode::PolicyRefusal
        );
        assert_eq!(
            record_open_error_code(RecordOpenError::Io(io::ErrorKind::PermissionDenied)),
            ExitCode::Permission
        );
        assert_eq!(
            record_open_error_code(RecordOpenError::Io(io::ErrorKind::Other)),
            ExitCode::Transport
        );
    }

    #[test]
    fn record_error_code_maps_sink_to_transport_and_every_other_variant_to_verification() {
        assert_eq!(
            record_error_code(&RecordError::Schedule(ScheduleError::ClockOverflow)),
            ExitCode::Verification
        );
        assert_eq!(
            record_error_code(&RecordError::ContextChanged),
            ExitCode::Verification
        );
        assert_eq!(
            record_error_code(&RecordError::Conversion(
                TraceConversionError::TooManyIssues
            )),
            ExitCode::Verification
        );
        assert_eq!(
            record_error_code(&RecordError::Encode(TraceEncodeError::NonFiniteNumber)),
            ExitCode::Verification
        );
        assert_eq!(
            record_error_code(&RecordError::Sink(io::ErrorKind::Other)),
            ExitCode::Transport
        );
    }

    #[test]
    fn io_error_code_maps_permission_denied_to_permission_and_everything_else_to_transport() {
        assert_eq!(
            io_error_code(&io::Error::from(io::ErrorKind::PermissionDenied)),
            ExitCode::Permission
        );
        assert_eq!(
            io_error_code(&io::Error::from(io::ErrorKind::NotFound)),
            ExitCode::Transport
        );
    }

    /// A writer that always fails every write with a caller-chosen
    /// [`io::ErrorKind`], mirroring `watch.rs`'s established
    /// broken-pipe/failing-writer test pattern (distinct from this module's
    /// own [`FailingWriter`], which succeeds a fixed number of times before
    /// failing with a single fixed kind).
    struct ExactFailingWriter(io::ErrorKind);
    impl Write for ExactFailingWriter {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(self.0))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn write_text_or_exit_reports_broken_pipe_as_success_and_other_errors_as_presentation() {
        assert_eq!(
            write_text_or_exit(
                &mut ExactFailingWriter(io::ErrorKind::BrokenPipe),
                "text",
                ExitCode::Verification
            ),
            ExitCode::Success
        );
        assert_eq!(
            write_text_or_exit(
                &mut ExactFailingWriter(io::ErrorKind::Other),
                "text",
                ExitCode::Verification
            ),
            ExitCode::Presentation
        );
        let mut buffer = Vec::new();
        assert_eq!(
            write_text_or_exit(&mut buffer, "text", ExitCode::Verification),
            ExitCode::Verification
        );
        assert_eq!(buffer, b"text");
    }

    #[test]
    fn cli_usage_error_reports_broken_pipe_on_the_output_writer_as_a_clean_success() {
        // Exercises the same `write_text_or_exit` BrokenPipe arm through a
        // natural `run_cli` call whose output writer breaks, per this
        // module's established direct-and-through-run_cli test convention.
        let policy = policy();
        let mut source = NeverSource;
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let code = run_cli(
            Vec::<&str>::new(),
            never_read_config,
            &policy,
            never_read_identity,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut ExactFailingWriter(io::ErrorKind::BrokenPipe),
        );
        assert_eq!(code, ExitCode::Success);
    }

    // ---- run_cli ----------------------------------------------------------

    fn never_read_config(_: &str) -> io::Result<String> {
        panic!("argument validation must complete before any filesystem access")
    }
    fn never_read_identity() -> Result<PlatformIdentity, IdentityError> {
        panic!("argument validation must complete before identity is read")
    }

    #[test]
    fn cli_validates_arguments_before_touching_config_identity_or_source() {
        let policy = policy();
        let mut source = NeverSource;
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        for arguments in [
            vec!["record"],
            vec!["record", "out.jsonl"],
            vec!["record", "out.jsonl", "--wrong", "config.toml"],
            vec!["record", "out.jsonl", "--config"],
            vec!["record", "out.jsonl", "--config", "a.toml", "extra"],
            vec!["watch"],
        ] {
            let mut output = Vec::new();
            let code = run_cli(
                arguments,
                never_read_config,
                &policy,
                never_read_identity,
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                &mut output,
            );
            assert_eq!(code, ExitCode::Usage);
            assert!(
                String::from_utf8(output)
                    .unwrap()
                    .starts_with("usage: framework-fanctl record")
            );
        }
    }

    #[test]
    fn cli_maps_config_read_parse_and_semantic_failures_to_stable_exit_codes() {
        let policy = policy();
        let mut source = NeverSource;
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        let code = run_cli(
            ["record", "out.jsonl", "--config", "missing.toml"],
            |_: &str| Err(io::Error::from(io::ErrorKind::NotFound)),
            &policy,
            never_read_identity,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut output,
        );
        assert_eq!(code, ExitCode::Transport);

        let mut output = Vec::new();
        let code = run_cli(
            ["record", "out.jsonl", "--config", "bad.toml"],
            |_: &str| Ok("not valid = = toml".to_owned()),
            &policy,
            never_read_identity,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut output,
        );
        assert_eq!(code, ExitCode::InvalidConfigSyntax);

        let mut output = Vec::new();
        let code = run_cli(
            ["record", "out.jsonl", "--config", "semantic.toml"],
            |_: &str| Ok("version = 2\nbaseline_profile = \"responsive\"\n".to_owned()),
            &policy,
            never_read_identity,
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut output,
        );
        assert_eq!(code, ExitCode::UnsupportedConfigSchema);
    }

    #[test]
    fn cli_maps_identity_read_failure_and_unsupported_platform_to_stable_exit_codes() {
        let policy = policy();
        let mut source = NeverSource;
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        let code = run_cli(
            ["record", "out.jsonl", "--config", "c.toml"],
            |_: &str| Ok(minimal_config_source().to_owned()),
            &policy,
            || {
                Err(IdentityError::Read {
                    field: crate::platform::IdentityField::SysVendor,
                    kind: ReadFailureKind::PermissionDenied,
                })
            },
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut output,
        );
        assert_eq!(code, ExitCode::Permission);

        let mut output = Vec::new();
        let code = run_cli(
            ["record", "out.jsonl", "--config", "c.toml"],
            |_: &str| Ok(minimal_config_source().to_owned()),
            &policy,
            || Ok(mismatched_identity()),
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut output,
        );
        assert_eq!(code, ExitCode::Unsupported);
    }

    #[test]
    fn cli_refuses_to_overwrite_an_existing_output_file_before_touching_the_source() {
        let fixture = OutputFixture::new();
        fs::write(&fixture.file, b"already here").expect("pre-create output");
        let policy = policy();
        let mut source = NeverSource;
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        let code = run_cli(
            [
                "record".to_owned(),
                fixture.file.to_string_lossy().into_owned(),
                "--config".to_owned(),
                "c.toml".to_owned(),
            ],
            |_: &str| Ok(minimal_config_source().to_owned()),
            &policy,
            || Ok(identity()),
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut output,
        );
        assert_eq!(code, ExitCode::PolicyRefusal);
        assert_eq!(
            fs::read(&fixture.file).expect("output untouched"),
            b"already here"
        );
    }

    #[test]
    fn cli_happy_path_creates_an_owner_only_file_and_reports_cancellation() {
        let fixture = OutputFixture::new();
        let policy = policy();
        let ctx_seed_config = minimal_config_source();
        let mut source = FakeSource::new([Ok(sample(&fixture_context(), 1))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: [false, true].into(),
        };
        let mut output = Vec::new();
        let code = run_cli(
            [
                "record".to_owned(),
                fixture.file.to_string_lossy().into_owned(),
                "--config".to_owned(),
                "c.toml".to_owned(),
            ],
            |_: &str| Ok(ctx_seed_config.to_owned()),
            &policy,
            || Ok(identity()),
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);
        assert_eq!(output, b"record: cancelled\n");
        let meta = fs::metadata(&fixture.file).expect("output exists");
        assert_eq!(meta.mode() & 0o777, 0o600);
        let contents = fs::read(&fixture.file).expect("output readable");
        let records = decode(&contents);
        assert!(matches!(records.first(), Some(TraceRecord::Metadata(_))));
        assert!(matches!(records.get(1), Some(TraceRecord::Sample(_))));
    }

    #[test]
    fn cli_leaves_the_partial_output_in_place_after_a_mid_recording_error() {
        let fixture = OutputFixture::new();
        let policy = policy();
        let original = fixture_context();
        let changed = context(9_999);
        let mut source = FakeSource::new([Ok(sample(&original, 1)), Ok(sample(&changed, 2))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        let code = run_cli(
            [
                "record".to_owned(),
                fixture.file.to_string_lossy().into_owned(),
                "--config".to_owned(),
                "c.toml".to_owned(),
            ],
            |_: &str| Ok(minimal_config_source().to_owned()),
            &policy,
            || Ok(identity()),
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            &mut output,
        );
        assert_eq!(code, ExitCode::Verification);
        // The file is not deleted: it contains every record already
        // committed plus the trailing explanatory error.
        let contents = fs::read(&fixture.file).expect("partial output remains");
        let records = decode(&contents);
        assert_eq!(records.len(), 3);
        assert!(matches!(records[2], TraceRecord::Error(_)));
    }

    /// The exact [`TraceContext`] `identity()`/`minimal_config_source()`/
    /// `policy()` resolve to through [`run_cli`]'s own config+identity
    /// wiring, so fixture [`RecordSource`]s can supply samples whose
    /// context compares equal to what the CLI itself computes.
    fn fixture_context() -> TraceContext {
        let document = config::parse(minimal_config_source()).expect("fixture config parses");
        let configuration =
            config::validate(&document, &policy()).expect("fixture config validates");
        let fingerprint = SUPPORTED_PLATFORM
            .match_identity(&identity())
            .expect("fixture identity matches");
        TraceContext {
            platform: TracePlatformFingerprint::from(&fingerprint),
            configuration_digest: ConfigurationDigest::from_configuration(&configuration),
        }
    }
}
