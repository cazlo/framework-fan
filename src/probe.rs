//! Operator-only component-isolation probe (Phase 4.5 Slice 4.5.2).
//!
//! `docs/impl-log/phase-4.5-suspend-resume-viability.md` R5: two observe-mode
//! daemon runs hard-hung the supported laptop during s2idle while a
//! no-daemon control suspend succeeded. The Slice 4.5.4 live binary search
//! needs each host-reader the daemon's telemetry touches to be exercisable
//! in isolation, one variable per attempt. This module is that instrument:
//! a closed set of read-only modes, each provably touching only its own
//! host paths, with trace recording orthogonal so writer activity and
//! telemetry reads can be varied independently.
//!
//! # Closed mode set
//!
//! - `idle`: the scheduling loop alone; no host read of any kind.
//! - `proc-stat`: exactly the daemon's `/proc/stat` read and parse
//!   ([`crate::cpu::parse_proc_stat`] via the injected reader's `stat`
//!   path), nothing else.
//! - `power`: exactly the daemon's power-supply enumeration
//!   ([`crate::sampler::read_power_state`]), nothing else.
//! - `hwmon-no-fan-target`: the `cros_ec` hwmon temperature/tachometer reads
//!   without the fan-target attribute
//!   ([`crate::hwmon::read_sample_without_fan_target`] -- see its doc
//!   comment for why the split matters: temperatures/`fan1_input` read EC
//!   shared memory, while `fan1_target` may issue a live EC host command).
//! - `fan-target`: only the fan-target attribute
//!   ([`crate::hwmon::read_fan_target`]).
//!
//! Recording (`--record OUTPUT.jsonl`) is optional in every mode; `idle`
//! with recording is the "trace-only heartbeat" configuration (writer
//! active, zero telemetry reads), `idle` without recording is the pure
//! scheduler loop.
//!
//! # Structurally read-only
//!
//! This module imports neither `crate::ec` nor `crate::transaction`
//! (mirroring `crate::watch`/`crate::record`'s established structural
//! proof): it cannot open `/dev/cros_ec` or construct any write-capable
//! transport. Its host access is confined to the injected
//! [`RootedFileReader`] roots each mode opens, and the exact per-mode file
//! sets are pinned by `crate::hwmon`'s recording-reader tests plus this
//! module's own observer tests.
//!
//! # Checked-in binary, not a feature-gated test target
//!
//! Slice 4.5.2 required an explicit decision: the probe ships as the
//! `framework-fan-probe` binary rather than a feature-gated test target,
//! because Slice 4.5.4 live attempts run prebuilt binaries under the same
//! `timeout`-wrapped foreground invocation shape as the original R5
//! reproducer. Driving the probe through `cargo test` would drag the cargo
//! and libtest harness processes into every live attempt -- exactly the
//! invocation-wrapper variable (working hypothesis 3) the binary search
//! must hold constant. The production CLI surface of `framework-fanctl`/
//! `framework-fand` is deliberately not enlarged.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::time::Duration;

use crate::cpu::parse_proc_stat;
use crate::host::RootedFileReader;
use crate::hwmon::{HwmonDevice, SampleEpoch, read_fan_target, read_sample_without_fan_target};
use crate::sampler::{Availability, read_power_state};
use crate::status::{ExitCode, push_json_string};
use crate::telemetry::MonotonicTime;
use crate::watch::{Cancellation, ScheduleClock, ScheduleError, SleepOutcome, Sleeper};
use std::path::Path;

/// The closed set of diagnostic modes. There is deliberately no generic
/// path-reader mode: adding a host path means adding a reviewed variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeMode {
    Idle,
    ProcStat,
    Power,
    HwmonNoFanTarget,
    FanTarget,
}

impl ProbeMode {
    /// Parses the exact CLI token for a mode.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "idle" => Some(Self::Idle),
            "proc-stat" => Some(Self::ProcStat),
            "power" => Some(Self::Power),
            "hwmon-no-fan-target" => Some(Self::HwmonNoFanTarget),
            "fan-target" => Some(Self::FanTarget),
            _ => None,
        }
    }

    /// The stable label used in human output and the JSONL schema.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::ProcStat => "proc-stat",
            Self::Power => "power",
            Self::HwmonNoFanTarget => "hwmon-no-fan-target",
            Self::FanTarget => "fan-target",
        }
    }
}

/// One tick's outcome. A `Failed` reading is ordinary diagnostic data --
/// the probe keeps running, because "reads started failing at tick N" is
/// exactly the evidence a live attempt exists to capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeReading {
    Idle,
    ProcStat {
        cores: usize,
    },
    Power {
        ac: Availability,
        battery: Availability,
    },
    HwmonNoFanTarget {
        temperatures_millicelsius: [i64; 4],
        fan_actual_rpm: u32,
    },
    FanTarget {
        fan_target_rpm: u32,
    },
    Failed {
        detail: String,
    },
}

/// The only observation capability the engine needs.
pub trait ProbeSource {
    fn observe(&mut self, tick: u64) -> ProbeReading;
}

/// Exactly the daemon's `/proc/stat` read and parse, in isolation.
pub fn observe_proc_stat(reader: &dyn RootedFileReader) -> ProbeReading {
    match reader.read_text(Path::new("stat")) {
        Ok(text) => match parse_proc_stat(text.as_bytes()) {
            Ok(snapshot) => ProbeReading::ProcStat {
                cores: snapshot.cores().len(),
            },
            Err(error) => ProbeReading::Failed {
                detail: format!("proc-stat parse: {error:?}"),
            },
        },
        Err(failure) => ProbeReading::Failed {
            detail: format!("proc-stat read: {failure:?}"),
        },
    }
}

/// Exactly the daemon's power-supply enumeration, in isolation.
pub fn observe_power(reader: &dyn RootedFileReader) -> ProbeReading {
    match read_power_state(reader) {
        Ok(state) => ProbeReading::Power {
            ac: state.ac(),
            battery: state.battery(),
        },
        Err(error) => ProbeReading::Failed {
            detail: format!("power read: {error}"),
        },
    }
}

