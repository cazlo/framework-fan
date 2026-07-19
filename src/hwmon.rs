//! Fixture-backed `cros_ec` hwmon discovery and telemetry parsing.

use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::host::{ReadFailure, ReadFailureKind, RootedFileReader, SecureRoot};
use crate::platform::SUPPORTED_SENSORS;
use crate::telemetry::Rpm;
use crate::thermal::MilliCelsius;

const HWMON_NAME: &str = "cros_ec";

/// Caller-supplied sampling generation; it is not a filesystem timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SampleEpoch(u64);

impl SampleEpoch {
    /// Creates an explicit sampling generation.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the raw generation number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// A discovered and exactly validated `cros_ec` hwmon directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HwmonDevice {
    directory: String,
}

impl HwmonDevice {
    /// Directory name relative to the injected hwmon root.
    #[must_use]
    pub fn directory(&self) -> &str {
        &self.directory
    }
}

/// One coherent set of values tagged with a caller-provided epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HwmonSample {
    epoch: SampleEpoch,
    temperatures: [MilliCelsius; 4],
    fan_actual: Rpm,
    fan_target: Rpm,
}

impl HwmonSample {
    /// Explicit sample generation.
    #[must_use]
    pub const fn epoch(self) -> SampleEpoch {
        self.epoch
    }

    /// Temperatures ordered by exact EC sensor index 0 through 3.
    #[must_use]
    pub const fn temperatures(self) -> [MilliCelsius; 4] {
        self.temperatures
    }

    /// Actual fan tachometer reading from `fan1_input`.
    #[must_use]
    pub const fn fan_actual(self) -> Rpm {
        self.fan_actual
    }

    /// EC automatic-control target from `fan1_target`.
    #[must_use]
    pub const fn fan_target(self) -> Rpm {
        self.fan_target
    }

    /// Rejects a sample from a different caller-managed generation.
    ///
    /// # Errors
    ///
    /// Returns [`HwmonError::StaleEpoch`] when the generations differ.
    pub const fn require_epoch(self, expected: SampleEpoch) -> Result<(), HwmonError> {
        if self.epoch.0 == expected.0 {
            Ok(())
        } else {
            Err(HwmonError::StaleEpoch {
                expected,
                actual: self.epoch,
            })
        }
    }
}

/// A telemetry input identified without exposing its filesystem spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadingField {
    /// `tempN_input` for the one-based Linux hwmon slot.
    Temperature(u8),
    /// `fan1_input` actual tachometer value.
    FanActual,
    /// `fan1_target` EC target.
    FanTarget,
}

impl fmt::Display for ReadingField {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Temperature(slot) => write!(formatter, "temp{slot}_input"),
            Self::FanActual => formatter.write_str("fan1_input"),
            Self::FanTarget => formatter.write_str("fan1_target"),
        }
    }
}

/// Stable syntax/range category for a telemetry value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadingValueError {
    /// The text was not one canonical base-10 integer.
    NonNumeric,
    /// Negative hwmon telemetry is rejected for this platform.
    Negative,
    /// The text or checked destination unit overflowed.
    Overflow,
}

/// Deterministic discovery or sampling failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HwmonError {
    /// A root-confined filesystem operation failed.
    Read {
        /// Relative path requested.
        path: PathBuf,
        /// Stable read category.
        kind: ReadFailureKind,
    },
    /// No hwmon device named exactly `cros_ec` exists.
    CrosEcNotFound,
    /// More than one directory claims the `cros_ec` name.
    ConflictingCrosEc {
        /// Sorted conflicting directories.
        directories: Vec<String>,
    },
    /// A hwmon `name` value was empty or malformed.
    MalformedDeviceName {
        /// Directory containing the malformed `name`.
        directory: String,
    },
    /// A required `tempN_label` file is absent.
    MissingLabel {
        /// One-based Linux temp slot.
        slot: u8,
    },
    /// A `temp*_label` file name did not contain a numeric slot.
    MalformedLabelFile {
        /// Exact unexpected file name.
        file: String,
    },
    /// A label's contents were empty or malformed.
    MalformedLabel {
        /// One-based Linux temp slot.
        slot: u8,
    },
    /// A label value appeared in more than one slot.
    DuplicateLabel {
        /// Repeated exact label.
        label: String,
        /// First slot containing it.
        first_slot: u8,
        /// Later slot containing it.
        second_slot: u8,
    },
    /// A supported label appeared in the wrong exact slot.
    SwappedLabel {
        /// Slot where it was observed.
        slot: u8,
        /// Label required in that slot.
        expected: &'static str,
        /// Supported label actually observed.
        actual: String,
        /// Slot where the actual label belongs.
        expected_slot_for_actual: u8,
    },
    /// A well-formed but unsupported label was present.
    UnexpectedLabel {
        /// Slot containing the label.
        slot: u8,
        /// Unsupported label text.
        label: String,
    },
    /// A label exists outside the exact four supported slots.
    UnexpectedSensorSlot {
        /// Unsupported one-based Linux temp slot.
        slot: u32,
    },
    /// A telemetry file is missing.
    MissingReading {
        /// Missing input.
        field: ReadingField,
    },
    /// A telemetry file could not be parsed into its checked unit.
    InvalidReading {
        /// Invalid input.
        field: ReadingField,
        /// Stable syntax/range category.
        kind: ReadingValueError,
    },
    /// The discovered directory changed identity or layout before sampling.
    ContradictoryLayout,
    /// A sample belongs to another caller-managed generation.
    StaleEpoch {
        /// Required generation.
        expected: SampleEpoch,
        /// Sample's generation.
        actual: SampleEpoch,
    },
}

