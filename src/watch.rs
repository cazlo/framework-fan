//! Read-only foreground telemetry watching.
//!
//! This module deliberately has no EC transport parameter, opener, or import.
//! A watch source produces already-observed telemetry; it cannot issue a thermal
//! SET or automatic-fan-control command through this API.

use crate::status::{ExitCode, OutputFormat, push_json_string};
use crate::telemetry::{MonotonicTime, Rpm};
use crate::thermal::MilliCelsius;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::time::Duration;

#[cfg(not(test))]
use crate::host::SecureRoot;
#[cfg(not(test))]
use crate::hwmon::{HwmonDevice, SampleEpoch};
#[cfg(not(test))]
use crate::sampler::{FilesystemObserver, MonotonicClock, TelemetrySampler, TelemetryValidity};
#[cfg(not(test))]
use std::time::Instant;

/// Presentation-ready read-only telemetry sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    Valid {
        timestamp: MonotonicTime,
        temperatures: [MilliCelsius; 4],
        fan_actual: Rpm,
        fan_target: Rpm,
    },
    Degraded {
        timestamp: MonotonicTime,
        reason: String,
    },
    Error {
        message: String,
        exit_code: ExitCode,
    },
}

/// The only observation capability required by watch.
pub trait WatchSource {
    fn sample(&mut self, epoch: u64) -> WatchEvent;
}

/// Injected scheduler clock. It is separate from telemetry timestamps.
pub trait ScheduleClock {
    /// # Errors
    ///
    /// Returns a structured failure when scheduler time cannot be read.
    fn now(&mut self) -> Result<MonotonicTime, ScheduleError>;
}

/// Injected sleeping boundary; tests never need a wall-clock sleep.
pub trait Sleeper {
    /// # Errors
    ///
    /// Returns a structured failure when waiting cannot complete.
    fn sleep_until(&mut self, deadline: MonotonicTime) -> Result<SleepOutcome, ScheduleError>;
}

/// Foreground cancellation boundary.
pub trait Cancellation {
    fn is_cancelled(&mut self) -> bool;
}

/// A sleep completed normally or was interrupted before its deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepOutcome {
    Slept,
    Interrupted,
}

/// Scheduler failures are data, not panics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleError {
    ClockBackwards,
    ClockOverflow,
    SleepFailed,
}

impl std::fmt::Display for ScheduleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::ClockBackwards => "watch scheduler clock moved backwards",
            Self::ClockOverflow => "watch scheduler clock overflowed",
            Self::SleepFailed => "watch sleep failed",
        })
    }
}

/// Bounded or foreground watch configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchOptions {
    interval: Duration,
    max_samples: Option<usize>,
    format: OutputFormat,
}

impl WatchOptions {
    #[must_use]
    pub const fn bounded(interval: Duration, max_samples: usize, format: OutputFormat) -> Self {
        Self {
            interval,
            max_samples: Some(max_samples),
            format,
        }
    }

    #[must_use]
    pub const fn foreground(interval: Duration, format: OutputFormat) -> Self {
        Self {
            interval,
            max_samples: None,
            format,
        }
    }
}

