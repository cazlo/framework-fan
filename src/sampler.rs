//! Injected, read-only aggregation of hwmon, CPU, and power observations.
//!
//! This module deliberately has no default `/proc` or `/sys` constructor.
//! Callers supply every root and the monotonic clock; unit tests therefore use
//! only fixture readers and [`FakeClock`]. Raw observation, conversion, and
//! validity classification are separate so an otherwise complete invalid
//! observation can be recorded and replayed without being made trustworthy.

use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::cpu::{
    CpuDeltaError, CpuSnapshot, CpuUtilizationDeltas, cpu_utilization_deltas, parse_proc_stat,
};
use crate::host::{ReadFailure, ReadFailureKind, RootedFileReader};
use crate::hwmon::{HwmonDevice, HwmonError, HwmonSample, SampleEpoch, read_sample};
use crate::telemetry::{MonotonicTime, Rpm, SampleAge};
use crate::thermal::MilliCelsius;

/// A source-independent AC or battery state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Present,
    Absent,
    Unknown,
}

/// Stable aggregate power state. Individual supply directory names are never
/// interpreted; only each directory's `type` and `online`/`present` values are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerState {
    ac: Availability,
    battery: Availability,
}
impl PowerState {
    #[must_use]
    pub const fn new(ac: Availability, battery: Availability) -> Self {
        Self { ac, battery }
    }
    #[must_use]
    pub const fn on_ac_with_battery() -> Self {
        Self::new(Availability::Present, Availability::Present)
    }
    #[must_use]
    pub const fn off_ac_without_battery() -> Self {
        Self::new(Availability::Absent, Availability::Absent)
    }
    #[must_use]
    pub const fn unknown() -> Self {
        Self::new(Availability::Unknown, Availability::Unknown)
    }
    #[must_use]
    pub const fn ac(self) -> Availability {
        self.ac
    }
    #[must_use]
    pub const fn battery(self) -> Availability {
        self.battery
    }
}

/// A power-supply filesystem value could not be trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PowerError {
    Read {
        path: PathBuf,
        kind: ReadFailureKind,
    },
    MissingAttribute {
        path: PathBuf,
    },
    InvalidValue {
        path: PathBuf,
        value: String,
    },
}
impl fmt::Display for PowerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, kind } => {
                write!(f, "cannot read power {}: {kind:?}", path.display())
            }
            Self::MissingAttribute { path } => {
                write!(f, "missing power attribute {}", path.display())
            }
            Self::InvalidValue { path, value } => {
                write!(f, "invalid power value `{value}` in {}", path.display())
            }
        }
    }
}
impl Error for PowerError {}
impl From<ReadFailure> for PowerError {
    fn from(value: ReadFailure) -> Self {
        Self::Read {
            path: value.path,
            kind: value.kind,
        }
    }
}

/// Discovers all relevant supplies from stable attributes under an injected root.
///
/// # Errors
///
/// Returns a structured error for every reader, missing-attribute, or malformed
/// relevant power value; unrelated supply types remain unknown rather than errors.
pub fn read_power_state(reader: &dyn RootedFileReader) -> Result<PowerState, PowerError> {
    let mut ac = Vec::new();
    let mut battery = Vec::new();
    for directory in reader.list_names(Path::new(""))? {
        let base = Path::new(&directory);
        let type_path = base.join("type");
        let kind = read_power_text(reader, &type_path)?;
        let (values, attribute) = match kind.as_str() {
            "UPS" | "Mains" | "USB" | "USB_DCP" | "USB_CDP" | "USB_ACA" | "USB_C" | "USB_PD"
            | "USB_PD_DRP" | "BrickID" | "Wireless" => (&mut ac, "online"),
            "Battery" => (&mut battery, "present"),
            _ => continue,
        };
        let path = base.join(attribute);
        let value = reader.read_text(&path).map_err(|failure| {
            if failure.kind == ReadFailureKind::Missing {
                PowerError::MissingAttribute { path: path.clone() }
            } else {
                failure.into()
            }
        })?;
        values.push(parse_binary_power_value(&path, &value)?);
    }
    Ok(PowerState::new(
        combine_power_values(&ac),
        combine_power_values(&battery),
    ))
}

fn read_power_text(reader: &dyn RootedFileReader, path: &Path) -> Result<String, PowerError> {
    reader
        .read_text(path)
        .map_err(|failure| {
            if failure.kind == ReadFailureKind::Missing {
                PowerError::MissingAttribute {
                    path: path.to_owned(),
                }
            } else {
                failure.into()
            }
        })
        .and_then(|value| {
            let value = value.trim_end_matches(['\r', '\n']);
            if value.is_empty() || value.trim() != value || value.chars().any(char::is_control) {
                Err(PowerError::InvalidValue {
                    path: path.to_owned(),
                    value: value.to_owned(),
                })
            } else {
                Ok(value.to_owned())
            }
        })
}
fn parse_binary_power_value(path: &Path, raw: &str) -> Result<bool, PowerError> {
    match raw.trim_end_matches(['\r', '\n']) {
        "0" => Ok(false),
        "1" => Ok(true),
        value => Err(PowerError::InvalidValue {
            path: path.to_owned(),
            value: value.to_owned(),
        }),
    }
}
fn combine_power_values(values: &[bool]) -> Availability {
    if values.is_empty() {
        Availability::Unknown
    } else if values.iter().any(|value| *value) {
        Availability::Present
    } else {
        Availability::Absent
    }
}