/// The `cros_ec` hwmon reads without the fan-target attribute, in isolation.
pub fn observe_hwmon_no_fan_target(
    reader: &dyn RootedFileReader,
    device: &HwmonDevice,
    tick: u64,
) -> ProbeReading {
    match read_sample_without_fan_target(reader, device, SampleEpoch::new(tick)) {
        Ok(sample) => ProbeReading::HwmonNoFanTarget {
            temperatures_millicelsius: sample.temperatures().map(crate::thermal::MilliCelsius::get),
            fan_actual_rpm: sample.fan_actual().get(),
        },
        Err(error) => ProbeReading::Failed {
            detail: format!("hwmon read: {error}"),
        },
    }
}

/// Only the fan-target attribute, in isolation.
pub fn observe_fan_target(reader: &dyn RootedFileReader, device: &HwmonDevice) -> ProbeReading {
    match read_fan_target(reader, device) {
        Ok(target) => ProbeReading::FanTarget {
            fan_target_rpm: target.get(),
        },
        Err(error) => ProbeReading::Failed {
            detail: format!("hwmon fan-target read: {error}"),
        },
    }
}

const fn availability_label(value: Availability) -> &'static str {
    match value {
        Availability::Present => "present",
        Availability::Absent => "absent",
        Availability::Unknown => "unknown",
    }
}

/// One human-readable line per tick (stable, single line, no tabs).
#[must_use]
pub fn format_human(mode: ProbeMode, tick: u64, reading: &ProbeReading) -> String {
    let mut line = format!("probe[{}] tick={tick}", mode.label());
    match reading {
        ProbeReading::Idle => line.push_str(" ok"),
        ProbeReading::ProcStat { cores } => {
            write!(line, " ok cores={cores}").expect("string write");
        }
        ProbeReading::Power { ac, battery } => {
            write!(
                line,
                " ok ac={} battery={}",
                availability_label(*ac),
                availability_label(*battery)
            )
            .expect("string write");
        }
        ProbeReading::HwmonNoFanTarget {
            temperatures_millicelsius,
            fan_actual_rpm,
        } => {
            line.push_str(" ok temperatures_millicelsius=");
            for (position, value) in temperatures_millicelsius.iter().enumerate() {
                if position != 0 {
                    line.push(' ');
                }
                write!(line, "{value}").expect("string write");
            }
            write!(line, " fan_actual={fan_actual_rpm}").expect("string write");
        }
        ProbeReading::FanTarget { fan_target_rpm } => {
            write!(line, " ok fan_target={fan_target_rpm}").expect("string write");
        }
        ProbeReading::Failed { detail } => {
            write!(line, " failed: {detail}").expect("string write");
        }
    }
    line.push('\n');
    line
}

/// One versioned JSONL record per tick.
#[must_use]
pub fn format_record(
    mode: ProbeMode,
    tick: u64,
    monotonic_ns: u128,
    reading: &ProbeReading,
) -> String {
    let mut line = format!(
        "{{\"probe_schema\":1,\"mode\":\"{}\",\"tick\":{tick},\"monotonic_ns\":{monotonic_ns},\"status\":",
        mode.label()
    );
    match reading {
        ProbeReading::Idle => line.push_str("\"ok\""),
        ProbeReading::ProcStat { cores } => {
            write!(line, "\"ok\",\"cores\":{cores}").expect("string write");
        }
        ProbeReading::Power { ac, battery } => {
            write!(
                line,
                "\"ok\",\"ac\":\"{}\",\"battery\":\"{}\"",
                availability_label(*ac),
                availability_label(*battery)
            )
            .expect("string write");
        }
        ProbeReading::HwmonNoFanTarget {
            temperatures_millicelsius,
            fan_actual_rpm,
        } => {
            line.push_str("\"ok\",\"temperatures_millicelsius\":[");
            for (position, value) in temperatures_millicelsius.iter().enumerate() {
                if position != 0 {
                    line.push(',');
                }
                write!(line, "{value}").expect("string write");
            }
            write!(line, "],\"fan_actual_rpm\":{fan_actual_rpm}").expect("string write");
        }
        ProbeReading::FanTarget { fan_target_rpm } => {
            write!(line, "\"ok\",\"fan_target_rpm\":{fan_target_rpm}").expect("string write");
        }
        ProbeReading::Failed { detail } => {
            line.push_str("\"failed\",\"detail\":");
            push_json_string(&mut line, detail);
        }
    }
    line.push_str("}\n");
    line
}

/// Bounded or foreground probe configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeOptions {
    mode: ProbeMode,
    interval: Duration,
    max_samples: Option<u64>,
}

impl ProbeOptions {
    #[must_use]
    pub const fn bounded(mode: ProbeMode, interval: Duration, max_samples: u64) -> Self {
        Self {
            mode,
            interval,
            max_samples: Some(max_samples),
        }
    }

    #[must_use]
    pub const fn foreground(mode: ProbeMode, interval: Duration) -> Self {
        Self {
            mode,
            interval,
            max_samples: None,
        }
    }
}

