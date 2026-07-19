//! Shared decision explanation model used by live logs, replay, and
//! `framework-fanctl explain` (design §14/§17/§18, Slice 3.7).
//!
//! [`ExplainedReason`] is the one structured, typed representation of "why" a
//! decision, threshold comparison, dwell count, validity failure, or
//! proposed/completed action happened. It is intentionally independent from
//! [`crate::trace`]'s on-disk schema (mirroring the same separation
//! `trace.rs` itself keeps from the sampler/policy domain, and
//! [`crate::replay::ComputedDecision`]'s own separation from
//! [`crate::trace::TraceDecision`]) and from any future Phase 4 policy
//! reducer's internal state -- only [`format_human`]/[`encode_json_lines`]
//! ever turn one into text, so live logging, replay presentation, and
//! `framework-fanctl explain` cannot silently drift into three different
//! renderings of the same fact.
//!
//! Raw evaluated values and configured thresholds are always preserved as
//! typed numbers ([`crate::thermal::MilliCelsius`]/[`crate::thermal::Kelvin`]
//! wrapped in [`RawTemperature`]), never reconstructed from a formatted
//! display string -- the same discipline [`crate::trace::TraceSample`] and
//! [`crate::replay::ComputedDecision`] already apply to their own raw fields.
//!
//! Today, before Phase 4's pure policy reducer (design §14) exists, this
//! module's structured reason kinds are sourced three ways:
//!
//! - [`ThresholdComparison`] and [`DwellCounter`] are constructed only by
//!   this module's own tests, proving the shared formatter handles every
//!   kind consistently ahead of a real producer.
//! - [`ValidityFailure`] and the proposed/completed
//!   [`ExplainedReason::ProposedAction`]/[`ExplainedReason::CompletedAction`]
//!   variants are built directly from a recorded trace's own already-typed
//!   fields ([`crate::trace::TraceSample::validity`],
//!   [`crate::trace::TraceAction`]) by [`explain_records`], with no
//!   reparsing.
//! - A decision fact ([`ExplainedReason::Decision`]) is built either from a
//!   recorded [`crate::trace::TraceDecision`] (the "live" entry point,
//!   [`explain_recorded_decision`] -- the same struct a live daemon's own
//!   decision logging (design §18) would write) or a replay-computed
//!   [`crate::replay::ComputedDecision`] (the "replay-derived" entry point,
//!   [`explain_computed_decision`]). Both delegate to the identical
//!   [`Explanation`]/formatter path, so [`format_human`]/[`encode_json_lines`]
//!   produce byte-identical output for the same facts regardless of which
//!   one supplied them -- see this module's
//!   `explain_recorded_and_explain_computed_produce_byte_identical_output_for_equivalent_facts`
//!   test.
//!
//! [`explain_records`] reuses [`crate::replay::replay_records`] for every
//! structural trace validation (leading metadata, non-decreasing timestamps,
//! action consistency) rather than duplicating it, exactly as the parent
//! slice specification requires; [`ExplainError::Trace`] simply wraps
//! whatever [`crate::replay::ReplayError`] that validation already produces.
//!
//! Sensitive/unrelated platform data ([`crate::trace::TracePlatformFingerprint`]:
//! BIOS/board/EC identifiers) is excluded structurally, not by filtering: no
//! type in this module carries a [`crate::trace::TraceContext`] or
//! [`crate::trace::TracePlatformFingerprint`] field at all, mirroring
//! [`crate::replay::ComputedDecision`]'s own documented choice not to repeat
//! a full `TraceContext`. `explain_output_never_contains_platform_fingerprint_fields`
//! proves this directly over a full context-bearing trace.
//!
//! Incomplete context is rejected rather than inventing a reason:
//! [`explain_decision`] returns [`ExplainError::NoDecisionForSample`] when a
//! sample tick produced neither a recorded nor a computed decision, and
//! `explain`'s own CLI rejects a trace missing leading metadata or a
//! `--config` whose digest does not match the trace's own recorded digest
//! (mirroring [`crate::replay::ReplayError::MissingMetadata`]/
//! [`crate::replay::ReplayError::ConfigDigestMismatch`], but with no
//! alternate-configuration allowance: `explain` presents what actually
//! happened, not a what-if).
//!
//! This module has no import of `crate::ec`, `crate::transaction`, or
//! `crate::sampler`'s live observer, and no clock trait of any kind
//! (confirmed by source review of every `use` in this file, mirroring
//! `replay.rs`'s own established review style): every input is either a
//! caller-supplied structured value (tests, [`explain_decision`]) or an
//! already-decoded/replayed [`crate::trace::TraceRecord`]/
//! [`crate::replay::ComputedDecision`].

use std::fmt::{self, Write as _};
use std::io::{self, Write};

use crate::config;
use crate::platform::ProfilePolicy;
use crate::replay::{self, ComputedDecision, DecisionConsumer, ReplayError};
use crate::status::{ExitCode, push_json_string};
use crate::thermal::{Kelvin, MilliCelsius};
use crate::trace::{
    self, ConfigurationDigest, TraceAction, TraceDecision, TraceError as TraceErrorRecord,
    TraceIssue, TraceRecord, TraceSample,
};

/// This module's own versioned machine-output schema. Deliberately
/// independent from [`trace::SCHEMA_VERSION`]: `explain`'s presentation
/// schema evolves on its own, and a future trace schema version bump must
/// not silently bump this one too.
pub const SCHEMA_VERSION: u32 = 1;

/// Which side of a configured threshold a raw evaluated value fell on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComparisonDirection {
    AtOrAbove,
    Below,
}

impl fmt::Display for ComparisonDirection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::AtOrAbove => "at or above",
            Self::Below => "below",
        })
    }
}

/// A raw temperature value in whichever unit it was actually evaluated or
/// configured in, preserved exactly rather than converted for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawTemperature {
    MilliCelsius(MilliCelsius),
    Kelvin(Kelvin),
}

impl fmt::Display for RawTemperature {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MilliCelsius(value) => write!(formatter, "{value}"),
            Self::Kelvin(value) => write!(formatter, "{value}"),
        }
    }
}

/// One raw evaluated value compared against one raw configured threshold for
/// one sensor (design §14's "exact thresholds are configuration, not
/// compiled policy"). `sensor` mirrors [`crate::trace::TraceAction::sensor_index`]'s
/// raw `u32` representation rather than the internal
/// [`crate::thermal::SensorIndex`] domain type, matching this module's and
/// `trace.rs`'s shared convention of keeping on-disk/presentation shapes
/// independent of evolving internal domain types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThresholdComparison {
    pub sensor: u32,
    pub evaluated: RawTemperature,
    pub configured_threshold: RawTemperature,
    pub direction: ComparisonDirection,
}

impl fmt::Display for ThresholdComparison {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "sensor {} evaluated {} is {} configured threshold {}",
            self.sensor, self.evaluated, self.direction, self.configured_threshold
        )
    }
}

/// What a [`DwellCounter`] counts toward: design §14's three
/// consecutive-sample/duration dwell requirements. A closed set rather than
/// free text, so the shared formatter never depends on caller-supplied
/// wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DwellSubject {
    BoostMinimumDuration,
    LowLoadExit,
    DegradedRecovery,
}

impl fmt::Display for DwellSubject {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::BoostMinimumDuration => "boost minimum duration",
            Self::LowLoadExit => "low-load exit dwell",
            Self::DegradedRecovery => "degraded recovery",
        })
    }
}

/// A dwell/consecutive-sample counter's current progress toward its
/// configured requirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DwellCounter {
    pub subject: DwellSubject,
    pub current_count: u32,
    pub required_count: u32,
}

impl fmt::Display for DwellCounter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} {}/{} samples",
            self.subject, self.current_count, self.required_count
        )
    }
}

/// A structured telemetry-invalidity reason, reusing
/// [`crate::trace::TraceIssue`] directly rather than inventing a second
/// shape for the same information.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidityFailure {
    pub issue: TraceIssue,
}

impl fmt::Display for ValidityFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}: {} ({})",
            self.issue.category, self.issue.detail, self.issue.context
        )
    }
}