impl fmt::Display for HwmonError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, kind } => {
                write!(formatter, "cannot read {}: {kind:?}", path.display())
            }
            Self::CrosEcNotFound => formatter.write_str("cros_ec hwmon device was not found"),
            Self::ConflictingCrosEc { directories } => {
                write!(
                    formatter,
                    "multiple cros_ec hwmon devices: {}",
                    directories.join(", ")
                )
            }
            Self::MalformedDeviceName { directory } => {
                write!(formatter, "malformed hwmon name in {directory}")
            }
            Self::MissingLabel { slot } => write!(formatter, "missing temp{slot}_label"),
            Self::MalformedLabelFile { file } => write!(formatter, "malformed label file {file}"),
            Self::MalformedLabel { slot } => write!(formatter, "malformed temp{slot}_label"),
            Self::DuplicateLabel {
                label,
                first_slot,
                second_slot,
            } => write!(
                formatter,
                "duplicate label `{label}` in temp{first_slot} and temp{second_slot}"
            ),
            Self::SwappedLabel {
                slot,
                expected,
                actual,
                expected_slot_for_actual,
            } => write!(
                formatter,
                "temp{slot} expected `{expected}`, found `{actual}` (belongs to temp{expected_slot_for_actual})"
            ),
            Self::UnexpectedLabel { slot, label } => {
                write!(formatter, "unexpected temp{slot} label `{label}`")
            }
            Self::UnexpectedSensorSlot { slot } => write!(formatter, "unexpected temp{slot}_label"),
            Self::MissingReading { field } => write!(formatter, "missing {field}"),
            Self::InvalidReading { field, kind } => write!(formatter, "invalid {field}: {kind:?}"),
            Self::ContradictoryLayout => {
                formatter.write_str("cros_ec identity or sensor layout changed during sampling")
            }
            Self::StaleEpoch { expected, actual } => write!(
                formatter,
                "stale hwmon sample epoch {}, expected {}",
                actual.get(),
                expected.get()
            ),
        }
    }
}

impl Error for HwmonError {}

impl From<ReadFailure> for HwmonError {
    fn from(failure: ReadFailure) -> Self {
        Self::Read {
            path: failure.path,
            kind: failure.kind,
        }
    }
}

/// Finds `cros_ec` by exact `name` and validates every exact sensor slot.
///
/// # Errors
///
/// Returns a structured error for I/O, duplicate devices, or any label-layout
/// mismatch.
pub fn discover_cros_ec(reader: &dyn RootedFileReader) -> Result<HwmonDevice, HwmonError> {
    let mut candidates = Vec::new();
    for directory in reader.list_names(Path::new(""))? {
        if !is_hwmon_directory(&directory) {
            continue;
        }
        let name_path = Path::new(&directory).join("name");
        let raw = reader.read_text(&name_path)?;
        let name = normalize_line(&raw).ok_or_else(|| HwmonError::MalformedDeviceName {
            directory: directory.clone(),
        })?;
        if name == HWMON_NAME {
            candidates.push(directory);
        }
    }
    match candidates.as_slice() {
        [] => Err(HwmonError::CrosEcNotFound),
        [directory] => {
            validate_layout(reader, directory)?;
            Ok(HwmonDevice {
                directory: directory.clone(),
            })
        }
        _ => Err(HwmonError::ConflictingCrosEc {
            directories: candidates,
        }),
    }
}

