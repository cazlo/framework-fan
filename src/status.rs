//! Read-only status orchestration and presentation.

use crate::ec::protocol::{EcResult, ThermalConfig};
use crate::ec::{EcError, ThermalReadEc};
use crate::host::{IdentityError, ReadFailureKind};
use crate::hwmon::HwmonError;
use crate::platform::{
    PlatformFingerprint, PlatformIdentity, PlatformMismatch, SUPPORTED_PLATFORM, SUPPORTED_SENSORS,
};
use crate::telemetry::Rpm;
use crate::thermal::{Celsius, MilliCelsius, SensorIndex};
use std::fmt::Write as _;
use std::io::{self, Write};

/// Host-side telemetry required by status after exact hwmon discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusTelemetry {
    directory: String,
    temperatures: [MilliCelsius; 4],
    fan_actual: Rpm,
    fan_target: Rpm,
}

impl StatusTelemetry {
    /// Creates a status snapshot from an already validated hwmon sample.
    #[must_use]
    pub const fn new(
        directory: String,
        temperatures: [MilliCelsius; 4],
        fan_actual: Rpm,
        fan_target: Rpm,
    ) -> Self {
        Self {
            directory,
            temperatures,
            fan_actual,
            fan_target,
        }
    }
}

/// Host inspection failure retaining the exact failed expectation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusHostError {
    /// Platform identity read or parse failed.
    Identity(IdentityError),
    /// Hwmon discovery, sensor mapping, or sampling failed.
    Hwmon(HwmonError),
}

/// Injected host capability. Unit tests never resolve production sysfs paths.
pub trait StatusHost {
    /// Reads the complete platform identity.
    ///
    /// # Errors
    ///
    /// Returns a field-specific read or parse failure.
    fn read_identity(&mut self) -> Result<PlatformIdentity, StatusHostError>;
    /// Discovers, validates, and samples the complete `cros_ec` hwmon device.
    ///
    /// # Errors
    ///
    /// Returns the exact discovery, sensor expectation, or sampling failure.
    fn read_telemetry(&mut self) -> Result<StatusTelemetry, StatusHostError>;
}

/// Production Linux host-inspection composition.
#[cfg(not(test))]
#[derive(Debug, Default)]
pub struct LinuxStatusHost;

#[cfg(not(test))]
impl StatusHost for LinuxStatusHost {
    fn read_identity(&mut self) -> Result<PlatformIdentity, StatusHostError> {
        crate::host::read_default_platform_identity().map_err(StatusHostError::Identity)
    }

    fn read_telemetry(&mut self) -> Result<StatusTelemetry, StatusHostError> {
        let (root, device) =
            crate::hwmon::discover_default_cros_ec().map_err(StatusHostError::Hwmon)?;
        let sample = crate::hwmon::read_sample(&root, &device, crate::hwmon::SampleEpoch::new(0))
            .map_err(StatusHostError::Hwmon)?;
        Ok(StatusTelemetry::new(
            device.directory().to_owned(),
            sample.temperatures(),
            sample.fan_actual(),
            sample.fan_target(),
        ))
    }
}

/// Top-level inspection result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusOutcome {
    Supported,
    Unsupported,
    Partial,
    Failed,
}

#[derive(Debug)]
pub struct StatusDetails {
    fingerprint: PlatformFingerprint,
    telemetry: StatusTelemetry,
    thermal: [Result<ThermalConfig, EcError>; 4],
}

/// Complete status result, including partial reads and precise diagnostics.
#[derive(Debug)]
pub enum StatusReport {
    /// Every expected input and all four thermal GETs succeeded.
    Supported(StatusDetails),
    /// Identity was readable but did not match the exact allowlist.
    Unsupported {
        identity: PlatformIdentity,
        mismatch: PlatformMismatch,
    },
    /// Identity and hwmon succeeded, but the EC could not be opened or at
    /// least one thermal GET failed.
    Partial {
        fingerprint: PlatformFingerprint,
        telemetry: StatusTelemetry,
        thermal: [Result<ThermalConfig, EcError>; 4],
    },
    /// Identity or required sensor mapping/telemetry failed.
    Failed(StatusHostError),
}

impl StatusReport {
    /// Stable high-level result used by presentation and exit policy.
    #[must_use]
    pub const fn outcome(&self) -> StatusOutcome {
        match self {
            Self::Supported(_) => StatusOutcome::Supported,
            Self::Unsupported { .. } => StatusOutcome::Unsupported,
            Self::Partial { .. } => StatusOutcome::Partial,
            Self::Failed(_) => StatusOutcome::Failed,
        }
    }
}

/// Composes exact identity, hwmon discovery/sample, and all thermal GETs.
///
/// `open_ec` is invoked only after the platform and sensor layout are proven.
/// Its result type is bounded solely by [`ThermalReadEc`], so this service has
/// no write-capable API by construction.
///
/// ```compile_fail
/// use framework_fan::ec::{ThermalEc, ThermalReadEc};
/// use framework_fan::thermal::SensorIndex;
/// fn status_cannot_write<E: ThermalReadEc>(ec: &mut E) {
///     ec.enable_automatic_fan_control();
/// }
/// ```
///
/// # Panics
///
/// Panics only if the compile-time supported sensor definition contains an
/// index outside the checked `SensorIndex` range.
pub fn inspect_status<E: ThermalReadEc>(
    host: &mut impl StatusHost,
    open_ec: impl FnOnce() -> Result<E, EcError>,
) -> StatusReport {
    let identity = match host.read_identity() {
        Ok(identity) => identity,
        Err(error) => return StatusReport::Failed(error),
    };
    let fingerprint = match SUPPORTED_PLATFORM.match_identity(&identity) {
        Ok(fingerprint) => fingerprint,
        Err(mismatch) => return StatusReport::Unsupported { identity, mismatch },
    };
    let telemetry = match host.read_telemetry() {
        Ok(telemetry) => telemetry,
        Err(error) => return StatusReport::Failed(error),
    };
    let mut ec = match open_ec() {
        Ok(ec) => ec,
        Err(error) => {
            return StatusReport::Partial {
                fingerprint,
                telemetry,
                thermal: [Err(error); 4],
            };
        }
    };
    let thermal = [
        ec.get_thermal_config(supported_sensor(0)),
        ec.get_thermal_config(supported_sensor(1)),
        ec.get_thermal_config(supported_sensor(2)),
        ec.get_thermal_config(supported_sensor(3)),
    ];
    let mut all_succeeded = true;
    for result in &thermal {
        if result.is_err() {
            all_succeeded = false;
        }
    }
    if all_succeeded {
        StatusReport::Supported(StatusDetails {
            fingerprint,
            telemetry,
            thermal,
        })
    } else {
        StatusReport::Partial {
            fingerprint,
            telemetry,
            thermal,
        }
    }
}