/// Runs the probe loop through injected observation, time, sleep, and
/// cancellation seams. Mirrors [`crate::watch::run_watch`]'s fixed-deadline
/// scheduling exactly (one clock read per tick, `O(1)` deadline arithmetic,
/// cancellation checked at the top of each tick and inside the inter-tick
/// sleep, interrupted sleeps retried).
#[allow(clippy::too_many_lines)]
pub fn run_probe(
    source: &mut dyn ProbeSource,
    clock: &mut impl ScheduleClock,
    sleeper: &mut impl Sleeper,
    cancellation: &mut impl Cancellation,
    options: ProbeOptions,
    mut record: Option<&mut dyn Write>,
    output: &mut impl Write,
) -> ExitCode {
    if options.interval.is_zero() || matches!(options.max_samples, Some(0)) {
        return write_text_or_exit(
            output,
            "probe: error\nerror: probe interval and sample bound must be nonzero\n",
            ExitCode::Usage,
        );
    }
    let mut tick = 0_u64;
    let mut scheduled_at = match clock.now() {
        Ok(value) => value,
        Err(error) => return write_schedule_error(output, error),
    };
    loop {
        if cancellation.is_cancelled() {
            return ExitCode::Success;
        }
        let reading = source.observe(tick);
        let finished_at = match clock.now() {
            Ok(value) => value,
            Err(error) => return write_schedule_error(output, error),
        };
        match write_text(output, &format_human(options.mode, tick, &reading)) {
            WriteOutcome::Written => {}
            WriteOutcome::BrokenPipe => return ExitCode::Success,
            WriteOutcome::Failed => return ExitCode::Presentation,
        }
        if let Some(sink) = record.as_deref_mut() {
            let line = format_record(options.mode, tick, finished_at.get().as_nanos(), &reading);
            if let Err(error) = sink.write_all(line.as_bytes()).and_then(|()| sink.flush()) {
                // A broken evidence sink ends the run: a probe that cannot
                // persist its own record would silently degrade the very
                // attempt it exists to document.
                return write_text_or_exit(
                    output,
                    &format!(
                        "probe: error\nerror: record write failed: {:?}\n",
                        error.kind()
                    ),
                    ExitCode::Transport,
                );
            }
        }
        tick = match tick.checked_add(1) {
            Some(value) => value,
            None => return write_schedule_error(output, ScheduleError::ClockOverflow),
        };
        if matches!(options.max_samples, Some(limit) if tick >= limit) {
            return ExitCode::Success;
        }
        if finished_at < scheduled_at {
            return write_schedule_error(output, ScheduleError::ClockBackwards);
        }
        let deadline = match next_deadline(scheduled_at, finished_at, options.interval) {
            Ok(value) => value,
            Err(error) => return write_schedule_error(output, error),
        };
        loop {
            if cancellation.is_cancelled() {
                return ExitCode::Success;
            }
            match sleeper.sleep_until(deadline) {
                Ok(SleepOutcome::Slept) => break,
                Ok(SleepOutcome::Interrupted) => {}
                Err(error) => return write_schedule_error(output, error),
            }
        }
        scheduled_at = deadline;
    }
}

/// Selects the first fixed deadline after `finished_at`, `O(1)` even across
/// a large clock jump. Duplicated verbatim from [`crate::watch`]'s own
/// identical private function -- see `crate::daemon`'s top-of-file doc
/// comment for the established duplication precedent and its rationale.
fn next_deadline(
    scheduled_at: MonotonicTime,
    finished_at: MonotonicTime,
    interval: Duration,
) -> Result<MonotonicTime, ScheduleError> {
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
    Ok(MonotonicTime::new(Duration::new(seconds, nanoseconds)))
}

enum WriteOutcome {
    Written,
    BrokenPipe,
    Failed,
}

fn write_text(output: &mut impl Write, text: &str) -> WriteOutcome {
    match output.write_all(text.as_bytes()) {
        Ok(()) => WriteOutcome::Written,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => WriteOutcome::BrokenPipe,
        Err(_) => WriteOutcome::Failed,
    }
}

fn write_text_or_exit(output: &mut impl Write, text: &str, code: ExitCode) -> ExitCode {
    match write_text(output, text) {
        WriteOutcome::Written => code,
        WriteOutcome::BrokenPipe => ExitCode::Success,
        WriteOutcome::Failed => ExitCode::Presentation,
    }
}

fn write_schedule_error(output: &mut impl Write, error: ScheduleError) -> ExitCode {
    write_text_or_exit(
        output,
        &format!("probe: error\nerror: {error}\n"),
        ExitCode::Verification,
    )
}

/// Parsed `framework-fan-probe` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeArguments {
    pub mode: ProbeMode,
    pub samples: Option<u64>,
    pub record_path: Option<String>,
}

pub const USAGE: &str = "usage: framework-fan-probe --mode idle|proc-stat|power|hwmon-no-fan-target|fan-target [--samples N] [--record OUTPUT.jsonl]\n";

/// Parses `--mode MODE [--samples N] [--record OUTPUT.jsonl]` in any flag
/// order (mirroring `framework-fand`'s own `Option`-returning parser
/// shape). Returns `None` -- the caller prints [`USAGE`] -- for any
/// unrecognized token, missing value, unparseable sample count, or missing
/// `--mode`.
#[must_use]
pub fn parse_arguments<S: AsRef<str>>(arguments: &[S]) -> Option<ProbeArguments> {
    let mut mode = None;
    let mut samples = None;
    let mut record_path = None;
    let mut iterator = arguments.iter();
    while let Some(token) = iterator.next() {
        match token.as_ref() {
            "--mode" => {
                mode = Some(ProbeMode::parse(iterator.next()?.as_ref())?);
            }
            "--samples" => {
                let raw = iterator.next()?;
                let raw = raw.as_ref();
                if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                samples = Some(raw.parse::<u64>().ok()?);
            }
            "--record" => record_path = Some(iterator.next()?.as_ref().to_owned()),
            _ => return None,
        }
    }
    Some(ProbeArguments {
        mode: mode?,
        samples,
        record_path,
    })
}

/// Validates arguments and orchestrates one probe run through fully
/// injected seams (mirroring every other subcommand's `run_cli`/
/// `run_production_cli` split). `source_factory`/`open_record` are injected
/// so the ordinary test suite never opens real sysfs/proc roots or files.
#[allow(clippy::too_many_arguments)]
pub fn run_cli<A, S>(
    arguments: A,
    source_factory: impl FnOnce(ProbeMode) -> Result<Box<dyn ProbeSource>, (ExitCode, String)>,
    open_record: impl FnOnce(&str) -> Result<Box<dyn Write>, (ExitCode, String)>,
    clock: &mut impl ScheduleClock,
    sleeper: &mut impl Sleeper,
    cancellation: &mut impl Cancellation,
    output: &mut impl Write,
) -> ExitCode
where
    A: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let arguments: Vec<S> = arguments.into_iter().collect();
    let Some(parsed) = parse_arguments(&arguments) else {
        return write_text_or_exit(output, USAGE, ExitCode::Usage);
    };
    let mut source = match source_factory(parsed.mode) {
        Ok(source) => source,
        Err((code, message)) => return write_text_or_exit(output, &message, code),
    };
    let mut record = match parsed.record_path.as_deref() {
        Some(path) => match open_record(path) {
            Ok(sink) => Some(sink),
            Err((code, message)) => return write_text_or_exit(output, &message, code),
        },
        None => None,
    };
    let options = match parsed.samples {
        Some(limit) => ProbeOptions::bounded(parsed.mode, Duration::from_secs(1), limit),
        None => ProbeOptions::foreground(parsed.mode, Duration::from_secs(1)),
    };
    run_probe(
        &mut *source,
        clock,
        sleeper,
        cancellation,
        options,
        record.as_deref_mut().map(|sink| sink as &mut dyn Write),
        output,
    )
}