fn is_hwmon_directory(name: &str) -> bool {
    name.strip_prefix("hwmon").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn normalize_line(raw: &str) -> Option<&str> {
    let value = raw.trim_end_matches(['\r', '\n']);
    (!value.is_empty() && value.trim() == value && !value.chars().any(char::is_control))
        .then_some(value)
}

fn validate_layout(reader: &dyn RootedFileReader, directory: &str) -> Result<(), HwmonError> {
    let mut slots = Vec::new();
    for name in reader.list_names(Path::new(directory))? {
        if name.starts_with("temp") && name.ends_with("_label") {
            let number = &name[4..name.len() - 6];
            let slot = number
                .parse::<u32>()
                .map_err(|_| HwmonError::MalformedLabelFile { file: name.clone() })?;
            if number != slot.to_string() {
                return Err(HwmonError::MalformedLabelFile { file: name });
            }
            if !(1..=4).contains(&slot) {
                return Err(HwmonError::UnexpectedSensorSlot { slot });
            }
            slots.push(u8::try_from(slot).expect("supported temp slots fit in u8"));
        }
    }
    for expected in SUPPORTED_SENSORS {
        if !slots.contains(&expected.hwmon_slot) {
            return Err(HwmonError::MissingLabel {
                slot: expected.hwmon_slot,
            });
        }
    }

    let mut observed: Vec<(u8, String)> = Vec::new();
    for expected in SUPPORTED_SENSORS {
        let path = Path::new(directory).join(format!("temp{}_label", expected.hwmon_slot));
        let raw = reader.read_text(&path).map_err(|failure| {
            if failure.kind == ReadFailureKind::Missing {
                HwmonError::MissingLabel {
                    slot: expected.hwmon_slot,
                }
            } else {
                failure.into()
            }
        })?;
        let label = normalize_line(&raw)
            .ok_or(HwmonError::MalformedLabel {
                slot: expected.hwmon_slot,
            })?
            .to_owned();
        if let Some((first_slot, _)) = observed.iter().find(|(_, value)| value == &label) {
            return Err(HwmonError::DuplicateLabel {
                label,
                first_slot: *first_slot,
                second_slot: expected.hwmon_slot,
            });
        }
        observed.push((expected.hwmon_slot, label));
    }

    for (expected, (_, actual)) in SUPPORTED_SENSORS.into_iter().zip(&observed) {
        if actual == expected.label {
            continue;
        }
        if let Some(actual_definition) = SUPPORTED_SENSORS
            .iter()
            .find(|definition| definition.label == actual)
        {
            return Err(HwmonError::SwappedLabel {
                slot: expected.hwmon_slot,
                expected: expected.label,
                actual: actual.clone(),
                expected_slot_for_actual: actual_definition.hwmon_slot,
            });
        }
        return Err(HwmonError::UnexpectedLabel {
            slot: expected.hwmon_slot,
            label: actual.clone(),
        });
    }
    Ok(())
}

/// Revalidates the discovered layout and reads exact typed telemetry files.
///
/// The caller owns the epoch; no filesystem timestamp or inferred freshness is
/// fabricated here.
///
/// # Errors
///
/// Returns a structured layout, read, syntax, sign, or range failure.
pub fn read_sample(
    reader: &dyn RootedFileReader,
    device: &HwmonDevice,
    epoch: SampleEpoch,
) -> Result<HwmonSample, HwmonError> {
    revalidate_layout(reader, device)?;
    let temperatures = [
        read_temperature(reader, device.directory(), 1)?,
        read_temperature(reader, device.directory(), 2)?,
        read_temperature(reader, device.directory(), 3)?,
        read_temperature(reader, device.directory(), 4)?,
    ];
    let fan_actual = read_rpm(reader, device.directory(), ReadingField::FanActual)?;
    let fan_target = read_rpm(reader, device.directory(), ReadingField::FanTarget)?;
    Ok(HwmonSample {
        epoch,
        temperatures,
        fan_actual,
        fan_target,
    })
}

/// Shared revalidation prelude for every per-sample hwmon read: the device
/// name and exact label layout are re-checked before any value is accepted,
/// so a changed device or layout is contradictory rather than silently
/// reinterpreted (design §13).
fn revalidate_layout(
    reader: &dyn RootedFileReader,
    device: &HwmonDevice,
) -> Result<(), HwmonError> {
    let name_path = Path::new(device.directory()).join("name");
    let current_name = reader.read_text(&name_path)?;
    if normalize_line(&current_name) != Some(HWMON_NAME) {
        return Err(HwmonError::ContradictoryLayout);
    }
    if let Err(error) = validate_layout(reader, device.directory()) {
        if matches!(error, HwmonError::Read { .. }) {
            return Err(error);
        }
        return Err(HwmonError::ContradictoryLayout);
    }
    Ok(())
}

/// A diagnostic hwmon sample deliberately missing the EC fan target
/// (Phase 4.5 Slice 4.5.2): the type has no `fan_target` field at all, so a
/// caller holding one provably never triggered a `fan1_target` read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HwmonPartialSample {
    epoch: SampleEpoch,
    temperatures: [MilliCelsius; 4],
    fan_actual: Rpm,
}

impl HwmonPartialSample {
    #[must_use]
    pub const fn epoch(self) -> SampleEpoch {
        self.epoch
    }

    /// Temperatures ordered by exact EC sensor index 0 through 3.
    #[must_use]
    pub const fn temperatures(self) -> [MilliCelsius; 4] {
        self.temperatures
    }

    /// Actual fan tachometer reading from `fan1_input`.
    #[must_use]
    pub const fn fan_actual(self) -> Rpm {
        self.fan_actual
    }
}

/// [`read_sample`]'s split diagnostic sibling (Phase 4.5 Slice 4.5.2): the
/// identical name/layout revalidation and temperature/`fan1_input` reads,
/// but it never opens `fan1_target`. On the target platform the kernel's
/// `cros_ec` hwmon temperature/tachometer paths read EC shared memory, while
/// the fan-target path may issue a live EC host command; the Slice 4.5.4
/// binary search needs each side in isolation.
///
/// # Errors
///
/// Returns a structured layout, read, syntax, sign, or range failure,
/// exactly mirroring [`read_sample`].
pub fn read_sample_without_fan_target(
    reader: &dyn RootedFileReader,
    device: &HwmonDevice,
    epoch: SampleEpoch,
) -> Result<HwmonPartialSample, HwmonError> {
    revalidate_layout(reader, device)?;
    let temperatures = [
        read_temperature(reader, device.directory(), 1)?,
        read_temperature(reader, device.directory(), 2)?,
        read_temperature(reader, device.directory(), 3)?,
        read_temperature(reader, device.directory(), 4)?,
    ];
    let fan_actual = read_rpm(reader, device.directory(), ReadingField::FanActual)?;
    Ok(HwmonPartialSample {
        epoch,
        temperatures,
        fan_actual,
    })
}

