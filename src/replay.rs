//! Deterministic replay of a versioned JSON Lines telemetry trace without
//! reading live telemetry, a real clock, or opening `/dev/cros_ec` (design
//! §17, Slice 3.6).
//!
//! This module deliberately has no import of `crate::ec`, `crate::transaction`,
//! or `crate::sampler`'s live observer, and no clock trait of any kind: every
//! input this module ever sees is a recorded [`crate::trace::TraceSample`]
//! (with its own recorded `monotonic_ns`) already decoded from trace text a
//! caller supplied. There is no scheduling loop, no sleeping, and no process
//! cancellation seam here, unlike `record.rs`/`watch.rs` -- replay is a pure,
//! synchronous pass over an already-complete trace.
//!
//! [`DecisionConsumer`] is the only capability [`replay_records`] needs beyond
//! the trace itself. It is the seam Phase 4's real pure policy reducer
//! (design §14: `fn step(config, state, sample) -> Decision`) will implement
//! directly; this slice's tests use fake/pure consumers only.
//! [`replay_records`] never constructs a
//! [`crate::trace::TraceRecord::ProposedAction`],
//! [`crate::trace::TraceRecord::CompletedAction`], or
//! [`crate::trace::TraceRecord::Decision`] itself -- every such record in the
//! output is either copied unchanged from the input trace
//! ([`ReplayRecord::Recorded`]) or is a [`ComputedDecision`] wrapped in the
//! distinct [`ReplayRecord::Computed`] variant, so recorded facts and
//! policy-derived output can never be confused with each other or with a real
//! profile write.
//!
//! Alternate-config what-if replay: `--config FILE` is optional. When given
//! and its validated [`crate::trace::ConfigurationDigest`] matches the
//! trace's own recorded digest, replay proceeds normally (not labeled
//! alternate). When it differs, this is only accepted as the explicitly
//! requested alternate-config what-if path -- gated by a second,
//! also-explicit `--allow-alternate-config` flag -- and never silently
//! changes the meaning of an ordinary replay; without that second flag a
//! digest mismatch is a structured [`ReplayError::ConfigDigestMismatch`].
//! Recorded facts never change because of this flag; only which
//! [`ComputedDecision`]s a caller-supplied, config-aware [`DecisionConsumer`]
//! happens to compute can differ, and the output header always carries the
//! `alternate_configuration` label whenever the flag was used, independent of
//! whether the computed decisions actually differ from a non-alternate run.

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::io::{self, Write};

use crate::config;
use crate::platform::ProfilePolicy;
use crate::status::{ExitCode, push_json_string};
use crate::trace::{
    self, ConfigurationDigest, TraceAction, TraceContext, TraceDecodeError, TraceRecord,
    TraceSample,
};

/// The only capability [`replay_records`] needs beyond the recorded trace
/// itself.
///
/// A future Phase 4 policy reducer implements this trait directly: `observe`
/// receives one recorded [`TraceSample`] (including its own recorded
/// `monotonic_ns`) and returns the newly computed decision, if this tick
/// produced one. It must remain pure: no file, clock, or EC device access,
/// and no dependence on wall-clock time or the process environment.
/// Implementors typically hold their own running policy state between calls
/// (`&mut self`).
///
/// `observe` is called only for [`TraceRecord::Sample`] records encountered
/// in trace order; every other recorded record kind (including any
/// [`TraceRecord::Decision`]/[`TraceRecord::ProposedAction`]/
/// [`TraceRecord::CompletedAction`] a Phase-4-produced recording already
/// contains) passes through [`replay_records`] unchanged as
/// [`ReplayRecord::Recorded`] without ever being shown to this trait.
pub trait DecisionConsumer {
    /// Observes one recorded sample and returns the newly computed decision,
    /// if any, this tick produced.
    fn observe(&mut self, sample: &TraceSample) -> Option<ComputedDecision>;
}

/// A decision computed on replay by an injected [`DecisionConsumer`],
/// clearly distinguished from any recorded fact
/// ([`ReplayRecord::Recorded`]). Mirrors
/// [`crate::trace::TraceDecision`]'s shape (design §14/§17: old state, new
/// state, desired profile, and reason) without being tied to the on-disk
/// trace schema, since a computed decision is never itself written back into
/// a trace file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputedDecision {
    pub monotonic_ns: u64,
    pub previous_state: String,
    pub next_state: String,
    pub desired_profile: String,
    pub reason: String,
}

/// One line of replay output: either a fact copied unchanged from the input
/// trace, or a decision newly computed by the injected [`DecisionConsumer`]
/// during this replay. The two are never the same enum variant, so recorded
/// facts and policy-derived output cannot be confused by a caller matching
/// on this type.
#[derive(Debug, Clone, PartialEq)]
// `ComputedDecision` deliberately does not repeat a full `TraceContext`
// (unlike every `TraceRecord` variant), so it is much smaller than
// `TraceRecord`; a replay's `Vec<ReplayRecord>` is bounded by the same
// 16 KiB-per-line trace this crate already holds fully in memory, so
// boxing the larger variant would add indirection without a measurable
// benefit here.
#[allow(clippy::large_enum_variant)]
pub enum ReplayRecord {
    /// A fact copied unchanged from the input trace.
    Recorded(TraceRecord),
    /// A decision computed during this replay; never present in the input.
    Computed(ComputedDecision),
}

/// Versioned, deterministic replay output.
///
/// `alternate_configuration` is `true` only when replay used an explicitly
/// requested configuration whose digest differs from the trace's own
/// recorded [`ConfigurationDigest`] (the "alternate-config path"); it is
/// carried regardless of whether the computed decisions this run happens to
/// produce differ from a non-alternate run.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayOutput {
    pub schema_version: u32,
    pub alternate_configuration: bool,
    pub records: Vec<ReplayRecord>,
}

/// Why [`replay_records`]/[`replay_trace`] stopped before producing a
/// complete [`ReplayOutput`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayError {
    /// The trace input itself failed [`trace::decode_json_lines`]: malformed
    /// JSON, an unsupported schema version, or any other structural decode
    /// failure.
    Decode(TraceDecodeError),
    /// The trace does not begin with a [`TraceRecord::Metadata`] record.
    MissingMetadata,
    /// A second [`TraceRecord::Metadata`] record appeared after the first.
    UnexpectedMetadata,
    /// A record's `monotonic_ns` is smaller than an earlier record's, i.e.
    /// recorded timestamps are not non-decreasing.
    TimestampOutOfOrder { previous_ns: u64, found_ns: u64 },
    /// A [`TraceRecord::ProposedAction`] appeared without an intervening
    /// [`TraceRecord::Decision`] since the start of the trace or the last
    /// resolved action -- a proposal must be justified by a decision.
    ActionWithoutDecision {
        monotonic_ns: u64,
        sensor_index: u32,
    },
    /// A [`TraceRecord::CompletedAction`] appeared without a matching
    /// outstanding [`TraceRecord::ProposedAction`] for the same sensor and
    /// candidate endpoints -- a completion must fulfill a real proposal,
    /// never stand alone.
    CompletedActionWithoutProposal {
        monotonic_ns: u64,
        sensor_index: u32,
    },
    /// An explicitly supplied `--config` validated to a
    /// [`ConfigurationDigest`] that differs from the trace's own recorded
    /// digest, and the caller did not explicitly request the
    /// alternate-config what-if path.
    ConfigDigestMismatch,
}

impl fmt::Display for ReplayError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(error) => write!(formatter, "trace input could not be decoded: {error:?}"),
            Self::MissingMetadata => {
                formatter.write_str("trace input must begin with a metadata record")
            }
            Self::UnexpectedMetadata => {
                formatter.write_str("trace input contains more than one metadata record")
            }
            Self::TimestampOutOfOrder {
                previous_ns,
                found_ns,
            } => write!(
                formatter,
                "trace input timestamps are not non-decreasing: {found_ns} follows {previous_ns}"
            ),
            Self::ActionWithoutDecision {
                monotonic_ns,
                sensor_index,
            } => write!(
                formatter,
                "proposed action for sensor {sensor_index} at {monotonic_ns}ns has no preceding decision"
            ),
            Self::CompletedActionWithoutProposal {
                monotonic_ns,
                sensor_index,
            } => write!(
                formatter,
                "completed action for sensor {sensor_index} at {monotonic_ns}ns has no matching outstanding proposal"
            ),
            Self::ConfigDigestMismatch => formatter.write_str(
                "configuration digest does not match the trace's recorded configuration; pass \
                 --allow-alternate-config to replay under an alternate configuration",
            ),
        }
    }
}

fn leading_metadata_context(records: &[TraceRecord]) -> Result<&TraceContext, ReplayError> {
    match records.first() {
        Some(TraceRecord::Metadata(context)) => Ok(context),
        _ => Err(ReplayError::MissingMetadata),
    }
}

/// Pure replay orchestration over an already-decoded trace: no file, clock,
/// or EC device access anywhere in this function.
///
/// Two deliberate passes: [`validate_trace_structure`] first proves the
/// entire trace is structurally sound (leading metadata already checked by
/// the caller, non-decreasing timestamps, and action consistency -- see
/// [`ReplayError`]) with no observation of `consumer` at all, so a
/// structurally invalid trace never partially executes policy logic on
/// out-of-order or otherwise inconsistent data. Only once that full proof
/// succeeds does the second pass feed every recorded [`TraceSample`] to
/// `consumer`, in trace order. Every input record is preserved unchanged as
/// [`ReplayRecord::Recorded`]; any decision `consumer` computes for a sample
/// becomes a distinct [`ReplayRecord::Computed`] entry immediately following
/// that sample.
///
/// # Errors
///
/// Returns the exact [`ReplayError`] naming the first structural violation
/// encountered, in trace order.
pub fn replay_records(
    records: &[TraceRecord],
    consumer: &mut impl DecisionConsumer,
    alternate_configuration: bool,
) -> Result<ReplayOutput, ReplayError> {
    leading_metadata_context(records)?;
    validate_trace_structure(&records[1..])?;

    let mut output_records = vec![ReplayRecord::Recorded(records[0].clone())];
    for record in &records[1..] {
        output_records.push(ReplayRecord::Recorded(record.clone()));
        if let TraceRecord::Sample(sample) = record {
            if let Some(decision) = consumer.observe(sample) {
                output_records.push(ReplayRecord::Computed(decision));
            }
        }
    }

    Ok(ReplayOutput {
        schema_version: trace::SCHEMA_VERSION,
        alternate_configuration,
        records: output_records,
    })
}

/// Proves every record after the leading metadata is structurally sound,
/// without observing any [`TraceSample`] through a [`DecisionConsumer`]:
/// timestamps are non-decreasing, no second [`TraceRecord::Metadata`]
/// appears, every [`TraceRecord::ProposedAction`] is justified by a
/// preceding [`TraceRecord::Decision`], and every
/// [`TraceRecord::CompletedAction`] fulfills a matching outstanding
/// proposal for the same sensor and candidate endpoints.
fn validate_trace_structure(records: &[TraceRecord]) -> Result<(), ReplayError> {
    let mut last_ns: Option<u64> = None;
    let mut saw_decision_since_last_action = false;
    let mut open_proposals: HashMap<u32, TraceAction> = HashMap::new();

    for record in records {
        let ns = match record {
            TraceRecord::Metadata(_) => return Err(ReplayError::UnexpectedMetadata),
            TraceRecord::Sample(sample) => sample.monotonic_ns,
            TraceRecord::Decision(decision) => {
                saw_decision_since_last_action = true;
                decision.monotonic_ns
            }
            TraceRecord::ProposedAction(action) => {
                if !saw_decision_since_last_action {
                    return Err(ReplayError::ActionWithoutDecision {
                        monotonic_ns: action.monotonic_ns,
                        sensor_index: action.sensor_index,
                    });
                }
                saw_decision_since_last_action = false;
                open_proposals.insert(action.sensor_index, action.clone());
                action.monotonic_ns
            }
            TraceRecord::CompletedAction(action) => {
                let matches_open =
                    open_proposals
                        .get(&action.sensor_index)
                        .is_some_and(|proposed| {
                            proposed.candidate_fan_off_kelvin == action.candidate_fan_off_kelvin
                                && proposed.candidate_fan_max_kelvin
                                    == action.candidate_fan_max_kelvin
                        });
                if matches_open {
                    open_proposals.remove(&action.sensor_index);
                } else {
                    return Err(ReplayError::CompletedActionWithoutProposal {
                        monotonic_ns: action.monotonic_ns,
                        sensor_index: action.sensor_index,
                    });
                }
                action.monotonic_ns
            }
            TraceRecord::Error(error) => error.monotonic_ns,
        };
        if let Some(previous) = last_ns {
            if ns < previous {
                return Err(ReplayError::TimestampOutOfOrder {
                    previous_ns: previous,
                    found_ns: ns,
                });
            }
        }
        last_ns = Some(ns);
    }
    Ok(())
}

/// Decodes `input` as a v1 trace, then replays it exactly like
/// [`replay_records`]. This is the only function in this module that parses
/// raw trace text; it never reads a file, clock, or EC device itself --
/// `input` is a caller-supplied, already-read string.
///
/// # Errors
///
/// Returns [`ReplayError::Decode`] for a malformed trace, or any
/// [`replay_records`] error for a structurally invalid one.
pub fn replay_trace(
    input: &str,
    consumer: &mut impl DecisionConsumer,
    alternate_configuration: bool,
) -> Result<ReplayOutput, ReplayError> {
    let records = trace::decode_json_lines(input).map_err(ReplayError::Decode)?;
    replay_records(&records, consumer, alternate_configuration)
}