fn supported_sensor(index: usize) -> SensorIndex {
    SensorIndex::new(u32::from(SUPPORTED_SENSORS[index].index)).expect("four supported sensors")
}

/// User-selected status representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    /// Stable line-oriented human diagnostics.
    Human,
    /// Versioned deterministic JSON.
    Json,
}

/// Stable command exit codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ExitCode {
    Success = 0,
    Usage = 2,
    Unsupported = 3,
    Permission = 4,
    Transport = 5,
    MalformedResponse = 6,
    Presentation = 7,
    /// Parsed platform or sensor data failed structural verification.
    Verification = 8,
    /// Configuration text was not valid TOML-subset syntax.
    InvalidConfigSyntax = 9,
    /// Configuration text parsed but failed schema/platform semantic
    /// validation.
    InvalidConfigSemantics = 10,
    /// Configuration declared a schema version this program does not
    /// support.
    UnsupportedConfigSchema = 11,
    /// A mutating command (`apply`/`restore`) could not acquire the
    /// process-local mutation lock because another process, or this one
    /// re-entrantly, already holds it (Slice 2.8, design §21).
    LockContention = 12,
    /// A mutating command was refused for an ordinary policy reason that is
    /// none of this table's other, more specific categories: an unknown
    /// profile name, an EC's own trustworthy rejection of a candidate, or no
    /// boot-scoped baseline having been captured yet to restore from (Slice
    /// 2.8, design §16's "ordinary policy refusal").
    PolicyRefusal = 13,
}

impl ExitCode {
    /// Numeric process exit value.
    #[must_use]
    pub const fn get(self) -> u8 {
        self as u8
    }
}

/// The general-purpose category every stable [`ExitCode`] is derived from.
///
/// `pub(crate)`, not private: [`crate::transaction`]'s Slice 2.8 CLI
/// presentation layer reuses this exact classification (and the leaf-error
/// classifiers below) for `apply`/`restore` rather than duplicating a second
/// category enum and a second copy of "is this permission-denied read
/// transport or verification," mirroring how Slice 2.4 already widened
/// [`push_json_string`]/[`push_kelvin_array`] for the identical reason.
/// `LockContention` and `PolicyRefusal` exist only for that reuse: no
/// [`StatusReport`] ever produces either, so [`report_category`] never
/// returns them, but placing them here keeps this crate's exit-code table
/// defined in exactly one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatusCategory {
    Supported,
    Unsupported,
    Permission,
    Transport,
    MalformedResponse,
    Presentation,
    Verification,
    /// See [`ExitCode::LockContention`].
    LockContention,
    /// See [`ExitCode::PolicyRefusal`].
    PolicyRefusal,
}

pub(crate) const fn exit_code(category: StatusCategory) -> ExitCode {
    match category {
        StatusCategory::Supported => ExitCode::Success,
        StatusCategory::Unsupported => ExitCode::Unsupported,
        StatusCategory::Permission => ExitCode::Permission,
        StatusCategory::Transport => ExitCode::Transport,
        StatusCategory::MalformedResponse => ExitCode::MalformedResponse,
        StatusCategory::Presentation => ExitCode::Presentation,
        StatusCategory::Verification => ExitCode::Verification,
        StatusCategory::LockContention => ExitCode::LockContention,
        StatusCategory::PolicyRefusal => ExitCode::PolicyRefusal,
    }
}

fn report_category(report: &StatusReport) -> StatusCategory {
    match report {
        StatusReport::Supported(_) => StatusCategory::Supported,
        StatusReport::Unsupported { .. } => StatusCategory::Unsupported,
        StatusReport::Failed(error) => host_error_category(error),
        StatusReport::Partial { thermal, .. } => thermal
            .iter()
            .filter_map(|result| result.as_ref().err())
            .map(ec_error_category)
            .min_by_key(|category| match category {
                StatusCategory::Permission => 0,
                StatusCategory::MalformedResponse => 1,
                _ => 2,
            })
            .unwrap_or(StatusCategory::Transport),
    }
}

/// Categorizes a platform-identity read/parse failure: a permission-denied
/// filesystem read is [`StatusCategory::Permission`], any other read failure
/// is [`StatusCategory::Transport`], and a structurally invalid value is
/// [`StatusCategory::Verification`].
///
/// `pub(crate)`: shared with [`crate::transaction`]'s Slice 2.8 CLI
/// presentation layer; see [`StatusCategory`]'s own doc comment.
pub(crate) const fn identity_error_category(error: &IdentityError) -> StatusCategory {
    match error {
        IdentityError::Read { kind, .. } => read_failure_category(*kind),
        IdentityError::Invalid { .. } => StatusCategory::Verification,
    }
}

/// Categorizes a hwmon discovery/mapping/sampling failure with the
/// identical read-failure-kind split [`identity_error_category`] uses; every
/// other `HwmonError` variant (missing/duplicate/malformed sensor mapping)
/// is [`StatusCategory::Verification`].
///
/// `pub(crate)`: shared with [`crate::transaction`]'s Slice 2.8 CLI
/// presentation layer; see [`StatusCategory`]'s own doc comment.
pub(crate) const fn hwmon_error_category(error: &HwmonError) -> StatusCategory {
    match error {
        HwmonError::Read { kind, .. } => read_failure_category(*kind),
        _ => StatusCategory::Verification,
    }
}

const fn read_failure_category(kind: ReadFailureKind) -> StatusCategory {
    if matches!(kind, ReadFailureKind::PermissionDenied) {
        StatusCategory::Permission
    } else {
        StatusCategory::Transport
    }
}