/// The other half of the Slice 4.5.2 diagnostic split: the identical
/// name/layout revalidation, then only the `fan1_target` read -- no
/// temperature or tachometer file is opened.
///
/// # Errors
///
/// Returns a structured layout, read, syntax, sign, or range failure,
/// exactly mirroring [`read_sample`].
pub fn read_fan_target(
    reader: &dyn RootedFileReader,
    device: &HwmonDevice,
) -> Result<Rpm, HwmonError> {
    revalidate_layout(reader, device)?;
    read_rpm(reader, device.directory(), ReadingField::FanTarget)
}

fn read_temperature(
    reader: &dyn RootedFileReader,
    directory: &str,
    slot: u8,
) -> Result<MilliCelsius, HwmonError> {
    let field = ReadingField::Temperature(slot);
    let path = Path::new(directory).join(field.to_string());
    let value = read_integer(reader, &path, field)?;
    if value < 0 {
        return Err(HwmonError::InvalidReading {
            field,
            kind: ReadingValueError::Negative,
        });
    }
    checked_millicelsius(field, value)
}

fn checked_millicelsius(field: ReadingField, value: i64) -> Result<MilliCelsius, HwmonError> {
    MilliCelsius::new(value).map_err(|_| invalid_reading(field, ReadingValueError::Overflow))
}

fn invalid_reading(field: ReadingField, kind: ReadingValueError) -> HwmonError {
    HwmonError::InvalidReading { field, kind }
}

fn read_rpm(
    reader: &dyn RootedFileReader,
    directory: &str,
    field: ReadingField,
) -> Result<Rpm, HwmonError> {
    let path = Path::new(directory).join(field.to_string());
    let value = read_integer(reader, &path, field)?;
    if value < 0 {
        return Err(HwmonError::InvalidReading {
            field,
            kind: ReadingValueError::Negative,
        });
    }
    let value = u32::try_from(value).map_err(|_| HwmonError::InvalidReading {
        field,
        kind: ReadingValueError::Overflow,
    })?;
    Ok(Rpm::new(value))
}

fn read_integer(
    reader: &dyn RootedFileReader,
    path: &Path,
    field: ReadingField,
) -> Result<i64, HwmonError> {
    let raw = reader.read_text(path).map_err(|failure| {
        if failure.kind == ReadFailureKind::Missing {
            HwmonError::MissingReading { field }
        } else {
            failure.into()
        }
    })?;
    let value = raw.trim_end_matches(['\r', '\n']);
    let digits = value.strip_prefix('-').unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(HwmonError::InvalidReading {
            field,
            kind: ReadingValueError::NonNumeric,
        });
    }
    value
        .parse::<i64>()
        .map_err(|_| HwmonError::InvalidReading {
            field,
            kind: ReadingValueError::Overflow,
        })
}

#[cfg(not(test))]
const HWMON_ROOT: &str = "/sys/class/hwmon";
#[cfg(not(test))]
const HWMON_DEVICE_TARGET_ROOT: &str = "/sys/devices";