/// Encodes deterministic, versioned JSON Lines replay output. Recorded facts
/// reuse [`trace::encode_record`]'s own canonical encoding verbatim
/// (embedded, not re-escaped, as the `record` field's raw JSON value), so a
/// recorded line's bytes are identical whether read from the original trace
/// or from replay output; computed decisions use their own small explicit
/// schema. Every line starts with `schema_version` and a `record_type`
/// discriminator, mirroring `trace.rs`'s own per-line convention.
///
/// # Panics
///
/// Never panics in practice: every [`ReplayRecord::Recorded`] value in an
/// [`ReplayOutput`] produced by [`replay_records`]/[`replay_trace`]
/// originated from an input `&[TraceRecord]` slice, and this module's own
/// CLI path (the only production caller) always builds that slice from
/// [`trace::decode_json_lines`], whose own validation already guarantees
/// every value [`trace::encode_record`] itself re-checks (finite/in-range
/// CPU percentages, ordered cores, and issue-list/validity consistency). A
/// direct library caller that hand-builds an invalid `TraceRecord` and
/// passes it through [`replay_records`] unchanged could still reach this
/// panic; see `encode_replay_output_panics_for_a_hand_built_invalid_recorded_sample`
/// for a direct, exercised demonstration of exactly that case.
#[must_use]
pub fn encode_replay_output(output: &ReplayOutput) -> String {
    let mut text = String::new();
    writeln!(
        text,
        "{{\"schema_version\":{},\"record_type\":\"replay_header\",\"alternate_configuration\":{}}}",
        output.schema_version, output.alternate_configuration
    )
    .expect("string write");
    for record in &output.records {
        match record {
            ReplayRecord::Recorded(trace_record) => {
                let encoded = trace::encode_record(trace_record).expect(
                    "replay only re-encodes records already produced by trace::decode_json_lines",
                );
                writeln!(
                    text,
                    "{{\"schema_version\":{},\"record_type\":\"recorded\",\"record\":{encoded}}}",
                    output.schema_version
                )
                .expect("string write");
            }
            ReplayRecord::Computed(decision) => {
                write!(
                    text,
                    "{{\"schema_version\":{},\"record_type\":\"computed_decision\",\"monotonic_ns\":{},\"previous_state\":",
                    output.schema_version, decision.monotonic_ns
                )
                .expect("string write");
                push_json_string(&mut text, &decision.previous_state);
                text.push_str(",\"next_state\":");
                push_json_string(&mut text, &decision.next_state);
                text.push_str(",\"desired_profile\":");
                push_json_string(&mut text, &decision.desired_profile);
                text.push_str(",\"reason\":");
                push_json_string(&mut text, &decision.reason);
                text.push_str("}\n");
            }
        }
    }
    text
}

/// A pure summary of one computed replay's [`ComputedDecision`] sequence
/// (Phase 4 Slice 4.8), for the orchestrator's threshold-review evidence
/// (design's own "record threshold changes... do not hide tuning constants"
/// requirement needs *some* small aggregate view of a replay beyond the raw
/// per-tick sequence). Deliberately minimal and not part of the on-disk
/// trace schema: [`crate::trace::encode_record`]/[`encode_replay_output`]
/// already version the machine-readable output, so this is a plain struct
/// plus a human-readable [`std::fmt::Display`] for the review, not a new
/// schema.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReplaySummary {
    /// Total number of ticks a [`DecisionConsumer`] computed a decision for.
    pub decision_count: u32,
    /// Number of ticks whose `previous_state` differs from its `next_state`.
    pub transition_count: u32,
    /// Number of ticks that proposed a *new* non-empty desired profile,
    /// mirroring [`crate::action::observe::ObservePlanner::plan`]'s own
    /// idempotent "only a changed desired profile counts" rule: a
    /// [`crate::policy::WriteDisposition::NoWrite`] tick (empty
    /// `desired_profile`) neither counts as a proposal nor resets the
    /// "last proposed" tracking, exactly like that planner's own behavior.
    pub proposal_count: u32,
    /// Total elapsed time (by consecutive `monotonic_ns` deltas) spent with
    /// each `next_state` label active, in first-seen order. The final
    /// decision's own trailing duration is not counted (there is no next
    /// tick to measure it against).
    pub time_in_state_ns: Vec<(String, u64)>,
}

impl fmt::Display for ReplaySummary {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            formatter,
            "{} decisions, {} transitions, {} proposals",
            self.decision_count, self.transition_count, self.proposal_count
        )?;
        for (state, nanos) in &self.time_in_state_ns {
            writeln!(formatter, "  {state}: {nanos}ns")?;
        }
        Ok(())
    }
}

/// Summarizes one [`ReplayOutput`]'s computed decisions (recorded facts are
/// ignored: this is a summary of what the reducer *decided*, not of the
/// telemetry it decided over).
#[must_use]
pub fn summarize_replay(output: &ReplayOutput) -> ReplaySummary {
    let computed: Vec<&ComputedDecision> = output
        .records
        .iter()
        .filter_map(|record| match record {
            ReplayRecord::Computed(decision) => Some(decision),
            ReplayRecord::Recorded(_) => None,
        })
        .collect();

    let mut summary = ReplaySummary {
        decision_count: u32::try_from(computed.len()).unwrap_or(u32::MAX),
        ..ReplaySummary::default()
    };
    let mut last_profile: Option<&str> = None;
    for (index, decision) in computed.iter().enumerate() {
        if decision.previous_state != decision.next_state {
            summary.transition_count += 1;
        }
        if !decision.desired_profile.is_empty()
            && Some(decision.desired_profile.as_str()) != last_profile
        {
            summary.proposal_count += 1;
            last_profile = Some(decision.desired_profile.as_str());
        }
        if let Some(next) = computed.get(index + 1) {
            let elapsed = next.monotonic_ns.saturating_sub(decision.monotonic_ns);
            match summary
                .time_in_state_ns
                .iter_mut()
                .find(|(state, _)| *state == decision.next_state)
            {
                Some((_, total)) => *total += elapsed,
                None => summary
                    .time_in_state_ns
                    .push((decision.next_state.clone(), elapsed)),
            }
        }
    }
    summary
}

/// [`DecisionConsumer`] used by [`run_production_cli`] when no `--config`
/// (or no usable `[policy]` table -- see [`select_consumer`]) is available:
/// it never computes a decision, so replay output contains only recorded
/// facts. Phase 4 Slice 4.8 added the real reducer-backed alternative,
/// [`PolicyDecisionConsumer`]; this type remains the correct choice for a
/// trace with no policy configuration to replay against.
#[derive(Debug, Default)]
pub struct NullDecisionConsumer;

impl DecisionConsumer for NullDecisionConsumer {
    fn observe(&mut self, _sample: &TraceSample) -> Option<ComputedDecision> {
        None
    }
}

/// Wires the real pure policy reducer ([`crate::policy::step`]) into replay
/// as a [`DecisionConsumer`] (Phase 4 Slice 4.8). Tracks its own running
/// [`crate::policy::PolicyState`] across calls, exactly the way a live
/// daemon tick does (`crate::daemon`'s `run_loop`), so replaying a whole
/// trace reproduces the same transition sequence a live run over the same
/// samples would have produced.
///
/// **Conversion-failure rule (adjudicated):**
/// [`crate::policy::PolicyInput::from_trace_sample`] can fail when a
/// recorded raw value is not a valid domain value (a hand-edited or
/// future-producer-bug trace, not a real live capture -- see that
/// function's own doc comment; live sampling can never produce this).
/// Neither "skip the sample" nor "panic" is a safe choice here: skipping
/// would silently hide a bad sample from the review evidence this consumer
/// exists to produce, and a replay tool must never panic on untrusted
/// recorded input. The rule this slice adjudicates: a conversion failure is
/// treated exactly like an ordinary invalid sample -- fed to the reducer as
/// [`crate::policy::PolicyValidity::Invalid`] with `issue_count: 1`
/// ([`crate::policy::PolicyInput::invalid`], built directly from the
/// sample's own always-present `monotonic_ns`, since the conversion failure
/// means no other field of the sample can be trusted). `1` is this rule's
/// own choice, not a count carried by
/// [`crate::policy::PolicyInputConversionError`] itself (that type has no
/// numeric field): each conversion failure names exactly one untrustworthy
/// field, so it is counted as exactly one issue.
///
/// **Reason-string mapping:** reuses [`crate::action::trace_decision`]
/// directly -- `monotonic_ns`/`previous_state`/`next_state`/`desired_profile`/
/// `reason` all come from that function's own already-established mapping
/// (`desired_profile` empty for [`crate::policy::WriteDisposition::NoWrite`],
/// `reason` from [`crate::policy::Reason`]'s own `Display`) -- so a live
/// daemon's [`crate::trace::TraceDecision`] and this consumer's
/// [`ComputedDecision`] for the same `(previous_state, Decision)` pair
/// render byte-identically; neither invents a second reason-text
/// convention.
pub struct PolicyDecisionConsumer {
    config: crate::config::PolicyConfig,
    state: crate::policy::PolicyState,
}

impl PolicyDecisionConsumer {
    /// Builds a consumer starting from [`crate::policy::PolicyState::initial`],
    /// exactly like a freshly started daemon.
    #[must_use]
    pub fn new(config: crate::config::PolicyConfig) -> Self {
        Self {
            config,
            state: crate::policy::PolicyState::initial(),
        }
    }
}

impl DecisionConsumer for PolicyDecisionConsumer {
    fn observe(&mut self, sample: &TraceSample) -> Option<ComputedDecision> {
        let previous_state = self.state;
        let input =
            crate::policy::PolicyInput::from_trace_sample(sample).unwrap_or_else(|_error| {
                crate::policy::PolicyInput::invalid(
                    crate::telemetry::MonotonicTime::new(std::time::Duration::from_nanos(
                        sample.monotonic_ns,
                    )),
                    1,
                )
            });
        let decision = crate::policy::step(&self.config, &self.state, &input);
        self.state = decision.next_state;
        let trace_decision = crate::action::trace_decision(
            sample.context.clone(),
            sample.monotonic_ns,
            previous_state,
            &decision,
        );
        Some(ComputedDecision {
            monotonic_ns: trace_decision.monotonic_ns,
            previous_state: trace_decision.previous_state,
            next_state: trace_decision.next_state,
            desired_profile: trace_decision.desired_profile,
            reason: trace_decision.reason,
        })
    }
}

/// Either production [`DecisionConsumer`] [`run_production_cli`] can use,
/// chosen once at startup by [`select_consumer`]. A closed two-variant enum
/// (not a trait object): both variants are already known, small, concrete
/// types, so dynamic dispatch would add indirection without expressing
/// anything a `match` does not already say directly.
enum AnyDecisionConsumer {
    Null(NullDecisionConsumer),
    Policy(PolicyDecisionConsumer),
}

impl DecisionConsumer for AnyDecisionConsumer {
    fn observe(&mut self, sample: &TraceSample) -> Option<ComputedDecision> {
        match self {
            Self::Null(inner) => inner.observe(sample),
            Self::Policy(inner) => inner.observe(sample),
        }
    }
}

/// Resolves `config_path` (if any) to a [`crate::config::PolicyConfig`]
/// through the exact same `crate::config::parse`/`crate::config::validate`
/// pipeline every other entry point uses. Returns `None` for any failure
/// along the way (unreadable path, invalid syntax, invalid semantics, or a
/// validly-parsed configuration with no `[policy]` table at all -- design's
/// whole-item-optional `[policy]` -- Phase 4 Slice 4.1): the caller
/// ([`select_consumer`]) falls back to [`NullDecisionConsumer`] in every
/// such case rather than duplicating a second error-presentation path here.
/// The authoritative user-facing error for a genuinely broken `--config`
/// still comes from [`run_cli`]'s own, separate
/// [`resolve_config_digest`]/digest-mismatch handling, which every
/// `--config` invocation already goes through regardless of which consumer
/// this function selects.
fn resolve_policy_config<R>(
    config_path: &str,
    read_config: R,
    policy: &ProfilePolicy,
) -> Option<crate::config::PolicyConfig>
where
    R: FnOnce(&str) -> io::Result<String>,
{
    let source = read_config(config_path).ok()?;
    let document = config::parse(&source).ok()?;
    let configuration = config::validate(&document, policy).ok()?;
    configuration.policy().cloned()
}

/// Chooses [`run_production_cli`]'s [`DecisionConsumer`]: [`PolicyDecisionConsumer`]
/// when `config_path` is given and resolves to a usable
/// [`crate::config::PolicyConfig`] (Phase 4 Slice 4.8), [`NullDecisionConsumer`]
/// otherwise (`config_path` absent, or [`resolve_policy_config`] could not
/// produce one) -- digest rules are unaffected by this choice; they remain
/// [`run_cli`]'s own, unconditional responsibility.
fn select_consumer<R>(
    config_path: Option<&str>,
    read_config: R,
    policy: &ProfilePolicy,
) -> AnyDecisionConsumer
where
    R: FnOnce(&str) -> io::Result<String>,
{
    let Some(config_path) = config_path else {
        return AnyDecisionConsumer::Null(NullDecisionConsumer);
    };
    match resolve_policy_config(config_path, read_config, policy) {
        Some(policy_config) => {
            AnyDecisionConsumer::Policy(PolicyDecisionConsumer::new(policy_config))
        }
        None => AnyDecisionConsumer::Null(NullDecisionConsumer),
    }
}

fn io_error_code(error: &io::Error) -> ExitCode {
    if error.kind() == io::ErrorKind::PermissionDenied {
        ExitCode::Permission
    } else {
        ExitCode::Transport
    }
}

fn replay_error_code(error: &ReplayError) -> ExitCode {
    match error {
        ReplayError::Decode(_)
        | ReplayError::MissingMetadata
        | ReplayError::UnexpectedMetadata
        | ReplayError::TimestampOutOfOrder { .. }
        | ReplayError::ActionWithoutDecision { .. }
        | ReplayError::CompletedActionWithoutProposal { .. }
        | ReplayError::ConfigDigestMismatch => ExitCode::Verification,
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
        "usage: framework-fanctl replay INPUT.jsonl [--config FILE] [--allow-alternate-config]\n",
        ExitCode::Usage,
    )
}

struct ReplayArguments {
    input: String,
    config: Option<String>,
    allow_alternate: bool,
}