fn host_error_category(error: &StatusHostError) -> StatusCategory {
    match error {
        StatusHostError::Identity(error) => identity_error_category(error),
        StatusHostError::Hwmon(error) => hwmon_error_category(error),
    }
}

/// Categorizes a live EC command failure: a permission-denied syscall or a
/// controller-level access-denial is [`StatusCategory::Permission`], a
/// malformed response is [`StatusCategory::MalformedResponse`], and every
/// other syscall/controller/transport-response failure is
/// [`StatusCategory::Transport`].
///
/// `pub(crate)`: shared with [`crate::transaction`]'s Slice 2.8 CLI
/// presentation layer; see [`StatusCategory`]'s own doc comment.
pub(crate) fn ec_error_category(error: &EcError) -> StatusCategory {
    match error {
        EcError::Syscall(failure)
            if failure.category() == crate::ec::SyscallFailureCategory::PermissionDenied =>
        {
            StatusCategory::Permission
        }
        EcError::MalformedResponse(_) => StatusCategory::MalformedResponse,
        EcError::Controller(failure) if failure.result == EcResult::AccessDenied => {
            StatusCategory::Permission
        }
        EcError::Syscall(_) | EcError::Controller(_) | EcError::TransportResponse(_) => {
            StatusCategory::Transport
        }
    }
}

/// Result of writing a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    Written,
    BrokenPipe,
}

/// Writes one complete report, treating a downstream closed pipe as graceful.
///
/// # Errors
///
/// Returns output failures other than a broken pipe unchanged.
pub fn write_report(
    writer: &mut impl Write,
    report: &StatusReport,
    format: OutputFormat,
) -> io::Result<WriteOutcome> {
    match writer.write_all(format_report(report, format).as_bytes()) {
        Ok(()) => Ok(WriteOutcome::Written),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(WriteOutcome::BrokenPipe),
        Err(error) => Err(error),
    }
}

/// Validates exact CLI arguments before touching either injected host seam.
pub fn run_cli<A, S, H, F, E, W>(arguments: A, host: &mut H, open_ec: F, output: &mut W) -> ExitCode
where
    A: IntoIterator<Item = S>,
    S: AsRef<str>,
    H: StatusHost,
    F: FnOnce() -> Result<E, EcError>,
    E: ThermalReadEc,
    W: Write,
{
    let arguments: Vec<S> = arguments.into_iter().collect();
    let format = match arguments.as_slice() {
        [command] if command.as_ref() == "status" => OutputFormat::Human,
        [command, option] if command.as_ref() == "status" && option.as_ref() == "--json" => {
            OutputFormat::Json
        }
        _ => {
            return match output.write_all(b"usage: framework-fanctl status [--json]\n") {
                Ok(()) => ExitCode::Usage,
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::Success,
                Err(_) => ExitCode::Presentation,
            };
        }
    };
    let report = inspect_status(host, open_ec);
    let code = exit_code(report_category(&report));
    match write_report(output, &report, format) {
        Ok(WriteOutcome::Written) => code,
        Ok(WriteOutcome::BrokenPipe) => ExitCode::Success,
        Err(_) => exit_code(StatusCategory::Presentation),
    }
}

fn format_report(report: &StatusReport, format: OutputFormat) -> String {
    match format {
        OutputFormat::Human => format_human(report),
        OutputFormat::Json => format_json(report),
    }
}

fn format_human(report: &StatusReport) -> String {
    let mut output = String::new();
    match report {
        StatusReport::Supported(details) => {
            output.push_str("status: supported\n");
            format_human_details(
                &mut output,
                &details.fingerprint,
                &details.telemetry,
                &details.thermal,
            );
        }
        StatusReport::Unsupported { mismatch, .. } => {
            output.push_str("status: unsupported\nplatform expectation failed: ");
            format_mismatches(&mut output, mismatch);
            output.push('\n');
        }
        StatusReport::Partial {
            fingerprint,
            telemetry,
            thermal,
        } => {
            output.push_str("status: partial\n");
            format_human_details(&mut output, fingerprint, telemetry, thermal);
        }
        StatusReport::Failed(error) => {
            output.push_str("status: failed\nerror: ");
            match error {
                StatusHostError::Identity(error) => {
                    write!(output, "platform identity expectation failed: {error}")
                        .expect("string write");
                }
                StatusHostError::Hwmon(error) => {
                    write!(output, "sensor expectation failed: {error}").expect("string write");
                }
            }
            output.push('\n');
        }
    }
    output
}

fn format_mismatches(output: &mut String, mismatch: &PlatformMismatch) {
    for (position, item) in mismatch.mismatches().iter().enumerate() {
        if position != 0 {
            output.push_str("; ");
        }
        write!(
            output,
            "{} expected `{}`, found `{}`",
            item.field, item.expected, item.actual
        )
        .expect("string write");
    }
}

fn format_human_details(
    output: &mut String,
    _: &PlatformFingerprint,
    telemetry: &StatusTelemetry,
    thermal: &[Result<ThermalConfig, EcError>; 4],
) {
    writeln!(output, "platform: {}", SUPPORTED_PLATFORM.name).expect("string write");
    writeln!(output, "hwmon: {}", telemetry.directory).expect("string write");
    writeln!(
        output,
        "fan: actual={} target={}",
        telemetry.fan_actual, telemetry.fan_target
    )
    .expect("string write");
    output.push_str("sensors:\n");
    for (position, ((definition, temperature), config)) in SUPPORTED_SENSORS
        .iter()
        .zip(telemetry.temperatures)
        .zip(thermal)
        .enumerate()
    {
        write!(output, "  {position} {}: {temperature}; ", definition.label).expect("string write");
        match config {
            Ok(config) => {
                let fan_off =
                    Celsius::try_from(config.fan_off()).expect("validated EC temperature");
                let fan_max =
                    Celsius::try_from(config.fan_max()).expect("validated EC temperature");
                writeln!(
                    output,
                    "fan_off={fan_off} ({}) fan_max={fan_max} ({})",
                    config.fan_off(),
                    config.fan_max()
                )
                .expect("string write");
            }
            Err(error) => writeln!(output, "EC GET failed: {error}").expect("string write"),
        }
    }
}

