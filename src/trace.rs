//! Versioned, on-disk JSON Lines telemetry trace schema.

//! This is deliberately an on-disk model, not a serialization of the evolving
//! sampler, policy, or transaction domain types.  It retains the raw units a
//! later replay needs (nanoseconds, millidegrees Celsius, RPM, and Kelvin), so
//! replay never has to parse a human presentation string.

use std::fmt::Write;
use std::time::Duration;

use crate::config::Configuration;
use crate::cpu::CpuUtilizationDeltas;
use crate::sampler::{Availability, TelemetryIssue, TelemetrySample, TelemetryValidity};
use crate::status::push_json_string;

/// The only JSON Lines trace schema this release reads or writes.
pub const SCHEMA_VERSION: u32 = 1;
/// Bounded line size limits memory and parser work for untrusted trace input.
pub const MAX_RECORD_BYTES: usize = 16 * 1024;

/// Stable context repeated on every line so individual records remain useful.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceContext {
    pub platform: TracePlatformFingerprint,
    pub configuration_digest: ConfigurationDigest,
}

/// The persisted, raw platform fingerprint. It is intentionally independent
/// from the internal platform domain and omits the diagnostic EC report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TracePlatformFingerprint {
    pub sys_vendor: String,
    pub product_name: String,
    pub product_version: String,
    pub board_vendor: String,
    pub board_name: String,
    pub board_version: String,
    pub bios_vendor: String,
    pub bios_version: String,
    pub ec_build: String,
    pub ec_board_version: u32,
}

impl From<&crate::platform::PlatformFingerprint> for TracePlatformFingerprint {
    fn from(value: &crate::platform::PlatformFingerprint) -> Self {
        let fields = value.serialization_fields();
        Self {
            sys_vendor: fields[0].1.clone(),
            product_name: fields[1].1.clone(),
            product_version: fields[2].1.clone(),
            board_vendor: fields[3].1.clone(),
            board_name: fields[4].1.clone(),
            board_version: fields[5].1.clone(),
            bios_vendor: fields[6].1.clone(),
            bios_version: fields[7].1.clone(),
            ec_build: fields[8].1.clone(),
            ec_board_version: fields[9]
                .1
                .parse()
                .expect("platform board version is numeric"),
        }
    }
}

/// A deterministic identifier for configuration semantics consumed today.
///
/// It is FNV-1a over a length-delimited canonical tuple of configuration
/// version, baseline name, and profiles sorted by name with raw Kelvin
/// endpoints, followed by `stop_behavior`/`[policy]`'s fields when either is
/// present (Phase 4 Slice 4.1). It is an accidental-mismatch detector, not a
/// cryptographic integrity mechanism. Comments, whitespace, and table order
/// never affect it. A configuration with neither `stop_behavior` nor
/// `[policy]` gets the exact digest this type computed before Slice 4.1 --
/// every checked-in trace fixture's recorded `configuration_digest` stays
/// valid -- but once either is present, every field of both is folded in, so
/// replay's alternate-config detection can distinguish differing thresholds.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConfigurationDigest(String);

impl ConfigurationDigest {
    /// # Panics
    ///
    /// Never panics: when `configuration.policy()` is present,
    /// [`crate::config::validate`] already proved both of its durations fit
    /// `u64` nanoseconds before constructing it.
    #[must_use]
    pub fn from_configuration(configuration: &Configuration) -> Self {
        let mut canonical = Vec::new();
        put_field(&mut canonical, &configuration.version().to_le_bytes());
        put_field(
            &mut canonical,
            configuration.baseline_profile_name().as_bytes(),
        );
        let mut profiles: Vec<_> = configuration.profiles().iter().collect();
        profiles.sort_by(|left, right| left.0.cmp(&right.0));
        for (name, profile) in profiles {
            put_field(&mut canonical, name.as_bytes());
            put_field(&mut canonical, &profile.sensor().get().to_le_bytes());
            put_field(
                &mut canonical,
                &profile.fan_off_kelvin().get().to_le_bytes(),
            );
            put_field(
                &mut canonical,
                &profile.fan_max_kelvin().get().to_le_bytes(),
            );
        }
        // `stop_behavior`/`[policy]` are optional at whole-item granularity
        // (Phase 4 Slice 4.1's adjudicated design decision): when both are
        // absent, no extra field is appended below, so this is
        // byte-for-byte identical to the digest this function computed
        // before this slice -- every checked-in trace fixture's recorded
        // `configuration_digest` stays valid. When present, replay's
        // alternate-config detection must be able to distinguish differing
        // thresholds, so each field is folded in, in a fixed order, and
        // changing any one of them changes the digest.
        if let Some(stop_behavior) = configuration.stop_behavior() {
            put_field(&mut canonical, stop_behavior.as_str().as_bytes());
        }
        if let Some(policy) = configuration.policy() {
            let sample_interval_nanos = u64::try_from(policy.sample_interval().as_nanos())
                .expect("config::validate already proved this fits u64 nanoseconds");
            let minimum_boost_nanos = u64::try_from(policy.minimum_boost().as_nanos())
                .expect("config::validate already proved this fits u64 nanoseconds");
            put_field(&mut canonical, &sample_interval_nanos.to_le_bytes());
            put_field(
                &mut canonical,
                &policy.enter_cpu_percent().get().to_le_bytes(),
            );
            put_field(
                &mut canonical,
                &policy.enter_apu_rise_c_per_second().to_le_bytes(),
            );
            put_field(&mut canonical, &minimum_boost_nanos.to_le_bytes());
            put_field(
                &mut canonical,
                &policy.exit_cpu_percent().get().to_le_bytes(),
            );
            put_field(
                &mut canonical,
                &policy.exit_apu_below_c().get().to_le_bytes(),
            );
            put_field(&mut canonical, &policy.exit_valid_samples().to_le_bytes());
            put_field(
                &mut canonical,
                &policy.recovery_valid_samples().to_le_bytes(),
            );
            put_field(&mut canonical, policy.boost_profile_name().as_bytes());
        }
        Self(format!("fnv1a64:{:016x}", fnv1a64(&canonical)))
    }