/// Parses the fixed `replay INPUT.jsonl [--config FILE [--allow-alternate-config]]`
/// argument shape. `--allow-alternate-config` is only accepted alongside
/// `--config`; any other shape (including `--allow-alternate-config` on its
/// own) is rejected as a usage error.
fn parse_replay_arguments<S: AsRef<str>>(arguments: &[S]) -> Option<ReplayArguments> {
    match arguments {
        [command, input] if command.as_ref() == "replay" => Some(ReplayArguments {
            input: input.as_ref().to_owned(),
            config: None,
            allow_alternate: false,
        }),
        [command, input, flag, config]
            if command.as_ref() == "replay" && flag.as_ref() == "--config" =>
        {
            Some(ReplayArguments {
                input: input.as_ref().to_owned(),
                config: Some(config.as_ref().to_owned()),
                allow_alternate: false,
            })
        }
        [command, input, flag, config, alternate_flag]
            if command.as_ref() == "replay"
                && flag.as_ref() == "--config"
                && alternate_flag.as_ref() == "--allow-alternate-config" =>
        {
            Some(ReplayArguments {
                input: input.as_ref().to_owned(),
                config: Some(config.as_ref().to_owned()),
                allow_alternate: true,
            })
        }
        _ => None,
    }
}

/// Resolves an alternate `--config`'s [`ConfigurationDigest`], reusing
/// [`config::parse`]/[`config::validate`]'s exact error categories. Never
/// reads or matches platform identity: unlike `record`/`watch`/`apply`,
/// replay has no live host to verify against, only the trace's own already
/// recorded platform fingerprint.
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
            format!("replay: error\nerror: failed to read configuration: {error}\n"),
        )
    })?;
    let document = config::parse(&source).map_err(|error| {
        (
            ExitCode::InvalidConfigSyntax,
            format!("replay: error\nerror: invalid configuration syntax at {error}\n"),
        )
    })?;
    let configuration = config::validate(&document, policy).map_err(|errors| {
        let code = config::semantic_error_code(&errors);
        let mut text = String::from("replay: error\nerror: invalid configuration:\n");
        for violation in errors.violations() {
            writeln!(text, "  - {violation}").expect("string write");
        }
        (code, text)
    })?;
    Ok(ConfigurationDigest::from_configuration(&configuration))
}

/// Validates `replay INPUT.jsonl [--config FILE [--allow-alternate-config]]`
/// and orchestrates replay through fully injected seams. Argument validation
/// completes before either `read_input` or `read_config` is ever called.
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
    let Some(parsed) = parse_replay_arguments(&arguments) else {
        return usage_error(output);
    };
    let input_text = match read_input(&parsed.input) {
        Ok(text) => text,
        Err(error) => {
            return write_text_or_exit(
                output,
                &format!("replay: error\nerror: failed to read trace input: {error}\n"),
                io_error_code(&error),
            );
        }
    };
    let records = match trace::decode_json_lines(&input_text) {
        Ok(records) => records,
        Err(error) => {
            return write_text_or_exit(
                output,
                &format!("replay: error\nerror: {}\n", ReplayError::Decode(error)),
                ExitCode::Verification,
            );
        }
    };
    let recorded_digest = match leading_metadata_context(&records) {
        Ok(context) => context.configuration_digest.clone(),
        Err(error) => {
            return write_text_or_exit(
                output,
                &format!("replay: error\nerror: {error}\n"),
                ExitCode::Verification,
            );
        }
    };
    let alternate_configuration = match &parsed.config {
        None => false,
        Some(config_path) => {
            let digest = match resolve_config_digest(config_path, read_config, policy) {
                Ok(digest) => digest,
                Err((code, message)) => return write_text_or_exit(output, &message, code),
            };
            if digest == recorded_digest {
                false
            } else if parsed.allow_alternate {
                true
            } else {
                return write_text_or_exit(
                    output,
                    &format!(
                        "replay: error\nerror: {}\n",
                        ReplayError::ConfigDigestMismatch
                    ),
                    ExitCode::Verification,
                );
            }
        }
    };
    match replay_records(&records, consumer, alternate_configuration) {
        Ok(replay_output) => write_text_or_exit(
            output,
            &encode_replay_output(&replay_output),
            ExitCode::Success,
        ),
        Err(error) => write_text_or_exit(
            output,
            &format!("replay: error\nerror: {error}\n"),
            replay_error_code(&error),
        ),
    }
}