/// Clock seam for sampling. It has no wall-clock or sleep operation.
pub trait MonotonicClock {
    fn now(&mut self) -> MonotonicTime;
}
/// Deterministic clock intended for sampler tests and future runtime fakes.
#[derive(Debug, Clone)]
pub struct FakeClock {
    values: std::collections::VecDeque<MonotonicTime>,
}
impl FakeClock {
    #[must_use]
    pub fn new(values: impl IntoIterator<Item = MonotonicTime>) -> Self {
        Self {
            values: values.into_iter().collect(),
        }
    }
}
impl MonotonicClock for FakeClock {
    fn now(&mut self) -> MonotonicTime {
        self.values.pop_front().expect("FakeClock exhausted")
    }
}

/// A value tagged with the epoch in which its source was read.
#[derive(Debug, Clone)]
pub struct EpochValue<T> {
    pub epoch: SampleEpoch,
    pub value: T,
}
/// Filesystem/parse failure for injected `/proc/stat` content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CpuObservationError {
    Read {
        path: PathBuf,
        kind: ReadFailureKind,
    },
    Parse(CrateCpuParseError),
}
type CrateCpuParseError = crate::cpu::CpuParseError;
impl fmt::Display for CpuObservationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, kind } => write!(f, "cannot read CPU {}: {kind:?}", path.display()),
            Self::Parse(error) => write!(f, "invalid CPU statistics: {error}"),
        }
    }
}
impl Error for CpuObservationError {}

/// Independent raw components collected for one proposed epoch.
#[derive(Debug, Clone)]
pub struct RawObservation {
    pub epoch: SampleEpoch,
    pub sampled_at: MonotonicTime,
    pub hwmon: EpochValue<Result<HwmonSample, HwmonError>>,
    pub cpu: EpochValue<Result<CpuSnapshot, CpuObservationError>>,
    pub power: EpochValue<Result<PowerState, PowerError>>,
}
/// Produces raw observations without owning any global filesystem path.
pub trait RawObserver {
    fn observe(&mut self, epoch: SampleEpoch, sampled_at: MonotonicTime) -> RawObservation;
}

/// Root-injected observer composed only from read-only parser seams.
pub struct FilesystemObserver<'a> {
    hwmon: &'a dyn RootedFileReader,
    device: &'a HwmonDevice,
    proc_root: &'a dyn RootedFileReader,
    power: &'a dyn RootedFileReader,
}
impl<'a> FilesystemObserver<'a> {
    #[must_use]
    pub const fn new(
        hwmon: &'a dyn RootedFileReader,
        device: &'a HwmonDevice,
        proc_root: &'a dyn RootedFileReader,
        power: &'a dyn RootedFileReader,
    ) -> Self {
        Self {
            hwmon,
            device,
            proc_root,
            power,
        }
    }
}
impl RawObserver for FilesystemObserver<'_> {
    fn observe(&mut self, epoch: SampleEpoch, sampled_at: MonotonicTime) -> RawObservation {
        let cpu = self
            .proc_root
            .read_text(Path::new("stat"))
            .map_err(|failure| CpuObservationError::Read {
                path: failure.path,
                kind: failure.kind,
            })
            .and_then(|text| parse_proc_stat(text.as_bytes()).map_err(CpuObservationError::Parse));
        RawObservation {
            epoch,
            sampled_at,
            hwmon: EpochValue {
                epoch,
                value: read_sample(self.hwmon, self.device, epoch),
            },
            cpu: EpochValue { epoch, value: cpu },
            power: EpochValue {
                epoch,
                value: read_power_state(self.power),
            },
        }
    }
}

/// Rejected elapsed interval between two monotonic samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntervalError {
    Zero,
    Backwards,
    Overflow,
}
impl fmt::Display for IntervalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Zero => "sampling interval was zero",
            Self::Backwards => "monotonic sampling time moved backwards",
            Self::Overflow => "sampling interval overflowed nanosecond representation",
        })
    }
}
impl Error for IntervalError {}
/// Returns a bounded interval suitable for exact rate arithmetic.
///
/// # Errors
///
/// Returns an error for zero, backward, or nanosecond-representation-overflow
/// intervals.
pub fn elapsed_interval(
    current: MonotonicTime,
    previous: MonotonicTime,
) -> Result<SampleAge, IntervalError> {
    let duration = current
        .get()
        .checked_sub(previous.get())
        .ok_or(IntervalError::Backwards)?;
    if duration.is_zero() {
        return Err(IntervalError::Zero);
    }
    if u64::try_from(duration.as_nanos()).is_err() {
        return Err(IntervalError::Overflow);
    }
    Ok(SampleAge::new(duration))
}