/// Runs the read-only watch loop through injected source, time, sleep, and
/// cancellation seams.
pub fn run_watch(
    source: &mut impl WatchSource,
    clock: &mut impl ScheduleClock,
    sleeper: &mut impl Sleeper,
    cancellation: &mut impl Cancellation,
    options: WatchOptions,
    output: &mut impl Write,
) -> ExitCode {
    if options.interval.is_zero() || matches!(options.max_samples, Some(0)) {
        return write_text_or_exit(
            output,
            "watch: error\nerror: watch interval and sample bound must be nonzero\n",
            ExitCode::Usage,
        );
    }
    let mut epoch = 0_u64;
    let mut scheduled_at = match clock.now() {
        Ok(value) => value,
        Err(error) => return write_schedule_error(output, error),
    };
    loop {
        if cancellation.is_cancelled() {
            return ExitCode::Success;
        }
        let event = source.sample(epoch);
        let event_code = match &event {
            WatchEvent::Error { exit_code, .. } => *exit_code,
            _ => ExitCode::Success,
        };
        match write_event(output, &event, options.format) {
            Ok(WriteOutcome::Written) => {}
            Ok(WriteOutcome::BrokenPipe) => return ExitCode::Success,
            Err(WriteError::Output) => return ExitCode::Presentation,
        }
        if event_code != ExitCode::Success {
            return event_code;
        }
        epoch = match next_epoch(epoch) {
            Ok(value) => value,
            Err(error) => return write_schedule_error(output, error),
        };
        if matches!(options.max_samples, Some(limit) if sample_limit_reached(epoch, limit)) {
            return ExitCode::Success;
        }
        let finished_at = match clock.now() {
            Ok(value) => value,
            Err(error) => return write_schedule_error(output, error),
        };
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
    // This deliberately advances directly to the first fixed deadline after
    // `finished_at`: it is O(1), even when a fake or resumed monotonic clock
    // jumps to `Duration::MAX`.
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

fn sample_limit_reached(epoch: u64, limit: usize) -> bool {
    usize::try_from(epoch).map_or(true, |value| value >= limit)
}

fn next_epoch(epoch: u64) -> Result<u64, ScheduleError> {
    epoch.checked_add(1).ok_or(ScheduleError::ClockOverflow)
}

/// Writes a sample with the same output error policy as `status`.
///
/// # Errors
///
/// Returns [`WriteError::Output`] for an output error other than a closed pipe.
pub fn write_event(
    output: &mut impl Write,
    event: &WatchEvent,
    format: OutputFormat,
) -> Result<WriteOutcome, WriteError> {
    match output.write_all(format_event(event, format).as_bytes()) {
        Ok(()) => Ok(WriteOutcome::Written),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(WriteOutcome::BrokenPipe),
        Err(_) => Err(WriteError::Output),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    Written,
    BrokenPipe,
}

/// Output failed for a reason other than a downstream closed pipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteError {
    Output,
}

fn write_schedule_error(output: &mut impl Write, error: ScheduleError) -> ExitCode {
    write_text_or_exit(
        output,
        &format!("watch: error\nerror: {error}\n"),
        ExitCode::Verification,
    )
}

fn write_text_or_exit(output: &mut impl Write, text: &str, code: ExitCode) -> ExitCode {
    match output.write_all(text.as_bytes()) {
        Ok(()) => code,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::Success,
        Err(_) => ExitCode::Presentation,
    }
}

/// Validates `watch [--json]` before invoking the source or scheduler seams.
pub fn run_cli<A, S>(
    arguments: A,
    source: &mut impl WatchSource,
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
    let Ok(format) = watch_format(arguments.as_slice()) else {
        return write_text_or_exit(
            output,
            "usage: framework-fanctl watch [--json]\n",
            ExitCode::Usage,
        );
    };
    run_watch(
        source,
        clock,
        sleeper,
        cancellation,
        WatchOptions::foreground(Duration::from_secs(1), format),
        output,
    )
}

/// Production-only, read-only `watch` adapter used by `framework-fanctl`.
///
/// It opens only `/proc`, power-supply sysfs, and the established read-only
/// cros-EC hwmon tree. It neither opens `/dev/cros_ec` nor accepts any EC
/// capability, so it cannot emit thermal `SET` or `AUTO_FAN_CTRL` commands.
#[cfg(not(test))]
pub fn run_production_cli<A, S>(arguments: A, output: &mut impl Write) -> ExitCode
where
    A: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let arguments: Vec<S> = arguments.into_iter().collect();
    let Ok(format) = watch_format(arguments.as_slice()) else {
        return write_text_or_exit(
            output,
            "usage: framework-fanctl watch [--json]\n",
            ExitCode::Usage,
        );
    };
    let mut source = match LiveWatchSource::open() {
        Ok(source) => source,
        Err(error) => {
            return write_event(
                output,
                &WatchEvent::Error {
                    message: error.message,
                    exit_code: error.code,
                },
                format,
            )
            .map_or(ExitCode::Presentation, |outcome| match outcome {
                WriteOutcome::Written => error.code,
                WriteOutcome::BrokenPipe => ExitCode::Success,
            });
        }
    };
    let mut clock = ProductionScheduleClock::new();
    let mut sleeper = ProductionSleeper {
        origin: clock.origin,
    };
    let mut cancellation = ProcessCancellation;
    run_watch(
        &mut source,
        &mut clock,
        &mut sleeper,
        &mut cancellation,
        WatchOptions::foreground(Duration::from_secs(1), format),
        output,
    )
}

fn watch_format<S: AsRef<str>>(arguments: &[S]) -> Result<OutputFormat, ()> {
    match arguments {
        [command] if command.as_ref() == "watch" => Ok(OutputFormat::Human),
        [command, option] if command.as_ref() == "watch" && option.as_ref() == "--json" => {
            Ok(OutputFormat::Json)
        }
        _ => Err(()),
    }
}

fn format_event(event: &WatchEvent, format: OutputFormat) -> String {
    match format {
        OutputFormat::Human => format_human(event),
        OutputFormat::Json => format_json(event),
    }
}

fn format_human(event: &WatchEvent) -> String {
    let mut output = String::new();
    match event {
        WatchEvent::Valid {
            timestamp,
            temperatures,
            fan_actual,
            fan_target,
        } => {
            writeln!(output, "watch: valid").expect("string write");
            writeln!(output, "time: {timestamp}").expect("string write");
            writeln!(output, "fan: actual={fan_actual} target={fan_target}").expect("string write");
            write!(output, "temperatures_millicelsius:").expect("string write");
            for value in temperatures {
                write!(output, " {}", value.get()).expect("string write");
            }
            output.push('\n');
        }
        WatchEvent::Degraded { timestamp, reason } => {
            writeln!(output, "watch: degraded").expect("string write");
            writeln!(output, "time: {timestamp}").expect("string write");
            writeln!(output, "reason: {reason}").expect("string write");
        }
        WatchEvent::Error { message, .. } => {
            writeln!(output, "watch: error").expect("string write");
            writeln!(output, "error: {message}").expect("string write");
        }
    }
    output
}

fn format_json(event: &WatchEvent) -> String {
    let mut output =
        String::from("{\"schema_version\":1,\"kind\":\"telemetry_sample\",\"status\":");
    match event {
        WatchEvent::Valid {
            timestamp,
            temperatures,
            fan_actual,
            fan_target,
        } => {
            output.push_str("\"valid\",\"timestamp_nanoseconds\":");
            output.push_str(&timestamp.get().as_nanos().to_string());
            output.push_str(",\"temperatures_millicelsius\":[");
            for (position, value) in temperatures.iter().enumerate() {
                if position != 0 {
                    output.push(',');
                }
                output.push_str(&value.get().to_string());
            }
            output.push_str("],\"fan_actual_rpm\":");
            output.push_str(&fan_actual.get().to_string());
            output.push_str(",\"fan_target_rpm\":");
            output.push_str(&fan_target.get().to_string());
        }
        WatchEvent::Degraded { timestamp, reason } => {
            output.push_str("\"degraded\",\"timestamp_nanoseconds\":");
            output.push_str(&timestamp.get().as_nanos().to_string());
            output.push_str(",\"reason\":");
            push_json_string(&mut output, reason);
        }
        WatchEvent::Error { message, .. } => {
            output.push_str("\"error\",\"error\":");
            push_json_string(&mut output, message);
        }
    }
    output.push_str("}\n");
    output
}

#[cfg(not(test))]
struct LiveWatchSource {
    hwmon: SecureRoot,
    device: HwmonDevice,
    proc_root: SecureRoot,
    power_root: SecureRoot,
    sampler: TelemetrySampler<ProductionTelemetryClock>,
}

#[cfg(not(test))]
impl LiveWatchSource {
    fn open() -> Result<Self, LiveOpenError> {
        let (hwmon, device) =
            crate::hwmon::discover_default_cros_ec().map_err(|error| LiveOpenError {
                code: crate::status::exit_code(crate::status::hwmon_error_category(&error)),
                message: format!("cannot open read-only hwmon telemetry: {error}"),
            })?;
        let proc_root =
            SecureRoot::open("/proc").map_err(|error| LiveOpenError::from_io(&error))?;
        let mut power_root = SecureRoot::open("/sys/class/power_supply")
            .map_err(|error| LiveOpenError::from_io(&error))?;
        // Power-supply class children are kernel symlinks into `/sys/devices`.
        // Allow precisely that canonical target, matching the established
        // hwmon class-root confinement; all other escapes remain rejected.
        power_root
            .allow_canonical_target("/sys/devices")
            .map_err(|error| LiveOpenError::from_io(&error))?;
        Ok(Self {
            hwmon,
            device,
            proc_root,
            power_root,
            sampler: TelemetrySampler::new(ProductionTelemetryClock::new()),
        })
    }
}

#[cfg(not(test))]
impl WatchSource for LiveWatchSource {
    fn sample(&mut self, epoch: u64) -> WatchEvent {
        let mut observer =
            FilesystemObserver::new(&self.hwmon, &self.device, &self.proc_root, &self.power_root);
        let converted = self.sampler.sample(&mut observer, SampleEpoch::new(epoch));
        let sample = converted.sample;
        match (
            sample.validity(),
            sample.temperatures(),
            sample.fan_actual(),
            sample.fan_target(),
        ) {
            (TelemetryValidity::Valid, Some(temperatures), Some(fan_actual), Some(fan_target)) => {
                WatchEvent::Valid {
                    timestamp: sample.timestamp(),
                    temperatures,
                    fan_actual,
                    fan_target,
                }
            }
            _ => WatchEvent::Degraded {
                timestamp: sample.timestamp(),
                reason: format!("{:?}", sample.validity()),
            },
        }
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
    fn now(&mut self) -> MonotonicTime {
        MonotonicTime::new(self.origin.elapsed())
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
    fn now(&mut self) -> Result<MonotonicTime, ScheduleError> {
        Ok(MonotonicTime::new(self.origin.elapsed()))
    }
}

#[cfg(not(test))]
struct ProductionSleeper {
    origin: Instant,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::io;

    fn time(seconds: u64) -> MonotonicTime {
        MonotonicTime::new(Duration::from_secs(seconds))
    }
    fn valid() -> WatchEvent {
        WatchEvent::Valid {
            timestamp: time(1),
            temperatures: [
                MilliCelsius::new(40_125).expect("fixture temperature"),
                MilliCelsius::new(46_000).expect("fixture temperature"),
                MilliCelsius::new(0).expect("fixture temperature"),
                MilliCelsius::new(72_500).expect("fixture temperature"),
            ],
            fan_actual: Rpm::new(3_000),
            fan_target: Rpm::new(4_000),
        }
    }
    struct FakeSource {
        events: VecDeque<WatchEvent>,
        epochs: Vec<u64>,
    }
    impl FakeSource {
        fn new(events: impl IntoIterator<Item = WatchEvent>) -> Self {
            Self {
                events: events.into_iter().collect(),
                epochs: Vec::new(),
            }
        }
    }
    impl WatchSource for FakeSource {
        fn sample(&mut self, epoch: u64) -> WatchEvent {
            self.epochs.push(epoch);
            self.events.pop_front().expect("source exhausted")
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
    impl Cancellation for FakeCancellation {
        fn is_cancelled(&mut self) -> bool {
            self.values.pop_front().unwrap_or(false)
        }
    }

    #[test]
    fn one_shot_watch_samples_once_without_sleeping() {
        let mut source = FakeSource::new([valid()]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        let code = run_watch(
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            WatchOptions::bounded(Duration::from_secs(1), 1, OutputFormat::Human),
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);
        assert_eq!(source.epochs, [0]);
        assert!(sleeper.deadlines.is_empty());
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "watch: valid\ntime: 1.000000000 s\nfan: actual=3000 RPM target=4000 RPM\ntemperatures_millicelsius: 40125 46000 0 72500\n"
        );
    }

    #[test]
    fn bounded_watch_uses_fixed_deadlines_and_skips_missed_intervals_after_slow_reads() {
        let mut source = FakeSource::new([valid(), valid()]);
        let mut clock = FakeScheduleClock::new([0, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        let code = run_watch(
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            WatchOptions::bounded(Duration::from_secs(1), 2, OutputFormat::Human),
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);
        assert_eq!(source.epochs, [0, 1]);
        assert_eq!(sleeper.deadlines, [time(3)]);
    }

    #[test]
    fn interrupted_sleep_retries_the_same_deadline_then_cleanly_cancels() {
        let mut source = FakeSource::new([valid(), valid()]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper {
            outcomes: [Ok(SleepOutcome::Interrupted), Ok(SleepOutcome::Slept)].into(),
            deadlines: Vec::new(),
        };
        let mut cancel = FakeCancellation {
            values: [false, false, false, true].into(),
        };
        let mut output = Vec::new();
        let code = run_watch(
            &mut source,
            &mut clock,
            &mut sleeper,
            &mut cancel,
            WatchOptions::foreground(Duration::from_secs(1), OutputFormat::Human),
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);
        assert_eq!(source.epochs, [0]);
        assert_eq!(sleeper.deadlines, [time(1), time(1)]);
    }

    #[test]
    fn backwards_clock_and_sleep_failure_are_verification_errors() {
        let mut source = FakeSource::new([valid()]);
        let mut clock = FakeScheduleClock::new([2, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        assert_eq!(
            run_watch(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                WatchOptions::foreground(Duration::from_secs(1), OutputFormat::Human),
                &mut output
            ),
            ExitCode::Verification
        );
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("clock moved backwards")
        );

        let mut source = FakeSource::new([valid()]);
        let mut clock = FakeScheduleClock {
            values: [Ok(time(0)), Err(ScheduleError::SleepFailed)].into(),
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        assert_eq!(
            run_watch(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                WatchOptions::foreground(Duration::from_secs(1), OutputFormat::Human),
                &mut output,
            ),
            ExitCode::Verification
        );
        let mut source = FakeSource::new([valid()]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper {
            outcomes: [Err(ScheduleError::SleepFailed)].into(),
            deadlines: Vec::new(),
        };
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        assert_eq!(
            run_watch(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                WatchOptions::foreground(Duration::from_secs(1), OutputFormat::Human),
                &mut output
            ),
            ExitCode::Verification
        );
    }

    #[test]
    fn human_and_versioned_json_output_cover_valid_degraded_and_error_samples() {
        assert_eq!(
            format_human(&WatchEvent::Degraded {
                timestamp: time(2),
                reason: "CPU data missing".into()
            }),
            "watch: degraded\ntime: 2.000000000 s\nreason: CPU data missing\n"
        );
        assert_eq!(
            format_json(&valid()),
            "{\"schema_version\":1,\"kind\":\"telemetry_sample\",\"status\":\"valid\",\"timestamp_nanoseconds\":1000000000,\"temperatures_millicelsius\":[40125,46000,0,72500],\"fan_actual_rpm\":3000,\"fan_target_rpm\":4000}\n"
        );
        assert_eq!(
            format_json(&WatchEvent::Degraded {
                timestamp: time(2),
                reason: "CPU data missing".into()
            }),
            "{\"schema_version\":1,\"kind\":\"telemetry_sample\",\"status\":\"degraded\",\"timestamp_nanoseconds\":2000000000,\"reason\":\"CPU data missing\"}\n"
        );
        assert_eq!(
            format_json(&WatchEvent::Error {
                message: "reader denied".into(),
                exit_code: ExitCode::Permission
            }),
            "{\"schema_version\":1,\"kind\":\"telemetry_sample\",\"status\":\"error\",\"error\":\"reader denied\"}\n"
        );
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
    #[test]
    fn broken_pipe_is_clean_and_other_output_errors_are_presentation_failures() {
        let event = valid();
        FailingWriter(io::ErrorKind::Other)
            .flush()
            .expect("fixture flush succeeds");
        assert_eq!(
            write_event(
                &mut FailingWriter(io::ErrorKind::BrokenPipe),
                &event,
                OutputFormat::Human
            ),
            Ok(WriteOutcome::BrokenPipe)
        );
        assert_eq!(
            write_event(
                &mut FailingWriter(io::ErrorKind::Other),
                &event,
                OutputFormat::Human
            ),
            Err(WriteError::Output)
        );
        let mut json = Vec::new();
        assert_eq!(
            write_event(&mut json, &valid(), OutputFormat::Json),
            Ok(WriteOutcome::Written)
        );
        assert!(
            String::from_utf8(json)
                .unwrap()
                .contains("\"status\":\"valid\"")
        );
    }

    #[test]
    fn cli_validates_before_touching_read_only_source_or_scheduler() {
        let mut source = FakeSource::new([valid()]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        assert_eq!(
            run_cli(
                ["watch", "--bad"],
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                &mut output
            ),
            ExitCode::Usage
        );
        assert!(source.epochs.is_empty());
        assert_eq!(output, b"usage: framework-fanctl watch [--json]\n");
    }

    #[test]
    fn scheduler_error_and_output_exit_paths_are_all_stable() {
        assert_eq!(
            ScheduleError::ClockOverflow.to_string(),
            "watch scheduler clock overflowed"
        );
        let mut source = FakeSource::new([valid()]);
        let mut clock = FakeScheduleClock {
            values: [Err(ScheduleError::SleepFailed)].into(),
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        assert_eq!(
            run_watch(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                WatchOptions::foreground(Duration::from_secs(1), OutputFormat::Human),
                &mut output
            ),
            ExitCode::Verification
        );

        let mut source = FakeSource::new([WatchEvent::Error {
            message: "permission denied".into(),
            exit_code: ExitCode::Permission,
        }]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        assert_eq!(
            run_watch(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                WatchOptions::bounded(Duration::from_secs(1), 1, OutputFormat::Human),
                &mut output
            ),
            ExitCode::Permission
        );
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "watch: error\nerror: permission denied\n"
        );

        let mut source = FakeSource::new([valid()]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        assert_eq!(
            run_watch(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                WatchOptions::bounded(Duration::from_secs(1), 1, OutputFormat::Human),
                &mut FailingWriter(io::ErrorKind::BrokenPipe)
            ),
            ExitCode::Success
        );

        let mut source = FakeSource::new([valid()]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        assert_eq!(
            run_watch(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                WatchOptions::bounded(Duration::from_secs(1), 1, OutputFormat::Human),
                &mut FailingWriter(io::ErrorKind::Other)
            ),
            ExitCode::Presentation
        );
    }

    #[test]
    fn invalid_options_usage_writer_and_cli_json_are_all_injected() {
        let mut source = FakeSource::new([valid()]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        assert_eq!(
            run_watch(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                WatchOptions::bounded(Duration::ZERO, 1, OutputFormat::Human),
                &mut output
            ),
            ExitCode::Usage
        );
        assert!(source.epochs.is_empty());
        assert_eq!(
            run_watch(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                WatchOptions::bounded(Duration::from_secs(1), 0, OutputFormat::Human),
                &mut FailingWriter(io::ErrorKind::BrokenPipe)
            ),
            ExitCode::Success
        );
        assert_eq!(
            run_cli(
                ["nope"],
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                &mut FailingWriter(io::ErrorKind::Other)
            ),
            ExitCode::Presentation
        );

        let mut source = FakeSource::new([valid()]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: [true].into(),
        };
        let mut output = Vec::new();
        assert_eq!(
            run_cli(
                ["watch", "--json"],
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                &mut output
            ),
            ExitCode::Success
        );
        assert!(source.epochs.is_empty());
        assert_eq!(watch_format(&["watch"]), Ok(OutputFormat::Human));
        assert_eq!(watch_format(&["watch", "--json"]), Ok(OutputFormat::Json));
        assert_eq!(watch_format(&["not-watch"]), Err(()));
        assert_eq!(watch_format(&["not-watch", "--json"]), Err(()));
    }

    #[test]
    fn scheduler_cancellation_and_overflow_boundaries_do_not_sample_again() {
        let mut source = FakeSource::new([valid()]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper {
            outcomes: [Ok(SleepOutcome::Interrupted)].into(),
            deadlines: Vec::new(),
        };
        let mut cancel = FakeCancellation {
            values: [false, false, true].into(),
        };
        let mut output = Vec::new();
        assert_eq!(
            run_watch(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                WatchOptions::foreground(Duration::from_secs(1), OutputFormat::Human),
                &mut output
            ),
            ExitCode::Success
        );
        assert_eq!(source.epochs, [0]);

        let mut source = FakeSource::new([valid()]);
        let mut clock = FakeScheduleClock {
            values: [
                Ok(MonotonicTime::new(Duration::MAX)),
                Ok(MonotonicTime::new(Duration::MAX)),
            ]
            .into(),
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        assert_eq!(
            run_watch(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                WatchOptions::foreground(Duration::from_nanos(1), OutputFormat::Human),
                &mut output
            ),
            ExitCode::Verification
        );

        let mut source = FakeSource::new([valid()]);
        let mut clock = FakeScheduleClock {
            values: [Ok(time(0)), Ok(MonotonicTime::new(Duration::MAX))].into(),
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancel = FakeCancellation {
            values: VecDeque::new(),
        };
        let mut output = Vec::new();
        assert_eq!(
            run_watch(
                &mut source,
                &mut clock,
                &mut sleeper,
                &mut cancel,
                WatchOptions::foreground(Duration::from_secs(1), OutputFormat::Human),
                &mut output
            ),
            ExitCode::Verification
        );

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
        assert_eq!(next_epoch(u64::MAX), Err(ScheduleError::ClockOverflow));
    }
}