// ---------------------------------------------------------------------
// Production adapters (absent from unit-test builds, mirroring
// crate::watch/crate::record's established `#[cfg(not(test))]` shape).
// ---------------------------------------------------------------------

/// Per-mode live source. Each variant owns only the root(s) its mode is
/// allowed to touch; `Idle` owns nothing at all.
#[cfg(not(test))]
enum LiveProbeSource {
    Idle,
    ProcStat {
        proc_root: crate::host::SecureRoot,
    },
    Power {
        power_root: crate::host::SecureRoot,
    },
    HwmonNoFanTarget {
        root: crate::host::SecureRoot,
        device: HwmonDevice,
    },
    FanTarget {
        root: crate::host::SecureRoot,
        device: HwmonDevice,
    },
}

#[cfg(not(test))]
impl LiveProbeSource {
    fn open(mode: ProbeMode) -> Result<Self, (ExitCode, String)> {
        let open_root = |path: &str| {
            crate::host::SecureRoot::open(path).map_err(|error| {
                (
                    if error.kind() == io::ErrorKind::PermissionDenied {
                        ExitCode::Permission
                    } else {
                        ExitCode::Transport
                    },
                    format!("probe: error\nerror: cannot open read-only root {path}: {error}\n"),
                )
            })
        };
        let open_hwmon = || {
            crate::hwmon::discover_default_cros_ec().map_err(|error| {
                (
                    crate::status::exit_code(crate::status::hwmon_error_category(&error)),
                    format!(
                        "probe: error\nerror: cannot open read-only hwmon telemetry: {error}\n"
                    ),
                )
            })
        };
        match mode {
            ProbeMode::Idle => Ok(Self::Idle),
            ProbeMode::ProcStat => Ok(Self::ProcStat {
                proc_root: open_root("/proc")?,
            }),
            ProbeMode::Power => {
                let mut power_root = open_root("/sys/class/power_supply")?;
                power_root
                    .allow_canonical_target("/sys/devices")
                    .map_err(|error| {
                        (
                            ExitCode::Transport,
                            format!(
                                "probe: error\nerror: cannot confine power-supply root: {error}\n"
                            ),
                        )
                    })?;
                Ok(Self::Power { power_root })
            }
            ProbeMode::HwmonNoFanTarget => {
                let (root, device) = open_hwmon()?;
                Ok(Self::HwmonNoFanTarget { root, device })
            }
            ProbeMode::FanTarget => {
                let (root, device) = open_hwmon()?;
                Ok(Self::FanTarget { root, device })
            }
        }
    }
}

#[cfg(not(test))]
impl ProbeSource for LiveProbeSource {
    fn observe(&mut self, tick: u64) -> ProbeReading {
        match self {
            Self::Idle => ProbeReading::Idle,
            Self::ProcStat { proc_root } => observe_proc_stat(proc_root),
            Self::Power { power_root } => observe_power(power_root),
            Self::HwmonNoFanTarget { root, device } => {
                observe_hwmon_no_fan_target(root, device, tick)
            }
            Self::FanTarget { root, device } => observe_fan_target(root, device),
        }
    }
}

#[cfg(not(test))]
fn record_open_error(error: crate::record::RecordOpenError) -> (ExitCode, String) {
    let code = match error {
        crate::record::RecordOpenError::AlreadyExists => ExitCode::PolicyRefusal,
        crate::record::RecordOpenError::Io(io::ErrorKind::PermissionDenied) => ExitCode::Permission,
        crate::record::RecordOpenError::Io(_) => ExitCode::Transport,
    };
    (code, format!("probe: error\nerror: {error}\n"))
}

#[cfg(not(test))]
struct ProductionScheduleClock {
    origin: std::time::Instant,
}

#[cfg(not(test))]
impl ScheduleClock for ProductionScheduleClock {
    fn now(&mut self) -> Result<MonotonicTime, ScheduleError> {
        Ok(MonotonicTime::new(self.origin.elapsed()))
    }
}

#[cfg(not(test))]
struct ProductionSleeper {
    origin: std::time::Instant,
}