/// Exact APU temperature-rise ratio, retained as raw millidegrees/nanoseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApuTemperatureRise {
    delta_millidegrees: i64,
    elapsed_nanos: u64,
}
impl ApuTemperatureRise {
    #[must_use]
    pub const fn delta_millidegrees(self) -> i64 {
        self.delta_millidegrees
    }
    #[must_use]
    pub const fn elapsed_nanos(self) -> u64 {
        self.elapsed_nanos
    }
    /// Compares without display rounding or floating-point threshold drift.
    #[must_use]
    pub fn is_at_least_millidegrees_per_second(self, threshold: i64) -> bool {
        let Ok(threshold) = u64::try_from(threshold) else {
            return true;
        };
        let Ok(delta) = u128::try_from(self.delta_millidegrees) else {
            return false;
        };
        delta.saturating_mul(1_000_000_000)
            >= u128::from(threshold) * u128::from(self.elapsed_nanos)
    }
}
/// Computes a raw rise ratio from typed temperatures and an exact interval.
///
/// # Errors
///
/// Returns an error if the interval is zero/too large or temperature arithmetic
/// cannot be represented.
pub fn apu_rise(
    previous: MilliCelsius,
    current: MilliCelsius,
    elapsed: Duration,
) -> Result<ApuTemperatureRise, IntervalError> {
    if elapsed.is_zero() {
        return Err(IntervalError::Zero);
    }
    let elapsed_nanos = u64::try_from(elapsed.as_nanos()).map_err(|_| IntervalError::Overflow)?;
    Ok(ApuTemperatureRise {
        delta_millidegrees: current
            .get()
            .checked_sub(previous.get())
            .ok_or(IntervalError::Overflow)?,
        elapsed_nanos,
    })
}

/// Why a sample is not safe for consumption by policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelemetryIssue {
    EpochMismatch {
        source: &'static str,
        expected: SampleEpoch,
        actual: SampleEpoch,
    },
    Hwmon(HwmonError),
    Cpu(CpuObservationError),
    Power(PowerError),
    CpuDelta(CpuDeltaError),
    Interval(IntervalError),
}
/// A sample is usable only if every component and interval is coherent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelemetryValidity {
    Valid,
    Invalid(Vec<TelemetryIssue>),
}

/// Complete typed telemetry input, preserving safely observed fields even when invalid.
#[derive(Debug, Clone)]
pub struct TelemetrySample {
    timestamp: MonotonicTime,
    elapsed: Option<SampleAge>,
    age: SampleAge,
    temperatures: Option<[MilliCelsius; 4]>,
    fan_actual: Option<Rpm>,
    fan_target: Option<Rpm>,
    cpu_utilization: Option<CpuUtilizationDeltas>,
    power: Option<PowerState>,
    apu_rise: Option<ApuTemperatureRise>,
    validity: TelemetryValidity,
    cpu_snapshot: Option<CpuSnapshot>,
}
impl TelemetrySample {
    #[must_use]
    pub const fn timestamp(&self) -> MonotonicTime {
        self.timestamp
    }
    #[must_use]
    pub const fn elapsed(&self) -> Option<SampleAge> {
        self.elapsed
    }
    #[must_use]
    pub const fn age(&self) -> SampleAge {
        self.age
    }
    #[must_use]
    pub const fn temperatures(&self) -> Option<[MilliCelsius; 4]> {
        self.temperatures
    }
    #[must_use]
    pub const fn fan_actual(&self) -> Option<Rpm> {
        self.fan_actual
    }
    #[must_use]
    pub const fn fan_target(&self) -> Option<Rpm> {
        self.fan_target
    }
    #[must_use]
    pub const fn cpu_utilization(&self) -> Option<&CpuUtilizationDeltas> {
        self.cpu_utilization.as_ref()
    }
    #[must_use]
    pub const fn power(&self) -> Option<PowerState> {
        self.power
    }
    #[must_use]
    pub const fn apu_rise(&self) -> Option<ApuTemperatureRise> {
        self.apu_rise
    }
    #[must_use]
    pub const fn validity(&self) -> &TelemetryValidity {
        &self.validity
    }
}
/// Conversion output exposes the structured issue list for logs/recording.
#[derive(Debug, Clone)]
pub struct ConvertedObservation {
    pub sample: TelemetrySample,
    pub issues: Vec<TelemetryIssue>,
}