/// A sensor's previous and candidate fan-curve endpoints, common to both a
/// proposed and a completed action. [`ExplainedReason::ProposedAction`] and
/// [`ExplainedReason::CompletedAction`] keep proposed-vs-completed distinct
/// at the enum-variant level (mirroring
/// [`crate::trace::TraceRecord::ProposedAction`]/
/// [`crate::trace::TraceRecord::CompletedAction`]'s own convention) rather
/// than an easy-to-miss boolean field on one shared variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionReason {
    pub sensor: u32,
    pub previous_fan_off_kelvin: Kelvin,
    pub previous_fan_max_kelvin: Kelvin,
    pub candidate_fan_off_kelvin: Kelvin,
    pub candidate_fan_max_kelvin: Kelvin,
}

impl fmt::Display for ActionReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "sensor {} candidate {}/{} (was {}/{})",
            self.sensor,
            self.candidate_fan_off_kelvin,
            self.candidate_fan_max_kelvin,
            self.previous_fan_off_kelvin,
            self.previous_fan_max_kelvin
        )
    }
}

/// One structured reason contributing to an [`Explanation`]. This is the
/// single sum type [`format_human`]/[`encode_json_lines`] format
/// consistently, regardless of whether it came from a live decision, a
/// replayed one, or a recorded sample/action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExplainedReason {
    /// A recorded or computed decision transition and its own recorded
    /// reason text (Phase 3: `reason` is a plain string; a future Phase 4
    /// reducer may attach additional structured reasons -- threshold
    /// comparisons, dwell counters -- alongside this same variant without
    /// changing its shape).
    Decision {
        previous_state: String,
        next_state: String,
        desired_profile: String,
        reason: String,
    },
    Threshold(ThresholdComparison),
    Dwell(DwellCounter),
    Invalid(ValidityFailure),
    ProposedAction(ActionReason),
    CompletedAction(ActionReason),
}

impl fmt::Display for ExplainedReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decision {
                previous_state,
                next_state,
                desired_profile,
                reason,
            } => write!(
                formatter,
                "decision: {previous_state} -> {next_state} (desired profile: {desired_profile}) because {reason}"
            ),
            Self::Threshold(comparison) => write!(formatter, "threshold comparison: {comparison}"),
            Self::Dwell(counter) => write!(formatter, "dwell counter: {counter}"),
            Self::Invalid(failure) => write!(formatter, "validity failure: {failure}"),
            Self::ProposedAction(action) => write!(formatter, "proposed action: {action}"),
            Self::CompletedAction(action) => write!(formatter, "completed action: {action}"),
        }
    }
}

/// Every structured reason explaining what happened at one recorded or
/// replayed tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Explanation {
    pub monotonic_ns: u64,
    pub reasons: Vec<ExplainedReason>,
}

impl fmt::Display for Explanation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "{}ns:", self.monotonic_ns)?;
        for reason in &self.reasons {
            writeln!(formatter, "  {reason}")?;
        }
        Ok(())
    }
}

/// A complete, versioned sequence of [`Explanation`]s for one trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainedTrace {
    pub schema_version: u32,
    pub entries: Vec<Explanation>,
}

/// Builds the "live" entry point's [`Explanation`]: the exact struct a live
/// daemon's own decision logging (design §18) would write and later present.
#[must_use]
pub fn explain_recorded_decision(decision: &TraceDecision) -> Explanation {
    Explanation {
        monotonic_ns: decision.monotonic_ns,
        reasons: vec![ExplainedReason::Decision {
            previous_state: decision.previous_state.clone(),
            next_state: decision.next_state.clone(),
            desired_profile: decision.desired_profile.clone(),
            reason: decision.reason.clone(),
        }],
    }
}

/// Builds the "replay-derived" entry point's [`Explanation`], from a
/// [`crate::replay::DecisionConsumer`]-computed decision that was never
/// itself recorded.
#[must_use]
pub fn explain_computed_decision(decision: &ComputedDecision) -> Explanation {
    Explanation {
        monotonic_ns: decision.monotonic_ns,
        reasons: vec![ExplainedReason::Decision {
            previous_state: decision.previous_state.clone(),
            next_state: decision.next_state.clone(),
            desired_profile: decision.desired_profile.clone(),
            reason: decision.reason.clone(),
        }],
    }
}

/// Explains one sample tick's decision, preferring a recorded fact over a
/// computed one when (unusually) both exist.
///
/// # Errors
///
/// Returns [`ExplainError::NoDecisionForSample`] rather than inventing a
/// reason when neither a recorded nor a computed decision exists for this
/// tick.
pub fn explain_decision(
    monotonic_ns: u64,
    recorded: Option<&TraceDecision>,
    computed: Option<&ComputedDecision>,
) -> Result<Explanation, ExplainError> {
    match (recorded, computed) {
        (Some(decision), _) => Ok(explain_recorded_decision(decision)),
        (None, Some(decision)) => Ok(explain_computed_decision(decision)),
        (None, None) => Err(ExplainError::NoDecisionForSample { monotonic_ns }),
    }
}

/// Explains one sample's recorded validity issues, directly from
/// [`crate::trace::TraceSample::validity`] with no reparsing. Returns
/// [`None`] for an already-valid sample: a healthy tick has nothing to
/// explain, which is not the same as an incomplete-context rejection.
#[must_use]
pub fn explain_validity(sample: &TraceSample) -> Option<Explanation> {
    if sample.validity.issues.is_empty() {
        return None;
    }
    Some(Explanation {
        monotonic_ns: sample.monotonic_ns,
        reasons: sample
            .validity
            .issues
            .iter()
            .cloned()
            .map(|issue| ExplainedReason::Invalid(ValidityFailure { issue }))
            .collect(),
    })
}

fn action_reason(action: &TraceAction) -> ActionReason {
    ActionReason {
        sensor: action.sensor_index,
        previous_fan_off_kelvin: Kelvin::new(action.previous_fan_off_kelvin),
        previous_fan_max_kelvin: Kelvin::new(action.previous_fan_max_kelvin),
        candidate_fan_off_kelvin: Kelvin::new(action.candidate_fan_off_kelvin),
        candidate_fan_max_kelvin: Kelvin::new(action.candidate_fan_max_kelvin),
    }
}

/// Explains one recorded proposed action, directly from
/// [`crate::trace::TraceAction`]'s already-typed fields.
#[must_use]
pub fn explain_proposed_action(action: &TraceAction) -> Explanation {
    Explanation {
        monotonic_ns: action.monotonic_ns,
        reasons: vec![ExplainedReason::ProposedAction(action_reason(action))],
    }
}

/// Explains one recorded completed action, directly from
/// [`crate::trace::TraceAction`]'s already-typed fields.
#[must_use]
pub fn explain_completed_action(action: &TraceAction) -> Explanation {
    Explanation {
        monotonic_ns: action.monotonic_ns,
        reasons: vec![ExplainedReason::CompletedAction(action_reason(action))],
    }
}

/// A recorded [`crate::trace::TraceError`] is presented as a validity
/// failure: it is the closest existing structured issue shape
/// (category/detail), and reusing it avoids inventing a sixth reason kind
/// for what is, in every trace this crate produces, already "something made
/// this tick invalid." `context` is left empty since `TraceError` carries no
/// separate context field to preserve.
fn explain_trace_error(error: &TraceErrorRecord) -> Explanation {
    Explanation {
        monotonic_ns: error.monotonic_ns,
        reasons: vec![ExplainedReason::Invalid(ValidityFailure {
            issue: TraceIssue {
                category: error.category.clone(),
                detail: error.message.clone(),
                context: String::new(),
            },
        })],
    }
}

fn explain_replay_record(record: &replay::ReplayRecord) -> Vec<Explanation> {
    match record {
        replay::ReplayRecord::Recorded(TraceRecord::Metadata(_)) => Vec::new(),
        replay::ReplayRecord::Recorded(TraceRecord::Sample(sample)) => {
            explain_validity(sample).into_iter().collect()
        }
        replay::ReplayRecord::Recorded(TraceRecord::Decision(decision)) => {
            vec![explain_recorded_decision(decision)]
        }
        replay::ReplayRecord::Recorded(TraceRecord::ProposedAction(action)) => {
            vec![explain_proposed_action(action)]
        }
        replay::ReplayRecord::Recorded(TraceRecord::CompletedAction(action)) => {
            vec![explain_completed_action(action)]
        }
        replay::ReplayRecord::Recorded(TraceRecord::Error(error)) => {
            vec![explain_trace_error(error)]
        }
        replay::ReplayRecord::Computed(decision) => vec![explain_computed_decision(decision)],
    }
}