/// Opens and discovers the production Linux hwmon root.
///
/// This constructor is absent from unit-test builds so ordinary tests cannot
/// accidentally enumerate the host's real sysfs tree.
///
/// # Errors
///
/// Returns a structured root-open or discovery failure.
#[cfg(not(test))]
pub fn discover_default_cros_ec() -> Result<(SecureRoot, HwmonDevice), HwmonError> {
    let mut root = SecureRoot::open(HWMON_ROOT).map_err(|error| HwmonError::Read {
        path: PathBuf::from(HWMON_ROOT),
        kind: match error.kind() {
            std::io::ErrorKind::NotFound => ReadFailureKind::Missing,
            std::io::ErrorKind::PermissionDenied => ReadFailureKind::PermissionDenied,
            std::io::ErrorKind::InvalidData => ReadFailureKind::InvalidData,
            _ => ReadFailureKind::Io,
        },
    })?;
    root.allow_canonical_target(HWMON_DEVICE_TARGET_ROOT)
        .map_err(|error| HwmonError::Read {
            path: PathBuf::from(HWMON_ROOT),
            kind: match error.kind() {
                std::io::ErrorKind::NotFound => ReadFailureKind::Missing,
                std::io::ErrorKind::PermissionDenied => ReadFailureKind::PermissionDenied,
                std::io::ErrorKind::InvalidData => ReadFailureKind::InvalidData,
                _ => ReadFailureKind::Io,
            },
        })?;
    let device = discover_cros_ec(&root)?;
    Ok((root, device))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TREE: AtomicU64 = AtomicU64::new(0);

    struct TestTree(PathBuf);

    impl TestTree {
        fn new() -> Self {
            let sequence = NEXT_TREE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "framework-fan-hwmon-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn root(&self) -> &Path {
            &self.0
        }

        fn write(&self, relative: &str, value: &str) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, value).unwrap();
        }
    }

    impl Drop for TestTree {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn hwmon_tree() -> TestTree {
        let tree = TestTree::new();
        tree.write("notes", "ignored\n");
        tree.write("hwmon/name", "cros_ec\n");
        tree.write("hwmonx/name", "cros_ec\n");
        tree.write("hwmon2/name", "acpitz\n");
        tree.write("hwmon19/name", "cros_ec\n");
        for (slot, label, input) in [
            (1, "local_f75303@4d", "41000\n"),
            (2, "cpu_f75303@4d", "52000\n"),
            (3, "ddr_f75303@4d", "43000\n"),
            (4, "cpu@4c", "65000\n"),
        ] {
            tree.write(&format!("hwmon19/temp{slot}_label"), label);
            tree.write(&format!("hwmon19/temp{slot}_input"), input);
        }
        tree.write("hwmon19/fan1_input", "3210\n");
        tree.write("hwmon19/fan1_target", "4426\n");
        tree.write("hwmon19/temperature", "ignored\n");
        tree
    }

    struct FailingReader<'a> {
        inner: &'a dyn RootedFileReader,
        path: PathBuf,
        kind: ReadFailureKind,
        fail_list: bool,
    }

    impl<'a> FailingReader<'a> {
        fn read(inner: &'a dyn RootedFileReader, path: &str, kind: ReadFailureKind) -> Self {
            Self {
                inner,
                path: path.into(),
                kind,
                fail_list: false,
            }
        }

        fn list(inner: &'a dyn RootedFileReader, path: &str, kind: ReadFailureKind) -> Self {
            Self {
                inner,
                path: path.into(),
                kind,
                fail_list: true,
            }
        }

        fn failure(&self, relative: &Path) -> ReadFailure {
            ReadFailure {
                path: relative.to_owned(),
                kind: self.kind,
            }
        }
    }

    impl RootedFileReader for FailingReader<'_> {
        fn read_text(&self, relative: &Path) -> Result<String, ReadFailure> {
            if !self.fail_list && relative == self.path {
                Err(self.failure(relative))
            } else {
                self.inner.read_text(relative)
            }
        }

        fn list_names(&self, relative: &Path) -> Result<Vec<String>, ReadFailure> {
            if self.fail_list && relative == self.path {
                Err(self.failure(relative))
            } else {
                self.inner.list_names(relative)
            }
        }
    }

    #[test]
    fn discovers_cros_ec_independent_of_hwmon_number_and_reads_exact_slots() {
        let tree = hwmon_tree();
        let root = SecureRoot::open(tree.root()).unwrap();

        let device = discover_cros_ec(&root).unwrap();
        assert_eq!(device.directory(), "hwmon19");
        let sample = read_sample(&root, &device, SampleEpoch::new(7)).unwrap();

        assert_eq!(sample.epoch(), SampleEpoch::new(7));
        assert_eq!(
            sample.temperatures().map(MilliCelsius::get),
            [41_000, 52_000, 43_000, 65_000]
        );
        assert_eq!(sample.fan_actual().get(), 3_210);
        assert_eq!(sample.fan_target().get(), 4_426);
    }

    #[test]
    fn discovery_rejects_missing_conflicting_and_malformed_device_names() {
        let tree = hwmon_tree();
        tree.write("hwmon19/name", "acpitz\n");
        let root = SecureRoot::open(tree.root()).unwrap();
        assert_eq!(discover_cros_ec(&root), Err(HwmonError::CrosEcNotFound));

        tree.write("hwmon19/name", "cros_ec\n");
        tree.write("hwmon3/name", "cros_ec\n");
        assert_eq!(
            discover_cros_ec(&root),
            Err(HwmonError::ConflictingCrosEc {
                directories: vec!["hwmon19".into(), "hwmon3".into()],
            })
        );

        tree.write("hwmon3/name", "bad\0name\n");
        assert_eq!(
            discover_cros_ec(&root),
            Err(HwmonError::MalformedDeviceName {
                directory: "hwmon3".into(),
            })
        );

        fs::remove_file(tree.root().join("hwmon3/name")).unwrap();
        assert_eq!(
            discover_cros_ec(&root),
            Err(HwmonError::Read {
                path: PathBuf::from("hwmon3/name"),
                kind: ReadFailureKind::Missing,
            })
        );
    }

    #[test]
    fn discovery_requires_every_exact_unique_label_in_its_exact_slot() {
        let cases = [
            ("missing", None, HwmonError::MissingLabel { slot: 2 }),
            (
                "duplicate",
                Some("local_f75303@4d"),
                HwmonError::DuplicateLabel {
                    label: "local_f75303@4d".into(),
                    first_slot: 1,
                    second_slot: 2,
                },
            ),
            (
                "swapped",
                Some("ddr_f75303@4d"),
                HwmonError::SwappedLabel {
                    slot: 2,
                    expected: "cpu_f75303@4d",
                    actual: "ddr_f75303@4d".into(),
                    expected_slot_for_actual: 3,
                },
            ),
            (
                "unexpected",
                Some("unknown@00"),
                HwmonError::UnexpectedLabel {
                    slot: 2,
                    label: "unknown@00".into(),
                },
            ),
            (
                "malformed",
                Some("bad\0label"),
                HwmonError::MalformedLabel { slot: 2 },
            ),
        ];

        for (case, value, expected) in cases {
            let tree = hwmon_tree();
            let path = tree.root().join("hwmon19/temp2_label");
            if let Some(value) = value {
                fs::write(path, value).unwrap();
                if case == "swapped" {
                    tree.write("hwmon19/temp3_label", "cpu_f75303@4d");
                }
            } else {
                fs::remove_file(path).unwrap();
            }
            let root = SecureRoot::open(tree.root()).unwrap();
            assert_eq!(discover_cros_ec(&root), Err(expected), "case {case}");
        }
    }

    #[test]
    fn discovery_rejects_malformed_and_out_of_range_label_file_slots() {
        let tree = hwmon_tree();
        tree.write("hwmon19/tempx_label", "unknown\n");
        let root = SecureRoot::open(tree.root()).unwrap();
        assert_eq!(
            discover_cros_ec(&root),
            Err(HwmonError::MalformedLabelFile {
                file: "tempx_label".into(),
            })
        );

        fs::remove_file(tree.root().join("hwmon19/tempx_label")).unwrap();
        tree.write("hwmon19/temp5_label", "unknown\n");
        assert_eq!(
            discover_cros_ec(&root),
            Err(HwmonError::UnexpectedSensorSlot { slot: 5 })
        );
    }

    #[test]
    fn discovery_rejects_noncanonical_numeric_label_file_slots() {
        for file in ["temp01_label", "temp+1_label"] {
            let tree = hwmon_tree();
            tree.write(&format!("hwmon19/{file}"), "local_f75303@4d\n");
            let root = SecureRoot::open(tree.root()).unwrap();
            assert_eq!(
                discover_cros_ec(&root),
                Err(HwmonError::MalformedLabelFile { file: file.into() })
            );
        }
    }

    #[test]
    fn discovery_and_sampling_propagate_deterministic_permission_failures() {
        let tree = hwmon_tree();
        let root = SecureRoot::open(tree.root()).unwrap();
        let denied_list = FailingReader::list(&root, "", ReadFailureKind::PermissionDenied);
        assert_eq!(
            discover_cros_ec(&denied_list),
            Err(HwmonError::Read {
                path: PathBuf::new(),
                kind: ReadFailureKind::PermissionDenied,
            })
        );

        let denied_label = FailingReader::read(
            &root,
            "hwmon19/temp3_label",
            ReadFailureKind::PermissionDenied,
        );
        assert_eq!(
            discover_cros_ec(&denied_label),
            Err(HwmonError::Read {
                path: PathBuf::from("hwmon19/temp3_label"),
                kind: ReadFailureKind::PermissionDenied,
            })
        );

        let vanished_label =
            FailingReader::read(&root, "hwmon19/temp3_label", ReadFailureKind::Missing);
        assert_eq!(
            discover_cros_ec(&vanished_label),
            Err(HwmonError::MissingLabel { slot: 3 })
        );

        let device = discover_cros_ec(&root).unwrap();
        assert_eq!(
            read_sample(&denied_label, &device, SampleEpoch::new(1)),
            Err(HwmonError::Read {
                path: PathBuf::from("hwmon19/temp3_label"),
                kind: ReadFailureKind::PermissionDenied,
            })
        );
        let denied_input = FailingReader::read(
            &root,
            "hwmon19/fan1_target",
            ReadFailureKind::PermissionDenied,
        );
        assert_eq!(
            read_sample(&denied_input, &device, SampleEpoch::new(1)),
            Err(HwmonError::Read {
                path: PathBuf::from("hwmon19/fan1_target"),
                kind: ReadFailureKind::PermissionDenied,
            })
        );
    }

    #[test]
    fn every_reading_rejects_missing_nonnumeric_negative_and_overflow() {
        let fields = [
            ("temp1_input", ReadingField::Temperature(1)),
            ("fan1_input", ReadingField::FanActual),
            ("fan1_target", ReadingField::FanTarget),
        ];
        for (file, field) in fields {
            for (case, value, expected_kind) in [
                ("empty", Some("\n"), ReadingValueError::NonNumeric),
                ("nonnumeric", Some("abc\n"), ReadingValueError::NonNumeric),
                ("leading plus", Some("+1\n"), ReadingValueError::NonNumeric),
                (
                    "noncanonical whitespace",
                    Some(" 1\n"),
                    ReadingValueError::NonNumeric,
                ),
                ("negative", Some("-1\n"), ReadingValueError::Negative),
                (
                    "overflow",
                    Some("999999999999999999999999\n"),
                    ReadingValueError::Overflow,
                ),
            ] {
                let tree = hwmon_tree();
                tree.write(&format!("hwmon19/{file}"), value.unwrap());
                let root = SecureRoot::open(tree.root()).unwrap();
                let device = discover_cros_ec(&root).unwrap();
                assert_eq!(
                    read_sample(&root, &device, SampleEpoch::new(1)),
                    Err(HwmonError::InvalidReading {
                        field,
                        kind: expected_kind,
                    }),
                    "{file} {case}"
                );
            }

            let tree = hwmon_tree();
            fs::remove_file(tree.root().join("hwmon19").join(file)).unwrap();
            let root = SecureRoot::open(tree.root()).unwrap();
            let device = discover_cros_ec(&root).unwrap();
            assert_eq!(
                read_sample(&root, &device, SampleEpoch::new(1)),
                Err(HwmonError::MissingReading { field }),
                "{file} missing"
            );
        }

        let tree = hwmon_tree();
        tree.write("hwmon19/fan1_input", "4294967296\n");
        let root = SecureRoot::open(tree.root()).unwrap();
        let device = discover_cros_ec(&root).unwrap();
        assert_eq!(
            read_sample(&root, &device, SampleEpoch::new(1)),
            Err(HwmonError::InvalidReading {
                field: ReadingField::FanActual,
                kind: ReadingValueError::Overflow,
            })
        );
    }

    #[test]
    fn changed_layout_is_contradictory_and_epoch_freshness_is_explicit() {
        let tree = hwmon_tree();
        let root = SecureRoot::open(tree.root()).unwrap();
        let device = discover_cros_ec(&root).unwrap();
        tree.write("hwmon19/name", "acpitz\n");
        assert_eq!(
            read_sample(&root, &device, SampleEpoch::new(5)),
            Err(HwmonError::ContradictoryLayout)
        );

        tree.write("hwmon19/name", "cros_ec\n");
        let sample = read_sample(&root, &device, SampleEpoch::new(5)).unwrap();
        assert_eq!(sample.require_epoch(SampleEpoch::new(5)), Ok(()));
        assert_eq!(
            sample.require_epoch(SampleEpoch::new(6)),
            Err(HwmonError::StaleEpoch {
                expected: SampleEpoch::new(6),
                actual: SampleEpoch::new(5),
            })
        );
        assert_eq!(SampleEpoch::new(5).get(), 5);

        tree.write("hwmon19/temp1_label", "unexpected\n");
        assert_eq!(
            read_sample(&root, &device, SampleEpoch::new(7)),
            Err(HwmonError::ContradictoryLayout)
        );
    }

    #[test]
    fn zero_temperature_and_fan_values_are_valid_checked_units() {
        let tree = hwmon_tree();
        tree.write("hwmon19/temp1_input", "0\n");
        tree.write("hwmon19/fan1_input", "0\n");
        tree.write("hwmon19/fan1_target", "0\n");
        let root = SecureRoot::open(tree.root()).unwrap();
        let device = discover_cros_ec(&root).unwrap();
        let sample = read_sample(&root, &device, SampleEpoch::new(1)).unwrap();
        assert_eq!(sample.temperatures()[0].get(), 0);
        assert_eq!(sample.fan_actual().get(), 0);
        assert_eq!(sample.fan_target().get(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn sampling_rejects_a_symlink_that_escapes_the_injected_root() {
        use std::os::unix::fs::symlink;

        let tree = hwmon_tree();
        let outside = TestTree::new();
        outside.write("value", "41000\n");
        let root = SecureRoot::open(tree.root()).unwrap();
        let device = discover_cros_ec(&root).unwrap();
        fs::remove_file(tree.root().join("hwmon19/temp1_input")).unwrap();
        symlink(
            outside.root().join("value"),
            tree.root().join("hwmon19/temp1_input"),
        )
        .unwrap();
        assert_eq!(
            read_sample(&root, &device, SampleEpoch::new(1)),
            Err(HwmonError::Read {
                path: PathBuf::from("hwmon19/temp1_input"),
                kind: ReadFailureKind::PathEscape,
            })
        );
    }

    #[test]
    fn errors_and_fields_have_useful_stable_diagnostics() {
        assert_eq!(ReadingField::Temperature(4).to_string(), "temp4_input");
        assert_eq!(ReadingField::FanActual.to_string(), "fan1_input");
        assert_eq!(ReadingField::FanTarget.to_string(), "fan1_target");
        assert_eq!(
            HwmonError::SwappedLabel {
                slot: 1,
                expected: "local_f75303@4d",
                actual: "cpu@4c".into(),
                expected_slot_for_actual: 4,
            }
            .to_string(),
            "temp1 expected `local_f75303@4d`, found `cpu@4c` (belongs to temp4)"
        );
        assert!(HwmonError::CrosEcNotFound.to_string().contains("not found"));
        let diagnostics = [
            HwmonError::Read {
                path: "hwmon0/name".into(),
                kind: ReadFailureKind::Missing,
            },
            HwmonError::ConflictingCrosEc {
                directories: vec!["hwmon1".into(), "hwmon2".into()],
            },
            HwmonError::MalformedDeviceName {
                directory: "hwmon0".into(),
            },
            HwmonError::MissingLabel { slot: 1 },
            HwmonError::MalformedLabelFile {
                file: "tempx_label".into(),
            },
            HwmonError::MalformedLabel { slot: 1 },
            HwmonError::DuplicateLabel {
                label: "label".into(),
                first_slot: 1,
                second_slot: 2,
            },
            HwmonError::UnexpectedLabel {
                slot: 1,
                label: "other".into(),
            },
            HwmonError::UnexpectedSensorSlot { slot: 5 },
            HwmonError::MissingReading {
                field: ReadingField::FanActual,
            },
            HwmonError::InvalidReading {
                field: ReadingField::FanTarget,
                kind: ReadingValueError::NonNumeric,
            },
            HwmonError::ContradictoryLayout,
            HwmonError::StaleEpoch {
                expected: SampleEpoch::new(2),
                actual: SampleEpoch::new(1),
            },
        ];
        for error in diagnostics {
            assert!(!error.to_string().is_empty());
        }
        assert_eq!(
            invalid_reading(ReadingField::FanActual, ReadingValueError::Negative),
            HwmonError::InvalidReading {
                field: ReadingField::FanActual,
                kind: ReadingValueError::Negative,
            }
        );
        assert_eq!(
            checked_millicelsius(ReadingField::Temperature(1), -273_001),
            Err(HwmonError::InvalidReading {
                field: ReadingField::Temperature(1),
                kind: ReadingValueError::Overflow,
            })
        );
        assert_eq!(
            io::Error::from(io::ErrorKind::PermissionDenied).kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    // ---- Phase 4.5 Slice 4.5.2: split diagnostic reads -------------------

    /// Wraps a reader and records every `read_text` path, so a test can
    /// prove exactly which host files a read path can touch.
    struct RecordingReader<'a> {
        inner: &'a dyn RootedFileReader,
        reads: std::cell::RefCell<Vec<PathBuf>>,
    }

    impl<'a> RecordingReader<'a> {
        fn new(inner: &'a dyn RootedFileReader) -> Self {
            Self {
                inner,
                reads: std::cell::RefCell::new(Vec::new()),
            }
        }

        fn reads(&self) -> Vec<String> {
            let mut reads: Vec<String> = self
                .reads
                .borrow()
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            reads.sort();
            reads.dedup();
            reads
        }
    }

    impl RootedFileReader for RecordingReader<'_> {
        fn read_text(&self, path: &Path) -> Result<String, ReadFailure> {
            self.reads.borrow_mut().push(path.to_owned());
            self.inner.read_text(path)
        }

        fn list_names(&self, path: &Path) -> Result<Vec<String>, ReadFailure> {
            self.inner.list_names(path)
        }
    }

    #[test]
    fn read_sample_without_fan_target_never_touches_the_fan_target_attribute() {
        let tree = hwmon_tree();
        let root = SecureRoot::open(tree.root()).unwrap();
        let device = discover_cros_ec(&root).unwrap();
        let recording = RecordingReader::new(&root);

        let sample =
            read_sample_without_fan_target(&recording, &device, SampleEpoch::new(7)).unwrap();
        assert_eq!(sample.epoch(), SampleEpoch::new(7));
        assert_eq!(
            sample.temperatures().map(MilliCelsius::get),
            [41_000, 52_000, 43_000, 65_000]
        );
        assert_eq!(sample.fan_actual(), Rpm::new(3_210));

        // The exact, closed file set: revalidation (name + labels) plus the
        // four temperature inputs and the tachometer -- and provably never
        // `fan1_target`.
        assert_eq!(
            recording.reads(),
            [
                "hwmon19/fan1_input",
                "hwmon19/name",
                "hwmon19/temp1_input",
                "hwmon19/temp1_label",
                "hwmon19/temp2_input",
                "hwmon19/temp2_label",
                "hwmon19/temp3_input",
                "hwmon19/temp3_label",
                "hwmon19/temp4_input",
                "hwmon19/temp4_label",
            ]
        );
    }

    #[test]
    fn read_fan_target_touches_only_revalidation_and_the_fan_target_attribute() {
        let tree = hwmon_tree();
        let root = SecureRoot::open(tree.root()).unwrap();
        let device = discover_cros_ec(&root).unwrap();
        let recording = RecordingReader::new(&root);

        assert_eq!(
            read_fan_target(&recording, &device).unwrap(),
            Rpm::new(4_426)
        );
        // Revalidation (name + labels) plus exactly `fan1_target`: no
        // temperature input and no tachometer read.
        assert_eq!(
            recording.reads(),
            [
                "hwmon19/fan1_target",
                "hwmon19/name",
                "hwmon19/temp1_label",
                "hwmon19/temp2_label",
                "hwmon19/temp3_label",
                "hwmon19/temp4_label",
            ]
        );
    }

    #[test]
    fn split_reads_share_read_sample_error_behavior() {
        // Missing value files map to the same `MissingReading` fields.
        let tree = hwmon_tree();
        fs::remove_file(tree.root().join("hwmon19/fan1_target")).unwrap();
        fs::remove_file(tree.root().join("hwmon19/temp2_input")).unwrap();
        let root = SecureRoot::open(tree.root()).unwrap();
        let device = discover_cros_ec(&root).unwrap();
        assert_eq!(
            read_fan_target(&root, &device),
            Err(HwmonError::MissingReading {
                field: ReadingField::FanTarget
            })
        );
        assert_eq!(
            read_sample_without_fan_target(&root, &device, SampleEpoch::new(1)),
            Err(HwmonError::MissingReading {
                field: ReadingField::Temperature(2)
            })
        );
        // The split without a fan target still succeeds when only the
        // target file is gone -- the exact isolation the probe needs.
        tree.write("hwmon19/temp2_input", "52000\n");
        assert!(read_sample_without_fan_target(&root, &device, SampleEpoch::new(1)).is_ok());

        // A changed device name is contradictory for both split reads,
        // mirroring `read_sample`.
        tree.write("hwmon19/name", "acpitz\n");
        assert_eq!(
            read_fan_target(&root, &device),
            Err(HwmonError::ContradictoryLayout)
        );
        assert_eq!(
            read_sample_without_fan_target(&root, &device, SampleEpoch::new(1)),
            Err(HwmonError::ContradictoryLayout)
        );
    }
}