#[cfg(not(test))]
impl Sleeper for ProductionSleeper {
    fn sleep_until(&mut self, deadline: MonotonicTime) -> Result<SleepOutcome, ScheduleError> {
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

/// Production `framework-fan-probe` adapter. Opens only the mode's own
/// read-only root(s) plus the optional owner-only `--record` output (via
/// [`crate::record::open_record_output`]'s refuse-to-overwrite opener,
/// reused rather than re-implemented); it never opens `/dev/cros_ec` (see
/// this module's own structural doc note above).
#[cfg(not(test))]
pub fn run_production_cli<A, S>(arguments: A, output: &mut impl Write) -> ExitCode
where
    A: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let origin = std::time::Instant::now();
    let mut clock = ProductionScheduleClock { origin };
    let mut sleeper = ProductionSleeper { origin };
    let mut cancellation = ProcessCancellation;
    run_cli(
        arguments,
        |mode| LiveProbeSource::open(mode).map(|source| Box::new(source) as Box<dyn ProbeSource>),
        |path| {
            crate::record::open_record_output(std::path::Path::new(path))
                .map(|file| Box::new(file) as Box<dyn Write>)
                .map_err(record_open_error)
        },
        &mut clock,
        &mut sleeper,
        &mut cancellation,
        output,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::ReadFailure;
    use crate::host::ReadFailureKind;
    use crate::hwmon::discover_cros_ec;
    use std::collections::{BTreeMap, VecDeque};
    use std::path::PathBuf;

    fn time(seconds: u64) -> MonotonicTime {
        MonotonicTime::new(Duration::from_secs(seconds))
    }

    #[derive(Clone)]
    struct FakeReader {
        files: BTreeMap<PathBuf, String>,
    }
    impl FakeReader {
        fn with_files<const N: usize>(files: [(&str, &str); N]) -> Self {
            Self {
                files: files
                    .into_iter()
                    .map(|(path, value)| (PathBuf::from(path), value.into()))
                    .collect(),
            }
        }
    }
    impl RootedFileReader for FakeReader {
        fn read_text(&self, path: &Path) -> Result<String, ReadFailure> {
            self.files.get(path).cloned().ok_or(ReadFailure {
                path: path.to_owned(),
                kind: ReadFailureKind::Missing,
            })
        }
        fn list_names(&self, path: &Path) -> Result<Vec<String>, ReadFailure> {
            let mut names = self
                .files
                .keys()
                .filter_map(|file| file.strip_prefix(path).ok())
                .filter_map(|remainder| remainder.components().next())
                .filter_map(|component| component.as_os_str().to_str())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            names.sort();
            names.dedup();
            Ok(names)
        }
    }

    fn hwmon_reader() -> FakeReader {
        FakeReader::with_files([
            ("hwmon9/name", "cros_ec\n"),
            ("hwmon9/temp1_label", "local_f75303@4d\n"),
            ("hwmon9/temp2_label", "cpu_f75303@4d\n"),
            ("hwmon9/temp3_label", "ddr_f75303@4d\n"),
            ("hwmon9/temp4_label", "cpu@4c\n"),
            ("hwmon9/temp1_input", "40000\n"),
            ("hwmon9/temp2_input", "50000\n"),
            ("hwmon9/temp3_input", "51000\n"),
            ("hwmon9/temp4_input", "60000\n"),
            ("hwmon9/fan1_input", "2100\n"),
            ("hwmon9/fan1_target", "3000\n"),
        ])
    }

    struct FakeSource {
        readings: VecDeque<ProbeReading>,
        ticks: Vec<u64>,
    }
    impl FakeSource {
        fn new(readings: impl IntoIterator<Item = ProbeReading>) -> Self {
            Self {
                readings: readings.into_iter().collect(),
                ticks: Vec::new(),
            }
        }
    }
    impl ProbeSource for FakeSource {
        fn observe(&mut self, tick: u64) -> ProbeReading {
            self.ticks.push(tick);
            self.readings.pop_front().expect("source exhausted")
        }
    }

    struct FakeScheduleClock {
        values: VecDeque<Result<MonotonicTime, ScheduleError>>,
    }
    impl FakeScheduleClock {
        fn new(values: impl IntoIterator<Item = u64>) -> Self {
            Self {
                values: values.into_iter().map(|value| Ok(time(value))).collect(),
            }
        }
    }
    impl ScheduleClock for FakeScheduleClock {
        fn now(&mut self) -> Result<MonotonicTime, ScheduleError> {
            self.values.pop_front().expect("clock exhausted")
        }
    }

    #[derive(Default)]
    struct FakeSleeper {
        outcomes: VecDeque<Result<SleepOutcome, ScheduleError>>,
        deadlines: Vec<MonotonicTime>,
    }
    impl Sleeper for FakeSleeper {
        fn sleep_until(&mut self, deadline: MonotonicTime) -> Result<SleepOutcome, ScheduleError> {
            self.deadlines.push(deadline);
            self.outcomes.pop_front().unwrap_or(Ok(SleepOutcome::Slept))
        }
    }

    struct FakeCancellation {
        values: VecDeque<bool>,
    }
    impl FakeCancellation {
        fn new(values: impl IntoIterator<Item = bool>) -> Self {
            Self {
                values: values.into_iter().collect(),
            }
        }
    }
    impl Cancellation for FakeCancellation {
        fn is_cancelled(&mut self) -> bool {
            self.values.pop_front().unwrap_or(false)
        }
    }

    struct FailingWriter(io::ErrorKind);
    impl Write for FailingWriter {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(self.0))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    // ---- mode parsing and CLI arguments ---------------------------------

    #[test]
    fn every_mode_token_parses_to_its_variant_and_label_round_trips() {
        for (token, mode) in [
            ("idle", ProbeMode::Idle),
            ("proc-stat", ProbeMode::ProcStat),
            ("power", ProbeMode::Power),
            ("hwmon-no-fan-target", ProbeMode::HwmonNoFanTarget),
            ("fan-target", ProbeMode::FanTarget),
        ] {
            assert_eq!(ProbeMode::parse(token), Some(mode));
            assert_eq!(mode.label(), token);
        }
        assert_eq!(ProbeMode::parse("all"), None);
        assert_eq!(ProbeMode::parse(""), None);
    }

    #[test]
    fn argument_parsing_accepts_flags_in_any_order_and_rejects_everything_else() {
        assert_eq!(
            parse_arguments(&["--mode", "idle"]),
            Some(ProbeArguments {
                mode: ProbeMode::Idle,
                samples: None,
                record_path: None,
            })
        );
        assert_eq!(
            parse_arguments(&[
                "--samples",
                "30",
                "--record",
                "out.jsonl",
                "--mode",
                "fan-target"
            ]),
            Some(ProbeArguments {
                mode: ProbeMode::FanTarget,
                samples: Some(30),
                record_path: Some("out.jsonl".to_owned()),
            })
        );
        for bad in [
            vec!["--mode"],
            vec!["--mode", "bogus"],
            vec!["--samples", "30"],
            vec!["--mode", "idle", "--samples"],
            vec!["--mode", "idle", "--samples", "-1"],
            vec!["--mode", "idle", "--samples", "+1"],
            vec!["--mode", "idle", "--samples", "3.5"],
            vec!["--mode", "idle", "--samples", ""],
            vec!["--mode", "idle", "--samples", "99999999999999999999999999"],
            vec!["--mode", "idle", "--record"],
            vec!["--mode", "idle", "--verbose"],
            vec![],
        ] {
            assert_eq!(parse_arguments(&bad), None, "{bad:?}");
        }
    }

    // ---- per-mode observers ---------------------------------------------

    #[test]
    fn proc_stat_observer_reads_and_parses_or_reports_a_failed_reading() {
        let reader = FakeReader::with_files([("stat", "cpu 1 0 0 5\ncpu0 1 0 0 5\n")]);
        assert_eq!(
            observe_proc_stat(&reader),
            ProbeReading::ProcStat { cores: 1 }
        );

        let missing = FakeReader::with_files([]);
        match observe_proc_stat(&missing) {
            ProbeReading::Failed { detail } => assert!(detail.contains("proc-stat read")),
            other => panic!("expected failed reading, got {other:?}"),
        }

        let malformed = FakeReader::with_files([("stat", "cpu bogus\n")]);
        match observe_proc_stat(&malformed) {
            ProbeReading::Failed { detail } => assert!(detail.contains("proc-stat parse")),
            other => panic!("expected failed reading, got {other:?}"),
        }
    }

    #[test]
    fn power_observer_reports_availability_or_a_failed_reading() {
        let reader = FakeReader::with_files([
            ("AC/type", "Mains\n"),
            ("AC/online", "1\n"),
            ("BAT1/type", "Battery\n"),
            ("BAT1/present", "1\n"),
        ]);
        assert_eq!(
            observe_power(&reader),
            ProbeReading::Power {
                ac: Availability::Present,
                battery: Availability::Present,
            }
        );

        let broken = FakeReader::with_files([("AC/type", "Mains\n")]);
        match observe_power(&broken) {
            ProbeReading::Failed { detail } => assert!(detail.contains("power read")),
            other => panic!("expected failed reading, got {other:?}"),
        }
    }

    #[test]
    fn hwmon_observers_report_split_values_or_failed_readings() {
        let reader = hwmon_reader();
        let device = discover_cros_ec(&reader).expect("device");
        assert_eq!(
            observe_hwmon_no_fan_target(&reader, &device, 7),
            ProbeReading::HwmonNoFanTarget {
                temperatures_millicelsius: [40_000, 50_000, 51_000, 60_000],
                fan_actual_rpm: 2_100,
            }
        );
        assert_eq!(
            observe_fan_target(&reader, &device),
            ProbeReading::FanTarget {
                fan_target_rpm: 3_000
            }
        );

        let mut files = hwmon_reader();
        files.files.remove(Path::new("hwmon9/fan1_target"));
        match observe_fan_target(&files, &device) {
            ProbeReading::Failed { detail } => assert!(detail.contains("fan-target")),
            other => panic!("expected failed reading, got {other:?}"),
        }
        let mut files = hwmon_reader();
        files.files.remove(Path::new("hwmon9/temp3_input"));
        match observe_hwmon_no_fan_target(&files, &device, 0) {
            ProbeReading::Failed { detail } => assert!(detail.contains("hwmon read")),
            other => panic!("expected failed reading, got {other:?}"),
        }
    }

    // ---- output formats --------------------------------------------------

    #[test]
    fn human_and_versioned_jsonl_output_cover_every_reading_variant() {
        let cases: Vec<(ProbeMode, ProbeReading, &str, &str)> = vec![
            (
                ProbeMode::Idle,
                ProbeReading::Idle,
                "probe[idle] tick=0 ok\n",
                "{\"probe_schema\":1,\"mode\":\"idle\",\"tick\":0,\"monotonic_ns\":1000000000,\"status\":\"ok\"}\n",
            ),
            (
                ProbeMode::ProcStat,
                ProbeReading::ProcStat { cores: 16 },
                "probe[proc-stat] tick=0 ok cores=16\n",
                "{\"probe_schema\":1,\"mode\":\"proc-stat\",\"tick\":0,\"monotonic_ns\":1000000000,\"status\":\"ok\",\"cores\":16}\n",
            ),
            (
                ProbeMode::Power,
                ProbeReading::Power {
                    ac: Availability::Present,
                    battery: Availability::Unknown,
                },
                "probe[power] tick=0 ok ac=present battery=unknown\n",
                "{\"probe_schema\":1,\"mode\":\"power\",\"tick\":0,\"monotonic_ns\":1000000000,\"status\":\"ok\",\"ac\":\"present\",\"battery\":\"unknown\"}\n",
            ),
            (
                ProbeMode::Power,
                ProbeReading::Power {
                    ac: Availability::Absent,
                    battery: Availability::Absent,
                },
                "probe[power] tick=0 ok ac=absent battery=absent\n",
                "{\"probe_schema\":1,\"mode\":\"power\",\"tick\":0,\"monotonic_ns\":1000000000,\"status\":\"ok\",\"ac\":\"absent\",\"battery\":\"absent\"}\n",
            ),
            (
                ProbeMode::HwmonNoFanTarget,
                ProbeReading::HwmonNoFanTarget {
                    temperatures_millicelsius: [40_000, 50_000, 51_000, 60_000],
                    fan_actual_rpm: 2_100,
                },
                "probe[hwmon-no-fan-target] tick=0 ok temperatures_millicelsius=40000 50000 51000 60000 fan_actual=2100\n",
                "{\"probe_schema\":1,\"mode\":\"hwmon-no-fan-target\",\"tick\":0,\"monotonic_ns\":1000000000,\"status\":\"ok\",\"temperatures_millicelsius\":[40000,50000,51000,60000],\"fan_actual_rpm\":2100}\n",
            ),
            (
                ProbeMode::FanTarget,
                ProbeReading::FanTarget {
                    fan_target_rpm: 3_000,
                },
                "probe[fan-target] tick=0 ok fan_target=3000\n",
                "{\"probe_schema\":1,\"mode\":\"fan-target\",\"tick\":0,\"monotonic_ns\":1000000000,\"status\":\"ok\",\"fan_target_rpm\":3000}\n",
            ),
            (
                ProbeMode::Idle,
                ProbeReading::Failed {
                    detail: "quote \" and backslash \\".to_owned(),
                },
                "probe[idle] tick=0 failed: quote \" and backslash \\\n",
                "{\"probe_schema\":1,\"mode\":\"idle\",\"tick\":0,\"monotonic_ns\":1000000000,\"status\":\"failed\",\"detail\":\"quote \\\" and backslash \\\\\"}\n",
            ),
        ];
        for (mode, reading, human, record) in cases {
            assert_eq!(format_human(mode, 0, &reading), human);
            assert_eq!(format_record(mode, 0, 1_000_000_000, &reading), record);
        }
    }

    // ---- engine ----------------------------------------------------------

    #[test]
    fn bounded_probe_emits_one_line_per_tick_and_records_each_line_flushed() {
        let mut source = FakeSource::new([
            ProbeReading::Idle,
            ProbeReading::Failed {
                detail: "reader gone".to_owned(),
            },
        ]);
        // Tick 0 finishes strictly after its scheduled time (0.5 s > 0 s):
        // ordinary forward progress must not be misread as a backwards
        // clock.
        let mut clock = FakeScheduleClock {
            values: [
                Ok(time(0)),
                Ok(MonotonicTime::new(Duration::from_millis(500))),
                Ok(time(2)),
            ]
            .into(),
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut record = Vec::new();
        let mut output = Vec::new();
        let code = run_probe(
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            ProbeOptions::bounded(ProbeMode::Idle, Duration::from_secs(1), 2),
            Some(&mut record),
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);
        assert_eq!(source.ticks, [0, 1]);
        // A failed reading is diagnostic data, not a stop: both ticks ran
        // and both were recorded.
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "probe[idle] tick=0 ok\nprobe[idle] tick=1 failed: reader gone\n"
        );
        assert_eq!(
            String::from_utf8(record).unwrap(),
            "{\"probe_schema\":1,\"mode\":\"idle\",\"tick\":0,\"monotonic_ns\":500000000,\"status\":\"ok\"}\n{\"probe_schema\":1,\"mode\":\"idle\",\"tick\":1,\"monotonic_ns\":2000000000,\"status\":\"failed\",\"detail\":\"reader gone\"}\n"
        );
        // Fixed-deadline scheduling with missed intervals skipped, exactly
        // the watch loop's arithmetic.
        assert_eq!(sleeper.deadlines, [time(1)]);
    }

    #[test]
    fn cancellation_interrupted_sleep_and_sample_bounds_are_all_respected() {
        // Cancellation before the first tick observes nothing.
        let mut source = FakeSource::new([]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([true]);
        let mut output = Vec::new();
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::foreground(ProbeMode::Idle, Duration::from_secs(1)),
                None,
                &mut output,
            ),
            ExitCode::Success
        );
        assert!(source.ticks.is_empty());

        // An interrupted sleep retries the same deadline; cancellation
        // inside the sleep loop stops cleanly.
        let mut source = FakeSource::new([ProbeReading::Idle]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper {
            outcomes: [Ok(SleepOutcome::Interrupted), Ok(SleepOutcome::Slept)].into(),
            deadlines: Vec::new(),
        };
        let mut cancellation = FakeCancellation::new([false, false, true]);
        let mut output = Vec::new();
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::foreground(ProbeMode::Idle, Duration::from_secs(1)),
                None,
                &mut output,
            ),
            ExitCode::Success
        );
        // The interrupted sleep re-checked cancellation and stopped inside
        // the sleep loop, without a second sleep or a second tick.
        assert_eq!(source.ticks, [0]);
        assert_eq!(sleeper.deadlines, [time(1)]);
    }