/// Why `explain` stopped before producing a complete [`ExplainedTrace`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExplainError {
    /// The trace input itself failed replay's own structural validation
    /// ([`crate::replay::replay_records`]/[`crate::replay::ReplayError`]),
    /// reused here rather than duplicated.
    Trace(ReplayError),
    /// An explicitly supplied `--config` validated to a
    /// [`ConfigurationDigest`] that differs from the trace's own recorded
    /// digest. Unlike `replay`, `explain` has no alternate-configuration
    /// allowance: it presents what actually happened, not a what-if.
    ConfigDigestMismatch,
    /// A sample tick produced neither a recorded [`TraceDecision`] nor a
    /// computed [`ComputedDecision`]: there is no decision fact to explain,
    /// so this is rejected rather than inventing a placeholder reason.
    NoDecisionForSample { monotonic_ns: u64 },
}

impl fmt::Display for ExplainError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Trace(error) => write!(formatter, "{error}"),
            Self::ConfigDigestMismatch => formatter.write_str(
                "configuration digest does not match the trace's recorded configuration",
            ),
            Self::NoDecisionForSample { monotonic_ns } => write!(
                formatter,
                "sample at {monotonic_ns}ns has no recorded or computed decision to explain"
            ),
        }
    }
}

/// Explains an already-decoded, already-validated (by
/// [`crate::replay::replay_records`]) set of trace records.
///
/// # Errors
///
/// Returns [`ExplainError::Trace`] for any structural violation
/// [`crate::replay::replay_records`] itself would reject.
pub fn explain_records(
    records: &[TraceRecord],
    consumer: &mut impl DecisionConsumer,
) -> Result<ExplainedTrace, ExplainError> {
    let replay_output =
        replay::replay_records(records, consumer, false).map_err(ExplainError::Trace)?;
    Ok(ExplainedTrace {
        schema_version: SCHEMA_VERSION,
        entries: replay_output
            .records
            .iter()
            .flat_map(explain_replay_record)
            .collect(),
    })
}

/// Decodes `input` as a v1 trace, then explains it exactly like
/// [`explain_records`]. Reuses [`trace::decode_json_lines`]; never reads a
/// file, clock, or EC device itself.
///
/// # Errors
///
/// Returns [`ExplainError::Trace`] for a malformed trace, or any
/// [`explain_records`] error for a structurally invalid one.
pub fn explain_trace(
    input: &str,
    consumer: &mut impl DecisionConsumer,
) -> Result<ExplainedTrace, ExplainError> {
    let records = trace::decode_json_lines(input)
        .map_err(|error| ExplainError::Trace(ReplayError::Decode(error)))?;
    explain_records(&records, consumer)
}

/// Formats concise, stable human-readable explanation text.
#[must_use]
pub fn format_human(trace: &ExplainedTrace) -> String {
    let mut output = String::new();
    writeln!(output, "explain: schema_version={}", trace.schema_version).expect("string write");
    if trace.entries.is_empty() {
        output.push_str("(no explainable decisions, actions, or validity failures)\n");
    }
    for entry in &trace.entries {
        write!(output, "{entry}").expect("string write");
    }
    output
}

fn push_raw_temperature_json(output: &mut String, value: &RawTemperature) {
    match value {
        RawTemperature::MilliCelsius(value) => write!(
            output,
            "{{\"unit\":\"millicelsius\",\"value\":{}}}",
            value.get()
        )
        .expect("string write"),
        RawTemperature::Kelvin(value) => {
            write!(output, "{{\"unit\":\"kelvin\",\"value\":{}}}", value.get())
                .expect("string write");
        }
    }
}

fn push_action_reason_fields(output: &mut String, action: &ActionReason) {
    write!(
        output,
        "\"sensor\":{},\"previous_fan_off_kelvin\":{},\"previous_fan_max_kelvin\":{},\"candidate_fan_off_kelvin\":{},\"candidate_fan_max_kelvin\":{}",
        action.sensor,
        action.previous_fan_off_kelvin.get(),
        action.previous_fan_max_kelvin.get(),
        action.candidate_fan_off_kelvin.get(),
        action.candidate_fan_max_kelvin.get()
    )
    .expect("string write");
}

fn push_reason_json(output: &mut String, reason: &ExplainedReason) {
    match reason {
        ExplainedReason::Decision {
            previous_state,
            next_state,
            desired_profile,
            reason,
        } => {
            output.push_str("{\"kind\":\"decision\",\"previous_state\":");
            push_json_string(output, previous_state);
            output.push_str(",\"next_state\":");
            push_json_string(output, next_state);
            output.push_str(",\"desired_profile\":");
            push_json_string(output, desired_profile);
            output.push_str(",\"reason\":");
            push_json_string(output, reason);
            output.push('}');
        }
        ExplainedReason::Threshold(comparison) => {
            write!(
                output,
                "{{\"kind\":\"threshold_comparison\",\"sensor\":{},\"evaluated\":",
                comparison.sensor
            )
            .expect("string write");
            push_raw_temperature_json(output, &comparison.evaluated);
            output.push_str(",\"configured_threshold\":");
            push_raw_temperature_json(output, &comparison.configured_threshold);
            write!(
                output,
                ",\"direction\":\"{}\"}}",
                match comparison.direction {
                    ComparisonDirection::AtOrAbove => "at_or_above",
                    ComparisonDirection::Below => "below",
                }
            )
            .expect("string write");
        }
        ExplainedReason::Dwell(counter) => {
            output.push_str("{\"kind\":\"dwell_counter\",\"subject\":\"");
            output.push_str(match counter.subject {
                DwellSubject::BoostMinimumDuration => "boost_minimum_duration",
                DwellSubject::LowLoadExit => "low_load_exit",
                DwellSubject::DegradedRecovery => "degraded_recovery",
            });
            write!(
                output,
                "\",\"current_count\":{},\"required_count\":{}}}",
                counter.current_count, counter.required_count
            )
            .expect("string write");
        }
        ExplainedReason::Invalid(failure) => {
            output.push_str("{\"kind\":\"validity_failure\",\"category\":");
            push_json_string(output, &failure.issue.category);
            output.push_str(",\"detail\":");
            push_json_string(output, &failure.issue.detail);
            output.push_str(",\"context\":");
            push_json_string(output, &failure.issue.context);
            output.push('}');
        }
        ExplainedReason::ProposedAction(action) => {
            output.push_str("{\"kind\":\"proposed_action\",");
            push_action_reason_fields(output, action);
            output.push('}');
        }
        ExplainedReason::CompletedAction(action) => {
            output.push_str("{\"kind\":\"completed_action\",");
            push_action_reason_fields(output, action);
            output.push('}');
        }
    }
}

fn push_explanation_json(output: &mut String, schema_version: u32, explanation: &Explanation) {
    write!(
        output,
        "{{\"schema_version\":{schema_version},\"record_type\":\"explanation\",\"monotonic_ns\":{},\"reasons\":[",
        explanation.monotonic_ns
    )
    .expect("string write");
    for (index, reason) in explanation.reasons.iter().enumerate() {
        if index != 0 {
            output.push(',');
        }
        push_reason_json(output, reason);
    }
    output.push_str("]}\n");
}

/// Encodes deterministic, versioned JSON Lines explanation output.
#[must_use]
pub fn encode_json_lines(trace: &ExplainedTrace) -> String {
    let mut text = String::new();
    writeln!(
        text,
        "{{\"schema_version\":{},\"record_type\":\"explain_header\"}}",
        trace.schema_version
    )
    .expect("string write");
    for entry in &trace.entries {
        push_explanation_json(&mut text, trace.schema_version, entry);
    }
    text
}

fn io_error_code(error: &io::Error) -> ExitCode {
    if error.kind() == io::ErrorKind::PermissionDenied {
        ExitCode::Permission
    } else {
        ExitCode::Transport
    }
}

fn explain_error_code(error: &ExplainError) -> ExitCode {
    match error {
        ExplainError::Trace(_)
        | ExplainError::ConfigDigestMismatch
        | ExplainError::NoDecisionForSample { .. } => ExitCode::Verification,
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
        "usage: framework-fanctl explain INPUT.jsonl [--config FILE] [--json]\n",
        ExitCode::Usage,
    )
}

struct ExplainArguments {
    input: String,
    config: Option<String>,
    json: bool,
}