    /// Parses only the explicit v1 digest representation.
    ///
    /// # Errors
    ///
    /// Returns [`TraceDecodeError::InvalidDigest`] for another algorithm,
    /// wrong length, or non-lowercase-hex representation.
    pub fn parse(value: &str) -> Result<Self, TraceDecodeError> {
        let Some(hex) = value.strip_prefix("fnv1a64:") else {
            return Err(TraceDecodeError::InvalidDigest);
        };
        if hex.len() != 16
            || !hex
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(TraceDecodeError::InvalidDigest);
        }
        Ok(Self(value.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn put_field(output: &mut Vec<u8>, value: &[u8]) {
    output.extend_from_slice(&(value.len() as u64).to_le_bytes());
    output.extend_from_slice(value);
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceAvailability {
    Present,
    Absent,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TracePowerState {
    pub ac: TraceAvailability,
    pub battery: TraceAvailability,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TraceCpuCore {
    pub logical_cpu: u32,
    pub utilization_percent: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TraceCpuUtilization {
    pub aggregate_percent: Option<f64>,
    /// Ordered by logical CPU, independent of the internal map implementation.
    pub cores: Vec<TraceCpuCore>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceApuTemperatureRise {
    pub delta_millidegrees: i64,
    pub elapsed_nanos: u64,
}

/// Stable, bounded schema-specific telemetry-invalidity record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceIssue {
    pub category: String,
    pub detail: String,
    pub context: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceValidity {
    /// Explicit validity flag; it must agree with the issue list.
    pub valid: bool,
    /// Empty only when `valid` is true. A non-empty list records every source issue.
    pub issues: Vec<TraceIssue>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TraceSample {
    pub context: TraceContext,
    pub monotonic_ns: u64,
    pub elapsed_ns: Option<u64>,
    pub age_ns: u64,
    pub temperatures_millicelsius: Option<[i64; 4]>,
    pub fan_actual_rpm: Option<u32>,
    pub fan_target_rpm: Option<u32>,
    pub cpu_utilization: Option<TraceCpuUtilization>,
    pub power: Option<TracePowerState>,
    pub apu_rise: Option<TraceApuTemperatureRise>,
    pub validity: TraceValidity,
}

/// Caller-owned mapping keeps trace stability separate from sampler internals.
pub trait TraceIssueMapper {
    /// # Errors
    ///
    /// Returns a conversion error when the caller cannot safely classify an
    /// internal issue into the stable on-disk schema.
    fn map_issue(&self, issue: &TelemetryIssue) -> Result<TraceIssue, TraceConversionError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceConversionError {
    DurationNanosecondsOverflow,
    NonFiniteCpuUtilization,
    TooManyIssues,
    IssueFieldTooLong,
    DuplicateCore,
}

const MAX_ISSUES: usize = 32;
const MAX_ISSUE_FIELD_BYTES: usize = 512;

impl TraceSample {
    /// Copies raw sampler values into the standalone v1 schema without display
    /// formatting or rounding. The mapper explicitly owns internal-error
    /// categorization, so evolving sampler errors do not silently alter disk data.
    ///
    /// # Errors
    ///
    /// Returns an error for duration nanosecond overflow, non-finite CPU data,
    /// or a mapper result exceeding the bounded issue schema.
    pub fn from_telemetry(
        context: TraceContext,
        sample: &TelemetrySample,
        mapper: &impl TraceIssueMapper,
    ) -> Result<Self, TraceConversionError> {
        let duration_ns = |duration: Duration| {
            u64::try_from(duration.as_nanos())
                .map_err(|_| TraceConversionError::DurationNanosecondsOverflow)
        };
        let cpu_utilization = sample
            .cpu_utilization()
            .map(copy_cpu_utilization)
            .transpose()?;
        let validity = match sample.validity() {
            TelemetryValidity::Valid => TraceValidity {
                valid: true,
                issues: Vec::new(),
            },
            TelemetryValidity::Invalid(issues) => {
                let issues = issues
                    .iter()
                    .map(|issue| mapper.map_issue(issue))
                    .collect::<Result<Vec<_>, _>>()?;
                validate_issues(&issues)?;
                TraceValidity {
                    valid: false,
                    issues,
                }
            }
        };
        Ok(Self {
            context,
            monotonic_ns: duration_ns(sample.timestamp().get())?,
            elapsed_ns: sample
                .elapsed()
                .map(|age| duration_ns(age.get()))
                .transpose()?,
            age_ns: duration_ns(sample.age().get())?,
            temperatures_millicelsius: sample
                .temperatures()
                .map(|values| values.map(crate::thermal::MilliCelsius::get)),
            fan_actual_rpm: sample.fan_actual().map(crate::telemetry::Rpm::get),
            fan_target_rpm: sample.fan_target().map(crate::telemetry::Rpm::get),
            cpu_utilization,
            power: sample.power().map(|power| TracePowerState {
                ac: trace_availability(power.ac()),
                battery: trace_availability(power.battery()),
            }),
            apu_rise: sample.apu_rise().map(|rise| TraceApuTemperatureRise {
                delta_millidegrees: rise.delta_millidegrees(),
                elapsed_nanos: rise.elapsed_nanos(),
            }),
            validity,
        })
    }
}

fn trace_availability(value: Availability) -> TraceAvailability {
    match value {
        Availability::Present => TraceAvailability::Present,
        Availability::Absent => TraceAvailability::Absent,
        Availability::Unknown => TraceAvailability::Unknown,
    }
}

fn copy_cpu_utilization(
    value: &CpuUtilizationDeltas,
) -> Result<TraceCpuUtilization, TraceConversionError> {
    let aggregate_percent = value
        .aggregate()
        .map(|cpu| copy_cpu_percent(cpu.get()))
        .transpose()?;
    let cores = value
        .cores()
        .iter()
        .map(|(logical_cpu, cpu)| {
            Ok(TraceCpuCore {
                logical_cpu: *logical_cpu,
                utilization_percent: copy_cpu_percent(cpu.get())?,
            })
        })
        .collect::<Result<Vec<_>, TraceConversionError>>()?;
    Ok(TraceCpuUtilization {
        aggregate_percent,
        cores,
    })
}

fn copy_cpu_percent(value: f64) -> Result<f64, TraceConversionError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(TraceConversionError::NonFiniteCpuUtilization)
    }
}

fn validate_issues(issues: &[TraceIssue]) -> Result<(), TraceConversionError> {
    if issues.len() > MAX_ISSUES {
        Err(TraceConversionError::TooManyIssues)
    } else if issues.iter().any(|issue| {
        issue.category.len() > MAX_ISSUE_FIELD_BYTES
            || issue.detail.len() > MAX_ISSUE_FIELD_BYTES
            || issue.context.len() > MAX_ISSUE_FIELD_BYTES
    }) {
        Err(TraceConversionError::IssueFieldTooLong)
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceDecision {
    pub context: TraceContext,
    pub monotonic_ns: u64,
    pub previous_state: String,
    pub next_state: String,
    pub desired_profile: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceAction {
    pub context: TraceContext,
    pub monotonic_ns: u64,
    pub sensor_index: u32,
    pub previous_fan_off_kelvin: u32,
    pub previous_fan_max_kelvin: u32,
    pub candidate_fan_off_kelvin: u32,
    pub candidate_fan_max_kelvin: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceError {
    pub context: TraceContext,
    pub monotonic_ns: u64,
    pub category: String,
    pub message: String,
}

/// A version-1 record. Future versions and record names reject explicitly.
#[derive(Debug, Clone, PartialEq)]
pub enum TraceRecord {
    Metadata(TraceContext),
    Sample(TraceSample),
    Decision(TraceDecision),
    ProposedAction(TraceAction),
    CompletedAction(TraceAction),
    Error(TraceError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceEncodeError {
    NonFiniteNumber,
    CpuUtilizationOutOfRange,
    RecordTooLarge,
    IssueTooLarge,
    InvalidCpuCores,
    InconsistentValidity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceDecodeError {
    EmptyTrace,
    BlankLine {
        line: usize,
    },
    RecordTooLarge {
        line: usize,
    },
    CpuUtilizationOutOfRange {
        line: usize,
        offset: usize,
    },
    UnsupportedSchemaVersion(u64),
    UnknownRecordType(String),
    InvalidDigest,
    InvalidSyntax {
        line: usize,
        offset: usize,
        detail: &'static str,
    },
}

/// Encodes one canonical JSON object without a line ending.
///
/// # Errors
///
/// Returns an error when a sample contains a number JSON cannot represent, a
/// CPU percentage outside the source domain, or an encoded record is too large
/// for the decoder to accept.
pub fn encode_record(record: &TraceRecord) -> Result<String, TraceEncodeError> {
    let mut output = String::new();
    output.push_str("{\"schema_version\":1,\"record_type\":");
    match record {
        TraceRecord::Metadata(context) => {
            push_json_string(&mut output, "metadata");
            push_context(&mut output, context);
        }
        TraceRecord::Sample(sample) => {
            validate_trace_sample(sample)?;
            push_json_string(&mut output, "sample");
            push_context(&mut output, &sample.context);
            write!(
                &mut output,
                ",\"monotonic_ns\":{},\"elapsed_ns\":",
                sample.monotonic_ns
            )
            .expect("string write");
            push_optional_u64(&mut output, sample.elapsed_ns);
            write!(
                &mut output,
                ",\"age_ns\":{},\"temperatures_millicelsius\":",
                sample.age_ns
            )
            .expect("string write");
            push_optional_temperatures(&mut output, sample.temperatures_millicelsius);
            output.push_str(",\"fan_actual_rpm\":");
            push_optional_u32(&mut output, sample.fan_actual_rpm);
            output.push_str(",\"fan_target_rpm\":");
            push_optional_u32(&mut output, sample.fan_target_rpm);
            output.push_str(",\"cpu_utilization\":");
            push_optional_cpu(&mut output, sample.cpu_utilization.as_ref());
            output.push_str(",\"power\":");
            push_optional_power(&mut output, sample.power);
            output.push_str(",\"apu_rise\":");
            push_optional_apu_rise(&mut output, sample.apu_rise);
            write!(
                &mut output,
                ",\"validity\":{{\"valid\":{},\"issues\":[",
                sample.validity.valid
            )
            .expect("string write");
            for (index, issue) in sample.validity.issues.iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                output.push_str("{\"category\":");
                push_json_string(&mut output, &issue.category);
                output.push_str(",\"detail\":");
                push_json_string(&mut output, &issue.detail);
                output.push_str(",\"context\":");
                push_json_string(&mut output, &issue.context);
                output.push('}');
            }
            output.push_str("]}");
        }
        TraceRecord::Decision(decision) => {
            push_json_string(&mut output, "decision");
            push_context(&mut output, &decision.context);
            write!(&mut output, ",\"monotonic_ns\":{}", decision.monotonic_ns)
                .expect("string write");
            for (key, value) in [
                ("previous_state", &decision.previous_state),
                ("next_state", &decision.next_state),
                ("desired_profile", &decision.desired_profile),
                ("reason", &decision.reason),
            ] {
                output.push_str(",\"");
                output.push_str(key);
                output.push_str("\":");
                push_json_string(&mut output, value);
            }
        }
        TraceRecord::ProposedAction(action) => {
            push_json_string(&mut output, "proposed_action");
            push_action(&mut output, action);
        }
        TraceRecord::CompletedAction(action) => {
            push_json_string(&mut output, "completed_action");
            push_action(&mut output, action);
        }
        TraceRecord::Error(error) => {
            push_json_string(&mut output, "error");
            push_context(&mut output, &error.context);
            write!(&mut output, ",\"monotonic_ns\":{}", error.monotonic_ns).expect("string write");
            output.push_str(",\"category\":");
            push_json_string(&mut output, &error.category);
            output.push_str(",\"message\":");
            push_json_string(&mut output, &error.message);
        }
    }
    output.push('}');
    if output.len() > MAX_RECORD_BYTES {
        Err(TraceEncodeError::RecordTooLarge)
    } else {
        Ok(output)
    }
}

/// Encodes canonical records, each with a terminating line feed.
///
/// # Errors
///
/// Returns an error if any record cannot be represented by JSON or decoded
/// back under the v1 record invariants.
pub fn encode_json_lines(records: &[TraceRecord]) -> Result<String, TraceEncodeError> {
    let mut output = String::new();
    for record in records {
        output.push_str(&encode_record(record)?);
        output.push('\n');
    }
    Ok(output)
}

fn push_context(output: &mut String, context: &TraceContext) {
    output.push_str(",\"platform\":{");
    let fields: [(&str, &str); 9] = [
        ("sys_vendor", &context.platform.sys_vendor),
        ("product_name", &context.platform.product_name),
        ("product_version", &context.platform.product_version),
        ("board_vendor", &context.platform.board_vendor),
        ("board_name", &context.platform.board_name),
        ("board_version", &context.platform.board_version),
        ("bios_vendor", &context.platform.bios_vendor),
        ("bios_version", &context.platform.bios_version),
        ("ec_build", &context.platform.ec_build),
    ];
    for (index, (name, value)) in fields.into_iter().enumerate() {
        if index != 0 {
            output.push(',');
        }
        output.push('"');
        output.push_str(name);
        output.push_str("\":");
        push_json_string(output, value);
    }
    write!(
        output,
        ",\"ec_board_version\":{}}},\"configuration_digest\":",
        context.platform.ec_board_version
    )
    .expect("string write");
    push_json_string(output, context.configuration_digest.as_str());
}

fn push_availability(output: &mut String, value: TraceAvailability) {
    push_json_string(
        output,
        match value {
            TraceAvailability::Present => "present",
            TraceAvailability::Absent => "absent",
            TraceAvailability::Unknown => "unknown",
        },
    );
}

fn push_optional_u64(output: &mut String, value: Option<u64>) {
    match value {
        Some(value) => write!(output, "{value}").expect("string write"),
        None => output.push_str("null"),
    }
}
fn push_optional_u32(output: &mut String, value: Option<u32>) {
    match value {
        Some(value) => write!(output, "{value}").expect("string write"),
        None => output.push_str("null"),
    }
}
fn push_optional_temperatures(output: &mut String, value: Option<[i64; 4]>) {
    match value {
        Some(values) => write!(
            output,
            "[{},{},{},{}]",
            values[0], values[1], values[2], values[3]
        )
        .expect("string write"),
        None => output.push_str("null"),
    }
}
fn push_optional_power(output: &mut String, value: Option<TracePowerState>) {
    match value {
        Some(value) => {
            output.push_str("{\"ac\":");
            push_availability(output, value.ac);
            output.push_str(",\"battery\":");
            push_availability(output, value.battery);
            output.push('}');
        }
        None => output.push_str("null"),
    }
}
fn push_optional_apu_rise(output: &mut String, value: Option<TraceApuTemperatureRise>) {
    match value {
        Some(value) => write!(
            output,
            "{{\"delta_millidegrees\":{},\"elapsed_nanos\":{}}}",
            value.delta_millidegrees, value.elapsed_nanos
        )
        .expect("string write"),
        None => output.push_str("null"),
    }
}
fn push_optional_cpu(output: &mut String, value: Option<&TraceCpuUtilization>) {
    let Some(value) = value else {
        output.push_str("null");
        return;
    };
    output.push_str("{\"aggregate_percent\":");
    match value.aggregate_percent {
        Some(value) => write!(output, "{value}").expect("string write"),
        None => output.push_str("null"),
    }
    output.push_str(",\"cores\":[");
    for (index, core) in value.cores.iter().enumerate() {
        if index != 0 {
            output.push(',');
        }
        write!(
            output,
            "{{\"logical_cpu\":{},\"utilization_percent\":{}}}",
            core.logical_cpu, core.utilization_percent
        )
        .expect("string write");
    }
    output.push_str("]}");
}

fn validate_trace_sample(sample: &TraceSample) -> Result<(), TraceEncodeError> {
    let finite = sample.cpu_utilization.as_ref().is_none_or(|cpu| {
        cpu.aggregate_percent.is_none_or(f64::is_finite)
            && cpu
                .cores
                .iter()
                .all(|core| core.utilization_percent.is_finite())
    });
    if !finite {
        return Err(TraceEncodeError::NonFiniteNumber);
    }
    if sample.cpu_utilization.as_ref().is_some_and(|cpu| {
        cpu.aggregate_percent
            .is_some_and(|value| !(0.0..=100.0).contains(&value))
            || cpu
                .cores
                .iter()
                .any(|core| !(0.0..=100.0).contains(&core.utilization_percent))
    }) {
        return Err(TraceEncodeError::CpuUtilizationOutOfRange);
    }
    if sample.validity.issues.len() > MAX_ISSUES
        || sample.validity.issues.iter().any(|issue| {
            issue.category.len() > MAX_ISSUE_FIELD_BYTES
                || issue.detail.len() > MAX_ISSUE_FIELD_BYTES
                || issue.context.len() > MAX_ISSUE_FIELD_BYTES
        })
    {
        return Err(TraceEncodeError::IssueTooLarge);
    }
    if sample.validity.valid != sample.validity.issues.is_empty() {
        return Err(TraceEncodeError::InconsistentValidity);
    }
    if sample.cpu_utilization.as_ref().is_some_and(|cpu| {
        cpu.cores
            .windows(2)
            .any(|pair| pair[0].logical_cpu >= pair[1].logical_cpu)
    }) {
        return Err(TraceEncodeError::InvalidCpuCores);
    }
    Ok(())
}

fn push_action(output: &mut String, action: &TraceAction) {
    push_context(output, &action.context);
    write!(output, ",\"monotonic_ns\":{},\"sensor_index\":{},\"previous_fan_off_kelvin\":{},\"previous_fan_max_kelvin\":{},\"candidate_fan_off_kelvin\":{},\"candidate_fan_max_kelvin\":{}", action.monotonic_ns, action.sensor_index, action.previous_fan_off_kelvin, action.previous_fan_max_kelvin, action.candidate_fan_off_kelvin, action.candidate_fan_max_kelvin).expect("string write");
}

/// Decodes strict v1 JSON Lines. Unknown, missing, duplicate, reordered, and
/// malformed fields reject rather than being ignored or normalized.
///
/// # Errors
///
/// Returns a structured [`TraceDecodeError`] for blank/oversized input,
/// unsupported schema or record names, malformed JSON, or a noncanonical
/// record shape.
pub fn decode_json_lines(input: &str) -> Result<Vec<TraceRecord>, TraceDecodeError> {
    let mut records = Vec::new();
    for (index, raw_line) in input.split_terminator('\n').enumerate() {
        let line = index + 1;
        let record_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if record_line.trim().is_empty() {
            return Err(TraceDecodeError::BlankLine { line });
        }
        if record_line.len() > MAX_RECORD_BYTES {
            return Err(TraceDecodeError::RecordTooLarge { line });
        }
        records.push(decode_record(record_line, line)?);
    }
    if records.is_empty() {
        return Err(TraceDecodeError::EmptyTrace);
    }
    Ok(records)
}

fn decode_record(input: &str, line: usize) -> Result<TraceRecord, TraceDecodeError> {
    let mut cursor = Cursor::new(input, line);
    cursor.open_object()?;
    cursor.field("schema_version")?;
    let version = cursor.u64()?;
    if version != u64::from(SCHEMA_VERSION) {
        return Err(TraceDecodeError::UnsupportedSchemaVersion(version));
    }
    cursor.comma_field("record_type")?;
    let kind = cursor.string()?;
    let record = match kind.as_str() {
        "metadata" => TraceRecord::Metadata(cursor.context()?),
        "sample" => TraceRecord::Sample(cursor.sample()?),
        "decision" => TraceRecord::Decision(cursor.decision()?),
        "proposed_action" => TraceRecord::ProposedAction(cursor.action()?),
        "completed_action" => TraceRecord::CompletedAction(cursor.action()?),
        "error" => TraceRecord::Error(cursor.trace_error()?),
        _ => return Err(TraceDecodeError::UnknownRecordType(kind)),
    };
    cursor.close_object()?;
    cursor.finish()?;
    Ok(record)
}

struct Cursor<'a> {
    input: &'a str,
    offset: usize,
    line: usize,
}
impl<'a> Cursor<'a> {
    fn new(input: &'a str, line: usize) -> Self {
        Self {
            input,
            offset: 0,
            line,
        }
    }
    fn error<T>(&self, detail: &'static str) -> Result<T, TraceDecodeError> {
        Err(TraceDecodeError::InvalidSyntax {
            line: self.line,
            offset: self.offset,
            detail,
        })
    }
    fn ws(&mut self) {
        while matches!(
            self.input.as_bytes().get(self.offset),
            Some(b' ' | b'\t' | b'\r' | b'\n')
        ) {
            self.offset += 1;
        }
    }
    fn byte(&mut self, expected: u8) -> Result<(), TraceDecodeError> {
        self.ws();
        if self.input.as_bytes().get(self.offset) == Some(&expected) {
            self.offset += 1;
            Ok(())
        } else {
            self.error("unexpected token")
        }
    }
    fn open_object(&mut self) -> Result<(), TraceDecodeError> {
        self.byte(b'{')
    }
    fn close_object(&mut self) -> Result<(), TraceDecodeError> {
        self.byte(b'}')
    }
    fn comma(&mut self) -> Result<(), TraceDecodeError> {
        self.byte(b',')
    }
    fn field(&mut self, expected: &str) -> Result<(), TraceDecodeError> {
        if self.string()? != expected {
            return self.error("unexpected, unknown, missing, duplicate, or reordered field");
        }
        self.byte(b':')
    }
    fn comma_field(&mut self, expected: &str) -> Result<(), TraceDecodeError> {
        self.comma()?;
        self.field(expected)
    }
    fn string(&mut self) -> Result<String, TraceDecodeError> {
        self.ws();
        if self.input.as_bytes().get(self.offset) != Some(&b'"') {
            return self.error("expected string");
        }
        self.offset += 1;
        let mut output = String::new();
        loop {
            let Some(byte) = self.input.as_bytes().get(self.offset).copied() else {
                return self.error("truncated string");
            };
            match byte {
                b'"' => {
                    self.offset += 1;
                    return Ok(output);
                }
                0..=31 => return self.error("unescaped control character"),
                b'\\' => {
                    self.offset += 1;
                    let Some(escape) = self.input.as_bytes().get(self.offset).copied() else {
                        return self.error("truncated escape");
                    };
                    self.offset += 1;
                    match escape {
                        b'"' => output.push('"'),
                        b'\\' => output.push('\\'),
                        b'/' => output.push('/'),
                        b'b' => output.push('\u{0008}'),
                        b'f' => output.push('\u{000c}'),
                        b'n' => output.push('\n'),
                        b'r' => output.push('\r'),
                        b't' => output.push('\t'),
                        b'u' => {
                            let code = self.hex4()?;
                            if (0xd800..=0xdfff).contains(&code) {
                                return self.error("surrogate escape");
                            }
                            output.push(
                                char::from_u32(code).expect("valid non-surrogate BMP scalar"),
                            );
                        }
                        _ => return self.error("unsupported escape"),
                    }
                }
                _ => {
                    let Some(character) = self.input[self.offset..].chars().next() else {
                        return self.error("invalid UTF-8 boundary");
                    };
                    output.push(character);
                    self.offset += character.len_utf8();
                }
            }
        }
    }
    fn hex4(&mut self) -> Result<u32, TraceDecodeError> {
        let start = self.offset;
        let end = start
            .checked_add(4)
            .ok_or(TraceDecodeError::InvalidSyntax {
                line: self.line,
                offset: self.offset,
                detail: "escape overflow",
            })?;
        let Some(hex) = self.input.get(start..end) else {
            return self.error("truncated unicode escape");
        };
        if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return self.error("invalid unicode escape");
        }
        self.offset = end;
        u32::from_str_radix(hex, 16).map_err(|_| TraceDecodeError::InvalidSyntax {
            line: self.line,
            offset: start,
            detail: "invalid unicode escape",
        })
    }
    fn number_token(&mut self) -> Result<&'a str, TraceDecodeError> {
        self.ws();
        let start = self.offset;
        while matches!(
            self.input.as_bytes().get(self.offset),
            Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
        ) {
            self.offset += 1;
        }
        if start == self.offset {
            return self.error("expected number");
        }
        Ok(&self.input[start..self.offset])
    }
    fn u64(&mut self) -> Result<u64, TraceDecodeError> {
        let offset = self.offset;
        let token = self.number_token()?;
        if !valid_integer(token, false) {
            return Err(TraceDecodeError::InvalidSyntax {
                line: self.line,
                offset,
                detail: "invalid unsigned integer",
            });
        }
        token.parse().map_err(|_| TraceDecodeError::InvalidSyntax {
            line: self.line,
            offset,
            detail: "unsigned integer overflow",
        })
    }
    fn i64(&mut self) -> Result<i64, TraceDecodeError> {
        let offset = self.offset;
        let token = self.number_token()?;
        if !valid_integer(token, true) {
            return Err(TraceDecodeError::InvalidSyntax {
                line: self.line,
                offset,
                detail: "invalid signed integer",
            });
        }
        token.parse().map_err(|_| TraceDecodeError::InvalidSyntax {
            line: self.line,
            offset,
            detail: "signed integer overflow",
        })
    }
    fn f64(&mut self) -> Result<f64, TraceDecodeError> {
        let offset = self.offset;
        let token = self.number_token()?;
        if !valid_json_number(token) {
            return Err(TraceDecodeError::InvalidSyntax {
                line: self.line,
                offset,
                detail: "invalid finite number",
            });
        }
        let value: f64 = token.parse().map_err(|_| TraceDecodeError::InvalidSyntax {
            line: self.line,
            offset,
            detail: "invalid finite number",
        })?;
        if !value.is_finite() {
            return Err(TraceDecodeError::InvalidSyntax {
                line: self.line,
                offset,
                detail: "non-finite number",
            });
        }
        Ok(value)
    }
    fn cpu_utilization_percent(&mut self) -> Result<f64, TraceDecodeError> {
        self.ws();
        let offset = self.offset;
        let value = self.f64()?;
        if !(0.0..=100.0).contains(&value) {
            return Err(TraceDecodeError::CpuUtilizationOutOfRange {
                line: self.line,
                offset,
            });
        }
        Ok(value)
    }
    fn null(&mut self) -> bool {
        self.ws();
        if self.input[self.offset..].starts_with("null") {
            self.offset += 4;
            true
        } else {
            false
        }
    }
    fn bool(&mut self) -> Result<bool, TraceDecodeError> {
        self.ws();
        for (literal, value) in [("true", true), ("false", false)] {
            if self.input[self.offset..].starts_with(literal) {
                self.offset += literal.len();
                return Ok(value);
            }
        }
        self.error("expected boolean")
    }
    fn context(&mut self) -> Result<TraceContext, TraceDecodeError> {
        self.comma_field("platform")?;
        self.open_object()?;
        let sys_vendor = self.named_string("sys_vendor", false)?;
        let product_name = self.named_string("product_name", true)?;
        let product_version = self.named_string("product_version", true)?;
        let board_vendor = self.named_string("board_vendor", true)?;
        let board_name = self.named_string("board_name", true)?;
        let board_version = self.named_string("board_version", true)?;
        let bios_vendor = self.named_string("bios_vendor", true)?;
        let bios_version = self.named_string("bios_version", true)?;
        let ec_build = self.named_string("ec_build", true)?;
        self.comma_field("ec_board_version")?;
        let ec_board_version = self.u64()?;
        let ec_board_version =
            u32::try_from(ec_board_version).map_err(|_| TraceDecodeError::InvalidSyntax {
                line: self.line,
                offset: self.offset,
                detail: "EC board version overflow",
            })?;
        self.close_object()?;
        self.comma_field("configuration_digest")?;
        let configuration_digest = ConfigurationDigest::parse(&self.string()?)?;
        Ok(TraceContext {
            platform: TracePlatformFingerprint {
                sys_vendor,
                product_name,
                product_version,
                board_vendor,
                board_name,
                board_version,
                bios_vendor,
                bios_version,
                ec_build,
                ec_board_version,
            },
            configuration_digest,
        })
    }
    fn named_string(&mut self, name: &str, comma: bool) -> Result<String, TraceDecodeError> {
        if comma {
            self.comma_field(name)?;
        } else {
            self.field(name)?;
        }
        self.string()
    }
    fn sample(&mut self) -> Result<TraceSample, TraceDecodeError> {
        let context = self.context()?;
        self.comma_field("monotonic_ns")?;
        let monotonic_ns = self.u64()?;
        self.comma_field("elapsed_ns")?;
        let elapsed_ns = self.optional_u64()?;
        self.comma_field("age_ns")?;
        let age_ns = self.u64()?;
        self.comma_field("temperatures_millicelsius")?;
        let temperatures_millicelsius = self.optional_i64_array4()?;
        self.comma_field("fan_actual_rpm")?;
        let fan_actual_rpm = self.optional_u32()?;
        self.comma_field("fan_target_rpm")?;
        let fan_target_rpm = self.optional_u32()?;
        self.comma_field("cpu_utilization")?;
        let cpu_utilization = self.optional_cpu()?;
        self.comma_field("power")?;
        let power = self.optional_power()?;
        self.comma_field("apu_rise")?;
        let apu_rise = self.optional_apu_rise()?;
        self.comma_field("validity")?;
        let validity = self.validity()?;
        Ok(TraceSample {
            context,
            monotonic_ns,
            elapsed_ns,
            age_ns,
            temperatures_millicelsius,
            fan_actual_rpm,
            fan_target_rpm,
            cpu_utilization,
            power,
            apu_rise,
            validity,
        })
    }
    fn decision(&mut self) -> Result<TraceDecision, TraceDecodeError> {
        let context = self.context()?;
        self.comma_field("monotonic_ns")?;
        let monotonic_ns = self.u64()?;
        let previous_state = self.named_string("previous_state", true)?;
        let next_state = self.named_string("next_state", true)?;
        let desired_profile = self.named_string("desired_profile", true)?;
        let reason = self.named_string("reason", true)?;
        Ok(TraceDecision {
            context,
            monotonic_ns,
            previous_state,
            next_state,
            desired_profile,
            reason,
        })
    }
    fn action(&mut self) -> Result<TraceAction, TraceDecodeError> {
        let context = self.context()?;
        self.comma_field("monotonic_ns")?;
        let monotonic_ns = self.u64()?;
        self.comma_field("sensor_index")?;
        let sensor_index = self.u32()?;
        self.comma_field("previous_fan_off_kelvin")?;
        let previous_fan_off_kelvin = self.u32()?;
        self.comma_field("previous_fan_max_kelvin")?;
        let previous_fan_max_kelvin = self.u32()?;
        self.comma_field("candidate_fan_off_kelvin")?;
        let candidate_fan_off_kelvin = self.u32()?;
        self.comma_field("candidate_fan_max_kelvin")?;
        let candidate_fan_max_kelvin = self.u32()?;
        Ok(TraceAction {
            context,
            monotonic_ns,
            sensor_index,
            previous_fan_off_kelvin,
            previous_fan_max_kelvin,
            candidate_fan_off_kelvin,
            candidate_fan_max_kelvin,
        })
    }
    fn trace_error(&mut self) -> Result<TraceError, TraceDecodeError> {
        let context = self.context()?;
        self.comma_field("monotonic_ns")?;
        let monotonic_ns = self.u64()?;
        let category = self.named_string("category", true)?;
        let message = self.named_string("message", true)?;
        Ok(TraceError {
            context,
            monotonic_ns,
            category,
            message,
        })
    }
    fn i64_array4(&mut self) -> Result<[i64; 4], TraceDecodeError> {
        self.byte(b'[')?;
        let a = self.i64()?;
        self.comma()?;
        let b = self.i64()?;
        self.comma()?;
        let c = self.i64()?;
        self.comma()?;
        let d = self.i64()?;
        self.byte(b']')?;
        Ok([a, b, c, d])
    }
    fn optional_u64(&mut self) -> Result<Option<u64>, TraceDecodeError> {
        if self.null() {
            Ok(None)
        } else {
            self.u64().map(Some)
        }
    }
    fn optional_u32(&mut self) -> Result<Option<u32>, TraceDecodeError> {
        if self.null() {
            Ok(None)
        } else {
            self.u32().map(Some)
        }
    }
    fn optional_i64_array4(&mut self) -> Result<Option<[i64; 4]>, TraceDecodeError> {
        if self.null() {
            Ok(None)
        } else {
            self.i64_array4().map(Some)
        }
    }
    fn optional_power(&mut self) -> Result<Option<TracePowerState>, TraceDecodeError> {
        if self.null() {
            return Ok(None);
        }
        self.open_object()?;
        self.field("ac")?;
        let ac = self.availability()?;
        self.comma_field("battery")?;
        let battery = self.availability()?;
        self.close_object()?;
        Ok(Some(TracePowerState { ac, battery }))
    }
    fn availability(&mut self) -> Result<TraceAvailability, TraceDecodeError> {
        match self.string()?.as_str() {
            "present" => Ok(TraceAvailability::Present),
            "absent" => Ok(TraceAvailability::Absent),
            "unknown" => Ok(TraceAvailability::Unknown),
            _ => self.error("unknown availability"),
        }
    }
    fn optional_apu_rise(&mut self) -> Result<Option<TraceApuTemperatureRise>, TraceDecodeError> {
        if self.null() {
            return Ok(None);
        }
        self.open_object()?;
        self.field("delta_millidegrees")?;
        let delta_millidegrees = self.i64()?;
        self.comma_field("elapsed_nanos")?;
        let elapsed_nanos = self.u64()?;
        self.close_object()?;
        Ok(Some(TraceApuTemperatureRise {
            delta_millidegrees,
            elapsed_nanos,
        }))
    }
    fn optional_cpu(&mut self) -> Result<Option<TraceCpuUtilization>, TraceDecodeError> {
        if self.null() {
            return Ok(None);
        }
        self.open_object()?;
        self.field("aggregate_percent")?;
        let aggregate_percent = if self.null() {
            None
        } else {
            Some(self.cpu_utilization_percent()?)
        };
        self.comma_field("cores")?;
        self.byte(b'[')?;
        let mut cores = Vec::new();
        if !self.peek(b']') {
            loop {
                if cores.len() == u16::MAX as usize {
                    return self.error("too many CPU cores");
                }
                self.open_object()?;
                self.field("logical_cpu")?;
                let logical_cpu = self.u32()?;
                self.comma_field("utilization_percent")?;
                let utilization_percent = self.cpu_utilization_percent()?;
                self.close_object()?;
                if cores
                    .last()
                    .is_some_and(|previous: &TraceCpuCore| previous.logical_cpu >= logical_cpu)
                {
                    return self.error("CPU cores must be strictly ordered");
                }
                cores.push(TraceCpuCore {
                    logical_cpu,
                    utilization_percent,
                });
                if self.peek(b']') {
                    break;
                }
                self.comma()?;
            }
        }
        self.byte(b']')?;
        self.close_object()?;
        Ok(Some(TraceCpuUtilization {
            aggregate_percent,
            cores,
        }))
    }
    fn validity(&mut self) -> Result<TraceValidity, TraceDecodeError> {
        self.open_object()?;
        self.field("valid")?;
        let valid = self.bool()?;
        self.comma_field("issues")?;
        self.byte(b'[')?;
        let mut issues = Vec::new();
        if !self.peek(b']') {
            loop {
                if issues.len() == MAX_ISSUES {
                    return self.error("too many telemetry issues");
                }
                self.open_object()?;
                self.field("category")?;
                let category = self.bounded_string()?;
                self.comma_field("detail")?;
                let detail = self.bounded_string()?;
                self.comma_field("context")?;
                let context = self.bounded_string()?;
                self.close_object()?;
                issues.push(TraceIssue {
                    category,
                    detail,
                    context,
                });
                if self.peek(b']') {
                    break;
                }
                self.comma()?;
            }
        }
        self.byte(b']')?;
        self.close_object()?;
        if valid != issues.is_empty() {
            return self.error("validity flag and issues disagree");
        }
        Ok(TraceValidity { valid, issues })
    }
    fn bounded_string(&mut self) -> Result<String, TraceDecodeError> {
        let value = self.string()?;
        if value.len() > MAX_ISSUE_FIELD_BYTES {
            return self.error("telemetry issue field too large");
        }
        Ok(value)
    }
    fn peek(&mut self, expected: u8) -> bool {
        self.ws();
        self.input.as_bytes().get(self.offset) == Some(&expected)
    }
    fn u32(&mut self) -> Result<u32, TraceDecodeError> {
        let value = self.u64()?;
        u32::try_from(value).map_err(|_| TraceDecodeError::InvalidSyntax {
            line: self.line,
            offset: self.offset,
            detail: "unsigned integer overflow",
        })
    }
    fn finish(&mut self) -> Result<(), TraceDecodeError> {
        self.ws();
        if self.offset == self.input.len() {
            Ok(())
        } else {
            self.error("trailing content")
        }
    }
}

fn valid_integer(value: &str, signed: bool) -> bool {
    let digits = if signed {
        value.strip_prefix('-').unwrap_or(value)
    } else {
        value
    };
    !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
}

fn valid_json_number(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut index = usize::from(bytes.first() == Some(&b'-'));
    if index == bytes.len() {
        return false;
    }
    if bytes[index] == b'0' {
        index += 1;
    } else if bytes[index].is_ascii_digit() && bytes[index] != b'0' {
        // Keep the first non-zero digit distinct from the following run.  This
        // is equivalent to ordinary increment for a bounded `&str` index, but
        // avoids an operator mutation that merely re-consumed that first digit
        // in the loop below.
        index = index.saturating_add(1);
        while matches!(bytes.get(index), Some(b'0'..=b'9')) {
            index += 1;
        }
    } else {
        return false;
    }
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let fraction_start = index;
        while matches!(bytes.get(index), Some(b'0'..=b'9')) {
            index += 1;
        }
        if index == fraction_start {
            return false;
        }
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        let exponent_start = index;
        while matches!(bytes.get(index), Some(b'0'..=b'9')) {
            index += 1;
        }
        if index == exponent_start {
            return false;
        }
    }
    index == bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    const FIXTURE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/trace-v1/");

    #[test]
    fn golden_v1_records_encode_and_decode_independently() {
        for fixture in [
            "metadata.jsonl",
            "sample.jsonl",
            "decision.jsonl",
            "proposed-action.jsonl",
            "completed-action.jsonl",
            "error.jsonl",
        ] {
            let input = std::fs::read_to_string(format!("{FIXTURE_DIR}{fixture}")).unwrap();
            let records = decode_json_lines(&input).unwrap();
            assert_eq!(records.len(), 1, "{fixture}");
            assert_eq!(encode_json_lines(&records).unwrap(), input, "{fixture}");
        }
    }

    #[test]
    fn rejects_schema_and_json_lines_boundaries_deliberately() {
        let metadata = include_str!("../tests/fixtures/trace-v1/metadata.jsonl");
        assert_eq!(
            decode_json_lines(&metadata.replacen("metadata", "future", 1)),
            Err(TraceDecodeError::UnknownRecordType("future".to_owned()))
        );
        assert_eq!(
            decode_json_lines(&metadata.replacen(
                "\"schema_version\":1",
                "\"schema_version\":2",
                1,
            )),
            Err(TraceDecodeError::UnsupportedSchemaVersion(2))
        );
        for (name, input) in [
            ("blank", "\n".to_owned()),
            (
                "missing field",
                metadata.replacen(
                    ",\"configuration_digest\":\"fnv1a64:0000000000000000\"",
                    "",
                    1,
                ),
            ),
            (
                "duplicate field",
                metadata.replacen(
                    "\"record_type\":\"metadata\",",
                    "\"record_type\":\"metadata\",\"record_type\":\"metadata\",",
                    1,
                ),
            ),
            (
                "unknown field",
                metadata.replacen("\"platform\":", "\"unknown\":", 1),
            ),
            ("truncated", metadata[..metadata.len() - 2].to_owned()),
            ("malformed", "{not json}".to_owned()),
            (
                "malformed number",
                include_str!("../tests/fixtures/trace-v1/sample.jsonl").replacen("20.25", "01", 1),
            ),
            (
                "oversized",
                format!("{}{}", " ".repeat(MAX_RECORD_BYTES), metadata),
            ),
        ] {
            assert!(decode_json_lines(&input).is_err(), "{name}");
        }
        assert!(decode_json_lines(metadata.trim_end_matches('\n')).is_ok());
    }

    #[test]
    fn records_that_refer_to_an_instant_require_raw_monotonic_nanoseconds() {
        let sample = include_str!("../tests/fixtures/trace-v1/sample.jsonl");
        let missing = sample.replacen("\"monotonic_ns\":1234567890,", "", 1);
        assert!(decode_json_lines(&missing).is_err());
    }

    #[test]
    fn sample_round_trip_preserves_simultaneous_ac_and_battery_presence() {
        let input = include_str!("../tests/fixtures/trace-v1/sample.jsonl").to_owned();
        assert_eq!(
            encode_json_lines(&decode_json_lines(&input).unwrap()).unwrap(),
            input
        );
    }

    #[test]
    fn strings_escape_exactly_and_raw_replay_values_are_not_display_strings() {
        let record = TraceRecord::Error(TraceError {
            context: test_context(),
            monotonic_ns: 7,
            category: "bad\n\"quote\"".to_owned(),
            message: "\\\u{0001}".to_owned(),
        });
        let encoded = encode_record(&record).unwrap();
        assert!(encoded.contains("bad\\n\\\"quote\\\""));
        assert!(encoded.contains("\\\\\\u0001"));

        let sample = TraceRecord::Sample(test_sample(20.25));
        let encoded = encode_record(&sample).unwrap();
        assert!(encoded.contains("\"temperatures_millicelsius\":[55125,51000,128000,80875]"));
        assert!(!encoded.contains("°C"));
        assert!(!encoded.contains("RPM"));
    }

    #[test]
    fn non_finite_numbers_cannot_be_encoded() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let record = TraceRecord::Sample(test_sample(value));
            assert_eq!(
                encode_record(&record),
                Err(TraceEncodeError::NonFiniteNumber)
            );
        }
    }

    #[test]
    fn cpu_finiteness_checks_each_optional_aggregate_and_core_independently() {
        for (aggregate_percent, cores) in [
            (None, vec![]),
            (Some(50.0), vec![]),
            (
                None,
                vec![TraceCpuCore {
                    logical_cpu: 0,
                    utilization_percent: 50.0,
                }],
            ),
            (
                Some(50.0),
                vec![TraceCpuCore {
                    logical_cpu: 0,
                    utilization_percent: 50.0,
                }],
            ),
        ] {
            let mut sample = test_sample(50.0);
            sample.cpu_utilization = Some(TraceCpuUtilization {
                aggregate_percent,
                cores,
            });
            assert!(encode_record(&TraceRecord::Sample(sample)).is_ok());
        }
        for (aggregate_percent, cores) in [
            (Some(f64::NAN), vec![]),
            (
                None,
                vec![TraceCpuCore {
                    logical_cpu: 0,
                    utilization_percent: f64::NAN,
                }],
            ),
            (
                Some(50.0),
                vec![TraceCpuCore {
                    logical_cpu: 0,
                    utilization_percent: f64::NAN,
                }],
            ),
            (
                Some(f64::NAN),
                vec![TraceCpuCore {
                    logical_cpu: 0,
                    utilization_percent: 50.0,
                }],
            ),
        ] {
            let mut sample = test_sample(50.0);
            sample.cpu_utilization = Some(TraceCpuUtilization {
                aggregate_percent,
                cores,
            });
            assert_eq!(
                encode_record(&TraceRecord::Sample(sample)),
                Err(TraceEncodeError::NonFiniteNumber)
            );
        }
    }

    #[test]
    fn encoder_keeps_json_lines_within_decoder_record_limit() {
        let empty_error = TraceError {
            context: test_context(),
            monotonic_ns: 7,
            category: "codec".to_owned(),
            message: String::new(),
        };
        let empty_length = encode_record(&TraceRecord::Error(empty_error.clone()))
            .unwrap()
            .len();
        let at_limit = TraceRecord::Error(TraceError {
            message: "x".repeat(MAX_RECORD_BYTES - empty_length),
            ..empty_error.clone()
        });
        let encoded_at_limit = encode_record(&at_limit).unwrap();
        assert_eq!(encoded_at_limit.len(), MAX_RECORD_BYTES);
        assert!(decode_json_lines(&encoded_at_limit).is_ok());

        let over_limit = TraceRecord::Error(TraceError {
            message: "x".repeat(MAX_RECORD_BYTES - empty_length + 1),
            ..empty_error
        });
        let oversized_result = encode_record(&over_limit);
        assert_eq!(oversized_result, Err(TraceEncodeError::RecordTooLarge));
        assert_eq!(
            encode_json_lines(&[at_limit, over_limit]),
            Err(TraceEncodeError::RecordTooLarge)
        );
    }

    #[test]
    fn cpu_utilization_percentages_stay_within_source_domain() {
        for (token, accepted) in [
            ("0", true),
            ("100", true),
            ("-0.0000000000000001", false),
            ("100.00000000000001", false),
        ] {
            let value = token.parse().unwrap();
            for field in ["aggregate", "core"] {
                let mut sample = test_sample(50.0);
                let cpu = sample.cpu_utilization.as_mut().unwrap();
                if field == "aggregate" {
                    cpu.aggregate_percent = Some(value);
                } else {
                    cpu.cores[0].utilization_percent = value;
                }
                let encoded = encode_record(&TraceRecord::Sample(sample));
                if accepted {
                    assert!(encoded.is_ok(), "encode {field} {token}");
                } else {
                    assert_eq!(
                        encoded,
                        Err(TraceEncodeError::CpuUtilizationOutOfRange),
                        "encode {field} {token}"
                    );
                }

                let fixture = include_str!("../tests/fixtures/trace-v1/sample.jsonl");
                let input = if field == "aggregate" {
                    fixture.replacen(
                        "\"aggregate_percent\":20.25",
                        &format!("\"aggregate_percent\":{token}"),
                        1,
                    )
                } else {
                    fixture.replacen(
                        "\"utilization_percent\":12.5",
                        &format!("\"utilization_percent\":{token}"),
                        1,
                    )
                };
                let decoded = decode_json_lines(&input);
                if accepted {
                    assert!(decoded.is_ok(), "decode {field} {token}");
                } else {
                    let out_of_range = matches!(
                        &decoded,
                        Err(TraceDecodeError::CpuUtilizationOutOfRange { .. })
                    );
                    assert!(out_of_range, "decode {field} {token}: {decoded:?}");
                }
            }
        }
    }

    #[test]
    fn complete_and_degraded_samples_preserve_raw_optional_values_and_issues() {
        let sample = fixture_sample();
        assert_eq!(
            decode_json_lines(include_str!("../tests/fixtures/trace-v1/sample.jsonl")),
            Ok(vec![TraceRecord::Sample(sample.clone())])
        );
        assert_eq!(sample.elapsed_ns, Some(1_000_000_000));
        assert_eq!(sample.age_ns, 1_000_000_000);
        assert_eq!(
            sample.apu_rise,
            Some(TraceApuTemperatureRise {
                delta_millidegrees: 4_125,
                elapsed_nanos: 1_000_000_000
            })
        );
        assert_eq!(
            sample.cpu_utilization.as_ref().unwrap().cores,
            vec![
                TraceCpuCore {
                    logical_cpu: 0,
                    utilization_percent: 12.5
                },
                TraceCpuCore {
                    logical_cpu: 4,
                    utilization_percent: 50.125
                },
            ]
        );
        assert_eq!(
            sample.power,
            Some(TracePowerState {
                ac: TraceAvailability::Present,
                battery: TraceAvailability::Present
            })
        );

        let epoch = crate::hwmon::SampleEpoch::new(7);
        let converted = crate::sampler::convert_observation(
            crate::sampler::RawObservation {
                epoch,
                sampled_at: crate::telemetry::MonotonicTime::new(std::time::Duration::from_nanos(
                    77,
                )),
                hwmon: crate::sampler::EpochValue {
                    epoch,
                    value: Err(crate::hwmon::HwmonError::CrosEcNotFound),
                },
                cpu: crate::sampler::EpochValue {
                    epoch,
                    value: Err(crate::sampler::CpuObservationError::Read {
                        path: "stat".into(),
                        kind: crate::host::ReadFailureKind::Missing,
                    }),
                },
                power: crate::sampler::EpochValue {
                    epoch,
                    value: Err(crate::sampler::PowerError::MissingAttribute {
                        path: "AC/online".into(),
                    }),
                },
            },
            None,
        );
        let degraded =
            TraceSample::from_telemetry(test_context(), &converted.sample, &TestIssueMapper)
                .unwrap();
        assert_eq!(degraded.temperatures_millicelsius, None);
        assert_eq!(degraded.fan_actual_rpm, None);
        assert_eq!(degraded.cpu_utilization, None);
        assert_eq!(degraded.power, None);
        assert_eq!(
            degraded.validity.issues,
            vec![
                TraceIssue {
                    category: "hwmon".into(),
                    detail: "unavailable".into(),
                    context: "cros_ec".into()
                },
                TraceIssue {
                    category: "cpu".into(),
                    detail: "unavailable".into(),
                    context: "stat".into()
                },
                TraceIssue {
                    category: "power".into(),
                    detail: "unavailable".into(),
                    context: "AC/online".into()
                },
            ]
        );
        let round_trip = decode_json_lines(
            &encode_json_lines(&[TraceRecord::Sample(degraded.clone())]).unwrap(),
        )
        .unwrap();
        assert_eq!(round_trip, vec![TraceRecord::Sample(degraded)]);
    }

    #[test]
    fn conversion_rejects_duration_overflow_without_rounding_or_panicking() {
        let epoch = crate::hwmon::SampleEpoch::new(1);
        let converted = crate::sampler::convert_observation(
            crate::sampler::RawObservation {
                epoch,
                sampled_at: crate::telemetry::MonotonicTime::new(std::time::Duration::MAX),
                hwmon: crate::sampler::EpochValue {
                    epoch,
                    value: Err(crate::hwmon::HwmonError::CrosEcNotFound),
                },
                cpu: crate::sampler::EpochValue {
                    epoch,
                    value: Err(crate::sampler::CpuObservationError::Read {
                        path: "stat".into(),
                        kind: crate::host::ReadFailureKind::Missing,
                    }),
                },
                power: crate::sampler::EpochValue {
                    epoch,
                    value: Err(crate::sampler::PowerError::MissingAttribute {
                        path: "AC/online".into(),
                    }),
                },
            },
            None,
        );
        assert_eq!(
            TraceSample::from_telemetry(test_context(), &converted.sample, &TestIssueMapper),
            Err(TraceConversionError::DurationNanosecondsOverflow)
        );
    }

    #[test]
    fn decoder_is_strict_about_optional_shape_and_sample_field_order() {
        let sample = include_str!("../tests/fixtures/trace-v1/sample.jsonl");
        for (name, input) in [
            (
                "optional number is string",
                sample.replacen(
                    "\"elapsed_ns\":1000000000",
                    "\"elapsed_ns\":\"1000000000\"",
                    1,
                ),
            ),
            (
                "optional array is empty",
                sample.replacen("[55125,51000,128000,80875]", "[]", 1),
            ),
            (
                "power loses battery",
                sample.replacen(",\"battery\":\"present\"", "", 1),
            ),
            (
                "reordered fields",
                sample.replacen(
                    "\"elapsed_ns\":1000000000,\"age_ns\":1000000000",
                    "\"age_ns\":1000000000,\"elapsed_ns\":1000000000",
                    1,
                ),
            ),
            (
                "duplicate field",
                sample.replacen(
                    "\"age_ns\":1000000000,",
                    "\"age_ns\":1000000000,\"age_ns\":1000000000,",
                    1,
                ),
            ),
            (
                "unknown field",
                sample.replacen(
                    "\"age_ns\":1000000000,",
                    "\"age_ns\":1000000000,\"unknown\":0,",
                    1,
                ),
            ),
            (
                "extra array value",
                sample.replacen(
                    "[55125,51000,128000,80875]",
                    "[55125,51000,128000,80875,1]",
                    1,
                ),
            ),
            (
                "u32 overflow",
                sample.replacen("\"logical_cpu\":0", "\"logical_cpu\":4294967296", 1),
            ),
            (
                "duplicate core",
                sample.replacen("\"logical_cpu\":4", "\"logical_cpu\":0", 1),
            ),
            (
                "validity flag disagrees with issues",
                sample.replacen("\"valid\":true", "\"valid\":false", 1),
            ),
        ] {
            assert!(decode_json_lines(&input).is_err(), "{name}");
        }
    }

    #[test]
    fn finite_number_and_string_grammar_cover_boundaries_and_rejections() {
        for token in ["0", "-0", "12", "-12.5", "1e3", "-2.5E-2", "0.0000001"] {
            let mut cursor = Cursor::new(token, 1);
            assert!(cursor.f64().unwrap().is_finite(), "{token}");
            assert!(cursor.finish().is_ok(), "{token}");
        }
        for token in [
            "01", "1.", ".1", "1e", "1e+", "+1", "NaN", "Infinity", "1e9999",
        ] {
            let mut cursor = Cursor::new(token, 1);
            assert!(cursor.f64().is_err(), "{token}");
        }
        for (encoded, decoded) in [
            (r#""\"\\\\\/\b\f\n\r\t\u0041""#, "\"\\\\/\u{8}\u{c}\n\r\tA"),
            (r#""plain""#, "plain"),
        ] {
            let mut cursor = Cursor::new(encoded, 1);
            assert_eq!(cursor.string().unwrap(), decoded);
            assert!(cursor.finish().is_ok());
        }
        for encoded in [
            r#""\x""#,
            r#""\u12""#,
            r#""\ud800""#,
            "\"line\nfeed\"",
            "\"truncated",
        ] {
            assert!(Cursor::new(encoded, 1).string().is_err(), "{encoded:?}");
        }
        for (token, signed) in [
            ("18446744073709551615", false),
            ("18446744073709551616", false),
            ("-9223372036854775808", true),
            ("-9223372036854775809", true),
        ] {
            let mut cursor = Cursor::new(token, 1);
            let result = if signed {
                cursor.i64().map(|_| ())
            } else {
                cursor.u64().map(|_| ())
            };
            assert_eq!(
                result.is_ok(),
                !token.ends_with('6') && !token.ends_with('9'),
                "{token}"
            );
        }
    }

    #[test]
    fn json_lines_framing_rejects_multiple_blank_and_oversized_records() {
        let metadata = include_str!("../tests/fixtures/trace-v1/metadata.jsonl");
        assert!(decode_json_lines(&format!("{metadata}{metadata}")).is_ok());
        for input in [
            format!("{metadata}\n"),
            format!("{}\n{}", "x".repeat(MAX_RECORD_BYTES + 1), metadata),
        ] {
            assert!(decode_json_lines(&input).is_err());
        }
    }

    #[test]
    fn configuration_digest_is_semantic_stable_and_formatting_insensitive() {
        let policy = crate::platform::direct_apu_profile_policy();
        let first = crate::config::load(
            "version = 1\nbaseline_profile = \"responsive\"\n[profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n",
            &policy,
        )
        .unwrap();
        let formatting_only = crate::config::load(
            "# comment\nversion=1\n\nbaseline_profile=\"responsive\"\n[profiles.responsive.apu]\nfan_off_c=55\nfan_max_c=85\n",
            &policy,
        )
        .unwrap();
        let changed = crate::config::load(
            "version=1\nbaseline_profile=\"responsive\"\n[profiles.responsive.apu]\nfan_off_c=54\nfan_max_c=85\n",
            &policy,
        )
        .unwrap();
        assert_eq!(
            ConfigurationDigest::from_configuration(&first),
            ConfigurationDigest::from_configuration(&formatting_only)
        );
        assert_ne!(
            ConfigurationDigest::from_configuration(&first),
            ConfigurationDigest::from_configuration(&changed)
        );
    }

    fn digest_test_policy() -> crate::platform::ProfilePolicy {
        crate::platform::direct_apu_profile_policy()
    }

    fn configuration_from(source: &str) -> Configuration {
        crate::config::load(source, &digest_test_policy()).unwrap()
    }

    /// Neither `stop_behavior` nor `[policy]`: the two profiles from design
    /// §15's example, matching `tests/fixtures/trace-v1/PROVENANCE.md`'s
    /// "Configuration used" text in shape (though not the exact six-line
    /// baseline-only text that fixture uses).
    fn policy_less_source() -> &'static str {
        "version = 1\nbaseline_profile = \"responsive\"\n\
         [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n\
         [profiles.boost.apu]\nfan_off_c = 50\nfan_max_c = 80\n"
    }

    fn stop_behavior_only_source() -> &'static str {
        "version = 1\nbaseline_profile = \"responsive\"\nstop_behavior = \"baseline\"\n\
         [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n\
         [profiles.boost.apu]\nfan_off_c = 50\nfan_max_c = 80\n"
    }

    /// A full, valid `[policy]` table (design §15 plus this slice's
    /// `boost_profile` amendment) and no `stop_behavior`.
    fn policy_only_source() -> String {
        "version = 1\nbaseline_profile = \"responsive\"\n\
         [profiles.responsive.apu]\nfan_off_c = 55\nfan_max_c = 85\n\
         [profiles.boost.apu]\nfan_off_c = 50\nfan_max_c = 80\n\
         [policy]\n\
         sample_interval_ms = 1000\n\
         enter_cpu_percent = 20.0\n\
         enter_apu_rise_c_per_second = 4.0\n\
         minimum_boost_seconds = 5\n\
         exit_cpu_percent = 10.0\n\
         exit_apu_below_c = 65\n\
         exit_valid_samples = 3\n\
         recovery_valid_samples = 2\n\
         boost_profile = \"boost\"\n"
            .to_owned()
    }

    #[test]
    fn provenance_six_line_configuration_digest_matches_the_checked_in_fixture_value() {
        // Verbatim `tests/fixtures/trace-v1/PROVENANCE.md` "Configuration
        // used" text; every checked-in v1 trace fixture's
        // `configuration_digest` embeds this exact value. Slice 4.1's
        // adjudicated design decision requires this exact digest to survive
        // folding `[policy]`/`stop_behavior` into the canonical tuple,
        // since this configuration has neither.
        let source = "version = 1\n\
                       baseline_profile = \"responsive\"\n\
                       \n\
                       [profiles.responsive.apu]\n\
                       fan_off_c = 55\n\
                       fan_max_c = 85\n";
        let configuration = configuration_from(source);
        assert_eq!(
            ConfigurationDigest::from_configuration(&configuration).as_str(),
            "fnv1a64:4a4f0cc5c17fd81d"
        );
    }

    #[test]
    fn stop_behavior_presence_changes_the_digest() {
        let without = configuration_from(policy_less_source());
        let with = configuration_from(stop_behavior_only_source());
        assert_ne!(
            ConfigurationDigest::from_configuration(&without),
            ConfigurationDigest::from_configuration(&with)
        );
    }

    #[test]
    fn policy_presence_changes_the_digest() {
        let without = configuration_from(policy_less_source());
        let with = configuration_from(&policy_only_source());
        assert_ne!(
            ConfigurationDigest::from_configuration(&without),
            ConfigurationDigest::from_configuration(&with)
        );
    }

    #[test]
    fn each_policy_field_change_changes_the_digest() {
        let base = configuration_from(&policy_only_source());
        let base_digest = ConfigurationDigest::from_configuration(&base);

        let changes = [
            ("sample_interval_ms = 1000", "sample_interval_ms = 2000"),
            ("enter_cpu_percent = 20.0", "enter_cpu_percent = 25.0"),
            (
                "enter_apu_rise_c_per_second = 4.0",
                "enter_apu_rise_c_per_second = 5.0",
            ),
            ("minimum_boost_seconds = 5", "minimum_boost_seconds = 6"),
            ("exit_cpu_percent = 10.0", "exit_cpu_percent = 9.0"),
            ("exit_apu_below_c = 65", "exit_apu_below_c = 64"),
            ("exit_valid_samples = 3", "exit_valid_samples = 4"),
            ("recovery_valid_samples = 2", "recovery_valid_samples = 3"),
            // `boost_profile` must still resolve to a declared profile at
            // least as aggressive as the baseline; `responsive` (the
            // baseline itself) qualifies trivially.
            (
                "boost_profile = \"boost\"",
                "boost_profile = \"responsive\"",
            ),
        ];
        for (from, to) in changes {
            let changed_source = policy_only_source().replace(from, to);
            assert_ne!(
                changed_source,
                policy_only_source(),
                "{from} not found in source"
            );
            let changed_configuration = configuration_from(&changed_source);
            assert_ne!(
                ConfigurationDigest::from_configuration(&changed_configuration),
                base_digest,
                "field change `{from}` -> `{to}` did not change the digest"
            );
        }
    }

    #[test]
    fn comment_and_ordering_changes_with_policy_present_do_not_change_the_digest() {
        let base = configuration_from(&policy_only_source());
        let reordered_and_commented = "# leading comment\n\
             baseline_profile = \"responsive\"\n\
             version = 1\n\
             \n\
             [profiles.boost.apu]\n\
             fan_max_c = 80  # trailing comment\n\
             fan_off_c = 50\n\
             \n\
             [profiles.responsive.apu]\n\
             fan_max_c = 85\n\
             fan_off_c = 55\n\
             \n\
             [policy]\n\
             boost_profile = \"boost\"\n\
             recovery_valid_samples = 2\n\
             exit_valid_samples = 3\n\
             exit_apu_below_c = 65\n\
             exit_cpu_percent = 10.0\n\
             minimum_boost_seconds = 5\n\
             enter_apu_rise_c_per_second = 4.0\n\
             enter_cpu_percent = 20.0\n\
             sample_interval_ms = 1000\n";
        let reordered = configuration_from(reordered_and_commented);
        assert_eq!(
            ConfigurationDigest::from_configuration(&base),
            ConfigurationDigest::from_configuration(&reordered)
        );
    }

    #[test]
    fn platform_fingerprint_conversion_and_digest_parser_are_exact() {
        let identity = crate::platform::PlatformIdentity {
            sys_vendor: "Framework".into(),
            product_name: "Laptop 13 (AMD Ryzen 7040Series)".into(),
            product_version: "A7".into(),
            board_vendor: "Framework".into(),
            board_name: "FRANMDCP07".into(),
            board_version: "A7".into(),
            bios_vendor: "INSYDE Corp.".into(),
            bios_version: "03.20".into(),
            ec_version: crate::platform::EcVersion::new(
                "e0a4f2".into(),
                10,
                "retained only outside traces".into(),
            ),
        };
        let fingerprint = crate::platform::PlatformFingerprint::from_identity(identity);
        assert_eq!(
            TracePlatformFingerprint::from(&fingerprint),
            test_context().platform
        );

        for (input, accepted) in [
            ("fnv1a64:0000000000000000", true),
            ("other:0000000000000000", false),
            ("fnv1a64:000000000000000", false),
            ("fnv1a64:000000000000000G", false),
            ("fnv1a64:000000000000000A", false),
        ] {
            let parsed = ConfigurationDigest::parse(input);
            assert_eq!(parsed.is_ok(), accepted, "{input}");
            if let Ok(digest) = parsed {
                assert_eq!(digest.as_str(), input);
            }
        }
    }

    #[test]
    fn optional_shapes_and_all_availabilities_round_trip_canonically() {
        let mut sample = test_sample(0.0);
        sample.elapsed_ns = None;
        sample.temperatures_millicelsius = None;
        sample.fan_actual_rpm = None;
        sample.fan_target_rpm = None;
        sample.cpu_utilization = Some(TraceCpuUtilization {
            aggregate_percent: None,
            cores: Vec::new(),
        });
        sample.apu_rise = None;
        for (ac, battery) in [
            (TraceAvailability::Present, TraceAvailability::Absent),
            (TraceAvailability::Absent, TraceAvailability::Unknown),
            (TraceAvailability::Unknown, TraceAvailability::Present),
        ] {
            sample.power = Some(TracePowerState { ac, battery });
            let record = TraceRecord::Sample(sample.clone());
            let encoded = encode_json_lines(std::slice::from_ref(&record)).unwrap();
            assert!(encoded.contains("\"elapsed_ns\":null"));
            assert!(encoded.contains("\"aggregate_percent\":null"));
            assert_eq!(decode_json_lines(&encoded), Ok(vec![record]));
        }
        sample.power = None;
        sample.cpu_utilization = None;
        let record = TraceRecord::Sample(sample);
        let encoded = encode_json_lines(std::slice::from_ref(&record)).unwrap();
        assert!(encoded.contains("\"power\":null"));
        assert!(encoded.contains("\"cpu_utilization\":null"));
        assert_eq!(decode_json_lines(&encoded), Ok(vec![record]));
    }

    #[test]
    fn encoder_rejects_each_sample_invariant_independently() {
        let mut too_many = test_sample(50.0);
        too_many.validity = TraceValidity {
            valid: false,
            issues: vec![
                TraceIssue {
                    category: "c".into(),
                    detail: "d".into(),
                    context: "x".into(),
                };
                MAX_ISSUES + 1
            ],
        };
        let mut field_too_long = test_sample(50.0);
        field_too_long.validity = TraceValidity {
            valid: false,
            issues: vec![TraceIssue {
                category: "x".repeat(MAX_ISSUE_FIELD_BYTES + 1),
                detail: "d".into(),
                context: "x".into(),
            }],
        };
        let mut inconsistent = test_sample(50.0);
        inconsistent.validity.valid = false;
        let mut unordered = test_sample(50.0);
        unordered.cpu_utilization.as_mut().unwrap().cores = vec![
            TraceCpuCore {
                logical_cpu: 2,
                utilization_percent: 10.0,
            },
            TraceCpuCore {
                logical_cpu: 1,
                utilization_percent: 20.0,
            },
        ];
        for (sample, expected) in [
            (too_many, TraceEncodeError::IssueTooLarge),
            (field_too_long, TraceEncodeError::IssueTooLarge),
            (inconsistent, TraceEncodeError::InconsistentValidity),
            (unordered, TraceEncodeError::InvalidCpuCores),
        ] {
            assert_eq!(encode_record(&TraceRecord::Sample(sample)), Err(expected));
        }
    }

    #[test]
    fn issue_bounds_hold_at_exact_limits_through_conversion_encoding_and_decoding() {
        assert_eq!(MAX_RECORD_BYTES, 16_384);

        let issue = TraceIssue {
            category: "category".into(),
            detail: "detail".into(),
            context: "context".into(),
        };
        let exact_count = vec![issue.clone(); MAX_ISSUES];
        assert_eq!(validate_issues(&exact_count), Ok(()));
        assert_eq!(
            validate_issues(&vec![issue.clone(); MAX_ISSUES + 1]),
            Err(TraceConversionError::TooManyIssues)
        );

        let mut exact_count_sample = test_sample(50.0);
        exact_count_sample.validity = TraceValidity {
            valid: false,
            issues: exact_count,
        };
        let encoded_count = encode_record(&TraceRecord::Sample(exact_count_sample)).unwrap();
        assert!(decode_json_lines(&encoded_count).is_ok());

        let mut over_count_sample = test_sample(50.0);
        over_count_sample.validity = TraceValidity {
            valid: false,
            issues: vec![issue; MAX_ISSUES + 1],
        };
        assert_eq!(
            encode_record(&TraceRecord::Sample(over_count_sample)),
            Err(TraceEncodeError::IssueTooLarge)
        );

        for field in ["category", "detail", "context"] {
            assert_issue_field_limit_through_paths(field);
        }
    }

    #[test]
    fn conversion_helpers_cover_all_error_variants_without_io() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                copy_cpu_percent(value),
                Err(TraceConversionError::NonFiniteCpuUtilization)
            );
        }
        assert_eq!(copy_cpu_percent(12.5), Ok(12.5));

        let issue = TraceIssue {
            category: "c".into(),
            detail: "d".into(),
            context: "x".into(),
        };
        assert_eq!(
            validate_issues(&vec![issue.clone(); MAX_ISSUES + 1]),
            Err(TraceConversionError::TooManyIssues)
        );
        assert_eq!(
            validate_issues(&[TraceIssue {
                detail: "d".repeat(MAX_ISSUE_FIELD_BYTES + 1),
                ..issue.clone()
            }]),
            Err(TraceConversionError::IssueFieldTooLong)
        );
        assert_eq!(validate_issues(&[issue]), Ok(()));

        let mapper = RejectingIssueMapper;
        let epoch = crate::hwmon::SampleEpoch::new(1);
        let converted = crate::sampler::convert_observation(
            unavailable_observation(epoch, std::time::Duration::from_nanos(1)),
            None,
        );
        assert_eq!(
            TraceSample::from_telemetry(test_context(), &converted.sample, &mapper),
            Err(TraceConversionError::DuplicateCore)
        );

        let epoch = crate::hwmon::SampleEpoch::new(1);
        let mapper = TestIssueMapper;
        for (issue, category, context) in [
            (
                TelemetryIssue::EpochMismatch {
                    source: "cpu",
                    expected: epoch,
                    actual: crate::hwmon::SampleEpoch::new(2),
                },
                "epoch",
                "sampling",
            ),
            (
                TelemetryIssue::CpuDelta(crate::cpu::CpuDeltaError::Aggregate(
                    crate::cpu::CpuCounterDeltaError::TotalDecreased {
                        previous: 2,
                        current: 1,
                    },
                )),
                "cpu_delta",
                "stat",
            ),
            (
                TelemetryIssue::Interval(crate::sampler::IntervalError::Zero),
                "interval",
                "monotonic",
            ),
        ] {
            assert_eq!(
                mapper.map_issue(&issue).unwrap(),
                TraceIssue {
                    category: category.into(),
                    detail: "unavailable".into(),
                    context: context.into(),
                }
            );
        }
    }

    #[test]
    fn valid_sampler_conversion_copies_raw_aggregate_core_power_and_rise_values() {
        let first = crate::sampler::convert_observation(
            valid_observation(
                crate::hwmon::SampleEpoch::new(1),
                10,
                80_000,
                crate::sampler::Availability::Present,
                crate::sampler::Availability::Present,
            ),
            None,
        )
        .sample;
        let second = crate::sampler::convert_observation(
            valid_observation(
                crate::hwmon::SampleEpoch::new(2),
                11,
                84_125,
                crate::sampler::Availability::Absent,
                crate::sampler::Availability::Unknown,
            ),
            Some(&first),
        )
        .sample;
        let trace = TraceSample::from_telemetry(test_context(), &second, &TestIssueMapper).unwrap();
        assert_eq!(
            trace.validity,
            TraceValidity {
                valid: true,
                issues: vec![]
            }
        );
        assert_eq!(trace.monotonic_ns, 11_000_000_000);
        assert_eq!(trace.elapsed_ns, Some(1_000_000_000));
        assert_eq!(trace.age_ns, 1_000_000_000);
        assert_eq!(trace.temperatures_millicelsius.unwrap()[3], 84_125);
        assert_eq!(trace.fan_actual_rpm, Some(2_100));
        assert_eq!(trace.fan_target_rpm, Some(3_000));
        assert_eq!(
            trace.power,
            Some(TracePowerState {
                ac: TraceAvailability::Absent,
                battery: TraceAvailability::Unknown,
            })
        );
        assert_eq!(
            trace.apu_rise,
            Some(TraceApuTemperatureRise {
                delta_millidegrees: 4_125,
                elapsed_nanos: 1_000_000_000,
            })
        );
        let cpu = trace.cpu_utilization.unwrap();
        assert_eq!(cpu.aggregate_percent, Some(66.666_666_666_666_66));
        assert_eq!(
            cpu.cores,
            vec![TraceCpuCore {
                logical_cpu: 0,
                utilization_percent: 66.666_666_666_666_66,
            }]
        );
        assert_eq!(
            trace_availability(crate::sampler::Availability::Present),
            TraceAvailability::Present
        );
    }

    #[test]
    fn cursor_grammar_reports_exact_line_offsets_for_boundary_tokens() {
        let mut whitespace = Cursor::new(" \t\r\ntrue", 7);
        assert_eq!(whitespace.bool(), Ok(true));
        assert_eq!(whitespace.offset, 8);
        assert!(whitespace.finish().is_ok());
        assert_eq!(Cursor::new("false", 7).bool(), Ok(false));
        assert!(Cursor::new("truth", 7).bool().is_err());
        assert!(Cursor::new("null", 7).null());
        assert!(!Cursor::new("nil", 7).null());

        for token in ["", "+1", "01", "1.0"] {
            assert!(Cursor::new(token, 7).u64().is_err(), "unsigned {token:?}");
        }
        for token in ["", "-", "+1", "-01", "1e0"] {
            assert!(Cursor::new(token, 7).i64().is_err(), "signed {token:?}");
        }
        assert!(Cursor::new("18446744073709551616", 7).u64().is_err());
        assert!(Cursor::new("-9223372036854775809", 7).i64().is_err());
        assert_eq!(Cursor::new("4294967295", 7).u32(), Ok(u32::MAX));
        assert!(Cursor::new("4294967296", 7).u32().is_err());

        for token in ["-", "00", "1.", "1e", "1e+", ".1"] {
            assert!(Cursor::new(token, 7).f64().is_err(), "number {token}");
        }
        assert!(Cursor::new("1e9999", 7).f64().is_err());
        assert!(Cursor::new("x", 7).number_token().is_err());
        assert!(Cursor::new("trailing", 7).finish().is_err());

        for encoded in [
            r#""\u0041""#,
            r#""\u12G4""#,
            r#""\u12""#,
            r#""\ud800""#,
            r#""\"#,
        ] {
            let result = Cursor::new(encoded, 7).string();
            assert_eq!(result.is_ok(), encoded == r#""\u0041""#, "{encoded}");
        }
        let mut overflow = Cursor::new("", 7);
        overflow.offset = usize::MAX;
        assert!(overflow.hex4().is_err());
    }

    #[test]
    fn cursor_helpers_advance_promptly_and_number_grammar_keeps_first_digits() {
        let mut whitespace = Cursor::new(" \t\r\n", 1);
        whitespace.ws();
        assert_eq!(whitespace.offset, 4);
        assert!(whitespace.finish().is_ok());

        for (encoded, decoded) in [(r#""a""#, "a"), (r#""\n""#, "\n")] {
            let mut cursor = Cursor::new(encoded, 1);
            assert_eq!(cursor.string(), Ok(decoded.into()));
            assert_eq!(cursor.offset, encoded.len());
            assert!(cursor.finish().is_ok());
        }

        let mut number = Cursor::new("-12.5e+3", 1);
        assert_eq!(number.number_token(), Ok("-12.5e+3"));
        assert_eq!(number.offset, "-12.5e+3".len());
        assert!(number.finish().is_ok());

        for token in ["1", "12", "-1", "12.5", "1e3", "-2.5E-2"] {
            assert!(valid_json_number(token), "{token}");
        }
        for token in ["", "-", "01", "1.", "1e", "1e+"] {
            assert!(!valid_json_number(token), "{token}");
        }
    }

    #[test]
    fn decoder_rejects_counts_bounds_and_reports_later_line_numbers() {
        let sample = include_str!("../tests/fixtures/trace-v1/sample.jsonl");
        let issues = std::iter::repeat_n(
            r#"{"category":"c","detail":"d","context":"x"}"#,
            MAX_ISSUES + 1,
        )
        .collect::<Vec<_>>()
        .join(",");
        let too_many_issues = sample.replacen(
            "\"valid\":true,\"issues\":[]",
            &format!("\"valid\":false,\"issues\":[{issues}]"),
            1,
        );
        let oversized_issue = sample.replacen(
            "\"valid\":true,\"issues\":[]",
            &format!(
                "\"valid\":false,\"issues\":[{{\"category\":\"{}\",\"detail\":\"d\",\"context\":\"x\"}}]",
                "x".repeat(MAX_ISSUE_FIELD_BYTES + 1)
            ),
            1,
        );
        for (name, input) in [
            ("too many issues", too_many_issues),
            ("oversized issue", oversized_issue),
            (
                "unknown availability",
                sample.replacen("\"ac\":\"present\"", "\"ac\":\"maybe\"", 1),
            ),
            (
                "EC board overflow",
                sample.replacen(
                    "\"ec_board_version\":10",
                    "\"ec_board_version\":4294967296",
                    1,
                ),
            ),
            ("trailing", format!("{}x", sample.trim_end())),
        ] {
            assert!(decode_json_lines(&input).is_err(), "{name}");
        }
        let metadata = include_str!("../tests/fixtures/trace-v1/metadata.jsonl");
        let second = metadata.replacen("\"schema_version\":1", "\"schema_version\":01", 1);
        assert!(matches!(
            decode_json_lines(&format!("{metadata}{second}")),
            Err(TraceDecodeError::InvalidSyntax { line: 2, .. })
        ));
        assert!(decode_json_lines(&metadata.replace('\n', "\r\n")).is_ok());
        assert_eq!(decode_json_lines(""), Err(TraceDecodeError::EmptyTrace));
    }

    fn test_context() -> TraceContext {
        TraceContext {
            platform: TracePlatformFingerprint {
                sys_vendor: "Framework".to_owned(),
                product_name: "Laptop 13 (AMD Ryzen 7040Series)".to_owned(),
                product_version: "A7".to_owned(),
                board_vendor: "Framework".to_owned(),
                board_name: "FRANMDCP07".to_owned(),
                board_version: "A7".to_owned(),
                bios_vendor: "INSYDE Corp.".to_owned(),
                bios_version: "03.20".to_owned(),
                ec_build: "e0a4f2".to_owned(),
                ec_board_version: 10,
            },
            configuration_digest: ConfigurationDigest::parse("fnv1a64:0000000000000000").unwrap(),
        }
    }

    fn test_sample(cpu: f64) -> TraceSample {
        TraceSample {
            context: test_context(),
            monotonic_ns: 1_234_567_890,
            elapsed_ns: Some(1_000_000_000),
            age_ns: 1_000_000_000,
            temperatures_millicelsius: Some([55_125, 51_000, 128_000, 80_875]),
            fan_actual_rpm: Some(4_426),
            fan_target_rpm: Some(6_135),
            cpu_utilization: Some(TraceCpuUtilization {
                aggregate_percent: Some(cpu),
                cores: vec![TraceCpuCore {
                    logical_cpu: 0,
                    utilization_percent: cpu,
                }],
            }),
            power: Some(TracePowerState {
                ac: TraceAvailability::Present,
                battery: TraceAvailability::Present,
            }),
            apu_rise: Some(TraceApuTemperatureRise {
                delta_millidegrees: 4_125,
                elapsed_nanos: 1_000_000_000,
            }),
            validity: TraceValidity {
                valid: true,
                issues: Vec::new(),
            },
        }
    }

    fn fixture_sample() -> TraceSample {
        let mut sample = test_sample(20.25);
        sample.cpu_utilization.as_mut().unwrap().cores = vec![
            TraceCpuCore {
                logical_cpu: 0,
                utilization_percent: 12.5,
            },
            TraceCpuCore {
                logical_cpu: 4,
                utilization_percent: 50.125,
            },
        ];
        sample
    }

    struct TestIssueMapper;
    impl TraceIssueMapper for TestIssueMapper {
        fn map_issue(&self, issue: &TelemetryIssue) -> Result<TraceIssue, TraceConversionError> {
            let (category, context) = match issue {
                TelemetryIssue::Hwmon(_) => ("hwmon", "cros_ec"),
                TelemetryIssue::Cpu(_) => ("cpu", "stat"),
                TelemetryIssue::Power(_) => ("power", "AC/online"),
                TelemetryIssue::EpochMismatch { .. } => ("epoch", "sampling"),
                TelemetryIssue::CpuDelta(_) => ("cpu_delta", "stat"),
                TelemetryIssue::Interval(_) => ("interval", "monotonic"),
            };
            Ok(TraceIssue {
                category: category.into(),
                detail: "unavailable".into(),
                context: context.into(),
            })
        }
    }

    struct RejectingIssueMapper;
    impl TraceIssueMapper for RejectingIssueMapper {
        fn map_issue(&self, _: &TelemetryIssue) -> Result<TraceIssue, TraceConversionError> {
            Err(TraceConversionError::DuplicateCore)
        }
    }

    struct FixedIssueMapper(TraceIssue);
    impl TraceIssueMapper for FixedIssueMapper {
        fn map_issue(&self, _: &TelemetryIssue) -> Result<TraceIssue, TraceConversionError> {
            Ok(self.0.clone())
        }
    }

    fn set_issue_field(issue: &mut TraceIssue, field: &str, value: String) {
        match field {
            "category" => issue.category = value,
            "detail" => issue.detail = value,
            "context" => issue.context = value,
            _ => unreachable!("test field is fixed"),
        }
    }

    fn assert_issue_field_limit_through_paths(field: &str) {
        let mut exact = TraceIssue {
            category: "c".into(),
            detail: "d".into(),
            context: "x".into(),
        };
        set_issue_field(&mut exact, field, "x".repeat(MAX_ISSUE_FIELD_BYTES));
        assert_eq!(validate_issues(&[exact.clone()]), Ok(()), "{field}");

        let mut exact_sample = test_sample(50.0);
        exact_sample.validity = TraceValidity {
            valid: false,
            issues: vec![exact.clone()],
        };
        let encoded = encode_record(&TraceRecord::Sample(exact_sample)).unwrap();
        assert!(decode_json_lines(&encoded).is_ok(), "{field}");

        let mut over = exact.clone();
        set_issue_field(&mut over, field, "x".repeat(MAX_ISSUE_FIELD_BYTES + 1));
        assert_eq!(
            validate_issues(&[over.clone()]),
            Err(TraceConversionError::IssueFieldTooLong),
            "{field}"
        );
        let mut over_sample = test_sample(50.0);
        over_sample.validity = TraceValidity {
            valid: false,
            issues: vec![over],
        };
        assert_eq!(
            encode_record(&TraceRecord::Sample(over_sample)),
            Err(TraceEncodeError::IssueTooLarge),
            "{field}"
        );
        assert!(
            decode_json_lines(&encoded.replacen(
                &"x".repeat(MAX_ISSUE_FIELD_BYTES),
                &"x".repeat(MAX_ISSUE_FIELD_BYTES + 1),
                1,
            ))
            .is_err(),
            "{field}"
        );

        let converted = crate::sampler::convert_observation(
            unavailable_observation(
                crate::hwmon::SampleEpoch::new(1),
                std::time::Duration::from_nanos(1),
            ),
            None,
        );
        let mapper = FixedIssueMapper(exact);
        assert!(
            TraceSample::from_telemetry(test_context(), &converted.sample, &mapper).is_ok(),
            "{field} exact conversion"
        );
        let mapper = FixedIssueMapper(TraceIssue {
            category: if field == "category" {
                "x".repeat(MAX_ISSUE_FIELD_BYTES + 1)
            } else {
                "c".into()
            },
            detail: if field == "detail" {
                "x".repeat(MAX_ISSUE_FIELD_BYTES + 1)
            } else {
                "d".into()
            },
            context: if field == "context" {
                "x".repeat(MAX_ISSUE_FIELD_BYTES + 1)
            } else {
                "x".into()
            },
        });
        assert_eq!(
            TraceSample::from_telemetry(test_context(), &converted.sample, &mapper),
            Err(TraceConversionError::IssueFieldTooLong),
            "{field} one-over conversion"
        );
    }

    fn unavailable_observation(
        epoch: crate::hwmon::SampleEpoch,
        timestamp: std::time::Duration,
    ) -> crate::sampler::RawObservation {
        crate::sampler::RawObservation {
            epoch,
            sampled_at: crate::telemetry::MonotonicTime::new(timestamp),
            hwmon: crate::sampler::EpochValue {
                epoch,
                value: Err(crate::hwmon::HwmonError::CrosEcNotFound),
            },
            cpu: crate::sampler::EpochValue {
                epoch,
                value: Err(crate::sampler::CpuObservationError::Read {
                    path: "stat".into(),
                    kind: crate::host::ReadFailureKind::Missing,
                }),
            },
            power: crate::sampler::EpochValue {
                epoch,
                value: Err(crate::sampler::PowerError::MissingAttribute {
                    path: "AC/online".into(),
                }),
            },
        }
    }

    struct FixtureReader {
        files: BTreeMap<PathBuf, String>,
    }
    impl FixtureReader {
        fn hwmon(apu_millidegrees: i64) -> Self {
            Self {
                files: [
                    ("hwmon9/name", "cros_ec\n".to_owned()),
                    ("hwmon9/temp1_label", "local_f75303@4d\n".to_owned()),
                    ("hwmon9/temp2_label", "cpu_f75303@4d\n".to_owned()),
                    ("hwmon9/temp3_label", "ddr_f75303@4d\n".to_owned()),
                    ("hwmon9/temp4_label", "cpu@4c\n".to_owned()),
                    ("hwmon9/temp1_input", "40000\n".to_owned()),
                    ("hwmon9/temp2_input", "50000\n".to_owned()),
                    ("hwmon9/temp3_input", "51000\n".to_owned()),
                    ("hwmon9/temp4_input", format!("{apu_millidegrees}\n")),
                    ("hwmon9/fan1_input", "2100\n".to_owned()),
                    ("hwmon9/fan1_target", "3000\n".to_owned()),
                ]
                .into_iter()
                .map(|(path, value)| (PathBuf::from(path), value))
                .collect(),
            }
        }
    }
    impl crate::host::RootedFileReader for FixtureReader {
        fn read_text(&self, path: &Path) -> Result<String, crate::host::ReadFailure> {
            self.files
                .get(path)
                .cloned()
                .ok_or(crate::host::ReadFailure {
                    path: path.to_owned(),
                    kind: crate::host::ReadFailureKind::Missing,
                })
        }

        fn list_names(&self, path: &Path) -> Result<Vec<String>, crate::host::ReadFailure> {
            let mut names = self
                .files
                .keys()
                .filter_map(|file| file.strip_prefix(path).ok())
                .filter_map(|remaining| remaining.components().next())
                .filter_map(|component| component.as_os_str().to_str())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            names.sort();
            names.dedup();
            Ok(names)
        }
    }

    fn valid_observation(
        epoch: crate::hwmon::SampleEpoch,
        seconds: u64,
        apu_millidegrees: i64,
        ac: crate::sampler::Availability,
        battery: crate::sampler::Availability,
    ) -> crate::sampler::RawObservation {
        let reader = FixtureReader::hwmon(apu_millidegrees);
        let device = crate::hwmon::discover_cros_ec(&reader).unwrap();
        let hwmon = crate::hwmon::read_sample(&reader, &device, epoch).unwrap();
        let total = seconds * 100;
        let cpu = crate::cpu::parse_proc_stat(
            format!(
                "cpu {total} 0 0 {}\ncpu0 {total} 0 0 {}\n",
                total / 2,
                total / 2
            )
            .as_bytes(),
        )
        .unwrap();
        crate::sampler::RawObservation {
            epoch,
            sampled_at: crate::telemetry::MonotonicTime::new(std::time::Duration::from_secs(
                seconds,
            )),
            hwmon: crate::sampler::EpochValue {
                epoch,
                value: Ok(hwmon),
            },
            cpu: crate::sampler::EpochValue {
                epoch,
                value: Ok(cpu),
            },
            power: crate::sampler::EpochValue {
                epoch,
                value: Ok(crate::sampler::PowerState::new(ac, battery)),
            },
        }
    }
}