/// Converts raw source results and classifies validity without doing I/O.
pub fn convert_observation(
    raw: RawObservation,
    previous: Option<&TelemetrySample>,
) -> ConvertedObservation {
    let mut issues = Vec::new();
    let interval = previous
        .map(|sample| elapsed_interval(raw.sampled_at, sample.timestamp))
        .transpose();
    if let Err(error) = interval {
        issues.push(TelemetryIssue::Interval(error));
    }
    let elapsed = interval.ok().flatten();
    let mut temperatures = None;
    let mut fan_actual = None;
    let mut fan_target = None;
    let hwmon = take_epoch("hwmon", raw.epoch, raw.hwmon, &mut issues);
    if let Some(sample) = hwmon {
        match sample {
            Ok(sample) => {
                temperatures = Some(sample.temperatures());
                fan_actual = Some(sample.fan_actual());
                fan_target = Some(sample.fan_target());
            }
            Err(error) => issues.push(TelemetryIssue::Hwmon(error)),
        }
    }
    let cpu = take_epoch("cpu", raw.epoch, raw.cpu, &mut issues);
    let cpu_snapshot = match cpu {
        Some(Ok(snapshot)) => Some(snapshot),
        Some(Err(error)) => {
            issues.push(TelemetryIssue::Cpu(error));
            None
        }
        None => None,
    };
    let cpu_utilization = if let Some(current) = cpu_snapshot.as_ref() {
        match cpu_utilization_deltas(
            previous.and_then(|sample| sample.cpu_snapshot.as_ref()),
            current,
        ) {
            Ok(value) => Some(value),
            Err(error) => {
                issues.push(TelemetryIssue::CpuDelta(error));
                None
            }
        }
    } else {
        None
    };
    let power = match take_epoch("power", raw.epoch, raw.power, &mut issues) {
        Some(Ok(value)) => Some(value),
        Some(Err(error)) => {
            issues.push(TelemetryIssue::Power(error));
            None
        }
        None => None,
    };
    let apu_rise = match (
        previous.and_then(TelemetrySample::temperatures),
        temperatures,
        elapsed,
    ) {
        (Some(before), Some(after), Some(elapsed)) => {
            match apu_rise(before[3], after[3], elapsed.get()) {
                Ok(value) => Some(value),
                Err(error) => {
                    issues.push(TelemetryIssue::Interval(error));
                    None
                }
            }
        }
        _ => None,
    };
    let validity = if issues.is_empty() {
        TelemetryValidity::Valid
    } else {
        TelemetryValidity::Invalid(issues.clone())
    };
    ConvertedObservation {
        sample: TelemetrySample {
            timestamp: raw.sampled_at,
            elapsed,
            age: elapsed.unwrap_or(SampleAge::new(Duration::ZERO)),
            temperatures,
            fan_actual,
            fan_target,
            cpu_utilization,
            power,
            apu_rise,
            validity,
            cpu_snapshot,
        },
        issues,
    }
}
fn take_epoch<T, E>(
    source: &'static str,
    expected: SampleEpoch,
    raw: EpochValue<Result<T, E>>,
    issues: &mut Vec<TelemetryIssue>,
) -> Option<Result<T, E>> {
    if raw.epoch == expected {
        Some(raw.value)
    } else {
        issues.push(TelemetryIssue::EpochMismatch {
            source,
            expected,
            actual: raw.epoch,
        });
        None
    }
}