/// Parses the fixed `explain INPUT.jsonl [--config FILE] [--json]` argument
/// shape (design §16, amended for `--json` -- see this slice's phase-log
/// entry for why).
fn parse_explain_arguments<S: AsRef<str>>(arguments: &[S]) -> Option<ExplainArguments> {
    match arguments {
        [command, input] if command.as_ref() == "explain" => Some(ExplainArguments {
            input: input.as_ref().to_owned(),
            config: None,
            json: false,
        }),
        [command, input, flag] if command.as_ref() == "explain" && flag.as_ref() == "--json" => {
            Some(ExplainArguments {
                input: input.as_ref().to_owned(),
                config: None,
                json: true,
            })
        }
        [command, input, flag, config]
            if command.as_ref() == "explain" && flag.as_ref() == "--config" =>
        {
            Some(ExplainArguments {
                input: input.as_ref().to_owned(),
                config: Some(config.as_ref().to_owned()),
                json: false,
            })
        }
        [command, input, flag, config, json_flag]
            if command.as_ref() == "explain"
                && flag.as_ref() == "--config"
                && json_flag.as_ref() == "--json" =>
        {
            Some(ExplainArguments {
                input: input.as_ref().to_owned(),
                config: Some(config.as_ref().to_owned()),
                json: true,
            })
        }
        _ => None,
    }
}

fn leading_metadata_digest(records: &[TraceRecord]) -> Result<ConfigurationDigest, ReplayError> {
    match records.first() {
        Some(TraceRecord::Metadata(context)) => Ok(context.configuration_digest.clone()),
        _ => Err(ReplayError::MissingMetadata),
    }
}

/// Resolves an explicit `--config`'s [`ConfigurationDigest`], reusing
/// [`config::parse`]/[`config::validate`]'s exact error categories
/// (mirroring `replay.rs`'s own identically named helper, duplicated here
/// only for its `explain`-prefixed messages -- matching this crate's
/// established per-module small-CLI-helper convention, see `io_error_code`/
/// `write_text_or_exit`/`usage_error` above).
fn resolve_config_digest<R>(
    config_path: &str,
    read_config: R,
    policy: &ProfilePolicy,
) -> Result<ConfigurationDigest, (ExitCode, String)>
where
    R: FnOnce(&str) -> io::Result<String>,
{
    let source = read_config(config_path).map_err(|error| {
        (
            io_error_code(&error),
            format!("explain: error\nerror: failed to read configuration: {error}\n"),
        )
    })?;
    let document = config::parse(&source).map_err(|error| {
        (
            ExitCode::InvalidConfigSyntax,
            format!("explain: error\nerror: invalid configuration syntax at {error}\n"),
        )
    })?;
    let configuration = config::validate(&document, policy).map_err(|errors| {
        let code = config::semantic_error_code(&errors);
        let mut text = String::from("explain: error\nerror: invalid configuration:\n");
        for violation in errors.violations() {
            writeln!(text, "  - {violation}").expect("string write");
        }
        (code, text)
    })?;
    Ok(ConfigurationDigest::from_configuration(&configuration))
}

/// Validates `explain INPUT.jsonl [--config FILE] [--json]` and orchestrates
/// explanation through fully injected seams. Argument validation completes
/// before either `read_input` or `read_config` is ever called.
pub fn run_cli<A, S, RC, RI>(
    arguments: A,
    read_config: RC,
    read_input: RI,
    policy: &ProfilePolicy,
    consumer: &mut impl DecisionConsumer,
    output: &mut impl Write,
) -> ExitCode
where
    A: IntoIterator<Item = S>,
    S: AsRef<str>,
    RC: FnOnce(&str) -> io::Result<String>,
    RI: FnOnce(&str) -> io::Result<String>,
{
    let arguments: Vec<S> = arguments.into_iter().collect();
    let Some(parsed) = parse_explain_arguments(&arguments) else {
        return usage_error(output);
    };
    let input_text = match read_input(&parsed.input) {
        Ok(text) => text,
        Err(error) => {
            return write_text_or_exit(
                output,
                &format!("explain: error\nerror: failed to read trace input: {error}\n"),
                io_error_code(&error),
            );
        }
    };
    let records = match trace::decode_json_lines(&input_text) {
        Ok(records) => records,
        Err(error) => {
            return write_text_or_exit(
                output,
                &format!(
                    "explain: error\nerror: {}\n",
                    ExplainError::Trace(ReplayError::Decode(error))
                ),
                ExitCode::Verification,
            );
        }
    };
    if let Some(config_path) = &parsed.config {
        let recorded_digest = match leading_metadata_digest(&records) {
            Ok(digest) => digest,
            Err(error) => {
                return write_text_or_exit(
                    output,
                    &format!("explain: error\nerror: {error}\n"),
                    ExitCode::Verification,
                );
            }
        };
        let digest = match resolve_config_digest(config_path, read_config, policy) {
            Ok(digest) => digest,
            Err((code, message)) => return write_text_or_exit(output, &message, code),
        };
        if digest != recorded_digest {
            return write_text_or_exit(
                output,
                &format!(
                    "explain: error\nerror: {}\n",
                    ExplainError::ConfigDigestMismatch
                ),
                ExitCode::Verification,
            );
        }
    }
    match explain_records(&records, consumer) {
        Ok(explained) => {
            let text = if parsed.json {
                encode_json_lines(&explained)
            } else {
                format_human(&explained)
            };
            write_text_or_exit(output, &text, ExitCode::Success)
        }
        Err(error) => write_text_or_exit(
            output,
            &format!("explain: error\nerror: {error}\n"),
            explain_error_code(&error),
        ),
    }
}