/// Production `replay` adapter used by `framework-fanctl`. It reads only the
/// two caller-named files (`INPUT.jsonl` and, if given, `--config FILE`)
/// through `std::fs::read_to_string`; it opens no `/proc`, `/sys`, hwmon,
/// power-supply, DMI, or `/dev/cros_ec` path. Uses
/// [`PolicyDecisionConsumer`] when `--config` names a usable
/// `[policy]`-bearing configuration (Phase 4 Slice 4.8), [`NullDecisionConsumer`]
/// otherwise -- see [`select_consumer`] for the exact rule; digest
/// validation (`--config`/`--allow-alternate-config`) is unconditional and
/// unaffected by this choice.
#[cfg(not(test))]
pub fn run_production_cli<A, S>(arguments: A, output: &mut impl Write) -> ExitCode
where
    A: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let arguments: Vec<S> = arguments.into_iter().collect();
    let policy = crate::platform::direct_apu_profile_policy();
    let config_path = parse_replay_arguments(&arguments).and_then(|parsed| parsed.config);
    let mut consumer = select_consumer(
        config_path.as_deref(),
        |path: &str| std::fs::read_to_string(path),
        &policy,
    );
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
    use crate::trace::{
        TraceAction, TraceCpuUtilization, TraceDecision, TraceError, TracePlatformFingerprint,
        TraceValidity,
    };
    use std::collections::VecDeque;

    // ---- Fixtures ---------------------------------------------------------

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

    fn decision_record(
        ctx: &TraceContext,
        monotonic_ns: u64,
        previous_state: &str,
        next_state: &str,
        desired_profile: &str,
        reason: &str,
    ) -> TraceRecord {
        TraceRecord::Decision(TraceDecision {
            context: ctx.clone(),
            monotonic_ns,
            previous_state: previous_state.to_owned(),
            next_state: next_state.to_owned(),
            desired_profile: desired_profile.to_owned(),
            reason: reason.to_owned(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn action(
        ctx: &TraceContext,
        monotonic_ns: u64,
        sensor_index: u32,
        previous_fan_off_kelvin: u32,
        previous_fan_max_kelvin: u32,
        candidate_fan_off_kelvin: u32,
        candidate_fan_max_kelvin: u32,
    ) -> TraceAction {
        TraceAction {
            context: ctx.clone(),
            monotonic_ns,
            sensor_index,
            previous_fan_off_kelvin,
            previous_fan_max_kelvin,
            candidate_fan_off_kelvin,
            candidate_fan_max_kelvin,
        }
    }

    fn error_record(
        ctx: &TraceContext,
        monotonic_ns: u64,
        category: &str,
        message: &str,
    ) -> TraceRecord {
        TraceRecord::Error(TraceError {
            context: ctx.clone(),
            monotonic_ns,
            category: category.to_owned(),
            message: message.to_owned(),
        })
    }

    fn computed(
        monotonic_ns: u64,
        previous_state: &str,
        next_state: &str,
        desired_profile: &str,
        reason: &str,
    ) -> ComputedDecision {
        ComputedDecision {
            monotonic_ns,
            previous_state: previous_state.to_owned(),
            next_state: next_state.to_owned(),
            desired_profile: desired_profile.to_owned(),
            reason: reason.to_owned(),
        }
    }

    fn minimal_config_source() -> &'static str {
        "version = 1\n\
         baseline_profile = \"responsive\"\n\
         \n\
         [profiles.responsive.apu]\n\
         fan_off_c = 55\n\
         fan_max_c = 85\n"
    }

    fn policy() -> ProfilePolicy {
        crate::platform::direct_apu_profile_policy()
    }

    /// The exact [`ConfigurationDigest`] `minimal_config_source()`/`policy()`
    /// resolve to, so fixture traces can be built with a matching or
    /// deliberately differing recorded digest.
    fn minimal_config_digest() -> ConfigurationDigest {
        let document = config::parse(minimal_config_source()).expect("fixture config parses");
        let configuration =
            config::validate(&document, &policy()).expect("fixture config validates");
        ConfigurationDigest::from_configuration(&configuration)
    }

    /// A [`DecisionConsumer`] returning one caller-supplied outcome per
    /// [`DecisionConsumer::observe`] call, in order, and recording every
    /// sample it was shown so tests can assert exactly what -- and only
    /// what -- reached the consumer.
    struct FakeConsumer {
        results: VecDeque<Option<ComputedDecision>>,
        observed: Vec<TraceSample>,
    }
    impl FakeConsumer {
        fn new(results: impl IntoIterator<Item = Option<ComputedDecision>>) -> Self {
            Self {
                results: results.into_iter().collect(),
                observed: Vec::new(),
            }
        }
    }
    impl DecisionConsumer for FakeConsumer {
        fn observe(&mut self, sample: &TraceSample) -> Option<ComputedDecision> {
            self.observed.push(sample.clone());
            self.results.pop_front().expect("consumer exhausted")
        }
    }

    /// Proves the consumer is never invoked when a fixture trace contains no
    /// [`TraceRecord::Sample`] records at all.
    struct NeverConsumer;
    impl DecisionConsumer for NeverConsumer {
        fn observe(&mut self, _: &TraceSample) -> Option<ComputedDecision> {
            panic!("consumer must not be called for a non-sample record")
        }
    }

    // ---- PolicyDecisionConsumer (Phase 4 Slice 4.8: the real reducer wired
    // into replay) -----------------------------------------------------------

    fn policy_config_source() -> &'static str {
        "version = 1\n\
         baseline_profile = \"responsive\"\n\
         \n\
         [profiles.responsive.apu]\n\
         fan_off_c = 55\n\
         fan_max_c = 85\n\
         \n\
         [profiles.boost.apu]\n\
         fan_off_c = 50\n\
         fan_max_c = 80\n\
         \n\
         [policy]\n\
         sample_interval_ms = 1000\n\
         enter_cpu_percent = 20.0\n\
         enter_apu_rise_c_per_second = 4.0\n\
         minimum_boost_seconds = 5\n\
         exit_cpu_percent = 10.0\n\
         exit_apu_below_c = 65\n\
         exit_valid_samples = 3\n\
         recovery_valid_samples = 3\n\
         boost_profile = \"boost\"\n"
    }

    fn policy_config() -> crate::config::PolicyConfig {
        let document = config::parse(policy_config_source()).expect("fixture config parses");
        let configuration =
            config::validate(&document, &policy()).expect("fixture config validates");
        configuration
            .policy()
            .expect("fixture has [policy]")
            .clone()
    }

    fn low_load_sample(ctx: &TraceContext, monotonic_ns: u64) -> TraceSample {
        let mut value = sample(ctx, monotonic_ns);
        value.cpu_utilization = Some(TraceCpuUtilization {
            aggregate_percent: Some(5.0),
            cores: Vec::new(),
        });
        value.apu_rise = Some(crate::trace::TraceApuTemperatureRise {
            delta_millidegrees: 0,
            elapsed_nanos: 1_000_000_000,
        });
        value
    }

    fn boost_triggering_sample(ctx: &TraceContext, monotonic_ns: u64) -> TraceSample {
        let mut value = sample(ctx, monotonic_ns);
        value.cpu_utilization = Some(TraceCpuUtilization {
            aggregate_percent: Some(40.0),
            cores: Vec::new(),
        });
        value.apu_rise = Some(crate::trace::TraceApuTemperatureRise {
            delta_millidegrees: 17_000,
            elapsed_nanos: 1_000_000_000,
        });
        value
    }

    #[test]
    fn policy_decision_consumer_computes_a_remaining_responsive_decision() {
        let ctx = context(1);
        let mut consumer = PolicyDecisionConsumer::new(policy_config());
        let decision = consumer
            .observe(&low_load_sample(&ctx, 1_000_000_000))
            .expect("the real reducer always computes a decision for a sample");
        assert_eq!(decision.monotonic_ns, 1_000_000_000);
        assert_eq!(decision.previous_state, "responsive");
        assert_eq!(decision.next_state, "responsive");
        assert_eq!(decision.desired_profile, "responsive");
        assert_eq!(
            decision.reason,
            "remaining responsive: no entry criteria satisfied"
        );
    }

    #[test]
    fn policy_decision_consumer_computes_an_entering_boost_decision() {
        let ctx = context(1);
        let mut consumer = PolicyDecisionConsumer::new(policy_config());
        // First sample establishes state; the second triggers boost entry.
        consumer
            .observe(&low_load_sample(&ctx, 1_000_000_000))
            .expect("decision");
        let decision = consumer
            .observe(&boost_triggering_sample(&ctx, 2_000_000_000))
            .expect("decision");
        assert_eq!(decision.previous_state, "responsive");
        assert_eq!(decision.next_state, "boost");
        assert_eq!(decision.desired_profile, "boost");
        assert!(
            decision.reason.starts_with("entering boost ("),
            "{}",
            decision.reason
        );
    }

    #[test]
    fn policy_decision_consumer_tracks_state_across_calls_like_a_live_daemon_tick() {
        let ctx = context(1);
        let mut consumer = PolicyDecisionConsumer::new(policy_config());
        let first = consumer
            .observe(&low_load_sample(&ctx, 1_000_000_000))
            .expect("decision");
        let second = consumer
            .observe(&low_load_sample(&ctx, 2_000_000_000))
            .expect("decision");
        assert_eq!(first.next_state, "responsive");
        // The second call's `previous_state` reflects the first call's
        // `next_state`, proving the consumer carries its own running
        // `PolicyState` across calls rather than resetting every time.
        assert_eq!(second.previous_state, first.next_state);
    }

    #[test]
    fn policy_decision_consumer_treats_a_conversion_failure_as_one_invalid_issue() {
        let ctx = context(1);
        let mut consumer = PolicyDecisionConsumer::new(policy_config());
        let mut broken = low_load_sample(&ctx, 1_000_000_000);
        // Out-of-range recorded CPU percentage: `PolicyInput::from_trace_sample`
        // fails to convert this sample at all (see that function's own
        // fallible-conversion doc comment).
        broken.cpu_utilization = Some(TraceCpuUtilization {
            aggregate_percent: Some(150.0),
            cores: Vec::new(),
        });
        let decision = consumer
            .observe(&broken)
            .expect("a conversion failure still produces a decision (adjudicated rule)");
        assert_eq!(decision.monotonic_ns, 1_000_000_000);
        assert_eq!(decision.previous_state, "responsive");
        assert_eq!(decision.next_state, "degraded");
        assert_eq!(decision.desired_profile, "");
        assert!(decision.reason.contains("1 issues"), "{}", decision.reason);
    }

    #[test]
    fn policy_decision_consumer_reason_text_matches_action_trace_decision_for_the_same_facts() {
        // Proves the "reuse, not invent" reason-string mapping decision:
        // this consumer's `ComputedDecision.reason`/`desired_profile` are
        // byte-identical to what `crate::action::trace_decision` (the exact
        // mapping a live daemon tick's own `TraceDecision` uses) would
        // produce for the identical `(previous_state, Decision)` pair.
        let ctx = context(1);
        let config = policy_config();
        let sample = low_load_sample(&ctx, 1_000_000_000);
        let input = crate::policy::PolicyInput::from_trace_sample(&sample).expect("valid");
        let state = crate::policy::PolicyState::initial();
        let decision = crate::policy::step(&config, &state, &input);
        let expected =
            crate::action::trace_decision(ctx.clone(), sample.monotonic_ns, state, &decision);

        let mut consumer = PolicyDecisionConsumer::new(config);
        let computed = consumer.observe(&sample).expect("decision");
        assert_eq!(computed.monotonic_ns, expected.monotonic_ns);
        assert_eq!(computed.previous_state, expected.previous_state);
        assert_eq!(computed.next_state, expected.next_state);
        assert_eq!(computed.desired_profile, expected.desired_profile);
        assert_eq!(computed.reason, expected.reason);
    }

    // ---- summarize_replay (Phase 4 Slice 4.8: review-evidence helper) -----

    #[test]
    fn summarize_replay_counts_transitions_time_in_state_and_proposals() {
        let ctx = context(1);
        let mut consumer = PolicyDecisionConsumer::new(policy_config());
        let mut records = vec![TraceRecord::Metadata(ctx.clone())];
        for record in [
            low_load_sample(&ctx, 0),
            low_load_sample(&ctx, 1_000_000_000),
            boost_triggering_sample(&ctx, 2_000_000_000),
            low_load_sample(&ctx, 3_000_000_000),
        ] {
            records.push(TraceRecord::Sample(record));
        }
        let output = replay_records(&records, &mut consumer, false).expect("replays");
        let summary = summarize_replay(&output);
        assert_eq!(summary.decision_count, 4);
        assert_eq!(summary.transition_count, 1);
        assert_eq!(summary.proposal_count, 2);
        assert_eq!(
            summary.time_in_state_ns,
            vec![
                ("responsive".to_owned(), 2_000_000_000),
                ("boost".to_owned(), 1_000_000_000),
            ]
        );
    }

    #[test]
    fn summarize_replay_ignores_recorded_facts_and_counts_only_computed_decisions() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 1_000_000_000)),
        ];
        let mut consumer = NullDecisionConsumer;
        let output = replay_records(&records, &mut consumer, false).expect("replays");
        let summary = summarize_replay(&output);
        assert_eq!(summary, ReplaySummary::default());
    }

    #[test]
    fn replay_summary_display_is_human_readable() {
        let summary = ReplaySummary {
            decision_count: 3,
            transition_count: 1,
            proposal_count: 2,
            time_in_state_ns: vec![("responsive".to_owned(), 2_000_000_000)],
        };
        let text = summary.to_string();
        assert!(text.contains("3 decisions"));
        assert!(text.contains("1 transitions"));
        assert!(text.contains("2 proposals"));
        assert!(text.contains("responsive: 2000000000ns"));
    }

    // ---- select_consumer (Phase 4 Slice 4.8: --config presence chooses the
    // production consumer) --------------------------------------------------

    #[test]
    fn select_consumer_without_a_config_path_is_null() {
        let consumer = select_consumer(
            None,
            |_: &str| unreachable!("no config path given"),
            &policy(),
        );
        assert!(matches!(consumer, AnyDecisionConsumer::Null(_)));
    }

    #[test]
    fn select_consumer_with_a_valid_policy_config_is_policy_backed() {
        let consumer = select_consumer(
            Some("cfg.toml"),
            |_: &str| Ok(policy_config_source().to_owned()),
            &policy(),
        );
        assert!(matches!(consumer, AnyDecisionConsumer::Policy(_)));
    }

    #[test]
    fn select_consumer_with_a_config_lacking_a_policy_table_falls_back_to_null() {
        let consumer = select_consumer(
            Some("cfg.toml"),
            |_: &str| Ok(minimal_config_source().to_owned()),
            &policy(),
        );
        assert!(matches!(consumer, AnyDecisionConsumer::Null(_)));
    }

    #[test]
    fn select_consumer_with_an_unreadable_config_falls_back_to_null() {
        let consumer = select_consumer(
            Some("cfg.toml"),
            |_: &str| Err(io::Error::from(io::ErrorKind::NotFound)),
            &policy(),
        );
        assert!(matches!(consumer, AnyDecisionConsumer::Null(_)));
    }

    /// `AnyDecisionConsumer::observe`'s two dispatch arms (`Null`/`Policy`),
    /// exercised through the enum itself -- not just the concrete
    /// `NullDecisionConsumer`/`PolicyDecisionConsumer` types the other
    /// direct tests in this module already cover -- by building each
    /// variant with `select_consumer` and driving both through
    /// `replay_records`, the exact way `run_production_cli` uses this enum
    /// (Slice 4.8 coverage-gate follow-up, 2026-07-19).
    #[test]
    fn any_decision_consumer_dispatches_through_both_the_null_and_policy_arms_via_replay() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(low_load_sample(&ctx, 1_000_000_000)),
        ];

        let mut null_consumer = select_consumer(
            None,
            |_: &str| unreachable!("no config path given"),
            &policy(),
        );
        assert!(matches!(null_consumer, AnyDecisionConsumer::Null(_)));
        let null_output =
            replay_records(&records, &mut null_consumer, false).expect("valid trace replays");
        assert_eq!(
            null_output.records.len(),
            2,
            "the null-backed consumer never computes a decision, so no `Computed` record is added"
        );

        let mut policy_consumer = select_consumer(
            Some("cfg.toml"),
            |_: &str| Ok(policy_config_source().to_owned()),
            &policy(),
        );
        assert!(matches!(policy_consumer, AnyDecisionConsumer::Policy(_)));
        let policy_output =
            replay_records(&records, &mut policy_consumer, false).expect("valid trace replays");
        assert_eq!(
            policy_output.records.len(),
            3,
            "the policy-backed consumer computes a decision for the one sample, adding a \
             `Computed` record"
        );
        assert!(matches!(
            policy_output.records[2],
            ReplayRecord::Computed(_)
        ));
    }

    // ---- replay_records: ordering and the exact decision sequence --------

    #[test]
    fn replay_records_feeds_only_recorded_samples_and_their_recorded_timestamps_to_the_consumer() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 10)),
            TraceRecord::Sample(sample(&ctx, 20)),
        ];
        let mut consumer = FakeConsumer::new([None, None]);
        replay_records(&records, &mut consumer, false).expect("valid trace replays");
        assert_eq!(
            consumer.observed,
            [sample(&ctx, 10), sample(&ctx, 20)],
            "the consumer must see exactly the recorded samples, with their exact recorded \
             monotonic timestamps, and nothing else"
        );
    }

    #[test]
    fn replay_records_produces_the_exact_old_new_state_desired_profile_and_reason_sequence() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 1)),
            TraceRecord::Sample(sample(&ctx, 2)),
            TraceRecord::Sample(sample(&ctx, 3)),
        ];
        let mut consumer = FakeConsumer::new([
            Some(computed(1, "responsive", "boost", "boost", "cpu >= 20%")),
            None,
            Some(computed(
                3,
                "boost",
                "responsive",
                "responsive",
                "dwell satisfied",
            )),
        ]);
        let output = replay_records(&records, &mut consumer, false).expect("valid trace replays");
        assert_eq!(
            output.records,
            [
                ReplayRecord::Recorded(TraceRecord::Metadata(ctx.clone())),
                ReplayRecord::Recorded(TraceRecord::Sample(sample(&ctx, 1))),
                ReplayRecord::Computed(computed(1, "responsive", "boost", "boost", "cpu >= 20%")),
                ReplayRecord::Recorded(TraceRecord::Sample(sample(&ctx, 2))),
                ReplayRecord::Recorded(TraceRecord::Sample(sample(&ctx, 3))),
                ReplayRecord::Computed(computed(
                    3,
                    "boost",
                    "responsive",
                    "responsive",
                    "dwell satisfied"
                )),
            ],
            "the full ordered sequence -- not only the final state -- must be asserted exactly"
        );
    }

    #[test]
    fn replay_records_passes_through_a_well_formed_decision_proposed_and_completed_action_sequence_unchanged()
     {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            decision_record(&ctx, 1, "responsive", "boost", "boost", "cpu >= 20%"),
            TraceRecord::ProposedAction(action(&ctx, 2, 3, 328, 358, 323, 353)),
            TraceRecord::CompletedAction(action(&ctx, 3, 3, 328, 358, 323, 353)),
        ];
        // No sample records exist in this trace, so `NeverConsumer` also
        // proves the consumer is never invoked for decision/action records.
        let mut consumer = NeverConsumer;
        let output = replay_records(&records, &mut consumer, false).expect("valid trace replays");
        assert_eq!(
            output.records,
            records
                .into_iter()
                .map(ReplayRecord::Recorded)
                .collect::<Vec<_>>(),
            "every recorded decision/action must pass through completely unchanged"
        );
    }

    #[test]
    fn replay_records_passes_through_an_embedded_error_record_unchanged_and_keeps_replaying() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 1)),
            error_record(&ctx, 2, "hwmon", "sensor read failed"),
            TraceRecord::Sample(sample(&ctx, 3)),
        ];
        let mut consumer = FakeConsumer::new([None, None]);
        let output = replay_records(&records, &mut consumer, false).expect("valid trace replays");
        assert_eq!(
            output.records,
            [
                ReplayRecord::Recorded(TraceRecord::Metadata(ctx.clone())),
                ReplayRecord::Recorded(TraceRecord::Sample(sample(&ctx, 1))),
                ReplayRecord::Recorded(error_record(&ctx, 2, "hwmon", "sensor read failed")),
                ReplayRecord::Recorded(TraceRecord::Sample(sample(&ctx, 3))),
            ]
        );
    }

    #[test]
    fn replay_never_constructs_a_proposed_or_completed_action_the_input_did_not_already_contain() {
        // Structural/data-level proof over every scenario this suite
        // exercises: nothing this module can do ever produces an
        // action-shaped record that was not already a `Recorded` copy of an
        // input record, matching this module's complete absence of any EC
        // transport/transaction import (see the module doc comment). The
        // fixture deliberately includes a well-formed decision/proposed/
        // completed-action sequence (not just a bare sample) so the
        // `TraceRecord::ProposedAction(_) | TraceRecord::CompletedAction(_)`
        // arm of the assertion below is actually reached at least once --
        // with a metadata/sample-only fixture, that arm's `matches!` is
        // always false and `records.contains(trace_record)` never runs at
        // all (Slice 4.8 coverage-gate follow-up, 2026-07-19).
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 1)),
            decision_record(&ctx, 2, "responsive", "boost", "boost", "cpu >= 20%"),
            TraceRecord::ProposedAction(action(&ctx, 3, 3, 328, 358, 323, 353)),
            TraceRecord::CompletedAction(action(&ctx, 4, 3, 328, 358, 323, 353)),
        ];
        let mut consumer = FakeConsumer::new([Some(computed(1, "a", "b", "c", "d"))]);
        let output = replay_records(&records, &mut consumer, false).expect("valid trace replays");
        let mut saw_an_action_shaped_record = false;
        for record in &output.records {
            if let ReplayRecord::Recorded(trace_record) = record {
                if matches!(
                    trace_record,
                    TraceRecord::ProposedAction(_) | TraceRecord::CompletedAction(_)
                ) {
                    saw_an_action_shaped_record = true;
                }
                assert!(
                    !matches!(
                        trace_record,
                        TraceRecord::ProposedAction(_) | TraceRecord::CompletedAction(_)
                    ) || records.contains(trace_record),
                    "any action-shaped record must already have existed in the input: {trace_record:?}"
                );
            }
        }
        assert!(
            saw_an_action_shaped_record,
            "fixture must actually exercise an action-shaped record, or this test proves nothing"
        );
    }

    // ---- replay_records: structural validation errors ---------------------

    #[test]
    fn replay_rejects_a_trace_that_does_not_begin_with_metadata() {
        let ctx = context(1);
        let records = vec![TraceRecord::Sample(sample(&ctx, 1))];
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_records(&records, &mut consumer, false),
            Err(ReplayError::MissingMetadata)
        );
    }

    #[test]
    fn replay_rejects_an_empty_record_slice() {
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_records(&[], &mut consumer, false),
            Err(ReplayError::MissingMetadata)
        );
    }

    #[test]
    fn replay_rejects_a_second_metadata_record() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Metadata(ctx),
        ];
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_records(&records, &mut consumer, false),
            Err(ReplayError::UnexpectedMetadata)
        );
    }

    #[test]
    fn replay_rejects_backward_or_out_of_order_timestamps() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 5)),
            TraceRecord::Sample(sample(&ctx, 3)),
        ];
        // The consumer must never be invoked: structural validation fails
        // before any sample is observed.
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_records(&records, &mut consumer, false),
            Err(ReplayError::TimestampOutOfOrder {
                previous_ns: 5,
                found_ns: 3
            })
        );
    }

    #[test]
    fn replay_accepts_exactly_equal_consecutive_timestamps() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 5)),
            error_record(&ctx, 5, "hwmon", "same-tick error"),
        ];
        let mut consumer = FakeConsumer::new([None]);
        assert!(replay_records(&records, &mut consumer, false).is_ok());
    }

    #[test]
    fn replay_rejects_a_proposed_action_without_a_preceding_decision() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::ProposedAction(action(&ctx, 1, 3, 328, 358, 323, 353)),
        ];
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_records(&records, &mut consumer, false),
            Err(ReplayError::ActionWithoutDecision {
                monotonic_ns: 1,
                sensor_index: 3
            })
        );
    }

    #[test]
    fn replay_rejects_a_second_proposed_action_that_reuses_an_earlier_decision() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            decision_record(&ctx, 1, "responsive", "boost", "boost", "cpu >= 20%"),
            TraceRecord::ProposedAction(action(&ctx, 2, 3, 328, 358, 323, 353)),
            // A second proposal for a different sensor without its own
            // fresh decision must still fail: each proposal needs its own
            // justifying decision, decisions are not reusable.
            TraceRecord::ProposedAction(action(&ctx, 3, 1, 300, 350, 295, 345)),
        ];
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_records(&records, &mut consumer, false),
            Err(ReplayError::ActionWithoutDecision {
                monotonic_ns: 3,
                sensor_index: 1
            })
        );
    }

    #[test]
    fn replay_rejects_a_completed_action_with_no_outstanding_proposal_at_all() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::CompletedAction(action(&ctx, 1, 3, 328, 358, 323, 353)),
        ];
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_records(&records, &mut consumer, false),
            Err(ReplayError::CompletedActionWithoutProposal {
                monotonic_ns: 1,
                sensor_index: 3
            })
        );
    }

    #[test]
    fn replay_rejects_a_completed_action_whose_candidate_endpoints_do_not_match_the_open_proposal()
    {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            decision_record(&ctx, 1, "responsive", "boost", "boost", "cpu >= 20%"),
            TraceRecord::ProposedAction(action(&ctx, 2, 3, 328, 358, 323, 353)),
            // Completed with different candidate endpoints than what was
            // proposed for this sensor: this must not be treated as
            // fulfilling the open proposal.
            TraceRecord::CompletedAction(action(&ctx, 3, 3, 328, 358, 999, 999)),
        ];
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_records(&records, &mut consumer, false),
            Err(ReplayError::CompletedActionWithoutProposal {
                monotonic_ns: 3,
                sensor_index: 3
            })
        );
    }

    #[test]
    fn replay_rejects_a_completed_action_whose_fan_max_endpoint_does_not_match_the_open_proposal() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            decision_record(&ctx, 1, "responsive", "boost", "boost", "cpu >= 20%"),
            TraceRecord::ProposedAction(action(&ctx, 2, 3, 328, 358, 323, 353)),
            // The completed candidate_fan_off_kelvin matches the open
            // proposal exactly, but candidate_fan_max_kelvin does not: this
            // must still be rejected, proving both endpoints are checked,
            // not just one.
            TraceRecord::CompletedAction(action(&ctx, 3, 3, 328, 358, 323, 999)),
        ];
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_records(&records, &mut consumer, false),
            Err(ReplayError::CompletedActionWithoutProposal {
                monotonic_ns: 3,
                sensor_index: 3
            })
        );
    }

    #[test]
    fn replay_rejects_a_completed_action_whose_fan_off_endpoint_does_not_match_the_open_proposal() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            decision_record(&ctx, 1, "responsive", "boost", "boost", "cpu >= 20%"),
            TraceRecord::ProposedAction(action(&ctx, 2, 3, 328, 358, 323, 353)),
            // The completed candidate_fan_max_kelvin matches the open
            // proposal exactly, but candidate_fan_off_kelvin does not: this
            // must still be rejected, proving both endpoints are checked,
            // not just one.
            TraceRecord::CompletedAction(action(&ctx, 3, 3, 328, 358, 999, 353)),
        ];
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_records(&records, &mut consumer, false),
            Err(ReplayError::CompletedActionWithoutProposal {
                monotonic_ns: 3,
                sensor_index: 3
            })
        );
    }

    #[test]
    fn replay_rejects_completing_the_same_proposal_twice() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            decision_record(&ctx, 1, "responsive", "boost", "boost", "cpu >= 20%"),
            TraceRecord::ProposedAction(action(&ctx, 2, 3, 328, 358, 323, 353)),
            TraceRecord::CompletedAction(action(&ctx, 3, 3, 328, 358, 323, 353)),
            // The proposal was already resolved by the completion above;
            // completing it again has no outstanding proposal to match.
            TraceRecord::CompletedAction(action(&ctx, 4, 3, 328, 358, 323, 353)),
        ];
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_records(&records, &mut consumer, false),
            Err(ReplayError::CompletedActionWithoutProposal {
                monotonic_ns: 4,
                sensor_index: 3
            })
        );
    }

    // ---- replay_trace: decode integration ---------------------------------

    #[test]
    fn replay_trace_maps_a_malformed_line_to_a_structured_decode_error() {
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_trace("not json\n", &mut consumer, false),
            Err(ReplayError::Decode(TraceDecodeError::InvalidSyntax {
                line: 1,
                offset: 0,
                detail: "unexpected token",
            }))
        );
    }

    #[test]
    fn replay_trace_maps_an_unsupported_schema_version_to_a_structured_decode_error() {
        let ctx = context(1);
        let text = trace::encode_json_lines(&[TraceRecord::Metadata(ctx)]).expect("encodes");
        let future_version = text.replacen("\"schema_version\":1", "\"schema_version\":2", 1);
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_trace(&future_version, &mut consumer, false),
            Err(ReplayError::Decode(
                TraceDecodeError::UnsupportedSchemaVersion(2)
            ))
        );
    }

    #[test]
    fn replay_trace_rejects_a_trace_whose_first_decoded_record_is_not_metadata() {
        let ctx = context(1);
        let text =
            trace::encode_json_lines(&[TraceRecord::Sample(sample(&ctx, 1))]).expect("encodes");
        let mut consumer = NeverConsumer;
        assert_eq!(
            replay_trace(&text, &mut consumer, false),
            Err(ReplayError::MissingMetadata)
        );
    }

    #[test]
    fn replaying_the_same_trace_repeatedly_yields_byte_for_byte_identical_output() {
        let ctx = context(1);
        let text = trace::encode_json_lines(&[
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 1)),
            TraceRecord::Sample(sample(&ctx, 2)),
        ])
        .expect("encodes");

        let mut first_consumer = FakeConsumer::new([
            Some(computed(1, "responsive", "boost", "boost", "cpu >= 20%")),
            None,
        ]);
        let first = encode_replay_output(&replay_trace(&text, &mut first_consumer, false).unwrap());

        let mut second_consumer = FakeConsumer::new([
            Some(computed(1, "responsive", "boost", "boost", "cpu >= 20%")),
            None,
        ]);
        let second =
            encode_replay_output(&replay_trace(&text, &mut second_consumer, false).unwrap());

        assert_eq!(first, second);
        // Replay it a third time to guard against any hidden ordering
        // dependency that two runs alone could coincidentally hide.
        let mut third_consumer = FakeConsumer::new([
            Some(computed(1, "responsive", "boost", "boost", "cpu >= 20%")),
            None,
        ]);
        let third = encode_replay_output(&replay_trace(&text, &mut third_consumer, false).unwrap());
        assert_eq!(first, third);
    }

    // ---- alternate-configuration labeling ----------------------------------

    #[test]
    fn alternate_configuration_flag_never_changes_recorded_facts_only_the_label() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 1)),
        ];
        let mut without_alternate = FakeConsumer::new([None]);
        let recorded_output = replay_records(&records, &mut without_alternate, false).unwrap();
        let mut with_alternate = FakeConsumer::new([None]);
        let alternate_output = replay_records(&records, &mut with_alternate, true).unwrap();

        assert_eq!(recorded_output.records, alternate_output.records);
        assert!(!recorded_output.alternate_configuration);
        assert!(alternate_output.alternate_configuration);
    }

    #[test]
    fn alternate_validated_config_input_changes_only_policy_derived_records() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 1)),
        ];
        // Simulates two consumers built from two different validated
        // configurations: only what each one computes differs.
        let mut recorded_consumer = FakeConsumer::new([Some(computed(
            1,
            "responsive",
            "responsive",
            "responsive",
            "below threshold",
        ))]);
        let recorded_output = replay_records(&records, &mut recorded_consumer, false).unwrap();
        let mut alternate_consumer = FakeConsumer::new([Some(computed(
            1,
            "responsive",
            "boost",
            "boost",
            "alternate threshold met",
        ))]);
        let alternate_output = replay_records(&records, &mut alternate_consumer, true).unwrap();

        let recorded_facts: Vec<_> = recorded_output
            .records
            .iter()
            .filter(|record| matches!(record, ReplayRecord::Recorded(_)))
            .collect();
        let alternate_facts: Vec<_> = alternate_output
            .records
            .iter()
            .filter(|record| matches!(record, ReplayRecord::Recorded(_)))
            .collect();
        assert_eq!(
            recorded_facts, alternate_facts,
            "recorded facts must be identical"
        );
        assert_ne!(
            recorded_output.records, alternate_output.records,
            "the computed decision must differ"
        );
        assert!(!recorded_output.alternate_configuration);
        assert!(alternate_output.alternate_configuration);
    }

    #[test]
    fn alternate_configuration_label_appears_even_when_computed_output_happens_to_be_identical() {
        let ctx = context(1);
        let records = vec![
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 1)),
        ];
        let mut recorded_consumer = FakeConsumer::new([Some(computed(
            1,
            "responsive",
            "boost",
            "boost",
            "same reason",
        ))]);
        let recorded_output = replay_records(&records, &mut recorded_consumer, false).unwrap();
        let mut alternate_consumer = FakeConsumer::new([Some(computed(
            1,
            "responsive",
            "boost",
            "boost",
            "same reason",
        ))]);
        let alternate_output = replay_records(&records, &mut alternate_consumer, true).unwrap();

        assert_eq!(
            recorded_output.records, alternate_output.records,
            "the computed decisions happen to be identical"
        );
        assert!(!recorded_output.alternate_configuration);
        assert!(
            alternate_output.alternate_configuration,
            "the label must still be present even though the output is otherwise identical"
        );
        assert_ne!(
            encode_replay_output(&recorded_output),
            encode_replay_output(&alternate_output),
            "the encoded header line must differ"
        );
    }

    // ---- encode_replay_output: golden strings ------------------------------

    #[test]
    fn encode_replay_output_produces_a_versioned_header_then_one_line_per_record() {
        let ctx = context(1);
        let output = ReplayOutput {
            schema_version: trace::SCHEMA_VERSION,
            alternate_configuration: false,
            records: vec![ReplayRecord::Recorded(TraceRecord::Metadata(ctx))],
        };
        let text = encode_replay_output(&output);
        let mut lines = text.lines();
        assert_eq!(
            lines.next().unwrap(),
            "{\"schema_version\":1,\"record_type\":\"replay_header\",\"alternate_configuration\":false}"
        );
        let recorded_line = lines.next().unwrap();
        assert!(recorded_line.starts_with(
            "{\"schema_version\":1,\"record_type\":\"recorded\",\"record\":{\"schema_version\":1,\"record_type\":\"metadata\""
        ));
        assert!(recorded_line.ends_with("}}"));
        assert!(lines.next().is_none());
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn encode_replay_output_header_labels_alternate_configuration() {
        let output = ReplayOutput {
            schema_version: trace::SCHEMA_VERSION,
            alternate_configuration: true,
            records: Vec::new(),
        };
        assert_eq!(
            encode_replay_output(&output),
            "{\"schema_version\":1,\"record_type\":\"replay_header\",\"alternate_configuration\":true}\n"
        );
    }

    #[test]
    fn encode_replay_output_escapes_computed_decision_strings() {
        let output = ReplayOutput {
            schema_version: trace::SCHEMA_VERSION,
            alternate_configuration: false,
            records: vec![ReplayRecord::Computed(computed(
                7,
                "responsive",
                "boost",
                "boost",
                "quote \" and newline \n and backslash \\",
            ))],
        };
        let text = encode_replay_output(&output);
        let computed_line = text.lines().nth(1).unwrap();
        assert_eq!(
            computed_line,
            "{\"schema_version\":1,\"record_type\":\"computed_decision\",\"monotonic_ns\":7,\"previous_state\":\"responsive\",\"next_state\":\"boost\",\"desired_profile\":\"boost\",\"reason\":\"quote \\\" and newline \\n and backslash \\\\\"}"
        );
    }

    #[test]
    #[should_panic(expected = "replay only re-encodes records already produced")]
    fn encode_replay_output_panics_for_a_hand_built_invalid_recorded_sample() {
        // Documents and directly demonstrates the narrow, reviewed
        // coverage exception recorded in `docs/impl-log/README.md` for this
        // line: only a caller who hand-builds an invalid `TraceRecord`
        // directly (bypassing `trace::decode_json_lines`) can ever reach
        // it; no code in this crate does.
        let ctx = context(1);
        let mut broken = sample(&ctx, 1);
        broken.cpu_utilization = Some(TraceCpuUtilization {
            aggregate_percent: Some(f64::NAN),
            cores: Vec::new(),
        });
        let output = ReplayOutput {
            schema_version: trace::SCHEMA_VERSION,
            alternate_configuration: false,
            records: vec![ReplayRecord::Recorded(TraceRecord::Sample(broken))],
        };
        let _ = encode_replay_output(&output);
    }

    // ---- error Display and exit-code mapping -------------------------------

    #[test]
    fn replay_error_display_messages_are_stable() {
        assert_eq!(
            ReplayError::Decode(TraceDecodeError::EmptyTrace).to_string(),
            "trace input could not be decoded: EmptyTrace"
        );
        assert_eq!(
            ReplayError::MissingMetadata.to_string(),
            "trace input must begin with a metadata record"
        );
        assert_eq!(
            ReplayError::UnexpectedMetadata.to_string(),
            "trace input contains more than one metadata record"
        );
        assert_eq!(
            ReplayError::TimestampOutOfOrder {
                previous_ns: 5,
                found_ns: 3
            }
            .to_string(),
            "trace input timestamps are not non-decreasing: 3 follows 5"
        );
        assert_eq!(
            ReplayError::ActionWithoutDecision {
                monotonic_ns: 1,
                sensor_index: 3
            }
            .to_string(),
            "proposed action for sensor 3 at 1ns has no preceding decision"
        );
        assert_eq!(
            ReplayError::CompletedActionWithoutProposal {
                monotonic_ns: 1,
                sensor_index: 3
            }
            .to_string(),
            "completed action for sensor 3 at 1ns has no matching outstanding proposal"
        );
        assert_eq!(
            ReplayError::ConfigDigestMismatch.to_string(),
            "configuration digest does not match the trace's recorded configuration; pass \
             --allow-alternate-config to replay under an alternate configuration"
        );
    }

    #[test]
    fn replay_error_code_maps_every_variant_to_verification() {
        let cases = [
            ReplayError::Decode(TraceDecodeError::EmptyTrace),
            ReplayError::MissingMetadata,
            ReplayError::UnexpectedMetadata,
            ReplayError::TimestampOutOfOrder {
                previous_ns: 1,
                found_ns: 0,
            },
            ReplayError::ActionWithoutDecision {
                monotonic_ns: 1,
                sensor_index: 0,
            },
            ReplayError::CompletedActionWithoutProposal {
                monotonic_ns: 1,
                sensor_index: 0,
            },
            ReplayError::ConfigDigestMismatch,
        ];
        for error in cases {
            assert_eq!(
                replay_error_code(&error),
                ExitCode::Verification,
                "{error:?}"
            );
        }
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
        let policy = policy();
        let mut consumer = NeverConsumer;
        let code = run_cli(
            Vec::<&str>::new(),
            never_read_config,
            never_read_input,
            &policy,
            &mut consumer,
            &mut ExactFailingWriter(io::ErrorKind::BrokenPipe),
        );
        assert_eq!(code, ExitCode::Success);
    }

    // ---- run_cli ------------------------------------------------------------

    fn never_read_config(_: &str) -> io::Result<String> {
        panic!("argument validation must complete before configuration is read")
    }
    fn never_read_input(_: &str) -> io::Result<String> {
        panic!("argument validation must complete before trace input is read")
    }

    #[test]
    fn cli_validates_arguments_before_touching_input_or_config() {
        let policy = policy();
        for arguments in [
            vec!["replay"],
            vec!["replay", "in.jsonl", "--wrong", "config.toml"],
            vec!["replay", "in.jsonl", "--config"],
            vec!["replay", "in.jsonl", "--config", "a.toml", "extra"],
            vec!["replay", "in.jsonl", "--allow-alternate-config"],
            vec!["watch"],
            // Otherwise replay-shaped argument lists whose first argument is
            // not literally "replay" must still be rejected: the command
            // name is checked, not merely the argument count/shape.
            vec!["notreplay", "in.jsonl"],
            vec!["watch", "in.jsonl", "--config", "c.toml"],
        ] {
            let mut consumer = NeverConsumer;
            let mut output = Vec::new();
            let code = run_cli(
                arguments,
                never_read_config,
                never_read_input,
                &policy,
                &mut consumer,
                &mut output,
            );
            assert_eq!(code, ExitCode::Usage);
            assert!(
                String::from_utf8(output)
                    .unwrap()
                    .starts_with("usage: framework-fanctl replay")
            );
        }
    }

    #[test]
    fn cli_maps_input_read_failure_to_a_stable_exit_code_before_touching_config() {
        let policy = policy();
        let mut consumer = NeverConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["replay", "missing.jsonl"],
            never_read_config,
            |_: &str| Err(io::Error::from(io::ErrorKind::NotFound)),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, ExitCode::Transport);
    }

    #[test]
    fn cli_maps_trace_decode_failure_to_verification_before_touching_config() {
        let policy = policy();
        let mut consumer = NeverConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["replay", "in.jsonl"],
            never_read_config,
            |_: &str| Ok("not json".to_owned()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, ExitCode::Verification);
    }

    #[test]
    fn cli_requires_leading_metadata_before_touching_config() {
        let ctx = context(1);
        let text =
            trace::encode_json_lines(&[TraceRecord::Sample(sample(&ctx, 1))]).expect("encodes");
        let policy = policy();
        let mut consumer = NeverConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["replay", "in.jsonl"],
            never_read_config,
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, ExitCode::Verification);
    }

    #[test]
    fn cli_maps_config_read_parse_and_semantic_failures_to_stable_exit_codes() {
        let ctx = context_with_digest(&minimal_config_digest());
        let text = trace::encode_json_lines(&[TraceRecord::Metadata(ctx)]).expect("encodes");
        let policy = policy();

        let mut consumer = NeverConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["replay", "in.jsonl", "--config", "missing.toml"],
            |_: &str| Err(io::Error::from(io::ErrorKind::NotFound)),
            {
                let text = text.clone();
                move |_: &str| Ok(text.clone())
            },
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, ExitCode::Transport);

        let mut output = Vec::new();
        let code = run_cli(
            ["replay", "in.jsonl", "--config", "bad.toml"],
            |_: &str| Ok("not valid = = toml".to_owned()),
            {
                let text = text.clone();
                move |_: &str| Ok(text.clone())
            },
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, ExitCode::InvalidConfigSyntax);

        let mut output = Vec::new();
        let code = run_cli(
            ["replay", "in.jsonl", "--config", "semantic.toml"],
            |_: &str| Ok("version = 2\nbaseline_profile = \"responsive\"\n".to_owned()),
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, ExitCode::UnsupportedConfigSchema);
    }

    fn context_with_digest(digest: &ConfigurationDigest) -> TraceContext {
        TraceContext {
            platform: platform_fingerprint(),
            configuration_digest: digest.clone(),
        }
    }

    #[test]
    fn cli_digest_match_with_config_is_not_labeled_alternate() {
        let ctx = context_with_digest(&minimal_config_digest());
        let text = trace::encode_json_lines(&[
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 1)),
        ])
        .expect("encodes");
        let policy = policy();
        let mut consumer = FakeConsumer::new([None]);
        let mut output = Vec::new();
        let code = run_cli(
            ["replay", "in.jsonl", "--config", "c.toml"],
            |_: &str| Ok(minimal_config_source().to_owned()),
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);
        let printed = String::from_utf8(output).unwrap();
        assert!(printed.contains("\"alternate_configuration\":false"));
    }

    #[test]
    fn cli_digest_mismatch_without_allow_alternate_is_a_structured_error_and_never_replays() {
        let ctx = context(9_999); // deliberately does not match minimal_config_digest()
        let text = trace::encode_json_lines(&[
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 1)),
        ])
        .expect("encodes");
        let policy = policy();
        let mut consumer = NeverConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["replay", "in.jsonl", "--config", "c.toml"],
            |_: &str| Ok(minimal_config_source().to_owned()),
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, ExitCode::Verification);
        let printed = String::from_utf8(output).unwrap();
        assert!(printed.contains("configuration digest does not match"));
    }

    #[test]
    fn cli_digest_mismatch_with_allow_alternate_labels_output_as_alternate() {
        let ctx = context(9_999);
        let text = trace::encode_json_lines(&[
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 1)),
        ])
        .expect("encodes");
        let policy = policy();
        let mut consumer = FakeConsumer::new([None]);
        let mut output = Vec::new();
        let code = run_cli(
            [
                "replay",
                "in.jsonl",
                "--config",
                "c.toml",
                "--allow-alternate-config",
            ],
            |_: &str| Ok(minimal_config_source().to_owned()),
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);
        let printed = String::from_utf8(output).unwrap();
        assert!(printed.contains("\"alternate_configuration\":true"));
    }

    #[test]
    fn cli_happy_path_without_config_replays_and_prints_versioned_json_lines() {
        let ctx = context(1);
        let text = trace::encode_json_lines(&[
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 1)),
        ])
        .expect("encodes");
        let policy = policy();
        let mut consumer = FakeConsumer::new([Some(computed(
            1,
            "responsive",
            "boost",
            "boost",
            "cpu >= 20%",
        ))]);
        let mut output = Vec::new();
        let code = run_cli(
            ["replay", "in.jsonl"],
            never_read_config,
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);
        let printed = String::from_utf8(output).unwrap();
        let mut lines = printed.lines();
        assert!(
            lines
                .next()
                .unwrap()
                .contains("\"record_type\":\"replay_header\"")
        );
        assert!(
            lines
                .next()
                .unwrap()
                .contains("\"record_type\":\"recorded\"")
        );
        assert!(
            lines
                .next()
                .unwrap()
                .contains("\"record_type\":\"recorded\"")
        );
        assert!(
            lines
                .next()
                .unwrap()
                .contains("\"record_type\":\"computed_decision\"")
        );
        assert!(lines.next().is_none());
    }

    #[test]
    fn cli_maps_replay_structural_errors_to_verification_and_reports_the_message() {
        let ctx = context(1);
        let text = trace::encode_json_lines(&[
            TraceRecord::Metadata(ctx.clone()),
            TraceRecord::Sample(sample(&ctx, 5)),
            TraceRecord::Sample(sample(&ctx, 3)),
        ])
        .expect("encodes");
        let policy = policy();
        let mut consumer = NeverConsumer;
        let mut output = Vec::new();
        let code = run_cli(
            ["replay", "in.jsonl"],
            never_read_config,
            move |_: &str| Ok(text.clone()),
            &policy,
            &mut consumer,
            &mut output,
        );
        assert_eq!(code, ExitCode::Verification);
        let printed = String::from_utf8(output).unwrap();
        assert!(printed.contains("timestamps are not non-decreasing"));
    }

    // ---- structural, no-hardware proof ---------------------------------

    #[test]
    fn null_decision_consumer_never_computes_a_decision() {
        let ctx = context(1);
        let mut consumer = NullDecisionConsumer;
        assert_eq!(consumer.observe(&sample(&ctx, 1)), None);
    }

    // ---- fixture usable directly by Phase 4 policy tests -------------------

    /// A small, hand-crafted, deterministic v1 trace (metadata plus three
    /// samples with rising then falling APU temperature and CPU
    /// utilization) checked in at
    /// `tests/fixtures/trace-v1/replay-small.jsonl` specifically so a
    /// future Phase 4 policy test can `include_str!`/decode it directly
    /// and feed its samples to the real reducer, without depending on this
    /// module's test-only fixture builders.
    #[test]
    fn replay_small_fixture_decodes_and_replays_deterministically() {
        let text = include_str!("../tests/fixtures/trace-v1/replay-small.jsonl");
        let records = trace::decode_json_lines(text).expect("checked-in fixture decodes");
        let sample_count = records
            .iter()
            .filter(|record| matches!(record, TraceRecord::Sample(_)))
            .count();
        assert!(
            sample_count >= 3,
            "the fixture must contain enough samples for Phase 4 to exercise a state transition"
        );
        let mut consumer = FakeConsumer::new(std::iter::repeat_n(None, sample_count));
        let output = replay_records(&records, &mut consumer, false).expect("fixture replays");
        assert_eq!(output.records.len(), records.len());
        assert_eq!(
            consumer.observed.len(),
            sample_count,
            "every fixture sample must reach the consumer, in order"
        );
    }

    #[test]
    fn replay_small_fixture_replays_byte_for_byte_identically_on_a_second_pass() {
        let text = include_str!("../tests/fixtures/trace-v1/replay-small.jsonl");
        let sample_count = trace::decode_json_lines(text)
            .expect("checked-in fixture decodes")
            .iter()
            .filter(|record| matches!(record, TraceRecord::Sample(_)))
            .count();
        let mut first_consumer = FakeConsumer::new(std::iter::repeat_n(None, sample_count));
        let first = encode_replay_output(&replay_trace(text, &mut first_consumer, false).unwrap());
        let mut second_consumer = FakeConsumer::new(std::iter::repeat_n(None, sample_count));
        let second =
            encode_replay_output(&replay_trace(text, &mut second_consumer, false).unwrap());
        assert_eq!(first, second);
    }

    // ---- Slice 3.8: representative trace fixtures --------------------------
    //
    // `idle.jsonl`, `transient-load.jsonl`, and `sustained-load.jsonl` are
    // verbatim, downsampled subsets of real read-only captures on a
    // supported Framework Laptop 13 AMD 7040 platform (see
    // `tests/fixtures/trace-v1/PROVENANCE.md`). Every selected sample line
    // is byte-for-byte identical to the original recorder output; only
    // which lines were kept was chosen, never their content. Because the
    // subset is non-contiguous, `elapsed_ns`/`age_ns` on each selected
    // sample still reflect the original ~1 Hz recorder cadence, not the
    // spacing between kept samples -- decode and replay only require
    // non-decreasing `monotonic_ns`, which downsampling always preserves.

    #[test]
    fn idle_fixture_has_the_expected_record_and_timestamp_sequence() {
        let text = include_str!("../tests/fixtures/trace-v1/idle.jsonl");
        let records = trace::decode_json_lines(text).expect("checked-in fixture decodes");
        assert!(matches!(records[0], TraceRecord::Metadata(_)));
        let sample_ns: Vec<u64> = records[1..]
            .iter()
            .map(|record| match record {
                TraceRecord::Sample(sample) => sample.monotonic_ns,
                other => panic!(
                    "idle fixture must contain only sample records after metadata, found {other:?}"
                ),
            })
            .collect();
        assert_eq!(
            sample_ns,
            vec![
                68_800,
                3_000_133_833,
                6_000_134_285,
                9_000_132_633,
                12_000_134_368,
                15_000_137_625,
                18_000_131_575,
                21_000_144_438,
                24_000_135_397,
                27_000_141_585,
                30_000_146_962,
            ]
        );
    }

    #[test]
    fn idle_fixture_decodes_and_reencodes_byte_for_byte() {
        let text = include_str!("../tests/fixtures/trace-v1/idle.jsonl");
        let records = trace::decode_json_lines(text).expect("checked-in fixture decodes");
        let reencoded = trace::encode_json_lines(&records).expect("fixture reencodes");
        assert_eq!(reencoded, text);
    }

    #[test]
    fn idle_fixture_replays_byte_for_byte_identically_on_a_second_pass() {
        let text = include_str!("../tests/fixtures/trace-v1/idle.jsonl");
        let mut first_consumer = NullDecisionConsumer;
        let first = encode_replay_output(&replay_trace(text, &mut first_consumer, false).unwrap());
        let mut second_consumer = NullDecisionConsumer;
        let second =
            encode_replay_output(&replay_trace(text, &mut second_consumer, false).unwrap());
        assert_eq!(first, second);
    }

    #[test]
    fn transient_load_fixture_has_the_expected_record_and_timestamp_sequence() {
        let text = include_str!("../tests/fixtures/trace-v1/transient-load.jsonl");
        let records = trace::decode_json_lines(text).expect("checked-in fixture decodes");
        assert!(matches!(records[0], TraceRecord::Metadata(_)));
        let sample_ns: Vec<u64> = records[1..]
            .iter()
            .map(|record| match record {
                TraceRecord::Sample(sample) => sample.monotonic_ns,
                other => panic!(
                    "transient-load fixture must contain only sample records after metadata, found {other:?}"
                ),
            })
            .collect();
        assert_eq!(
            sample_ns,
            vec![
                72_206,
                4_000_190_267,
                9_000_137_088,
                15_000_132_933,
                16_000_134_398,
                18_000_136_817,
                20_000_136_571,
                23_000_141_236,
                25_000_144_747,
                29_000_142_511,
                34_000_144_777,
                39_000_146_250,
                43_000_137_553,
            ]
        );
    }

    #[test]
    fn transient_load_fixture_decodes_and_reencodes_byte_for_byte() {
        let text = include_str!("../tests/fixtures/trace-v1/transient-load.jsonl");
        let records = trace::decode_json_lines(text).expect("checked-in fixture decodes");
        let reencoded = trace::encode_json_lines(&records).expect("fixture reencodes");
        assert_eq!(reencoded, text);
    }

    #[test]
    fn transient_load_fixture_replays_byte_for_byte_identically_on_a_second_pass() {
        let text = include_str!("../tests/fixtures/trace-v1/transient-load.jsonl");
        let mut first_consumer = NullDecisionConsumer;
        let first = encode_replay_output(&replay_trace(text, &mut first_consumer, false).unwrap());
        let mut second_consumer = NullDecisionConsumer;
        let second =
            encode_replay_output(&replay_trace(text, &mut second_consumer, false).unwrap());
        assert_eq!(first, second);
    }

    #[test]
    fn sustained_load_fixture_has_the_expected_record_and_timestamp_sequence() {
        let text = include_str!("../tests/fixtures/trace-v1/sustained-load.jsonl");
        let records = trace::decode_json_lines(text).expect("checked-in fixture decodes");
        assert!(matches!(records[0], TraceRecord::Metadata(_)));
        let sample_ns: Vec<u64> = records[1..]
            .iter()
            .map(|record| match record {
                TraceRecord::Sample(sample) => sample.monotonic_ns,
                other => panic!(
                    "sustained-load fixture must contain only sample records after metadata, found {other:?}"
                ),
            })
            .collect();
        assert_eq!(
            sample_ns,
            vec![
                37_581,
                4_000_103_173,
                7_000_102_298,
                8_000_101_789,
                9_000_663_118,
                13_001_668_537,
                15_000_670_404,
                19_002_731_730,
                34_000_666_468,
                49_000_865_255,
                62_000_868_830,
                63_000_103_652,
                69_000_145_063,
                73_000_107_281,
            ]
        );
    }

    #[test]
    fn sustained_load_fixture_decodes_and_reencodes_byte_for_byte() {
        let text = include_str!("../tests/fixtures/trace-v1/sustained-load.jsonl");
        let records = trace::decode_json_lines(text).expect("checked-in fixture decodes");
        let reencoded = trace::encode_json_lines(&records).expect("fixture reencodes");
        assert_eq!(reencoded, text);
    }

    #[test]
    fn sustained_load_fixture_replays_byte_for_byte_identically_on_a_second_pass() {
        let text = include_str!("../tests/fixtures/trace-v1/sustained-load.jsonl");
        let mut first_consumer = NullDecisionConsumer;
        let first = encode_replay_output(&replay_trace(text, &mut first_consumer, false).unwrap());
        let mut second_consumer = NullDecisionConsumer;
        let second =
            encode_replay_output(&replay_trace(text, &mut second_consumer, false).unwrap());
        assert_eq!(first, second);
    }

    /// The sustained-load capture is the phase's clearest thermal-ramp
    /// evidence: the 4th (APU, `cpu@4c`) sensor rises from an idle
    /// baseline, overshoots to a peak while the load is all-core-pinned,
    /// settles onto a sustained plateau, then falls in the tail once the
    /// load ends. This asserts the exact preserved millidegree sequence so
    /// a future change cannot silently reorder or renumber the selected
    /// samples without this test failing.
    #[test]
    fn sustained_load_fixture_preserves_the_exact_apu_temperature_ramp() {
        let text = include_str!("../tests/fixtures/trace-v1/sustained-load.jsonl");
        let records = trace::decode_json_lines(text).expect("checked-in fixture decodes");
        let apu_millicelsius: Vec<i64> = records[1..]
            .iter()
            .map(|record| match record {
                TraceRecord::Sample(sample) => sample
                    .temperatures_millicelsius
                    .expect("sustained-load samples all record temperatures")[3],
                other => panic!("expected only sample records, found {other:?}"),
            })
            .collect();
        assert_eq!(
            apu_millicelsius,
            vec![
                50_850, // pre-load idle
                49_850, // pre-load idle
                49_850, // pre-load idle
                49_850, // last pre-load idle sample
                52_850, // load begins, ramp starts
                87_850, // overshoot peak
                80_850, // settling from the overshoot
                76_850, // sustained plateau
                78_850, // sustained plateau
                80_850, // sustained plateau
                81_850, // sustained plateau
                81_850, // last full-load sample
                61_850, // load ends, falling tail
                58_850, // falling tail
            ]
        );
    }

    // ---- Phase 4 Slice 4.8: fixture replay through the real reducer -------
    //
    // Design §15's candidate-default policy configuration
    // (`tests/fixtures/policy/observe.toml`) fed through `PolicyDecisionConsumer`
    // over the checked-in Phase 3 fixtures plus one new synthetic fixture
    // (`tests/fixtures/trace-v1/synthetic-invalid-telemetry-recovery.jsonl`,
    // clearly labeled synthetic in that fixture's own `PROVENANCE.md` entry
    // -- never presented as a live capture). Every expected `Decision` below
    // was derived by hand-inspecting each fixture's own recorded
    // cpu/temperature/rise values against the configured thresholds *before*
    // writing the assertion (documented per-sample in
    // `docs/impl-log/phase-4-policy-daemon.md`'s Slice 4.8 completion
    // evidence); duration/temperature/dwell values here are computed
    // programmatically from the same decoded sample the consumer itself
    // observed (never re-typed float literals), so a transcription mistake
    // cannot silently make the expected and actual sides agree by accident.
    //
    // AC/battery and suspend/resume scenario evidence remains open: design
    // §15's `PolicyInput` deliberately excludes power state entirely (see
    // `crate::policy`'s own module doc comment), so a synthetic
    // AC/battery-transition fixture would exercise nothing the reducer can
    // use -- it is not authored here. Battery-only and suspend/resume
    // *telemetry* captures remain Drew's own deferred pre-Phase-4 action
    // (`tests/fixtures/trace-v1/PROVENANCE.md`'s "Pending scenarios"
    // section), unchanged by this slice.

    fn observe_policy_config() -> crate::config::PolicyConfig {
        let source = include_str!("../tests/fixtures/policy/observe.toml");
        let document = config::parse(source).expect("fixture policy config parses");
        let configuration =
            config::validate(&document, &policy()).expect("fixture policy config validates");
        configuration
            .policy()
            .expect("fixture policy config has [policy]")
            .clone()
    }

    fn decoded_samples(text: &str) -> Vec<TraceSample> {
        trace::decode_json_lines(text)
            .expect("fixture decodes")
            .into_iter()
            .filter_map(|record| match record {
                TraceRecord::Sample(sample) => Some(sample),
                _ => None,
            })
            .collect()
    }

    fn computed_decisions(
        text: &str,
        config: crate::config::PolicyConfig,
    ) -> Vec<ComputedDecision> {
        let records = trace::decode_json_lines(text).expect("fixture decodes");
        let mut consumer = PolicyDecisionConsumer::new(config);
        let output = replay_records(&records, &mut consumer, true).expect("fixture replays");
        output
            .records
            .into_iter()
            .filter_map(|record| match record {
                ReplayRecord::Computed(decision) => Some(decision),
                ReplayRecord::Recorded(_) => None,
            })
            .collect()
    }

    fn expected_from(
        ctx: &TraceContext,
        sample: &TraceSample,
        previous: crate::policy::PolicyState,
        decision: &crate::policy::Decision,
    ) -> ComputedDecision {
        let trace_decision =
            crate::action::trace_decision(ctx.clone(), sample.monotonic_ns, previous, decision);
        ComputedDecision {
            monotonic_ns: trace_decision.monotonic_ns,
            previous_state: trace_decision.previous_state,
            next_state: trace_decision.next_state,
            desired_profile: trace_decision.desired_profile,
            reason: trace_decision.reason,
        }
    }

    #[test]
    fn idle_fixture_replay_is_all_remaining_responsive_with_no_transitions() {
        // Every sample's aggregate CPU is ~4-5.5% (well below the configured
        // 20% entry threshold) and every APU-rise delta is 0 or -1000
        // m°C (never at or above the configured 4000 m°C/s threshold), so
        // no sample ever satisfies either entry criterion.
        let text = include_str!("../tests/fixtures/trace-v1/idle.jsonl");
        let samples = decoded_samples(text);
        assert_eq!(samples.len(), 11);
        let ctx = samples[0].context.clone();
        let actual = computed_decisions(text, observe_policy_config());

        let mut expected = Vec::new();
        let mut state = crate::policy::PolicyState::initial();
        for sample in &samples {
            let decision = crate::policy::Decision {
                next_state: crate::policy::PolicyState::Responsive,
                disposition: crate::policy::WriteDisposition::DesiredProfile(
                    "responsive".to_owned(),
                ),
                reason: crate::policy::Reason::RemainingResponsive,
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }
        assert_eq!(actual, expected);
    }

    #[allow(clippy::too_many_lines)]
    #[test]
    fn transient_load_fixture_replay_produces_the_derived_boost_entry_and_exit_sequence() {
        // Derived by inspecting every sample (see this test group's own doc
        // comment): samples 0-3 stay below both entry thresholds; sample 4
        // (28.26% CPU, ~17000 m°C/s rise) satisfies both, entering `Boost`;
        // samples 5-8 have `cpu > 10%` (the exit low-load threshold), so
        // `Boost`'s dwell counter resets to 0 every time (`HighLoad`);
        // samples 9-10 finally drop below 10% CPU with APU temperature
        // below the 65 °C exit ceiling, incrementing dwell to 1 then 2;
        // sample 11 is the third consecutive qualifying sample (dwell
        // reaches the configured `exit_valid_samples = 3`) with the minimum
        // 5s boost duration already long satisfied, so it exits back to
        // `Responsive`; sample 12 then stays `Responsive` (cooling further,
        // no rise).
        use crate::policy::{
            BoostDwellResetReason, CpuEntryTrigger, Decision, DurationRequirement, DwellOutcome,
            DwellProgress, ExitTemperatureStatus, PolicyInput, PolicyState, Reason,
            RiseEntryTrigger, WriteDisposition,
        };

        let text = include_str!("../tests/fixtures/trace-v1/transient-load.jsonl");
        let samples = decoded_samples(text);
        assert_eq!(samples.len(), 13);
        let ctx = samples[0].context.clone();
        let config = observe_policy_config();
        let actual = computed_decisions(text, config.clone());

        let boost_started_at = samples[4].monotonic_ns;
        let boost_started_at =
            crate::telemetry::MonotonicTime::new(std::time::Duration::from_nanos(boost_started_at));
        let enter_cpu_threshold = config.enter_cpu_percent();
        let enter_rise_threshold = config.enter_apu_rise_millidegrees_per_second();
        let exit_cpu_threshold = config.exit_cpu_percent();
        let exit_apu_below_millidegrees = i64::from(config.exit_apu_below_c().get()) * 1_000;
        let minimum_boost = config.minimum_boost();
        let required_dwell = config.exit_valid_samples();

        let mut expected = Vec::new();
        let mut state = PolicyState::initial();

        // Samples 0-3: remain responsive (below both thresholds, or missing).
        for sample in &samples[0..4] {
            let decision = Decision {
                next_state: PolicyState::Responsive,
                disposition: WriteDisposition::DesiredProfile("responsive".to_owned()),
                reason: Reason::RemainingResponsive,
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }

        // Sample 4: entering boost, both signals trigger.
        {
            let sample = &samples[4];
            let input = PolicyInput::from_trace_sample(sample).expect("valid sample");
            let decision = Decision {
                next_state: PolicyState::Boost {
                    boost_started_at,
                    low_load_dwell_samples: 0,
                },
                disposition: WriteDisposition::DesiredProfile("boost".to_owned()),
                reason: Reason::EnteringBoost {
                    cpu_triggered: Some(CpuEntryTrigger {
                        measured: input.aggregate_cpu_percent().expect("cpu present"),
                        threshold: enter_cpu_threshold,
                    }),
                    rise_triggered: Some(RiseEntryTrigger {
                        measured_delta_millidegrees: input
                            .apu_rise()
                            .expect("rise present")
                            .delta_millidegrees(),
                        measured_elapsed_nanos: input
                            .apu_rise()
                            .expect("rise present")
                            .elapsed_nanos(),
                        threshold_millidegrees_per_second: enter_rise_threshold,
                    }),
                },
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }

        // Samples 5-8: remaining boost, dwell reset via HighLoad every time.
        for sample in &samples[5..9] {
            let input = PolicyInput::from_trace_sample(sample).expect("valid sample");
            let elapsed = input
                .timestamp()
                .get()
                .saturating_sub(boost_started_at.get());
            let duration = DurationRequirement {
                elapsed,
                required: minimum_boost,
                satisfied: elapsed >= minimum_boost,
            };
            let measured_cpu = input.aggregate_cpu_percent().expect("cpu present");
            let measured_temp = input.apu_temperature().expect("temp present").get();
            let temperature = if measured_temp < exit_apu_below_millidegrees {
                ExitTemperatureStatus::BelowCeiling {
                    measured_millidegrees: measured_temp,
                    ceiling_millidegrees: exit_apu_below_millidegrees,
                }
            } else {
                ExitTemperatureStatus::AtOrAboveCeiling {
                    measured_millidegrees: measured_temp,
                    ceiling_millidegrees: exit_apu_below_millidegrees,
                }
            };
            let decision = Decision {
                next_state: PolicyState::Boost {
                    boost_started_at,
                    low_load_dwell_samples: 0,
                },
                disposition: WriteDisposition::DesiredProfile("boost".to_owned()),
                reason: Reason::RemainingBoost {
                    boost_started_at,
                    duration,
                    dwell: DwellProgress {
                        samples: 0,
                        required: required_dwell,
                        satisfied: false,
                    },
                    temperature,
                    dwell_outcome: DwellOutcome::Reset(BoostDwellResetReason::HighLoad {
                        measured: measured_cpu,
                        threshold: exit_cpu_threshold,
                    }),
                },
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }

        // Samples 9-10: low load and cool, dwell increments to 1 then 2.
        let mut dwell = 0_u32;
        for sample in &samples[9..11] {
            let input = PolicyInput::from_trace_sample(sample).expect("valid sample");
            let elapsed = input
                .timestamp()
                .get()
                .saturating_sub(boost_started_at.get());
            let duration = DurationRequirement {
                elapsed,
                required: minimum_boost,
                satisfied: elapsed >= minimum_boost,
            };
            let measured_temp = input.apu_temperature().expect("temp present").get();
            dwell += 1;
            let decision = Decision {
                next_state: PolicyState::Boost {
                    boost_started_at,
                    low_load_dwell_samples: dwell,
                },
                disposition: WriteDisposition::DesiredProfile("boost".to_owned()),
                reason: Reason::RemainingBoost {
                    boost_started_at,
                    duration,
                    dwell: DwellProgress {
                        samples: dwell,
                        required: required_dwell,
                        satisfied: dwell >= required_dwell,
                    },
                    temperature: ExitTemperatureStatus::BelowCeiling {
                        measured_millidegrees: measured_temp,
                        ceiling_millidegrees: exit_apu_below_millidegrees,
                    },
                    dwell_outcome: DwellOutcome::Incremented,
                },
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }
        assert_eq!(dwell, 2, "sanity: two low-load-and-cool samples");

        // Sample 11: the third consecutive qualifying sample -- exits.
        {
            let sample = &samples[11];
            let input = PolicyInput::from_trace_sample(sample).expect("valid sample");
            let elapsed = input
                .timestamp()
                .get()
                .saturating_sub(boost_started_at.get());
            let measured_temp = input.apu_temperature().expect("temp present").get();
            let decision = Decision {
                next_state: PolicyState::Responsive,
                disposition: WriteDisposition::DesiredProfile("responsive".to_owned()),
                reason: Reason::ExitingBoost {
                    duration: DurationRequirement {
                        elapsed,
                        required: minimum_boost,
                        satisfied: true,
                    },
                    dwell: DwellProgress {
                        samples: 3,
                        required: required_dwell,
                        satisfied: true,
                    },
                    measured_temperature_millidegrees: measured_temp,
                    ceiling_millidegrees: exit_apu_below_millidegrees,
                },
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }

        // Sample 12: back to an ordinary remaining-responsive tick.
        {
            let sample = &samples[12];
            let decision = Decision {
                next_state: PolicyState::Responsive,
                disposition: WriteDisposition::DesiredProfile("responsive".to_owned()),
                reason: Reason::RemainingResponsive,
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
        }

        assert_eq!(actual, expected);
    }

    #[allow(clippy::too_many_lines)]
    #[test]
    fn sustained_load_fixture_replay_never_exits_boost_within_the_capture_window() {
        // Derived by inspecting every sample: samples 0-3 stay below both
        // entry thresholds; sample 4 (100% CPU) satisfies the CPU entry
        // criterion alone (its rise, ~3000 m°C/s, stays just below the
        // 4000 m°C/s threshold); samples 5-11 hold `cpu` at 99.87-100%
        // (always `> 10%`), so dwell resets via `HighLoad` every time;
        // samples 12-13 finally drop to ~4.7% CPU with APU temperature well
        // below the 65 °C ceiling, incrementing dwell to 1 then 2 -- one
        // short of the configured `exit_valid_samples = 3`, so the fixture
        // ends still boosting, matching `PROVENANCE.md`'s own note that
        // "the capture window ends before the system returns fully to its
        // idle baseline."
        use crate::policy::{
            BoostDwellResetReason, CpuEntryTrigger, Decision, DurationRequirement, DwellOutcome,
            DwellProgress, ExitTemperatureStatus, PolicyInput, PolicyState, Reason,
            WriteDisposition,
        };

        let text = include_str!("../tests/fixtures/trace-v1/sustained-load.jsonl");
        let samples = decoded_samples(text);
        assert_eq!(samples.len(), 14);
        let ctx = samples[0].context.clone();
        let config = observe_policy_config();
        let actual = computed_decisions(text, config.clone());

        let boost_started_at = samples[4].monotonic_ns;
        let boost_started_at =
            crate::telemetry::MonotonicTime::new(std::time::Duration::from_nanos(boost_started_at));
        let enter_cpu_threshold = config.enter_cpu_percent();
        let exit_cpu_threshold = config.exit_cpu_percent();
        let exit_apu_below_millidegrees = i64::from(config.exit_apu_below_c().get()) * 1_000;
        let minimum_boost = config.minimum_boost();
        let required_dwell = config.exit_valid_samples();

        let mut expected = Vec::new();
        let mut state = PolicyState::initial();

        for sample in &samples[0..4] {
            let decision = Decision {
                next_state: PolicyState::Responsive,
                disposition: WriteDisposition::DesiredProfile("responsive".to_owned()),
                reason: Reason::RemainingResponsive,
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }

        // Sample 4: entering boost on CPU alone (rise stays below threshold).
        {
            let sample = &samples[4];
            let input = PolicyInput::from_trace_sample(sample).expect("valid sample");
            let decision = Decision {
                next_state: PolicyState::Boost {
                    boost_started_at,
                    low_load_dwell_samples: 0,
                },
                disposition: WriteDisposition::DesiredProfile("boost".to_owned()),
                reason: Reason::EnteringBoost {
                    cpu_triggered: Some(CpuEntryTrigger {
                        measured: input.aggregate_cpu_percent().expect("cpu present"),
                        threshold: enter_cpu_threshold,
                    }),
                    rise_triggered: None,
                },
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }

        // Samples 5-11: remaining boost, dwell reset via HighLoad every time.
        for sample in &samples[5..12] {
            let input = PolicyInput::from_trace_sample(sample).expect("valid sample");
            let elapsed = input
                .timestamp()
                .get()
                .saturating_sub(boost_started_at.get());
            let duration = DurationRequirement {
                elapsed,
                required: minimum_boost,
                satisfied: elapsed >= minimum_boost,
            };
            let measured_cpu = input.aggregate_cpu_percent().expect("cpu present");
            let measured_temp = input.apu_temperature().expect("temp present").get();
            let temperature = if measured_temp < exit_apu_below_millidegrees {
                ExitTemperatureStatus::BelowCeiling {
                    measured_millidegrees: measured_temp,
                    ceiling_millidegrees: exit_apu_below_millidegrees,
                }
            } else {
                ExitTemperatureStatus::AtOrAboveCeiling {
                    measured_millidegrees: measured_temp,
                    ceiling_millidegrees: exit_apu_below_millidegrees,
                }
            };
            let decision = Decision {
                next_state: PolicyState::Boost {
                    boost_started_at,
                    low_load_dwell_samples: 0,
                },
                disposition: WriteDisposition::DesiredProfile("boost".to_owned()),
                reason: Reason::RemainingBoost {
                    boost_started_at,
                    duration,
                    dwell: DwellProgress {
                        samples: 0,
                        required: required_dwell,
                        satisfied: false,
                    },
                    temperature,
                    dwell_outcome: DwellOutcome::Reset(BoostDwellResetReason::HighLoad {
                        measured: measured_cpu,
                        threshold: exit_cpu_threshold,
                    }),
                },
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }

        // Samples 12-13: low load and cool, dwell increments to 1 then 2 --
        // one short of exiting.
        let mut dwell = 0_u32;
        for sample in &samples[12..14] {
            let input = PolicyInput::from_trace_sample(sample).expect("valid sample");
            let elapsed = input
                .timestamp()
                .get()
                .saturating_sub(boost_started_at.get());
            let duration = DurationRequirement {
                elapsed,
                required: minimum_boost,
                satisfied: elapsed >= minimum_boost,
            };
            let measured_temp = input.apu_temperature().expect("temp present").get();
            dwell += 1;
            let decision = Decision {
                next_state: PolicyState::Boost {
                    boost_started_at,
                    low_load_dwell_samples: dwell,
                },
                disposition: WriteDisposition::DesiredProfile("boost".to_owned()),
                reason: Reason::RemainingBoost {
                    boost_started_at,
                    duration,
                    dwell: DwellProgress {
                        samples: dwell,
                        required: required_dwell,
                        satisfied: dwell >= required_dwell,
                    },
                    temperature: ExitTemperatureStatus::BelowCeiling {
                        measured_millidegrees: measured_temp,
                        ceiling_millidegrees: exit_apu_below_millidegrees,
                    },
                    dwell_outcome: DwellOutcome::Incremented,
                },
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }
        assert_eq!(dwell, 2, "sanity: fixture ends one sample short of exit");
        let _ = state;

        assert_eq!(actual, expected);
    }

    #[allow(clippy::too_many_lines)]
    #[test]
    fn synthetic_invalid_telemetry_recovery_fixture_exercises_every_degraded_transition() {
        // Synthetic (never a live capture -- see this fixture's own
        // `PROVENANCE.md` entry): 8 hand-authored samples exercising
        // `EnteringDegraded`, `RemainingDegraded` (both the reset-on-invalid
        // and progressed-on-valid outcomes), and `RecoveringFromDegraded`
        // through replay -- none of which appear in any live Phase 3
        // capture.
        use crate::policy::{
            Decision, DegradedRecoveryOutcome, PolicyState, PreviousPolicyState, Reason,
            RecoveryProgress, WriteDisposition,
        };

        let text =
            include_str!("../tests/fixtures/trace-v1/synthetic-invalid-telemetry-recovery.jsonl");
        let samples = decoded_samples(text);
        assert_eq!(samples.len(), 8);
        let ctx = samples[0].context.clone();
        let config = observe_policy_config();
        let actual = computed_decisions(text, config.clone());
        let required = config.recovery_valid_samples();

        let mut expected = Vec::new();
        let mut state = PolicyState::initial();

        // Samples 0-1: ordinary valid, low-load ticks.
        for sample in &samples[0..2] {
            let decision = Decision {
                next_state: PolicyState::Responsive,
                disposition: WriteDisposition::DesiredProfile("responsive".to_owned()),
                reason: Reason::RemainingResponsive,
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }

        // Sample 2: invalid -- enters degraded.
        {
            let sample = &samples[2];
            let decision = Decision {
                next_state: PolicyState::Degraded {
                    consecutive_valid_samples: 0,
                    previous: PreviousPolicyState::Responsive,
                },
                disposition: WriteDisposition::NoWrite,
                reason: Reason::EnteringDegraded {
                    issue_count: 1,
                    previous: PreviousPolicyState::Responsive,
                },
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }

        // Sample 3: invalid again -- remains degraded, counter reset.
        {
            let sample = &samples[3];
            let decision = Decision {
                next_state: PolicyState::Degraded {
                    consecutive_valid_samples: 0,
                    previous: PreviousPolicyState::Responsive,
                },
                disposition: WriteDisposition::NoWrite,
                reason: Reason::RemainingDegraded {
                    previous: PreviousPolicyState::Responsive,
                    progress: RecoveryProgress {
                        consecutive_valid_samples: 0,
                        required,
                        satisfied: false,
                    },
                    outcome: DegradedRecoveryOutcome::Reset { issue_count: 1 },
                },
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }

        // Samples 4-5: valid -- remain degraded, counter progresses to 1, 2.
        for (index, sample) in samples[4..6].iter().enumerate() {
            let count = u32::try_from(index).expect("small index") + 1;
            let decision = Decision {
                next_state: PolicyState::Degraded {
                    consecutive_valid_samples: count,
                    previous: PreviousPolicyState::Responsive,
                },
                disposition: WriteDisposition::NoWrite,
                reason: Reason::RemainingDegraded {
                    previous: PreviousPolicyState::Responsive,
                    progress: RecoveryProgress {
                        consecutive_valid_samples: count,
                        required,
                        satisfied: false,
                    },
                    outcome: DegradedRecoveryOutcome::Progressed,
                },
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }

        // Sample 6: valid -- the third consecutive valid sample recovers.
        {
            let sample = &samples[6];
            let decision = Decision {
                next_state: PolicyState::Responsive,
                disposition: WriteDisposition::DesiredProfile("responsive".to_owned()),
                reason: Reason::RecoveringFromDegraded {
                    consecutive_valid_samples: 3,
                    required,
                    previous: PreviousPolicyState::Responsive,
                },
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
            state = decision.next_state;
        }

        // Sample 7: back to an ordinary remaining-responsive tick.
        {
            let sample = &samples[7];
            let decision = Decision {
                next_state: PolicyState::Responsive,
                disposition: WriteDisposition::DesiredProfile("responsive".to_owned()),
                reason: Reason::RemainingResponsive,
            };
            expected.push(expected_from(&ctx, sample, state, &decision));
        }

        assert_eq!(actual, expected);
    }
}