    #[test]
    fn deadline_arithmetic_boundaries_are_structured_errors() {
        assert_eq!(
            next_deadline(time(2), time(1), Duration::from_secs(1)),
            Err(ScheduleError::ClockBackwards)
        );
        assert_eq!(
            next_deadline(time(0), time(0), Duration::ZERO),
            Err(ScheduleError::ClockOverflow)
        );
        assert_eq!(
            next_deadline(
                MonotonicTime::new(Duration::MAX),
                MonotonicTime::new(Duration::MAX),
                Duration::from_nanos(1),
            ),
            Err(ScheduleError::ClockOverflow)
        );
    }

    #[test]
    fn usage_error_presentation_respects_broken_pipe_and_output_failures() {
        let mut source = FakeSource::new([]);
        let mut clock = FakeScheduleClock::new([]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::bounded(ProbeMode::Idle, Duration::ZERO, 1),
                None,
                &mut FailingWriter(io::ErrorKind::BrokenPipe),
            ),
            ExitCode::Success
        );
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::bounded(ProbeMode::Idle, Duration::ZERO, 1),
                None,
                &mut FailingWriter(io::ErrorKind::Other),
            ),
            ExitCode::Presentation
        );
    }

    #[test]
    fn cli_without_samples_or_record_runs_foreground_until_cancelled() {
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([true]);
        let mut output = Vec::new();
        let code = run_cli(
            ["--mode", "idle"],
            |_| Ok(Box::new(FakeSource::new([])) as Box<dyn ProbeSource>),
            |_| panic!("record opener must not run without --record"),
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);
        assert!(output.is_empty());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn schedule_failures_and_invalid_options_are_structured_errors() {
        // Initial clock failure.
        let mut source = FakeSource::new([]);
        let mut clock = FakeScheduleClock {
            values: [Err(ScheduleError::SleepFailed)].into(),
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut output = Vec::new();
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::foreground(ProbeMode::Idle, Duration::from_secs(1)),
                None,
                &mut output,
            ),
            ExitCode::Verification
        );
        assert!(String::from_utf8(output).unwrap().contains("sleep failed"));

        // Per-tick clock failure.
        let mut source = FakeSource::new([ProbeReading::Idle]);
        let mut clock = FakeScheduleClock {
            values: [Ok(time(0)), Err(ScheduleError::SleepFailed)].into(),
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut output = Vec::new();
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::foreground(ProbeMode::Idle, Duration::from_secs(1)),
                None,
                &mut output,
            ),
            ExitCode::Verification
        );

        // Backwards clock.
        let mut source = FakeSource::new([ProbeReading::Idle]);
        let mut clock = FakeScheduleClock::new([2, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut output = Vec::new();
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::foreground(ProbeMode::Idle, Duration::from_secs(1)),
                None,
                &mut output,
            ),
            ExitCode::Verification
        );

        // Sleeper failure.
        let mut source = FakeSource::new([ProbeReading::Idle]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper {
            outcomes: [Err(ScheduleError::SleepFailed)].into(),
            deadlines: Vec::new(),
        };
        let mut cancellation = FakeCancellation::new([]);
        let mut output = Vec::new();
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::foreground(ProbeMode::Idle, Duration::from_secs(1)),
                None,
                &mut output,
            ),
            ExitCode::Verification
        );

        // Deadline overflow.
        let mut source = FakeSource::new([ProbeReading::Idle]);
        let mut clock = FakeScheduleClock {
            values: [
                Ok(MonotonicTime::new(Duration::MAX)),
                Ok(MonotonicTime::new(Duration::MAX)),
            ]
            .into(),
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut output = Vec::new();
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::foreground(ProbeMode::Idle, Duration::from_nanos(1)),
                None,
                &mut output,
            ),
            ExitCode::Verification
        );

        // Zero interval / zero bound are usage errors before any seam runs.
        let mut source = FakeSource::new([]);
        let mut clock = FakeScheduleClock::new([]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut output = Vec::new();
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::bounded(ProbeMode::Idle, Duration::ZERO, 1),
                None,
                &mut output,
            ),
            ExitCode::Usage
        );
        let mut output = Vec::new();
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::bounded(ProbeMode::Idle, Duration::from_secs(1), 0),
                None,
                &mut output,
            ),
            ExitCode::Usage
        );
        assert!(source.ticks.is_empty());
    }

    #[test]
    fn output_and_record_write_failures_map_to_distinct_exit_codes() {
        // Broken pipe on human output is a clean success.
        let mut source = FakeSource::new([ProbeReading::Idle]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::foreground(ProbeMode::Idle, Duration::from_secs(1)),
                None,
                &mut FailingWriter(io::ErrorKind::BrokenPipe),
            ),
            ExitCode::Success
        );

        // Any other human-output failure is a presentation error.
        let mut source = FakeSource::new([ProbeReading::Idle]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::foreground(ProbeMode::Idle, Duration::from_secs(1)),
                None,
                &mut FailingWriter(io::ErrorKind::Other),
            ),
            ExitCode::Presentation
        );

        // A record-sink failure ends the run with a transport error: the
        // evidence sink is the reason the run exists.
        let mut source = FakeSource::new([ProbeReading::Idle]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut record = FailingWriter(io::ErrorKind::StorageFull);
        let mut output = Vec::new();
        assert_eq!(
            run_probe(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                ProbeOptions::foreground(ProbeMode::Idle, Duration::from_secs(1)),
                Some(&mut record),
                &mut output,
            ),
            ExitCode::Transport
        );
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("record write failed")
        );
    }

    // ---- CLI -------------------------------------------------------------

    #[test]
    fn cli_validates_arguments_before_opening_any_source_or_record() {
        let mut clock = FakeScheduleClock::new([]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut output = Vec::new();
        let code = run_cli(
            ["--mode", "bogus"],
            |_| panic!("source factory must not run on a usage error"),
            |_| panic!("record opener must not run on a usage error"),
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut output,
        );
        assert_eq!(code, ExitCode::Usage);
        assert_eq!(String::from_utf8(output).unwrap(), USAGE);
    }

    #[test]
    fn cli_propagates_source_and_record_open_failures_with_their_exit_codes() {
        let mut clock = FakeScheduleClock::new([]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut output = Vec::new();
        let code = run_cli(
            ["--mode", "power"],
            |mode| {
                assert_eq!(mode, ProbeMode::Power);
                Err((
                    ExitCode::Permission,
                    "probe: error\nerror: denied\n".to_owned(),
                ))
            },
            |_| panic!("record opener must not run when the source fails"),
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut output,
        );
        assert_eq!(code, ExitCode::Permission);
        assert!(String::from_utf8(output).unwrap().contains("denied"));

        let mut clock = FakeScheduleClock::new([]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut output = Vec::new();
        let code = run_cli(
            ["--mode", "idle", "--record", "exists.jsonl"],
            |_| Ok(Box::new(FakeSource::new([])) as Box<dyn ProbeSource>),
            |path| {
                assert_eq!(path, "exists.jsonl");
                Err((
                    ExitCode::PolicyRefusal,
                    "probe: error\nerror: record output already exists\n".to_owned(),
                ))
            },
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut output,
        );
        assert_eq!(code, ExitCode::PolicyRefusal);
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("already exists")
        );
    }

    #[test]
    fn cli_runs_a_bounded_recorded_probe_end_to_end_through_injected_seams() {
        struct SharedSink(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);
        impl Write for SharedSink {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut output = Vec::new();
        let record: std::rc::Rc<std::cell::RefCell<Vec<u8>>> =
            std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));

        let code = run_cli(
            ["--mode", "idle", "--samples", "1", "--record", "out.jsonl"],
            |mode| {
                assert_eq!(mode, ProbeMode::Idle);
                Ok(Box::new(FakeSource::new([ProbeReading::Idle])) as Box<dyn ProbeSource>)
            },
            |path| {
                assert_eq!(path, "out.jsonl");
                Ok(Box::new(SharedSink(std::rc::Rc::clone(&record))) as Box<dyn Write>)
            },
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "probe[idle] tick=0 ok\n"
        );
        assert_eq!(
            String::from_utf8(record.borrow().clone()).unwrap(),
            "{\"probe_schema\":1,\"mode\":\"idle\",\"tick\":0,\"monotonic_ns\":1000000000,\"status\":\"ok\"}\n"
        );
    }
}