fn format_json(report: &StatusReport) -> String {
    let mut output = String::from("{\"schema_version\":1,\"status\":");
    match report {
        StatusReport::Supported(details) => {
            output.push_str("\"supported\"");
            format_json_details(
                &mut output,
                &details.fingerprint,
                &details.telemetry,
                &details.thermal,
            );
        }
        StatusReport::Unsupported { mismatch, .. } => {
            output.push_str("\"unsupported\",\"mismatches\":[");
            for (position, item) in mismatch.mismatches().iter().enumerate() {
                if position != 0 {
                    output.push(',');
                }
                output.push_str("{\"field\":");
                push_json_string(&mut output, item.field);
                output.push_str(",\"expected\":");
                push_json_string(&mut output, &item.expected);
                output.push_str(",\"actual\":");
                push_json_string(&mut output, &item.actual);
                output.push('}');
            }
            output.push(']');
        }
        StatusReport::Partial {
            fingerprint,
            telemetry,
            thermal,
        } => {
            output.push_str("\"partial\"");
            format_json_details(&mut output, fingerprint, telemetry, thermal);
        }
        StatusReport::Failed(error) => {
            output.push_str("\"failed\",\"error\":");
            push_json_string(&mut output, &human_host_error(error));
        }
    }
    output.push_str("}\n");
    output
}

fn human_host_error(error: &StatusHostError) -> String {
    match error {
        StatusHostError::Identity(error) => {
            format!("platform identity expectation failed: {error}")
        }
        StatusHostError::Hwmon(error) => format!("sensor expectation failed: {error}"),
    }
}

fn format_json_details(
    output: &mut String,
    fingerprint: &PlatformFingerprint,
    telemetry: &StatusTelemetry,
    thermal: &[Result<ThermalConfig, EcError>; 4],
) {
    output.push_str(",\"platform\":{");
    for (position, (name, value)) in fingerprint.serialization_fields().into_iter().enumerate() {
        if position != 0 {
            output.push(',');
        }
        push_json_string(output, name);
        output.push(':');
        // `PlatformFingerprint::serialization_fields` has one numeric field;
        // the golden and typing tests lock this exact allowlist contract.
        if name == "ec_board_version" {
            output.push_str(&value);
        } else {
            push_json_string(output, &value);
        }
    }
    output.push_str("},\"hwmon\":{\"directory\":");
    push_json_string(output, &telemetry.directory);
    output.push_str(",\"temperatures_millicelsius\":[");
    for (position, value) in telemetry.temperatures.iter().enumerate() {
        if position != 0 {
            output.push(',');
        }
        write!(output, "{}", value.get()).expect("string write");
    }
    write!(
        output,
        "],\"fan_actual_rpm\":{},\"fan_target_rpm\":{}}},\"sensors\":[",
        telemetry.fan_actual.get(),
        telemetry.fan_target.get()
    )
    .expect("string write");
    for (position, (definition, config)) in SUPPORTED_SENSORS.iter().zip(thermal).enumerate() {
        if position != 0 {
            output.push(',');
        }
        write!(output, "{{\"index\":{},\"label\":", definition.index).expect("string write");
        push_json_string(output, definition.label);
        match config {
            Ok(config) => {
                let safety = config.safety_thresholds();
                output.push_str(",\"host_kelvin\":[");
                push_kelvin_array(output, safety.host());
                output.push_str("],\"host_release_kelvin\":[");
                push_kelvin_array(output, safety.host_release());
                write!(
                    output,
                    "],\"fan_off_kelvin\":{},\"fan_max_kelvin\":{}",
                    config.fan_off().get(),
                    config.fan_max().get()
                )
                .expect("string write");
            }
            Err(error) => {
                output.push_str(",\"error\":");
                push_json_string(output, &error.to_string());
            }
        }
        output.push('}');
    }
    output.push(']');
}

/// Appends `values` as a bare comma-separated raw-Kelvin JSON array body
/// (without the surrounding `[`/`]`).
///
/// Crate-internal: shared with [`crate::snapshot`]'s boot-scoped snapshot
/// encoder so both JSON writers agree byte-for-byte on raw thermal fields.
pub(crate) fn push_kelvin_array(output: &mut String, values: &[crate::thermal::Kelvin; 3]) {
    write!(
        output,
        "{},{},{}",
        values[0].get(),
        values[1].get(),
        values[2].get()
    )
    .expect("string write");
}