/// Stateful conversion wrapper; its only clock access occurs in [`Self::sample`].
pub struct TelemetrySampler<C> {
    clock: C,
    previous: Option<TelemetrySample>,
}
impl<C: MonotonicClock> TelemetrySampler<C> {
    #[must_use]
    pub const fn new(clock: C) -> Self {
        Self {
            clock,
            previous: None,
        }
    }
    pub fn sample(
        &mut self,
        observer: &mut impl RawObserver,
        epoch: SampleEpoch,
    ) -> ConvertedObservation {
        let now = self.clock.now();
        let result = convert_observation(observer.observe(epoch, now), self.previous.as_ref());
        self.previous = Some(result.sample.clone());
        result
    }
    pub fn convert(&mut self, raw: RawObservation) -> ConvertedObservation {
        let result = convert_observation(raw, self.previous.as_ref());
        self.previous = Some(result.sample.clone());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::ReadFailure;
    use std::collections::BTreeMap;

    #[derive(Clone)]
    struct FakeReader {
        files: BTreeMap<PathBuf, String>,
        deny_list: bool,
    }
    impl FakeReader {
        fn with_files<const N: usize>(files: [(&str, &str); N]) -> Self {
            Self {
                files: files
                    .into_iter()
                    .map(|(path, value)| (PathBuf::from(path), value.into()))
                    .collect(),
                deny_list: false,
            }
        }
        fn denying_list() -> Self {
            Self {
                files: BTreeMap::new(),
                deny_list: true,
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
            if self.deny_list {
                return Err(ReadFailure {
                    path: path.to_owned(),
                    kind: ReadFailureKind::PermissionDenied,
                });
            }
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
    struct TypeDenied;
    impl RootedFileReader for TypeDenied {
        fn read_text(&self, path: &Path) -> Result<String, ReadFailure> {
            Err(ReadFailure {
                path: path.to_owned(),
                kind: ReadFailureKind::PermissionDenied,
            })
        }
        fn list_names(&self, _: &Path) -> Result<Vec<String>, ReadFailure> {
            Ok(vec!["supply".into()])
        }
    }
    fn seconds(value: u64) -> MonotonicTime {
        MonotonicTime::new(Duration::from_secs(value))
    }
    fn hwmon_sample(epoch: SampleEpoch) -> HwmonSample {
        hwmon_sample_with_apu(epoch, "80000\n")
    }
    fn hwmon_sample_with_apu(epoch: SampleEpoch, apu: &str) -> HwmonSample {
        let reader = FakeReader::with_files([
            ("hwmon9/name", "cros_ec\n"),
            ("hwmon9/temp1_label", "local_f75303@4d\n"),
            ("hwmon9/temp2_label", "cpu_f75303@4d\n"),
            ("hwmon9/temp3_label", "ddr_f75303@4d\n"),
            ("hwmon9/temp4_label", "cpu@4c\n"),
            ("hwmon9/temp1_input", "40000\n"),
            ("hwmon9/temp2_input", "50000\n"),
            ("hwmon9/temp3_input", "51000\n"),
            ("hwmon9/temp4_input", apu),
            ("hwmon9/fan1_input", "2100\n"),
            ("hwmon9/fan1_target", "3000\n"),
        ]);
        let device = crate::hwmon::discover_cros_ec(&reader).expect("device");
        read_sample(&reader, &device, epoch).expect("sample")
    }
    fn cpu(total: u64, idle: u64) -> CpuSnapshot {
        parse_proc_stat(format!("cpu {total} 0 0 {idle}\ncpu0 {total} 0 0 {idle}\n").as_bytes())
            .expect("CPU")
    }
    fn raw_observation(epoch: u64, sampled_at: MonotonicTime, cpu: CpuSnapshot) -> RawObservation {
        let epoch = SampleEpoch::new(epoch);
        RawObservation {
            epoch,
            sampled_at,
            hwmon: EpochValue {
                epoch,
                value: Ok(hwmon_sample(epoch)),
            },
            cpu: EpochValue {
                epoch,
                value: Ok(cpu),
            },
            power: EpochValue {
                epoch,
                value: Ok(PowerState::on_ac_with_battery()),
            },
        }
    }

    #[test]
    fn discovers_power_by_type_not_directory_name() {
        let supplies = FakeReader::with_files([
            ("desk-dock/type", "Mains\n"),
            ("desk-dock/online", "1\n"),
            ("internal-pack/type", "Battery\n"),
            ("internal-pack/present", "1\n"),
        ]);
        assert_eq!(
            read_power_state(&supplies),
            Ok(PowerState::on_ac_with_battery())
        );
    }
    #[test]
    fn power_recognizes_all_external_supply_types_and_routes_batteries_separately() {
        for external_type in [
            "UPS",
            "Mains",
            "USB",
            "USB_DCP",
            "USB_CDP",
            "USB_ACA",
            "USB_C",
            "USB_PD",
            "USB_PD_DRP",
            "BrickID",
            "Wireless",
        ] {
            let supply = FakeReader::with_files([
                ("external/type", external_type),
                ("external/online", "1\n"),
            ]);
            assert_eq!(
                read_power_state(&supply),
                Ok(PowerState::new(
                    Availability::Present,
                    Availability::Unknown
                )),
                "{external_type} must contribute to aggregate AC presence",
            );
        }

        let battery = FakeReader::with_files([
            ("main-battery/type", "Battery\n"),
            ("main-battery/present", "1\n"),
            ("main-battery/online", "not consulted\n"),
        ]);
        assert_eq!(
            read_power_state(&battery),
            Ok(PowerState::new(
                Availability::Unknown,
                Availability::Present
            ))
        );

        for ignored_type in ["Unknown", "FuelGauge", "not-a-kernel-supply-type"] {
            let supply = FakeReader::with_files([
                ("unrelated/type", ignored_type),
                ("unrelated/online", "not consulted\n"),
            ]);
            assert_eq!(
                read_power_state(&supply),
                Ok(PowerState::unknown()),
                "{ignored_type} must remain ignored",
            );
        }
    }
    #[test]
    fn power_reports_absent_unknown_malformed_and_reader_failures() {
        let absent = FakeReader::with_files([
            ("a/type", "Mains\n"),
            ("a/online", "0\n"),
            ("b/type", "Battery\n"),
            ("b/present", "0\n"),
        ]);
        assert_eq!(
            read_power_state(&absent),
            Ok(PowerState::off_ac_without_battery())
        );
        let unknown = FakeReader::with_files([("other/type", "FuelGauge\n")]);
        assert_eq!(read_power_state(&unknown), Ok(PowerState::unknown()));
        let malformed =
            FakeReader::with_files([("odd/type", "Mains\n"), ("odd/online", "maybe\n")]);
        assert!(matches!(
            read_power_state(&malformed),
            Err(PowerError::InvalidValue { .. })
        ));
        assert!(matches!(
            read_power_state(&FakeReader::denying_list()),
            Err(PowerError::Read { .. })
        ));
    }
    #[test]
    fn aggregate_sample_has_every_typed_input_and_uses_only_fake_clock() {
        let mut sampler = TelemetrySampler::new(FakeClock::new([seconds(10), seconds(11)]));
        let first = sampler
            .convert(raw_observation(1, seconds(10), cpu(100, 50)))
            .sample;
        let second = sampler
            .convert(raw_observation(2, seconds(11), cpu(200, 100)))
            .sample;
        assert!(
            first
                .cpu_utilization()
                .expect("first deltas")
                .aggregate()
                .is_none()
        );
        assert_eq!(
            second.elapsed().expect("interval").get(),
            Duration::from_secs(1)
        );
        assert_eq!(
            second.temperatures().expect("temperatures")[3].get(),
            80_000
        );
        assert_eq!(second.fan_actual().expect("actual").get(), 2_100);
        assert_eq!(second.fan_target().expect("target").get(), 3_000);
        assert!(
            second
                .cpu_utilization()
                .expect("deltas")
                .aggregate()
                .is_some()
        );
        assert_eq!(second.power(), Some(PowerState::on_ac_with_battery()));
    }
    #[test]
    fn rejects_zero_backward_and_overflowed_intervals() {
        assert_eq!(
            elapsed_interval(seconds(10), seconds(10)),
            Err(IntervalError::Zero)
        );
        assert_eq!(
            elapsed_interval(seconds(9), seconds(10)),
            Err(IntervalError::Backwards)
        );
        assert_eq!(
            elapsed_interval(MonotonicTime::new(Duration::MAX), seconds(0)),
            Err(IntervalError::Overflow)
        );
    }
    #[test]
    fn apu_rise_compares_exactly_without_display_rounding() {
        let previous = MilliCelsius::new(80_000).expect("valid");
        let exact = apu_rise(
            previous,
            MilliCelsius::new(84_000).expect("valid"),
            Duration::from_secs(1),
        )
        .expect("rise");
        let below = apu_rise(
            previous,
            MilliCelsius::new(83_999).expect("valid"),
            Duration::from_secs(1),
        )
        .expect("rise");
        assert!(exact.is_at_least_millidegrees_per_second(4_000));
        assert!(!below.is_at_least_millidegrees_per_second(4_000));
    }
    #[test]
    fn classifies_invalid_components_and_never_combines_epochs() {
        let mut raw = raw_observation(7, seconds(7), cpu(100, 50));
        raw.cpu.epoch = SampleEpoch::new(8);
        raw.power.value = Err(PowerError::InvalidValue {
            path: PathBuf::from("battery/present"),
            value: "what".into(),
        });
        let converted = convert_observation(raw, None);
        assert!(matches!(
            converted.sample.validity(),
            TelemetryValidity::Invalid(_)
        ));
        assert!(converted.sample.temperatures().is_some());
        assert!(converted.sample.cpu_utilization().is_none());
        assert!(
            converted
                .issues
                .iter()
                .any(|issue| matches!(issue, TelemetryIssue::EpochMismatch { .. }))
        );
    }
    #[test]
    fn power_supports_multiple_supplies_and_disappearing_attribute() {
        let multiple = FakeReader::with_files([
            ("dock/type", "Mains\n"),
            ("dock/online", "0\n"),
            ("usb-c/type", "Mains\n"),
            ("usb-c/online", "1\n"),
            ("main/type", "Battery\n"),
            ("main/present", "1\n"),
        ]);
        assert_eq!(
            read_power_state(&multiple),
            Ok(PowerState::on_ac_with_battery())
        );
        let disappearing = FakeReader::with_files([("main/type", "Battery\n")]);
        assert!(matches!(
            read_power_state(&disappearing),
            Err(PowerError::MissingAttribute { .. })
        ));
    }

    #[test]
    fn power_preserves_permission_failures_as_structured_data() {
        struct PermissionReader;
        impl RootedFileReader for PermissionReader {
            fn read_text(&self, path: &Path) -> Result<String, ReadFailure> {
                match path {
                    path if path == Path::new("supply/type") => Ok("Mains\n".into()),
                    _ => Err(ReadFailure {
                        path: path.to_owned(),
                        kind: ReadFailureKind::PermissionDenied,
                    }),
                }
            }
            fn list_names(&self, path: &Path) -> Result<Vec<String>, ReadFailure> {
                assert!(path.as_os_str().is_empty());
                Ok(vec!["supply".into()])
            }
        }

        assert!(matches!(
            read_power_state(&PermissionReader),
            Err(PowerError::Read {
                kind: ReadFailureKind::PermissionDenied,
                ..
            })
        ));

        assert!(matches!(
            read_power_state(&TypeDenied),
            Err(PowerError::Read {
                kind: ReadFailureKind::PermissionDenied,
                ..
            })
        ));
    }

    #[test]
    fn sampler_calls_only_the_injected_clock_and_preserves_its_timestamp() {
        struct Observer {
            calls: Vec<MonotonicTime>,
        }
        impl RawObserver for Observer {
            fn observe(&mut self, epoch: SampleEpoch, sampled_at: MonotonicTime) -> RawObservation {
                self.calls.push(sampled_at);
                raw_observation(epoch.get(), sampled_at, cpu(100, 50))
            }
        }

        let mut sampler = TelemetrySampler::new(FakeClock::new([seconds(42)]));
        let mut observer = Observer { calls: Vec::new() };
        let converted = sampler.sample(&mut observer, SampleEpoch::new(9));

        assert_eq!(converted.sample.timestamp(), seconds(42));
        assert_eq!(observer.calls, vec![seconds(42)]);
    }

    #[test]
    fn missing_malformed_duplicate_and_contradictory_inputs_are_invalid_but_replayable() {
        let cases = [
            HwmonError::MissingReading {
                field: crate::hwmon::ReadingField::FanActual,
            },
            HwmonError::InvalidReading {
                field: crate::hwmon::ReadingField::FanActual,
                kind: crate::hwmon::ReadingValueError::NonNumeric,
            },
            HwmonError::DuplicateLabel {
                label: "cpu@4c".into(),
                first_slot: 1,
                second_slot: 4,
            },
            HwmonError::ContradictoryLayout,
        ];
        for error in cases {
            let mut raw = raw_observation(2, seconds(2), cpu(100, 50));
            raw.hwmon.value = Err(error);
            let converted = convert_observation(raw, None);
            assert!(matches!(
                converted.sample.validity(),
                TelemetryValidity::Invalid(_)
            ));
            assert!(converted.sample.cpu_utilization().is_some());
            assert_eq!(
                converted.sample.power(),
                Some(PowerState::on_ac_with_battery())
            );
        }
    }

    #[test]
    fn filesystem_observer_turns_proc_and_power_errors_into_raw_results() {
        let hwmon = FakeReader::with_files([
            ("hwmon9/name", "cros_ec\n"),
            ("hwmon9/temp1_label", "local_f75303@4d\n"),
            ("hwmon9/temp2_label", "cpu_f75303@4d\n"),
            ("hwmon9/temp3_label", "ddr_f75303@4d\n"),
            ("hwmon9/temp4_label", "cpu@4c\n"),
            ("hwmon9/temp1_input", "40000\n"),
            ("hwmon9/temp2_input", "50000\n"),
            ("hwmon9/temp3_input", "51000\n"),
            ("hwmon9/temp4_input", "80000\n"),
            ("hwmon9/fan1_input", "2100\n"),
            ("hwmon9/fan1_target", "3000\n"),
        ]);
        let device = crate::hwmon::discover_cros_ec(&hwmon).expect("device");
        let proc_root = FakeReader::with_files([("not-stat", "ignored\n")]);
        let power = FakeReader::denying_list();
        let mut observer = FilesystemObserver::new(&hwmon, &device, &proc_root, &power);
        let raw = RawObserver::observe(&mut observer, SampleEpoch::new(3), seconds(3));
        let converted = convert_observation(raw, None);

        assert!(converted.issues.iter().any(|issue| matches!(
            issue,
            TelemetryIssue::Cpu(CpuObservationError::Read {
                kind: ReadFailureKind::Missing,
                ..
            })
        )));
        assert!(converted.issues.iter().any(|issue| matches!(
            issue,
            TelemetryIssue::Power(PowerError::Read {
                kind: ReadFailureKind::PermissionDenied,
                ..
            })
        )));
    }

    #[test]
    fn public_values_and_structured_errors_have_exact_accessors_and_messages() {
        let state = PowerState::new(Availability::Absent, Availability::Present);
        assert_eq!(state.ac(), Availability::Absent);
        assert_eq!(state.battery(), Availability::Present);
        assert_eq!(
            PowerError::Read {
                path: PathBuf::from("x"),
                kind: ReadFailureKind::Io
            }
            .to_string(),
            "cannot read power x: Io"
        );
        assert_eq!(
            PowerError::MissingAttribute {
                path: PathBuf::from("x")
            }
            .to_string(),
            "missing power attribute x"
        );
        assert_eq!(
            PowerError::InvalidValue {
                path: PathBuf::from("x"),
                value: "bad".into()
            }
            .to_string(),
            "invalid power value `bad` in x"
        );
        assert_eq!(
            CpuObservationError::Read {
                path: PathBuf::from("stat"),
                kind: ReadFailureKind::Missing
            }
            .to_string(),
            "cannot read CPU stat: Missing"
        );
        assert_eq!(
            CpuObservationError::Parse(crate::cpu::CpuParseError::MissingAggregate).to_string(),
            "invalid CPU statistics: /proc/stat has no aggregate CPU record"
        );
        assert_eq!(
            IntervalError::Zero.to_string(),
            "sampling interval was zero"
        );
        assert_eq!(
            IntervalError::Backwards.to_string(),
            "monotonic sampling time moved backwards"
        );
        assert_eq!(
            IntervalError::Overflow.to_string(),
            "sampling interval overflowed nanosecond representation"
        );
    }

    #[test]
    fn power_rejects_missing_or_malformed_type_before_interpreting_directory_names() {
        let missing_type = FakeReader::with_files([("vanished/online", "1\n")]);
        assert!(matches!(
            read_power_state(&missing_type),
            Err(PowerError::MissingAttribute { .. })
        ));
        let malformed_type = FakeReader::with_files([("empty/type", "\n")]);
        assert!(matches!(
            read_power_state(&malformed_type),
            Err(PowerError::InvalidValue { .. })
        ));
        for value in [" Mains\n", "Mains\u{0001}\n"] {
            let malformed_type = FakeReader::with_files([("not-a-name/type", value)]);
            assert!(matches!(
                read_power_state(&malformed_type),
                Err(PowerError::InvalidValue { .. })
            ));
        }
    }

    #[test]
    fn rise_exposes_raw_ratio_and_handles_negative_threshold_and_cooling() {
        let rising = apu_rise(
            MilliCelsius::new(80_000).expect("valid"),
            MilliCelsius::new(80_500).expect("valid"),
            Duration::from_millis(500),
        )
        .expect("rise");
        assert_eq!(rising.delta_millidegrees(), 500);
        assert_eq!(rising.elapsed_nanos(), 500_000_000);
        assert!(rising.is_at_least_millidegrees_per_second(-1));
        let cooling = apu_rise(
            MilliCelsius::new(80_500).expect("valid"),
            MilliCelsius::new(80_000).expect("valid"),
            Duration::from_secs(1),
        )
        .expect("cooling");
        assert!(!cooling.is_at_least_millidegrees_per_second(0));
        assert_eq!(
            apu_rise(
                MilliCelsius::new(1).expect("valid"),
                MilliCelsius::new(1).expect("valid"),
                Duration::ZERO
            ),
            Err(IntervalError::Zero)
        );
    }

    #[test]
    fn conversion_classifies_interval_cpu_and_power_failure_paths() {
        let first = convert_observation(raw_observation(1, seconds(10), cpu(100, 50)), None).sample;
        let zero = convert_observation(raw_observation(2, seconds(10), cpu(90, 45)), Some(&first));
        assert!(
            zero.issues
                .iter()
                .any(|issue| matches!(issue, TelemetryIssue::Interval(IntervalError::Zero)))
        );
        assert!(
            zero.issues
                .iter()
                .any(|issue| matches!(issue, TelemetryIssue::CpuDelta(_)))
        );
        assert_eq!(zero.sample.age(), SampleAge::new(Duration::ZERO));
        assert!(zero.sample.apu_rise().is_none());

        let mut power_epoch = raw_observation(3, seconds(11), cpu(200, 100));
        power_epoch.power.epoch = SampleEpoch::new(4);
        let mismatched = convert_observation(power_epoch, Some(&first));
        assert!(mismatched.issues.iter().any(|issue| matches!(
            issue,
            TelemetryIssue::EpochMismatch {
                source: "power",
                ..
            }
        )));

        let mut hwmon_epoch = raw_observation(5, seconds(12), cpu(300, 150));
        hwmon_epoch.hwmon.epoch = SampleEpoch::new(6);
        let mismatched = convert_observation(hwmon_epoch, Some(&first));
        assert!(mismatched.sample.temperatures().is_none());
        assert!(mismatched.issues.iter().any(|issue| matches!(
            issue,
            TelemetryIssue::EpochMismatch {
                source: "hwmon",
                ..
            }
        )));
    }

    #[test]
    fn conversion_exposes_exact_apu_rise_when_two_valid_temperatures_are_paired() {
        let first = convert_observation(raw_observation(1, seconds(1), cpu(100, 50)), None).sample;
        let epoch = SampleEpoch::new(2);
        let mut second_raw = raw_observation(2, seconds(2), cpu(200, 100));
        second_raw.hwmon.value = Ok(hwmon_sample_with_apu(epoch, "84000\n"));
        let second = convert_observation(second_raw, Some(&first)).sample;

        assert_eq!(
            second
                .apu_rise()
                .expect("paired APU rise")
                .delta_millidegrees(),
            4_000
        );
        assert!(
            second
                .apu_rise()
                .expect("paired APU rise")
                .is_at_least_millidegrees_per_second(4_000)
        );
    }

    #[test]
    fn apu_rise_rejects_temperature_subtraction_overflow() {
        assert_eq!(
            apu_rise(
                MilliCelsius::new(-273_000).expect("valid"),
                MilliCelsius::new(i64::MAX).expect("valid"),
                Duration::from_secs(1),
            ),
            Err(IntervalError::Overflow)
        );
    }
}