/// Production `explain` adapter used by `framework-fanctl`. It reads only
/// the two caller-named files (`INPUT.jsonl` and, if given, `--config FILE`)
/// through `std::fs::read_to_string`; it opens no `/proc`, `/sys`, hwmon,
/// power-supply, DMI, or `/dev/cros_ec` path, and uses
/// [`crate::replay::NullDecisionConsumer`] until Phase 4 supplies a real
/// reducer (mirroring `replay.rs`'s own identical production choice).
#[cfg(not(test))]
pub fn run_production_cli<A, S>(arguments: A, output: &mut impl Write) -> ExitCode
where
    A: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let policy = crate::platform::direct_apu_profile_policy();
    let mut consumer = crate::replay::NullDecisionConsumer;
    run_cli(
        arguments,
        |path: &str| std::fs::read_to_string(path),
        |path: &str| std::fs::read_to_string(path),
        &policy,
        &mut consumer,
        output,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay::{ComputedDecision, DecisionConsumer, NullDecisionConsumer};
    use crate::thermal::{Kelvin, MilliCelsius};
    use crate::trace::{
        TraceAction, TraceContext, TraceDecision, TraceError as TraceErrorRecord, TraceIssue,
        TraceRecord, TraceSample, TraceValidity,
    };
    use std::io;

    // ---- Display: one structured reason kind at a time ---------------------

    #[test]
    fn threshold_comparison_display_is_stable() {
        let comparison = ThresholdComparison {
            sensor: 3,
            evaluated: RawTemperature::MilliCelsius(MilliCelsius::new(58_000).unwrap()),
            configured_threshold: RawTemperature::Kelvin(Kelvin::new(358)),
            direction: ComparisonDirection::AtOrAbove,
        };
        assert_eq!(
            comparison.to_string(),
            "sensor 3 evaluated 58.000 °C is at or above configured threshold 358 K"
        );
    }

    #[test]
    fn dwell_counter_display_is_stable() {
        let counter = DwellCounter {
            subject: DwellSubject::BoostMinimumDuration,
            current_count: 3,
            required_count: 5,
        };
        assert_eq!(counter.to_string(), "boost minimum duration 3/5 samples");
    }

    #[test]
    fn comparison_direction_display_covers_both_variants() {
        assert_eq!(ComparisonDirection::AtOrAbove.to_string(), "at or above");
        assert_eq!(ComparisonDirection::Below.to_string(), "below");
    }

    #[test]
    fn dwell_subject_display_covers_every_variant() {
        assert_eq!(
            DwellSubject::BoostMinimumDuration.to_string(),
            "boost minimum duration"
        );
        assert_eq!(DwellSubject::LowLoadExit.to_string(), "low-load exit dwell");
        assert_eq!(
            DwellSubject::DegradedRecovery.to_string(),
            "degraded recovery"
        );
    }

    #[test]
    fn validity_failure_display_is_stable() {
        let failure = ValidityFailure {
            issue: TraceIssue {
                category: "hwmon".into(),
                detail: "missing sensor".into(),
                context: "temp2_label".into(),
            },
        };
        assert_eq!(failure.to_string(), "hwmon: missing sensor (temp2_label)");
    }

    #[test]
    fn action_reason_display_is_stable() {
        let action = ActionReason {
            sensor: 3,
            previous_fan_off_kelvin: Kelvin::new(328),
            previous_fan_max_kelvin: Kelvin::new(358),
            candidate_fan_off_kelvin: Kelvin::new(323),
            candidate_fan_max_kelvin: Kelvin::new(353),
        };
        assert_eq!(
            action.to_string(),
            "sensor 3 candidate 323 K/353 K (was 328 K/358 K)"
        );
    }

    // ---- ExplainedReason: one shared formatter for every kind --------------

    #[test]
    fn explained_reason_display_prefixes_each_kind_consistently() {
        let decision = ExplainedReason::Decision {
            previous_state: "responsive".into(),
            next_state: "boost".into(),
            desired_profile: "boost".into(),
            reason: "cpu >= 20%".into(),
        };
        assert_eq!(
            decision.to_string(),
            "decision: responsive -> boost (desired profile: boost) because cpu >= 20%"
        );

        let threshold = ExplainedReason::Threshold(ThresholdComparison {
            sensor: 3,
            evaluated: RawTemperature::MilliCelsius(MilliCelsius::new(58_000).unwrap()),
            configured_threshold: RawTemperature::Kelvin(Kelvin::new(358)),
            direction: ComparisonDirection::AtOrAbove,
        });
        assert_eq!(
            threshold.to_string(),
            "threshold comparison: sensor 3 evaluated 58.000 °C is at or above configured threshold 358 K"
        );

        let dwell = ExplainedReason::Dwell(DwellCounter {
            subject: DwellSubject::LowLoadExit,
            current_count: 1,
            required_count: 3,
        });
        assert_eq!(
            dwell.to_string(),
            "dwell counter: low-load exit dwell 1/3 samples"
        );

        let invalid = ExplainedReason::Invalid(ValidityFailure {
            issue: TraceIssue {
                category: "hwmon".into(),
                detail: "stale".into(),
                context: "epoch mismatch".into(),
            },
        });
        assert_eq!(
            invalid.to_string(),
            "validity failure: hwmon: stale (epoch mismatch)"
        );

        let proposed = ExplainedReason::ProposedAction(ActionReason {
            sensor: 3,
            previous_fan_off_kelvin: Kelvin::new(328),
            previous_fan_max_kelvin: Kelvin::new(358),
            candidate_fan_off_kelvin: Kelvin::new(323),
            candidate_fan_max_kelvin: Kelvin::new(353),
        });
        assert_eq!(
            proposed.to_string(),
            "proposed action: sensor 3 candidate 323 K/353 K (was 328 K/358 K)"
        );

        let completed = ExplainedReason::CompletedAction(ActionReason {
            sensor: 3,
            previous_fan_off_kelvin: Kelvin::new(328),
            previous_fan_max_kelvin: Kelvin::new(358),
            candidate_fan_off_kelvin: Kelvin::new(323),
            candidate_fan_max_kelvin: Kelvin::new(353),
        });
        assert_eq!(
            completed.to_string(),
            "completed action: sensor 3 candidate 323 K/353 K (was 328 K/358 K)"
        );
    }

    #[test]
    fn explanation_display_lists_every_reason_under_its_timestamp() {
        let explanation = Explanation {
            monotonic_ns: 5,
            reasons: vec![
                ExplainedReason::Decision {
                    previous_state: "responsive".into(),
                    next_state: "boost".into(),
                    desired_profile: "boost".into(),
                    reason: "cpu >= 20%".into(),
                },
                ExplainedReason::Dwell(DwellCounter {
                    subject: DwellSubject::BoostMinimumDuration,
                    current_count: 5,
                    required_count: 5,
                }),
            ],
        };
        assert_eq!(
            explanation.to_string(),
            "5ns:\n  decision: responsive -> boost (desired profile: boost) because cpu >= 20%\n  dwell counter: boost minimum duration 5/5 samples\n"
        );
    }

    // ---- format_human / encode_json_lines: snapshot output -----------------

    #[test]
    fn format_human_reports_when_a_trace_has_nothing_explainable() {
        let trace = ExplainedTrace {
            schema_version: SCHEMA_VERSION,
            entries: Vec::new(),
        };
        assert_eq!(
            format_human(&trace),
            "explain: schema_version=1\n(no explainable decisions, actions, or validity failures)\n"
        );
    }

    #[test]
    fn format_human_produces_a_versioned_header_then_one_block_per_entry() {
        let trace = ExplainedTrace {
            schema_version: SCHEMA_VERSION,
            entries: vec![
                Explanation {
                    monotonic_ns: 1,
                    reasons: vec![ExplainedReason::Decision {
                        previous_state: "responsive".into(),
                        next_state: "boost".into(),
                        desired_profile: "boost".into(),
                        reason: "cpu >= 20%".into(),
                    }],
                },
                Explanation {
                    monotonic_ns: 2,
                    reasons: vec![ExplainedReason::ProposedAction(ActionReason {
                        sensor: 3,
                        previous_fan_off_kelvin: Kelvin::new(328),
                        previous_fan_max_kelvin: Kelvin::new(358),
                        candidate_fan_off_kelvin: Kelvin::new(323),
                        candidate_fan_max_kelvin: Kelvin::new(353),
                    })],
                },
            ],
        };
        assert_eq!(
            format_human(&trace),
            "explain: schema_version=1\n\
             1ns:\n  decision: responsive -> boost (desired profile: boost) because cpu >= 20%\n\
             2ns:\n  proposed action: sensor 3 candidate 323 K/353 K (was 328 K/358 K)\n"
        );
    }

    #[test]
    fn encode_json_lines_encodes_every_reason_kind_with_a_stable_shape() {
        let trace = ExplainedTrace {
            schema_version: SCHEMA_VERSION,
            entries: vec![Explanation {
                monotonic_ns: 1,
                reasons: vec![
                    ExplainedReason::Decision {
                        previous_state: "responsive".into(),
                        next_state: "boost".into(),
                        desired_profile: "boost".into(),
                        reason: "cpu >= 20%".into(),
                    },
                    ExplainedReason::Threshold(ThresholdComparison {
                        sensor: 3,
                        evaluated: RawTemperature::MilliCelsius(MilliCelsius::new(58_000).unwrap()),
                        configured_threshold: RawTemperature::Kelvin(Kelvin::new(358)),
                        direction: ComparisonDirection::AtOrAbove,
                    }),
                    ExplainedReason::Dwell(DwellCounter {
                        subject: DwellSubject::DegradedRecovery,
                        current_count: 2,
                        required_count: 3,
                    }),
                    ExplainedReason::Invalid(ValidityFailure {
                        issue: TraceIssue {
                            category: "hwmon".into(),
                            detail: "stale".into(),
                            context: "epoch mismatch".into(),
                        },
                    }),
                    ExplainedReason::ProposedAction(ActionReason {
                        sensor: 3,
                        previous_fan_off_kelvin: Kelvin::new(328),
                        previous_fan_max_kelvin: Kelvin::new(358),
                        candidate_fan_off_kelvin: Kelvin::new(323),
                        candidate_fan_max_kelvin: Kelvin::new(353),
                    }),
                    ExplainedReason::CompletedAction(ActionReason {
                        sensor: 3,
                        previous_fan_off_kelvin: Kelvin::new(328),
                        previous_fan_max_kelvin: Kelvin::new(358),
                        candidate_fan_off_kelvin: Kelvin::new(323),
                        candidate_fan_max_kelvin: Kelvin::new(353),
                    }),
                ],
            }],
        };
        assert_eq!(
            encode_json_lines(&trace),
            "{\"schema_version\":1,\"record_type\":\"explain_header\"}\n\
             {\"schema_version\":1,\"record_type\":\"explanation\",\"monotonic_ns\":1,\"reasons\":[\
             {\"kind\":\"decision\",\"previous_state\":\"responsive\",\"next_state\":\"boost\",\"desired_profile\":\"boost\",\"reason\":\"cpu >= 20%\"},\
             {\"kind\":\"threshold_comparison\",\"sensor\":3,\"evaluated\":{\"unit\":\"millicelsius\",\"value\":58000},\"configured_threshold\":{\"unit\":\"kelvin\",\"value\":358},\"direction\":\"at_or_above\"},\
             {\"kind\":\"dwell_counter\",\"subject\":\"degraded_recovery\",\"current_count\":2,\"required_count\":3},\
             {\"kind\":\"validity_failure\",\"category\":\"hwmon\",\"detail\":\"stale\",\"context\":\"epoch mismatch\"},\
             {\"kind\":\"proposed_action\",\"sensor\":3,\"previous_fan_off_kelvin\":328,\"previous_fan_max_kelvin\":358,\"candidate_fan_off_kelvin\":323,\"candidate_fan_max_kelvin\":353},\
             {\"kind\":\"completed_action\",\"sensor\":3,\"previous_fan_off_kelvin\":328,\"previous_fan_max_kelvin\":358,\"candidate_fan_off_kelvin\":323,\"candidate_fan_max_kelvin\":353}\
             ]}\n"
        );
    }

    #[test]
    fn encode_json_lines_encodes_the_below_direction_and_the_remaining_dwell_subjects() {
        let trace = ExplainedTrace {
            schema_version: SCHEMA_VERSION,
            entries: vec![Explanation {
                monotonic_ns: 1,
                reasons: vec![
                    ExplainedReason::Threshold(ThresholdComparison {
                        sensor: 2,
                        evaluated: RawTemperature::MilliCelsius(MilliCelsius::new(40_000).unwrap()),
                        configured_threshold: RawTemperature::Kelvin(Kelvin::new(320)),
                        direction: ComparisonDirection::Below,
                    }),
                    ExplainedReason::Dwell(DwellCounter {
                        subject: DwellSubject::BoostMinimumDuration,
                        current_count: 1,
                        required_count: 2,
                    }),
                    ExplainedReason::Dwell(DwellCounter {
                        subject: DwellSubject::LowLoadExit,
                        current_count: 2,
                        required_count: 4,
                    }),
                ],
            }],
        };
        assert_eq!(
            encode_json_lines(&trace),
            "{\"schema_version\":1,\"record_type\":\"explain_header\"}\n\
             {\"schema_version\":1,\"record_type\":\"explanation\",\"monotonic_ns\":1,\"reasons\":[\
             {\"kind\":\"threshold_comparison\",\"sensor\":2,\"evaluated\":{\"unit\":\"millicelsius\",\"value\":40000},\"configured_threshold\":{\"unit\":\"kelvin\",\"value\":320},\"direction\":\"below\"},\
             {\"kind\":\"dwell_counter\",\"subject\":\"boost_minimum_duration\",\"current_count\":1,\"required_count\":2},\
             {\"kind\":\"dwell_counter\",\"subject\":\"low_load_exit\",\"current_count\":2,\"required_count\":4}\
             ]}\n"
        );
    }

    // ---- live vs replay: one shared formatter, byte-equal output -----------

    #[test]
    fn explain_recorded_and_explain_computed_produce_byte_identical_output_for_equivalent_facts() {
        let ctx = context();
        let recorded = TraceDecision {
            context: ctx,
            monotonic_ns: 7,
            previous_state: "responsive".into(),
            next_state: "boost".into(),
            desired_profile: "boost".into(),
            reason: "cpu >= 20%".into(),
        };
        let computed = ComputedDecision {
            monotonic_ns: 7,
            previous_state: "responsive".into(),
            next_state: "boost".into(),
            desired_profile: "boost".into(),
            reason: "cpu >= 20%".into(),
        };
        let live = explain_recorded_decision(&recorded);
        let replayed = explain_computed_decision(&computed);
        assert_eq!(live.to_string(), replayed.to_string());
        let live_trace = ExplainedTrace {
            schema_version: SCHEMA_VERSION,
            entries: vec![live],
        };
        let replayed_trace = ExplainedTrace {
            schema_version: SCHEMA_VERSION,
            entries: vec![replayed],
        };
        assert_eq!(
            encode_json_lines(&live_trace),
            encode_json_lines(&replayed_trace)
        );
    }

    // ---- explain_decision: reject incomplete context ------------------------

    #[test]
    fn explain_decision_rejects_a_sample_with_no_recorded_or_computed_decision() {
        assert_eq!(
            explain_decision(9, None, None),
            Err(ExplainError::NoDecisionForSample { monotonic_ns: 9 })
        );
    }

    #[test]
    fn explain_decision_uses_the_recorded_decision_when_present() {
        let ctx = context();
        let recorded = TraceDecision {
            context: ctx,
            monotonic_ns: 9,
            previous_state: "responsive".into(),
            next_state: "boost".into(),
            desired_profile: "boost".into(),
            reason: "cpu >= 20%".into(),
        };
        let explanation = explain_decision(9, Some(&recorded), None).unwrap();
        assert_eq!(explanation, explain_recorded_decision(&recorded));
    }

    #[test]
    fn explain_decision_falls_back_to_the_computed_decision_when_nothing_was_recorded() {
        let computed = ComputedDecision {
            monotonic_ns: 9,
            previous_state: "responsive".into(),
            next_state: "boost".into(),
            desired_profile: "boost".into(),
            reason: "cpu >= 20%".into(),
        };
        let explanation = explain_decision(9, None, Some(&computed)).unwrap();
        assert_eq!(explanation, explain_computed_decision(&computed));
    }

    // ---- explain_validity ---------------------------------------------------

    fn context() -> TraceContext {
        TraceContext {
            platform: crate::trace::TracePlatformFingerprint {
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
            },
            configuration_digest: crate::trace::ConfigurationDigest::parse(
                "fnv1a64:0000000000000001",
            )
            .unwrap(),
        }
    }

    fn valid_sample(monotonic_ns: u64) -> TraceSample {
        TraceSample {
            context: context(),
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

    fn invalid_sample(monotonic_ns: u64, issues: Vec<TraceIssue>) -> TraceSample {
        TraceSample {
            validity: TraceValidity {
                valid: false,
                issues,
            },
            ..valid_sample(monotonic_ns)
        }
    }

    #[test]
    fn explain_validity_returns_none_for_a_valid_sample() {
        assert_eq!(explain_validity(&valid_sample(1)), None);
    }

    #[test]
    fn explain_validity_returns_one_reason_per_issue_for_an_invalid_sample() {
        let issue_a = TraceIssue {
            category: "hwmon".into(),
            detail: "stale".into(),
            context: "epoch mismatch".into(),
        };
        let issue_b = TraceIssue {
            category: "cpu".into(),
            detail: "missing aggregate".into(),
            context: String::new(),
        };
        let sample = invalid_sample(3, vec![issue_a.clone(), issue_b.clone()]);
        let explanation = explain_validity(&sample).expect("invalid sample explains");
        assert_eq!(explanation.monotonic_ns, 3);
        assert_eq!(
            explanation.reasons,
            vec![
                ExplainedReason::Invalid(ValidityFailure { issue: issue_a }),
                ExplainedReason::Invalid(ValidityFailure { issue: issue_b }),
            ]
        );
    }

    // ---- explain_records: walking a full validated trace --------------------

    fn action(
        monotonic_ns: u64,
        sensor_index: u32,
        previous_fan_off_kelvin: u32,
        previous_fan_max_kelvin: u32,
        candidate_fan_off_kelvin: u32,
        candidate_fan_max_kelvin: u32,
    ) -> TraceAction {
        TraceAction {
            context: context(),
            monotonic_ns,
            sensor_index,
            previous_fan_off_kelvin,
            previous_fan_max_kelvin,
            candidate_fan_off_kelvin,
            candidate_fan_max_kelvin,
        }
    }

    struct FakeConsumer(std::collections::VecDeque<Option<ComputedDecision>>);
    impl DecisionConsumer for FakeConsumer {
        fn observe(&mut self, _: &TraceSample) -> Option<ComputedDecision> {
            self.0.pop_front().flatten()
        }
    }

    #[test]
    fn explain_records_skips_metadata_and_healthy_samples_but_explains_everything_else() {
        let ctx = context();
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(valid_sample(1)),
            TraceRecord::Decision(TraceDecision {
                context: ctx.clone(),
                monotonic_ns: 1,
                previous_state: "responsive".into(),
                next_state: "boost".into(),
                desired_profile: "boost".into(),
                reason: "cpu >= 20%".into(),
            }),
            TraceRecord::ProposedAction(action(2, 3, 328, 358, 323, 353)),
            TraceRecord::CompletedAction(action(3, 3, 328, 358, 323, 353)),
            TraceRecord::Sample(invalid_sample(
                4,
                vec![TraceIssue {
                    category: "hwmon".into(),
                    detail: "stale".into(),
                    context: String::new(),
                }],
            )),
            TraceRecord::Error(TraceErrorRecord {
                context: ctx,
                monotonic_ns: 5,
                category: "hwmon".into(),
                message: "sensor read failed".into(),
            }),
        ];
        let mut consumer = FakeConsumer(std::collections::VecDeque::from([None, None]));
        let explained = explain_records(&records, &mut consumer).expect("valid trace explains");
        assert_eq!(explained.entries.len(), 5);
        assert!(matches!(
            explained.entries[0].reasons[0],
            ExplainedReason::Decision { .. }
        ));
        assert!(matches!(
            explained.entries[1].reasons[0],
            ExplainedReason::ProposedAction(_)
        ));
        assert!(matches!(
            explained.entries[2].reasons[0],
            ExplainedReason::CompletedAction(_)
        ));
        assert!(matches!(
            explained.entries[3].reasons[0],
            ExplainedReason::Invalid(_)
        ));
        assert!(matches!(
            explained.entries[4].reasons[0],
            ExplainedReason::Invalid(_)
        ));
    }

    #[test]
    fn explain_records_includes_replay_computed_decisions() {
        let ctx = context();
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(valid_sample(1)),
        ];
        let mut consumer =
            FakeConsumer(std::collections::VecDeque::from([Some(ComputedDecision {
                monotonic_ns: 1,
                previous_state: "responsive".into(),
                next_state: "boost".into(),
                desired_profile: "boost".into(),
                reason: "cpu >= 20%".into(),
            })]));
        let explained = explain_records(&records, &mut consumer).expect("valid trace explains");
        assert_eq!(explained.entries.len(), 1);
        assert!(matches!(
            explained.entries[0].reasons[0],
            ExplainedReason::Decision { .. }
        ));
    }

    #[test]
    fn explain_records_maps_replay_structural_errors_through() {
        let ctx = context();
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(valid_sample(5)),
            TraceRecord::Sample(valid_sample(3)),
        ];
        let mut consumer = FakeConsumer(std::collections::VecDeque::new());
        assert_eq!(
            explain_records(&records, &mut consumer),
            Err(ExplainError::Trace(
                crate::replay::ReplayError::TimestampOutOfOrder {
                    previous_ns: 5,
                    found_ns: 3,
                }
            ))
        );
    }

    #[test]
    fn explain_trace_maps_a_malformed_line_to_a_structured_decode_error() {
        let mut consumer = NullDecisionConsumer;
        assert_eq!(
            explain_trace("not json\n", &mut consumer),
            Err(ExplainError::Trace(crate::replay::ReplayError::Decode(
                crate::trace::TraceDecodeError::InvalidSyntax {
                    line: 1,
                    offset: 0,
                    detail: "unexpected token",
                }
            )))
        );
    }

    #[test]
    fn explain_trace_decodes_and_explains_a_well_formed_trace() {
        let ctx = context();
        let text = crate::trace::encode_json_lines(&[
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Decision(TraceDecision {
                context: ctx,
                monotonic_ns: 1,
                previous_state: "responsive".into(),
                next_state: "boost".into(),
                desired_profile: "boost".into(),
                reason: "cpu >= 20%".into(),
            }),
        ])
        .expect("encodes");
        let mut consumer = NullDecisionConsumer;
        let explained = explain_trace(&text, &mut consumer).expect("well-formed trace explains");
        assert_eq!(explained.schema_version, SCHEMA_VERSION);
        assert_eq!(explained.entries.len(), 1);
        assert!(matches!(
            explained.entries[0].reasons[0],
            ExplainedReason::Decision { .. }
        ));
    }

    // ---- sensitive/unrelated platform data is excluded ----------------------

    #[test]
    fn explain_output_never_contains_platform_fingerprint_fields() {
        let ctx = context();
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(valid_sample(1)),
            TraceRecord::Decision(TraceDecision {
                context: ctx.clone(),
                monotonic_ns: 1,
                previous_state: "responsive".into(),
                next_state: "boost".into(),
                desired_profile: "boost".into(),
                reason: "cpu >= 20%".into(),
            }),
            TraceRecord::ProposedAction(action(2, 3, 328, 358, 323, 353)),
            TraceRecord::CompletedAction(action(3, 3, 328, 358, 323, 353)),
            TraceRecord::Error(TraceErrorRecord {
                context: ctx,
                monotonic_ns: 5,
                category: "hwmon".into(),
                message: "sensor read failed".into(),
            }),
        ];
        let mut consumer = FakeConsumer(std::collections::VecDeque::from([None]));
        let explained = explain_records(&records, &mut consumer).expect("valid trace explains");
        let human = format_human(&explained);
        let json = encode_json_lines(&explained);
        for forbidden in [
            "Framework",
            "FRANMDCP07",
            "INSYDE",
            "e0a4f2",
            "03.20",
            "A7",
            "fnv1a64",
        ] {
            assert!(
                !human.contains(forbidden),
                "human output must not contain {forbidden:?}: {human}"
            );
            assert!(
                !json.contains(forbidden),
                "json output must not contain {forbidden:?}: {json}"
            );
        }
    }

    // ---- ExplainError Display / exit-code mapping ---------------------------

    #[test]
    fn explain_error_display_messages_are_stable() {
        assert_eq!(
            ExplainError::Trace(crate::replay::ReplayError::MissingMetadata).to_string(),
            "trace input must begin with a metadata record"
        );
        assert_eq!(
            ExplainError::ConfigDigestMismatch.to_string(),
            "configuration digest does not match the trace's recorded configuration"
        );
        assert_eq!(
            ExplainError::NoDecisionForSample { monotonic_ns: 9 }.to_string(),
            "sample at 9ns has no recorded or computed decision to explain"
        );
    }

    #[test]
    fn explain_error_code_maps_every_variant_to_verification() {
        for error in [
            ExplainError::Trace(crate::replay::ReplayError::MissingMetadata),
            ExplainError::ConfigDigestMismatch,
            ExplainError::NoDecisionForSample { monotonic_ns: 1 },
        ] {
            assert_eq!(
                explain_error_code(&error),
                crate::status::ExitCode::Verification,
                "{error:?}"
            );
        }
    }

    // ---- small CLI-presentation helpers (duplicated per-module convention) --

    #[test]
    fn io_error_code_maps_permission_denied_to_permission_and_everything_else_to_transport() {
        assert_eq!(
            io_error_code(&io::Error::from(io::ErrorKind::PermissionDenied)),
            crate::status::ExitCode::Permission
        );
        assert_eq!(
            io_error_code(&io::Error::from(io::ErrorKind::NotFound)),
            crate::status::ExitCode::Transport
        );
    }

    struct ExactFailingWriter(io::ErrorKind);
    impl io::Write for ExactFailingWriter {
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
                crate::status::ExitCode::Verification
            ),
            crate::status::ExitCode::Success
        );
        assert_eq!(
            write_text_or_exit(
                &mut ExactFailingWriter(io::ErrorKind::Other),
                "text",
                crate::status::ExitCode::Verification
            ),
            crate::status::ExitCode::Presentation
        );
        let mut buffer = Vec::new();
        assert_eq!(
            write_text_or_exit(&mut buffer, "text", crate::status::ExitCode::Verification),
            crate::status::ExitCode::Verification
        );
        assert_eq!(buffer, b"text");
    }

    // ---- run_cli --------------------------------------------------------------

    fn never_read_config(_: &str) -> io::Result<String> {
        panic!("argument validation must complete before configuration is read")
    }
    fn never_read_input(_: &str) -> io::Result<String> {
        panic!("argument validation must complete before trace input is read")
    }

    fn policy() -> crate::platform::ProfilePolicy {
        crate::platform::direct_apu_profile_policy()
    }

    fn minimal_config_source() -> &'static str {
        "version = 1\n\
         baseline_profile = \"responsive\"\n\
         \n\
         [profiles.responsive.apu]\n\
         fan_off_c = 55\n\
         fan_max_c = 85\n"
    }

    fn minimal_config_digest() -> crate::trace::ConfigurationDigest {
        let document =
            crate::config::parse(minimal_config_source()).expect("fixture config parses");
        let configuration =
            crate::config::validate(&document, &policy()).expect("fixture config validates");
        crate::trace::ConfigurationDigest::from_configuration(&configuration)
    }

    fn context_with_digest(digest: &crate::trace::ConfigurationDigest) -> TraceContext {
        let mut ctx = context();
        ctx.configuration_digest = digest.clone();
        ctx
    }

    #[test]
    fn cli_validates_arguments_before_touching_input_or_config() {
        let policy = policy();
        for arguments in [
            vec!["explain"],
            vec!["explain", "in.jsonl", "--wrong", "config.toml"],
            vec!["explain", "in.jsonl", "--config"],
            vec!["explain", "in.jsonl", "--config", "a.toml", "extra"],
            vec!["watch"],
            vec!["notexplain", "in.jsonl"],
        ] {
            let mut consumer = NullDecisionConsumer;
            let mut output = Vec::new();
            let code = run_cli(
                arguments,
                never_read_config,
                never_read_input,
                &policy,
                &mut consumer,
                &mut output,
            );
            assert_eq!(code, crate::status::ExitCode::Usage);
            assert!(
                String::from_utf8(output)
                    .unwrap()
                    .starts_with("usage: framework-fanctl explain")
            );
        }
    }

    #[test]
    fn cli_maps_input_read_failure_to_a_stable_exit_code_before_touching_config() {
        let policy = policy();
        let mut consumer = NullDecisionConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["explain", "missing.jsonl"],
            never_read_config,
            |_: &str| Err(io::Error::from(io::ErrorKind::NotFound)),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, crate::status::ExitCode::Transport);
    }

    #[test]
    fn cli_maps_trace_decode_failure_to_verification_before_touching_config() {
        let policy = policy();
        let mut consumer = NullDecisionConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["explain", "in.jsonl"],
            never_read_config,
            |_: &str| Ok("not json".to_owned()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, crate::status::ExitCode::Verification);
    }

    #[test]
    fn cli_requires_leading_metadata_before_touching_config() {
        let text = crate::trace::encode_json_lines(&[TraceRecord::Sample(valid_sample(1))])
            .expect("encodes");
        let policy = policy();
        let mut consumer = NullDecisionConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["explain", "in.jsonl"],
            never_read_config,
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, crate::status::ExitCode::Verification);
    }

    #[test]
    fn cli_config_flag_reports_missing_leading_metadata_before_reading_config() {
        let text = crate::trace::encode_json_lines(&[TraceRecord::Sample(valid_sample(1))])
            .expect("encodes");
        let policy = policy();
        let mut consumer = NullDecisionConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["explain", "in.jsonl", "--config", "c.toml"],
            never_read_config,
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, crate::status::ExitCode::Verification);
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "explain: error\nerror: trace input must begin with a metadata record\n"
        );
    }

    #[test]
    fn cli_maps_config_read_parse_and_semantic_failures_to_stable_exit_codes() {
        let ctx = context_with_digest(&minimal_config_digest());
        let text = crate::trace::encode_json_lines(&[TraceRecord::Metadata(ctx)]).expect("encodes");
        let policy = policy();

        let mut consumer = NullDecisionConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["explain", "in.jsonl", "--config", "missing.toml"],
            |_: &str| Err(io::Error::from(io::ErrorKind::NotFound)),
            {
                let text = text.clone();
                move |_: &str| Ok(text.clone())
            },
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, crate::status::ExitCode::Transport);

        let mut output = Vec::new();
        let code = run_cli(
            ["explain", "in.jsonl", "--config", "bad.toml"],
            |_: &str| Ok("not valid = = toml".to_owned()),
            {
                let text = text.clone();
                move |_: &str| Ok(text.clone())
            },
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, crate::status::ExitCode::InvalidConfigSyntax);

        let mut output = Vec::new();
        let code = run_cli(
            ["explain", "in.jsonl", "--config", "semantic.toml"],
            |_: &str| Ok("version = 2\nbaseline_profile = \"responsive\"\n".to_owned()),
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, crate::status::ExitCode::UnsupportedConfigSchema);
    }

    #[test]
    fn cli_digest_mismatch_is_a_structured_error_and_never_explains() {
        let ctx = context(); // deliberately does not match minimal_config_digest()
        let text = crate::trace::encode_json_lines(&[
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(valid_sample(1)),
        ])
        .expect("encodes");
        let policy = policy();
        let mut consumer = NullDecisionConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["explain", "in.jsonl", "--config", "c.toml"],
            |_: &str| Ok(minimal_config_source().to_owned()),
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, crate::status::ExitCode::Verification);
        let printed = String::from_utf8(output).unwrap();
        assert!(printed.contains("configuration digest does not match"));
    }

    #[test]
    fn cli_digest_match_with_config_succeeds() {
        let ctx = context_with_digest(&minimal_config_digest());
        let text = crate::trace::encode_json_lines(&[
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(valid_sample(1)),
        ])
        .expect("encodes");
        let policy = policy();
        let mut consumer = NullDecisionConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["explain", "in.jsonl", "--config", "c.toml"],
            |_: &str| Ok(minimal_config_source().to_owned()),
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, crate::status::ExitCode::Success);
    }

    #[test]
    fn cli_happy_path_without_config_prints_human_output_by_default() {
        let ctx = context();
        let text = crate::trace::encode_json_lines(&[
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Decision(TraceDecision {
                context: ctx,
                monotonic_ns: 1,
                previous_state: "responsive".into(),
                next_state: "boost".into(),
                desired_profile: "boost".into(),
                reason: "cpu >= 20%".into(),
            }),
        ])
        .expect("encodes");
        let policy = policy();
        let mut consumer = NullDecisionConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["explain", "in.jsonl"],
            never_read_config,
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, crate::status::ExitCode::Success);
        let printed = String::from_utf8(output).unwrap();
        assert!(printed.starts_with("explain: schema_version=1\n"));
        assert!(printed.contains("decision: responsive -> boost"));
    }

    #[test]
    fn cli_json_flag_prints_versioned_machine_output() {
        let ctx = context();
        let text = crate::trace::encode_json_lines(&[
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Decision(TraceDecision {
                context: ctx,
                monotonic_ns: 1,
                previous_state: "responsive".into(),
                next_state: "boost".into(),
                desired_profile: "boost".into(),
                reason: "cpu >= 20%".into(),
            }),
        ])
        .expect("encodes");
        let policy = policy();
        let mut consumer = NullDecisionConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["explain", "in.jsonl", "--json"],
            never_read_config,
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, crate::status::ExitCode::Success);
        let printed = String::from_utf8(output).unwrap();
        assert!(printed.contains("\"record_type\":\"explain_header\""));
        assert!(printed.contains("\"kind\":\"decision\""));
    }

    #[test]
    fn cli_config_and_json_flags_together_print_versioned_machine_output() {
        let ctx = context_with_digest(&minimal_config_digest());
        let text = crate::trace::encode_json_lines(&[
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Decision(TraceDecision {
                context: ctx,
                monotonic_ns: 1,
                previous_state: "responsive".into(),
                next_state: "boost".into(),
                desired_profile: "boost".into(),
                reason: "cpu >= 20%".into(),
            }),
        ])
        .expect("encodes");
        let policy = policy();
        let mut consumer = NullDecisionConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["explain", "in.jsonl", "--config", "c.toml", "--json"],
            |_: &str| Ok(minimal_config_source().to_owned()),
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, crate::status::ExitCode::Success);
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "{\"schema_version\":1,\"record_type\":\"explain_header\"}\n\
             {\"schema_version\":1,\"record_type\":\"explanation\",\"monotonic_ns\":1,\"reasons\":[\
             {\"kind\":\"decision\",\"previous_state\":\"responsive\",\"next_state\":\"boost\",\"desired_profile\":\"boost\",\"reason\":\"cpu >= 20%\"}\
             ]}\n"
        );
    }

    #[test]
    fn cli_usage_error_reports_broken_pipe_on_the_output_writer_as_a_clean_success() {
        let policy = policy();
        let mut consumer = NullDecisionConsumer;
        let code = run_cli(
            Vec::<&str>::new(),
            never_read_config,
            never_read_input,
            &policy,
            &mut consumer,
            &mut ExactFailingWriter(io::ErrorKind::BrokenPipe),
        );
        assert_eq!(code, crate::status::ExitCode::Success);
    }

    #[test]
    fn null_decision_consumer_reused_from_replay_never_computes_a_decision() {
        let mut consumer = NullDecisionConsumer;
        assert_eq!(consumer.observe(&valid_sample(1)), None);
    }
}