/// Appends `value` as a quoted, control-character-escaped JSON string.
///
/// Crate-internal: shared with [`crate::snapshot`]'s boot-scoped snapshot
/// encoder so every local JSON writer in this crate uses one reviewed
/// escaping implementation.
pub(crate) fn push_json_string(output: &mut String, value: &str) {
    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\u{0008}' => output.push_str("\\b"),
            '\u{000c}' => output.push_str("\\f"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character <= '\u{001f}' => {
                write!(output, "\\u{:04x}", character as u32).expect("string write");
            }
            character => output.push(character),
        }
    }
    output.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ec::fake::FakeEcTransport;
    use crate::ec::protocol::{EcFailure, EcResult, ThermalConfig, ThermalSafetyThresholds};
    use crate::ec::{
        CommandRecord, SyscallFailure, SyscallOperation, TransportResponseError,
        TransportThermalReadEc,
    };
    use crate::host::{IdentityError, IdentityValueError, ReadFailureKind};
    use crate::hwmon::HwmonError;
    use crate::platform::{EcVersion, IdentityField, PlatformIdentity};
    use crate::telemetry::Rpm;
    use crate::thermal::{Kelvin, MilliCelsius, SensorIndex};
    use std::cell::Cell;
    use std::io;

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
            ec_version: EcVersion::new("e0a4f2".into(), 10, "test report".into()),
        }
    }

    fn config(index: u32) -> ThermalConfig {
        ThermalConfig::new(
            ThermalSafetyThresholds::new(
                [Kelvin::new(343 + index), Kelvin::new(353), Kelvin::new(363)],
                [Kelvin::new(338), Kelvin::new(348), Kelvin::new(358)],
            )
            .unwrap(),
            Kelvin::new(313 + index),
            Kelvin::new(343 + index),
        )
        .unwrap()
    }

    #[derive(Clone)]
    struct FakeHost {
        identity: Result<PlatformIdentity, StatusHostError>,
        telemetry: Result<StatusTelemetry, StatusHostError>,
        calls: Vec<&'static str>,
    }

    impl StatusHost for FakeHost {
        fn read_identity(&mut self) -> Result<PlatformIdentity, StatusHostError> {
            self.calls.push("identity");
            self.identity.clone()
        }

        fn read_telemetry(&mut self) -> Result<StatusTelemetry, StatusHostError> {
            self.calls.push("telemetry");
            self.telemetry.clone()
        }
    }

    fn host() -> FakeHost {
        FakeHost {
            identity: Ok(identity()),
            telemetry: Ok(StatusTelemetry::new(
                "hwmon7".into(),
                [
                    MilliCelsius::new(40_125).unwrap(),
                    MilliCelsius::new(46_000).unwrap(),
                    MilliCelsius::new(0).unwrap(),
                    MilliCelsius::new(72_500).unwrap(),
                ],
                Rpm::new(3_000),
                Rpm::new(4_000),
            )),
            calls: Vec::new(),
        }
    }

    #[test]
    fn supported_status_composes_all_inputs_with_get_only_journal() {
        let mut host = host();
        let mut fake = FakeEcTransport::try_new(
            (0..4).map(|index| (SensorIndex::new(index).unwrap(), config(index))),
        )
        .unwrap();

        let report = inspect_status(&mut host, || Ok(TransportThermalReadEc::new(&mut fake)));

        assert_eq!(report.outcome(), StatusOutcome::Supported);
        assert_eq!(host.calls, ["identity", "telemetry"]);
        assert_eq!(fake.journal().len(), 4);
        for (index, command) in fake.journal().iter().enumerate() {
            assert_eq!(
                command,
                &CommandRecord::new(
                    1,
                    0x0051,
                    u32::try_from(index).unwrap().to_le_bytes().to_vec(),
                    32,
                )
            );
        }
    }

    fn assert_get_only(fake: &FakeEcTransport) {
        for command in fake.journal() {
            assert_eq!(command.command_id(), 0x0051);
            assert_ne!(command.command_id(), 0x0050);
            assert_ne!(command.command_id(), 0x0052);
        }
    }

    #[test]
    fn every_host_and_support_failure_returns_before_ec_open() {
        let cases = [
            (
                Err(StatusHostError::Identity(IdentityError::Read {
                    field: IdentityField::SysVendor,
                    kind: ReadFailureKind::PermissionDenied,
                })),
                Ok(host().telemetry.unwrap()),
                StatusOutcome::Failed,
                vec!["identity"],
            ),
            (
                Ok({
                    let mut value = identity();
                    value.bios_version = "04.00".into();
                    value
                }),
                Ok(host().telemetry.unwrap()),
                StatusOutcome::Unsupported,
                vec!["identity"],
            ),
            (
                Ok(identity()),
                Err(StatusHostError::Hwmon(HwmonError::MissingLabel { slot: 4 })),
                StatusOutcome::Failed,
                vec!["identity", "telemetry"],
            ),
        ];
        for (identity, telemetry, outcome, expected_calls) in cases {
            let mut host = FakeHost {
                identity,
                telemetry,
                calls: Vec::new(),
            };
            reset_open_calls();
            let report = inspect_status(&mut host, tracked_open);
            assert_eq!(report.outcome(), outcome);
            assert_eq!(host.calls, expected_calls);
            assert_eq!(open_calls(), 0);
        }
    }

    struct NeverReadEc;

    impl ThermalReadEc for NeverReadEc {
        fn get_thermal_config(&mut self, _: SensorIndex) -> Result<ThermalConfig, EcError> {
            Err(EcError::TransportResponse(
                TransportResponseError::StorageSizeOverflow,
            ))
        }
    }

    thread_local! {
        static OPEN_CALLS: Cell<u32> = const { Cell::new(0) };
    }

    fn tracked_open() -> Result<NeverReadEc, EcError> {
        OPEN_CALLS.set(OPEN_CALLS.get() + 1);
        Err(EcError::Syscall(SyscallFailure {
            operation: SyscallOperation::Open,
            raw_os_error: Some(5),
        }))
    }

    fn reset_open_calls() {
        OPEN_CALLS.set(0);
    }

    fn open_calls() -> u32 {
        OPEN_CALLS.get()
    }

    fn inspect_without_open(host: &mut FakeHost) -> StatusReport {
        reset_open_calls();
        let report = inspect_status(host, tracked_open);
        assert_eq!(open_calls(), 0);
        report
    }

    fn invalid_identity_error() -> StatusHostError {
        StatusHostError::Identity(IdentityError::Invalid {
            field: IdentityField::BiosVersion,
            kind: IdentityValueError::Malformed,
        })
    }

    fn hwmon_permission_error() -> StatusHostError {
        StatusHostError::Hwmon(HwmonError::Read {
            path: "hwmon7/name".into(),
            kind: ReadFailureKind::PermissionDenied,
        })
    }

    #[test]
    fn ec_open_and_each_get_failure_path_remain_get_only() {
        let mut first_host = host();
        reset_open_calls();
        let report = inspect_status(&mut first_host, tracked_open);
        assert_eq!(report.outcome(), StatusOutcome::Partial);
        assert_eq!(open_calls(), 1);

        for failing_sensor in 0..4 {
            let mut host = host();
            let mut fake = FakeEcTransport::try_new(
                (0..4).map(|index| (SensorIndex::new(index).unwrap(), config(index))),
            )
            .unwrap();
            for _ in 0..failing_sensor {
                fake.queue_response(config(0).encode_get_response());
            }
            fake.queue_syscall_failure(SyscallFailure {
                operation: SyscallOperation::Command,
                raw_os_error: Some(5),
            });
            let report = inspect_status(&mut host, || Ok(TransportThermalReadEc::new(&mut fake)));
            assert_eq!(report.outcome(), StatusOutcome::Partial);
            assert_eq!(fake.journal().len(), 4);
            assert_get_only(&fake);
        }

        let mut host = host();
        let mut fake = FakeEcTransport::try_new(
            (0..4).map(|index| (SensorIndex::new(index).unwrap(), config(index))),
        )
        .unwrap();
        fake.queue_response([0xaa]);
        let report = inspect_status(&mut host, || Ok(TransportThermalReadEc::new(&mut fake)));
        assert_eq!(report.outcome(), StatusOutcome::Partial);
        assert_eq!(fake.journal().len(), 4);
        assert_get_only(&fake);
    }

    fn supported_report() -> StatusReport {
        let mut host = host();
        let mut fake = FakeEcTransport::try_new(
            (0..4).map(|index| (SensorIndex::new(index).unwrap(), config(index))),
        )
        .unwrap();
        inspect_status(&mut host, || Ok(TransportThermalReadEc::new(&mut fake)))
    }

    #[test]
    fn human_output_snapshots_supported_unsupported_partial_and_failed() {
        let supported = format_report(&supported_report(), OutputFormat::Human);
        assert_eq!(
            supported,
            "status: supported\nplatform: framework-laptop-13-amd-ryzen-7040-a7-bios-03.20-ec-e0a4f2\nhwmon: hwmon7\nfan: actual=3000 RPM target=4000 RPM\nsensors:\n  0 local_f75303@4d: 40.125 °C; fan_off=40 °C (313 K) fan_max=70 °C (343 K)\n  1 cpu_f75303@4d: 46.000 °C; fan_off=41 °C (314 K) fan_max=71 °C (344 K)\n  2 ddr_f75303@4d: 0.000 °C; fan_off=42 °C (315 K) fan_max=72 °C (345 K)\n  3 cpu@4c: 72.500 °C; fan_off=43 °C (316 K) fan_max=73 °C (346 K)\n"
        );

        let mut unsupported_host = host();
        unsupported_host.identity.as_mut().unwrap().bios_version = "04.00".into();
        let unsupported = inspect_without_open(&mut unsupported_host);
        assert_eq!(
            format_report(&unsupported, OutputFormat::Human),
            "status: unsupported\nplatform expectation failed: bios_version expected `03.20`, found `04.00`\n"
        );

        let mut partial_host = host();
        let mut fake = FakeEcTransport::try_new(
            (0..4).map(|index| (SensorIndex::new(index).unwrap(), config(index))),
        )
        .unwrap();
        fake.queue_response([0xaa]);
        let partial = inspect_status(&mut partial_host, || {
            Ok(TransportThermalReadEc::new(&mut fake))
        });
        assert_eq!(
            format_report(&partial, OutputFormat::Human),
            "status: partial\nplatform: framework-laptop-13-amd-ryzen-7040-a7-bios-03.20-ec-e0a4f2\nhwmon: hwmon7\nfan: actual=3000 RPM target=4000 RPM\nsensors:\n  0 local_f75303@4d: 40.125 °C; EC GET failed: MalformedResponse(InvalidLength { expected: 32, actual: 1 })\n  1 cpu_f75303@4d: 46.000 °C; fan_off=41 °C (314 K) fan_max=71 °C (344 K)\n  2 ddr_f75303@4d: 0.000 °C; fan_off=42 °C (315 K) fan_max=72 °C (345 K)\n  3 cpu@4c: 72.500 °C; fan_off=43 °C (316 K) fan_max=73 °C (346 K)\n"
        );

        let mut failed_host = host();
        failed_host.telemetry = Err(StatusHostError::Hwmon(HwmonError::MissingLabel { slot: 4 }));
        let failed = inspect_without_open(&mut failed_host);
        assert_eq!(
            format_report(&failed, OutputFormat::Human),
            "status: failed\nerror: sensor expectation failed: missing temp4_label\n"
        );
    }

    #[test]
    fn json_is_versioned_deterministic_escaped_and_contains_raw_kelvin() {
        let json = format_report(&supported_report(), OutputFormat::Json);
        assert_eq!(
            json,
            "{\"schema_version\":1,\"status\":\"supported\",\"platform\":{\"sys_vendor\":\"Framework\",\"product_name\":\"Laptop 13 (AMD Ryzen 7040Series)\",\"product_version\":\"A7\",\"board_vendor\":\"Framework\",\"board_name\":\"FRANMDCP07\",\"board_version\":\"A7\",\"bios_vendor\":\"INSYDE Corp.\",\"bios_version\":\"03.20\",\"ec_build\":\"e0a4f2\",\"ec_board_version\":10},\"hwmon\":{\"directory\":\"hwmon7\",\"temperatures_millicelsius\":[40125,46000,0,72500],\"fan_actual_rpm\":3000,\"fan_target_rpm\":4000},\"sensors\":[{\"index\":0,\"label\":\"local_f75303@4d\",\"host_kelvin\":[343,353,363],\"host_release_kelvin\":[338,348,358],\"fan_off_kelvin\":313,\"fan_max_kelvin\":343},{\"index\":1,\"label\":\"cpu_f75303@4d\",\"host_kelvin\":[344,353,363],\"host_release_kelvin\":[338,348,358],\"fan_off_kelvin\":314,\"fan_max_kelvin\":344},{\"index\":2,\"label\":\"ddr_f75303@4d\",\"host_kelvin\":[345,353,363],\"host_release_kelvin\":[338,348,358],\"fan_off_kelvin\":315,\"fan_max_kelvin\":345},{\"index\":3,\"label\":\"cpu@4c\",\"host_kelvin\":[346,353,363],\"host_release_kelvin\":[338,348,358],\"fan_off_kelvin\":316,\"fan_max_kelvin\":346}]}\n"
        );

        let mut host = host();
        host.identity.as_mut().unwrap().sys_vendor = "bad\"\\\n\u{0008}".into();
        let report = inspect_without_open(&mut host);
        let escaped = format_report(&report, OutputFormat::Json);
        assert!(escaped.contains("\"actual\":\"bad\\\"\\\\\\n\\b\""));
        assert!(escaped.starts_with("{\"schema_version\":1,\"status\":\"unsupported\""));
    }

    struct FailingWriter {
        kind: io::ErrorKind,
    }

    impl io::Write for FailingWriter {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(self.kind))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn broken_pipe_is_graceful_and_other_output_errors_are_presentation_failures() {
        let report = supported_report();
        let mut writer = FailingWriter {
            kind: io::ErrorKind::Other,
        };
        assert!(writer.flush().is_ok());
        assert_eq!(
            write_report(
                &mut FailingWriter {
                    kind: io::ErrorKind::BrokenPipe
                },
                &report,
                OutputFormat::Human
            )
            .unwrap(),
            WriteOutcome::BrokenPipe
        );
        assert_eq!(
            write_report(
                &mut FailingWriter {
                    kind: io::ErrorKind::Other
                },
                &report,
                OutputFormat::Human
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::Other
        );
    }

    #[test]
    fn exit_code_table_and_argument_validation_are_stable() {
        let cases = [
            (StatusCategory::Supported, ExitCode::Success),
            (StatusCategory::Unsupported, ExitCode::Unsupported),
            (StatusCategory::Permission, ExitCode::Permission),
            (StatusCategory::Transport, ExitCode::Transport),
            (
                StatusCategory::MalformedResponse,
                ExitCode::MalformedResponse,
            ),
            (StatusCategory::Presentation, ExitCode::Presentation),
            (StatusCategory::Verification, ExitCode::Verification),
            (StatusCategory::LockContention, ExitCode::LockContention),
            (StatusCategory::PolicyRefusal, ExitCode::PolicyRefusal),
        ];
        for (category, expected) in cases {
            assert_eq!(exit_code(category), expected);
        }
        for args in [
            vec![],
            vec!["status", "--bad"],
            vec!["--json", "status"],
            vec!["status", "--json", "extra"],
            vec!["profiles"],
        ] {
            let mut host = host();
            let mut output = Vec::new();
            reset_open_calls();
            let result = run_cli(args, &mut host, tracked_open, &mut output);
            assert_eq!(result, ExitCode::Usage);
            assert!(host.calls.is_empty());
            assert_eq!(open_calls(), 0);
            assert_eq!(output, b"usage: framework-fanctl status [--json]\n");
        }
    }

    #[test]
    fn validation_and_controller_access_denial_have_distinct_exit_policy() {
        let cases = [
            (
                StatusHostError::Identity(IdentityError::Invalid {
                    field: IdentityField::BiosVersion,
                    kind: IdentityValueError::Malformed,
                }),
                StatusCategory::Verification,
            ),
            (
                StatusHostError::Hwmon(HwmonError::MissingLabel { slot: 4 }),
                StatusCategory::Verification,
            ),
            (
                StatusHostError::Hwmon(HwmonError::Read {
                    path: "hwmon7/name".into(),
                    kind: ReadFailureKind::Io,
                }),
                StatusCategory::Transport,
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(host_error_category(&error), expected);
        }
        assert_eq!(
            ec_error_category(&EcError::Controller(EcFailure {
                result: EcResult::AccessDenied,
            })),
            StatusCategory::Permission
        );
        assert_eq!(
            ec_error_category(&EcError::Controller(EcFailure {
                result: EcResult::Busy,
            })),
            StatusCategory::Transport
        );
        assert_eq!(ExitCode::Verification.get(), 8);

        let make_partial = |thermal| {
            let StatusReport::Supported(details) = supported_report() else {
                panic!("supported fixture")
            };
            StatusReport::Partial {
                fingerprint: details.fingerprint,
                telemetry: details.telemetry,
                thermal,
            }
        };
        let transport = EcError::Syscall(SyscallFailure {
            operation: SyscallOperation::Command,
            raw_os_error: Some(5),
        });
        let permission = EcError::Syscall(SyscallFailure {
            operation: SyscallOperation::Command,
            raw_os_error: Some(13),
        });
        let malformed =
            EcError::MalformedResponse(crate::ec::protocol::ProtocolError::InvalidLength {
                expected: 32,
                actual: 1,
            });
        assert_eq!(
            report_category(&make_partial([
                Err(transport),
                Err(malformed),
                Err(permission),
                Ok(config(3)),
            ])),
            StatusCategory::Permission
        );
        assert_eq!(
            report_category(&make_partial([
                Err(transport),
                Err(malformed),
                Ok(config(2)),
                Ok(config(3)),
            ])),
            StatusCategory::MalformedResponse
        );
    }

    #[test]
    fn broken_pipe_returns_process_success_for_every_report_and_usage() {
        let hosts = [
            host(),
            {
                let mut unsupported = host();
                unsupported.identity.as_mut().unwrap().bios_version = "04.00".into();
                unsupported
            },
            {
                let mut failed = host();
                failed.telemetry =
                    Err(StatusHostError::Hwmon(HwmonError::MissingLabel { slot: 4 }));
                failed
            },
        ];
        for mut host in hosts {
            reset_open_calls();
            assert_eq!(
                run_cli(
                    ["status"],
                    &mut host,
                    tracked_open,
                    &mut FailingWriter {
                        kind: io::ErrorKind::BrokenPipe,
                    },
                ),
                ExitCode::Success
            );
        }
        let mut unused = host();
        reset_open_calls();
        assert_eq!(
            run_cli(
                ["invalid"],
                &mut unused,
                tracked_open,
                &mut FailingWriter {
                    kind: io::ErrorKind::BrokenPipe,
                },
            ),
            ExitCode::Success
        );
        assert!(unused.calls.is_empty());
        assert_eq!(open_calls(), 0);
    }

    #[test]
    fn real_report_failures_map_to_the_documented_exit_categories() {
        let mut unsupported_host = host();
        unsupported_host.identity.as_mut().unwrap().bios_version = "04.00".into();
        let unsupported = inspect_without_open(&mut unsupported_host);

        let mut permission_host = host();
        permission_host.identity = Err(StatusHostError::Identity(IdentityError::Read {
            field: IdentityField::SysVendor,
            kind: ReadFailureKind::PermissionDenied,
        }));
        let permission = inspect_without_open(&mut permission_host);

        let mut transport_host = host();
        let transport_failure = EcError::Syscall(SyscallFailure {
            operation: SyscallOperation::Open,
            raw_os_error: Some(5),
        });
        let transport = inspect_status(&mut transport_host, || {
            Err::<NeverReadEc, _>(transport_failure)
        });

        let mut malformed_host = host();
        let mut malformed_fake = FakeEcTransport::try_new(
            (0..4).map(|index| (SensorIndex::new(index).unwrap(), config(index))),
        )
        .unwrap();
        malformed_fake.queue_response([0xaa]);
        let malformed = inspect_status(&mut malformed_host, || {
            Ok(TransportThermalReadEc::new(&mut malformed_fake))
        });

        for (report, expected) in [
            (&unsupported, ExitCode::Unsupported),
            (&permission, ExitCode::Permission),
            (&transport, ExitCode::Transport),
            (&malformed, ExitCode::MalformedResponse),
        ] {
            assert_eq!(exit_code(report_category(report)), expected);
        }
        assert_get_only(&malformed_fake);

        let mut valid_host = host();
        let mut valid_fake = FakeEcTransport::try_new(
            (0..4).map(|index| (SensorIndex::new(index).unwrap(), config(index))),
        )
        .unwrap();
        let result = run_cli(
            ["status"],
            &mut valid_host,
            || Ok(TransportThermalReadEc::new(&mut valid_fake)),
            &mut FailingWriter {
                kind: io::ErrorKind::Other,
            },
        );
        assert_eq!(result, ExitCode::Presentation);
        assert_get_only(&valid_fake);
    }

    #[test]
    fn status_code_and_error_helpers_are_explicit() {
        for code in [
            ExitCode::Success,
            ExitCode::Usage,
            ExitCode::Unsupported,
            ExitCode::Permission,
            ExitCode::Transport,
            ExitCode::MalformedResponse,
            ExitCode::Presentation,
            ExitCode::Verification,
            ExitCode::LockContention,
            ExitCode::PolicyRefusal,
        ] {
            assert_eq!(code.get(), code as u8);
        }
        assert_eq!(ExitCode::LockContention.get(), 12);
        assert_eq!(ExitCode::PolicyRefusal.get(), 13);

        let identity_invalid = invalid_identity_error();
        let hwmon_permission = hwmon_permission_error();
        assert_eq!(
            host_error_category(&identity_invalid),
            StatusCategory::Verification
        );
        assert_eq!(
            host_error_category(&hwmon_permission),
            StatusCategory::Permission
        );
        assert_eq!(
            ec_error_category(&EcError::Controller(EcFailure {
                result: EcResult::Busy
            })),
            StatusCategory::Transport
        );
        assert_eq!(
            ec_error_category(&EcError::TransportResponse(
                TransportResponseError::StorageSizeOverflow
            )),
            StatusCategory::Transport
        );

        assert_eq!(
            NeverReadEc.get_thermal_config(SensorIndex::new(0).unwrap()),
            Err(EcError::TransportResponse(
                TransportResponseError::StorageSizeOverflow
            ))
        );
    }

    #[test]
    fn partial_and_failed_errors_have_exact_categories_and_presentations() {
        let mut permission_host = host();
        let permission = inspect_status(&mut permission_host, || {
            Err::<NeverReadEc, _>(EcError::Syscall(SyscallFailure {
                operation: SyscallOperation::Open,
                raw_os_error: Some(13),
            }))
        });
        assert_eq!(report_category(&permission), StatusCategory::Permission);
        assert!(format_report(&permission, OutputFormat::Json).contains("\"error\""));

        let failed_identity = StatusReport::Failed(invalid_identity_error());
        assert!(
            format_report(&failed_identity, OutputFormat::Human)
                .contains("platform identity expectation failed")
        );
        assert!(
            format_report(&failed_identity, OutputFormat::Json)
                .contains("platform identity expectation failed")
        );
        let failed_hwmon = StatusReport::Failed(hwmon_permission_error());
        assert!(
            format_report(&failed_hwmon, OutputFormat::Json).contains("sensor expectation failed")
        );
    }

    #[test]
    fn json_typing_mismatches_and_control_escaping_are_explicit() {
        let mut multiple_host = host();
        let identity = multiple_host.identity.as_mut().unwrap();
        identity.sys_vendor = "Other".into();
        identity.bios_version = "04.00".into();
        let multiple = inspect_without_open(&mut multiple_host);
        assert!(format_report(&multiple, OutputFormat::Human).contains("; bios_version"));
        assert!(format_report(&multiple, OutputFormat::Json).contains("},{\"field\""));

        let mut encoded = String::new();
        push_json_string(&mut encoded, "\u{000c}\r\t\u{001f}");
        assert_eq!(encoded, "\"\\f\\r\\t\\u001f\"");

        let json = format_report(&supported_report(), OutputFormat::Json);
        assert!(json.contains("\"bios_version\":\"03.20\""));
        assert!(json.contains("\"ec_build\":\"e0a4f2\""));
        assert!(json.contains("\"ec_board_version\":10"));
        assert!(!json.contains("\"ec_board_version\":\"10\""));
    }

    #[test]
    fn successful_writer_and_json_cli_paths_are_explicit() {
        let report = supported_report();
        let mut bytes = Vec::new();
        assert_eq!(
            write_report(&mut bytes, &report, OutputFormat::Human).unwrap(),
            WriteOutcome::Written
        );

        let mut unused_host = host();
        reset_open_calls();
        assert_eq!(
            run_cli(
                ["invalid"],
                &mut unused_host,
                tracked_open,
                &mut FailingWriter {
                    kind: io::ErrorKind::Other,
                },
            ),
            ExitCode::Presentation
        );
        assert!(unused_host.calls.is_empty());
        assert_eq!(open_calls(), 0);

        let mut human_host = host();
        let mut human_fake = FakeEcTransport::try_new(
            (0..4).map(|index| (SensorIndex::new(index).unwrap(), config(index))),
        )
        .unwrap();
        let mut human_output = Vec::new();
        assert_eq!(
            run_cli(
                ["status"],
                &mut human_host,
                || Ok(TransportThermalReadEc::new(&mut human_fake)),
                &mut human_output,
            ),
            ExitCode::Success
        );
        assert!(human_output.starts_with(b"status: supported\n"));
        assert_get_only(&human_fake);

        let mut json_host = host();
        let mut json_fake = FakeEcTransport::try_new(
            (0..4).map(|index| (SensorIndex::new(index).unwrap(), config(index))),
        )
        .unwrap();
        let mut json_output = Vec::new();
        assert_eq!(
            run_cli(
                ["status", "--json"],
                &mut json_host,
                || Ok(TransportThermalReadEc::new(&mut json_fake)),
                &mut json_output,
            ),
            ExitCode::Success
        );
        assert!(json_output.starts_with(b"{\"schema_version\":1"));
    }
}
