//! Phase 4 Slice 4.7: deterministic foreground runtime orchestration.
//!
//! This module wires together every seam Phases 1-4 already built --
//! [`crate::sampler`]'s telemetry conversion, [`crate::policy::step`]'s pure
//! reducer, [`crate::action`]'s observe/mutating planners, and
//! [`crate::trace`]'s on-disk schema -- into one deterministic, blocking,
//! fully fake-testable tick loop. It deliberately owns no process-global
//! state: every capability (telemetry, scheduling, cancellation, signals,
//! logging, the trace sink, configuration reload, and -- mutating mode only
//! -- the mutation lock and write executor) is injected. Real process
//! signals, a real clock, and real filesystem/EC access are Slice 4.8
//! (observe daemon binary) and Slice 4.9 (mutating daemon binary)'s own job;
//! this module contains no `#[cfg(not(test))]` production adapter of any
//! kind.
//!
//! # Loop order
//!
//! Per tick: check cancellation, then poll the injected signal source
//! (`Signal::Terminate` stops gracefully; `Signal::ReloadConfig` attempts a
//! reload and falls through to the same tick's sampling, never consuming a
//! tick on its own) -> sample telemetry -> convert to a [`crate::trace::TraceSample`]
//! (for recording) and a [`crate::policy::PolicyInput`] (for the reducer) ->
//! reduce with [`crate::policy::step`] -> offer the decision to the log sink
//! (the CLI's default `info` filter suppresses steady-state decisions; debug
//! retains every tick) (and, when it
//! entered or recovered from `Degraded`, a dedicated degradation/recovery
//! log event) -> a second cancellation checkpoint -> plan/execute the action
//! through the mode's planner -> log the resulting configuration/readback
//! events -> record every trace fact for this tick (sample, decision, then
//! proposed/completed action, exactly [`crate::action`]'s established
//! ordering) -> schedule the next fixed deadline with [`crate::watch`]'s O(1)
//! arithmetic (duplicated here, verbatim, exactly as [`crate::record`]
//! already duplicates it from [`crate::watch`] -- see that module's own doc
//! comment for why: the arithmetic is the fix for a real historical bug and
//! each module carries its own direct regression test rather than trusting
//! the duplication silently).
//!
//! # Cancellation checkpoints (no partial trace record)
//!
//! Cancellation is observed at exactly three checkpoints per tick, chosen so
//! a tick's log events and trace records are always all-or-nothing together
//! -- never split by a cancellation observed partway through recording them:
//!
//! 1. At the very top of the loop, before sampling.
//! 2. Immediately after [`crate::policy::step`] computes a decision, but
//!    before that decision (or anything derived from it) is logged or
//!    recorded at all.
//! 3. Inside the inter-tick sleep loop, mirroring [`crate::watch`]/
//!    [`crate::record`]'s own established retry-on-interruption shape.
//!
//! # Modes: observe vs mutating
//!
//! [`observe::run_daemon`] uses [`crate::action::observe::ObservePlanner`],
//! which has no executor field or type parameter -- this function's own
//! signature never names a write-capable executor type, matching
//! [`crate::action`]'s own structural "no executor type reachable"
//! guarantee for observe mode. [`mutating::run_daemon`] is generic over
//! [`crate::action::mutating::ActionExecutor`] and additionally over
//! [`MutationLock`]; it is the only entry point in this module that can
//! reach a write. Both share the same private [`run_loop`] engine, generic
//! over a small internal [`TickPlanner`]/[`ModeHooks`] pair, rather than two
//! independently maintained ~150-line loops.
//!
//! # Drift-verification cadence: resolved (Phase 4 Slice 4.9)
//!
//! [`crate::action::mutating::MutatingPlanner::plan`]'s own doc comment
//! left periodic drift-verification cadence ("how often, and under what
//! runtime condition, a real daemon loop would set `verify_drift: true`") to
//! a later slice; Phase 4 Slice 4.7's own interim answer was `verify_drift:
//! false`, unconditionally, forever -- an honest, explicitly recorded gap,
//! not a decision. Phase 4 Slice 4.9 resolves it:
//! [`TickPlanner::plan_tick`] for [`action::mutating::MutatingPlanner`] now
//! calls [`action::mutating::MutatingPlanner::plan_tick_with_pending_drift_check`],
//! whose own doc comment carries the full adjudicated rule (one verifying
//! call per construction/reload, on the first tick that can use it) and its
//! honestly-recorded current scope (currently a no-op in terms of
//! observable EC behavior, since the very first post-construction/-reload
//! tick already calls the executor unconditionally for an unrelated reason;
//! a genuinely periodic or event-triggered *steady-state* re-verification
//! remains future work, deliberately not invented here to avoid the exact
//! undocumented-magic-constant shape `AGENTS.md`'s testing discipline warns
//! against). The underlying `verify_drift: true` repair mechanism itself
//! (`crate::action::mutating::MutatingPlanner::plan`) is unchanged from
//! Slice 4.6/4.7 and was already fully tested there; this slice only
//! decides, and wires, when it fires.
//!
//! # Mutation lock: seam-level, now backed for real (Phase 4 Slice 4.9)
//!
//! [`MutationLock`] is a seam independent of [`crate::lock::acquire_lock`]/
//! [`crate::lock::LockGuard`] (which have no public constructor reachable
//! outside a real filesystem acquisition, and no "still held" liveness check
//! at all -- this codebase's mutation lock is a pure acquire-time,
//! `/proc`-staleness-probed primitive, not a live liveness channel; see
//! `crate::lock`'s own module doc comment). Phase 4 Slice 4.7's tests used
//! only a fake implementation that can simulate loss on demand -- how
//! [`MutationLock`]'s production implementation should relate to
//! [`crate::lock::acquire_lock`] was left as a recorded design task. Phase 4
//! Slice 4.9 resolves it: `mutating::run_cli`/`mutating::run_production_cli`
//! perform the real, once-only [`crate::lock::acquire_lock`] call themselves
//! (strictly before opening the write-capable EC transport), share the
//! resulting guard with [`action::mutating::LinuxActionExecutor`] via a
//! [`action::mutating::SharedLockGuard`], and wrap it in
//! `mutating::PreAcquiredMutationLock` so this function's own
//! `lock.acquire()` call becomes a pure confirmation rather than a second,
//! self-contending acquisition (`crate::lock::acquire_lock` is not reentrant
//! within one process). This does not modify `crate::lock` or
//! `crate::transaction`'s own per-apply lock acquisition
//! ([`crate::transaction::apply_profile`], unchanged) -- it adds a second,
//! purely additive entry point,
//! [`crate::transaction::apply_profile_with_lock`], that takes proof of an
//! already-held lock by reference instead of acquiring one; see that
//! function's own doc comment for the full daemon-lock design and
//! `docs/design.md` §21's amendment. "Loss" still cannot be observed for
//! real: `mutating::PreAcquiredMutationLock::poll_lost` always returns
//! `false` (an honestly recorded gap, the same class as `observe`'s own
//! `NoSignalSource`/`ProcessCancellation` precedents) -- the Slice 4.7 fake
//! (`FakeMutationLock::with_loss`) remains this codebase's only tested proof
//! of the lock-loss suppression path.
//!
//! # Reload semantics
//!
//! On `Signal::ReloadConfig`, [`ConfigReloadReader::read`] supplies
//! replacement configuration text, which is run through the exact same
//! `crate::config::parse` + `crate::config::validate` pipeline any other
//! entry point uses -- never a partial/fast-path check. On success:
//!
//! - The planner adopts the new configuration and resets its tracked
//!   proposal/confirmation state via [`crate::action::observe::ObservePlanner::reload`]/
//!   [`crate::action::mutating::MutatingPlanner::reload`] (this slice's own
//!   addition to `action.rs`): the next decision re-establishes desired
//!   state from scratch rather than silently comparing a freshly reloaded
//!   threshold set against a profile proposed/confirmed under thresholds
//!   that no longer apply.
//! - [`crate::policy::PolicyState`] (dwell counters, boost start time,
//!   degraded recovery progress) is preserved unchanged: telemetry
//!   continuity is unaffected by a configuration swap, and discarding
//!   accumulated dwell/recovery progress on every reload would make those
//!   counters effectively untunable in practice. The very next
//!   [`crate::policy::step`] call already re-derives every threshold from
//!   the swapped [`crate::config::PolicyConfig`] (this runtime always reads
//!   `planner.configuration().policy()` fresh, never a cached copy), so
//!   thresholds change immediately even though dwell/recovery progress does
//!   not.
//! - If the new configuration's [`crate::trace::ConfigurationDigest`]
//!   differs from the trace context's current one, a fresh
//!   [`crate::trace::TraceRecord::Metadata`] line is written before any
//!   further sample/decision/action/error record, and every subsequent
//!   record carries the new context. This slice's adjudicated choice
//!   (rather than [`crate::record`]'s `ContextChanged` stop-the-recording
//!   treatment): `crate::record`'s `ContextChanged` guards against an
//!   *unexplained* drift a recorder never asked for and cannot make sense
//!   of, so it treats it as a fatal, structured error. A `SIGHUP` reload is
//!   the opposite -- an explicit, fully validated, operator-approved
//!   reconfiguration -- so silently aborting the whole trace would destroy
//!   working observability for no safety benefit; emitting a fresh,
//!   self-describing metadata line keeps every subsequent record correctly
//!   self-contained (design §17: "Metadata: platform fingerprint,
//!   configuration digest...") without conflating an intended change with
//!   the accidental-drift failure `crate::record` guards against. Tested by
//!   [`tests::observe_sighup_reload_with_changed_digest_emits_fresh_metadata_and_swaps_context`]/
//!   [`tests::observe_sighup_reload_with_unchanged_digest_succeeds_without_fresh_metadata`]/
//!   [`tests::mutating_sighup_reload_with_changed_digest_emits_fresh_metadata_and_swaps_context`]
//!   (Phase 4 Slice 4.7 addendum, 2026-07-19: this doc comment previously
//!   named `mutating::tests::successful_reload_with_a_new_digest_emits_fresh_metadata`/
//!   `observe::tests::successful_reload_with_an_unchanged_digest_emits_no_metadata`,
//!   neither of which existed -- this module's tests all live in one flat
//!   `tests` module, not per-mode submodules, and the mutating-mode digest-
//!   change case had no test at all until this addendum).
//!
//! On any parse or semantic failure, the prior configuration (and planner
//! state) is left completely unchanged; a structured [`LogEvent::ConfigurationReloadFailed`]
//! is logged and a [`crate::trace::TraceRecord::Error`] is recorded, and the
//! loop continues.
//!
//! # Logging: no unrelated system data
//!
//! [`LogEvent`]'s variants are the only proof this module needs: every field
//! is either an already-typed, narrow domain value (a profile name, a
//! [`crate::trace::TracePlatformFingerprint`], a
//! [`crate::trace::TraceDecision`]) or a small bounded string built from an
//! existing typed error's own `Display`/`Debug` output -- never a raw
//! [`std::io::Error`], environment variable, or arbitrary internal struct
//! dump. [`LogSink::log`] takes [`LogEvent`] by value, so a caller cannot
//! smuggle additional data through the sink call itself either.

use std::fmt;
use std::io::{self, Write};
use std::time::Duration;

use crate::action::{self, PlannedAction, PlannerConstructionError};
use crate::config::Configuration;
use crate::hwmon::SampleEpoch;
use crate::platform::ProfilePolicy;
use crate::policy::{self, Decision, PolicyInput, PolicyState, PreviousPolicyState, Reason};
use crate::record::StandardIssueMapper;
use crate::sampler::TelemetrySample;
use crate::telemetry::MonotonicTime;
use crate::thermal::{CandidateDiff, Kelvin};
use crate::trace::{
    TraceContext, TraceConversionError, TraceDecision, TraceEncodeError, TraceError, TraceRecord,
    TraceSample,
};
use crate::watch::{Cancellation, ScheduleClock, ScheduleError, SleepOutcome, Sleeper};

// ---------------------------------------------------------------------
// Seams
// ---------------------------------------------------------------------

/// The only telemetry capability this runtime needs. Yields an already
/// sampled and classified [`TelemetrySample`] (this runtime derives both a
/// [`PolicyInput`] and a [`TraceSample`] from it) or a typed hard failure.
///
/// A [`TelemetrySample`] whose own [`crate::sampler::TelemetryValidity`] is
/// `Invalid` is still `Ok(..)` here -- that is the ordinary, expected,
/// non-stopping "degraded telemetry" path the sampler already produces
/// (design §14's `Degraded` state exists exactly for it). [`TelemetrySourceError`]
/// is reserved for a genuine source-level failure (for example, an I/O error
/// opening or reading the underlying transport itself) that leaves no safe
/// sample to classify at all.
pub trait TelemetrySource {
    /// # Errors
    ///
    /// Returns [`TelemetrySourceError`] when the source itself failed --
    /// never for an ordinary invalid-but-classified sample.
    fn sample(&mut self, epoch: SampleEpoch) -> Result<TelemetrySample, TelemetrySourceError>;

    /// Discards every retained observation (CPU counter history, APU-rise
    /// pairing, cached sysfs discovery) and re-establishes the source from
    /// scratch, so the next [`Self::sample`] call behaves exactly like a
    /// first-ever sample. Called once per completed resume (Phase 4.5
    /// Slice 4.5.1): pre-suspend counters, deltas, and device discovery
    /// must never be reused as fresh post-resume input.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetrySourceError`] when the source cannot be
    /// re-established; the runtime fails closed rather than sampling
    /// through a source of unproven post-resume validity.
    fn reinitialize(&mut self) -> Result<(), TelemetrySourceError>;
}

/// A hard, source-level telemetry failure (see [`TelemetrySource`]'s doc
/// comment for the distinction from an ordinary invalid sample).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TelemetrySourceError {
    pub kind: io::ErrorKind,
}

/// A signal this runtime reacts to, injected rather than a real
/// process-global signal handler (that production wiring is Slice 4.8/4.9's
/// own job and needs its own design).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Terminate,
    ReloadConfig,
    /// The host announced an imminent system sleep (the injected analog of
    /// logind's `PrepareForSleep(true)`; Phase 4.5 Slice 4.5.1). The runtime
    /// must quiesce: finish nothing new -- no sample, decision, log event,
    /// trace record, or executor call -- until [`Signal::SleepLeft`].
    /// Production delivery is deliberately unchosen at this seam (see
    /// `docs/impl-log/phase-4.5-suspend-resume-viability.md` Slice 4.5.3).
    SleepEntering,
    /// The host announced a completed resume (the injected analog of
    /// logind's `PrepareForSleep(false)`). Received while quiesced, it
    /// triggers full resume reinitialization; received while running (no
    /// preceding [`Signal::SleepEntering`]), nothing was quiesced, so it is
    /// deliberately ignored (tested).
    SleepLeft,
}

/// Injected signal boundary, polled once per tick.
pub trait SignalSource {
    fn poll(&mut self) -> Option<Signal>;
}

/// Injected configuration-reload text source (`SIGHUP`).
pub trait ConfigReloadReader {
    /// # Errors
    ///
    /// Returns the underlying I/O failure reading replacement configuration
    /// text.
    fn read(&mut self) -> io::Result<String>;
}

/// Injected mutation-lock seam (mutating mode only). See this module's own
/// top-of-file doc comment ("Mutation lock: seam-level only") for why this
/// is independent of [`crate::lock`] in this slice.
pub trait MutationLock {
    /// Attempts to acquire the lock once, at startup.
    ///
    /// # Errors
    ///
    /// Returns a structured failure when the lock cannot be acquired.
    fn acquire(&mut self) -> Result<(), crate::lock::LockError>;

    /// Polled once per tick (mutating mode only): `true` once the lock is
    /// considered lost. A fake may simulate this at will; production loss
    /// detection is an explicitly deferred design task (see this module's
    /// top-of-file doc comment).
    fn poll_lost(&mut self) -> bool;
}

/// Injected structured log sink. See this module's own top-of-file doc
/// comment ("Logging: no unrelated system data").
pub trait LogSink {
    fn log(&mut self, event: LogEvent);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogLevel {
    Info,
    Debug,
}

impl LogLevel {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            _ => None,
        }
    }
}

/// Filters high-frequency policy observations before they reach stderr and
/// journald. Normal operation retains lifecycle, safety, configuration,
/// action, and actual state-transition events; debug operation additionally
/// emits the reducer's decision for every sample tick.
struct LevelFilter<'a, L> {
    inner: &'a mut L,
    level: LogLevel,
}

impl<'a, L> LevelFilter<'a, L> {
    fn new(inner: &'a mut L, level: LogLevel) -> Self {
        Self { inner, level }
    }
}

impl<L: LogSink> LogSink for LevelFilter<'_, L> {
    fn log(&mut self, event: LogEvent) {
        let emit = match &event {
            LogEvent::ProfileTransition(decision) => {
                self.level == LogLevel::Debug || decision.previous_state != decision.next_state
            }
            _ => true,
        };
        if emit {
            self.inner.log(event);
        }
    }
}

/// Injected system sleep-delay inhibitor (Phase 4.5 Slice 4.5.3): the
/// seam-level model of a logind delay-inhibitor lifetime. The runtime
/// acquires it once, before any tick is admitted; releases it exactly once
/// when quiescing completes (so system sleep may proceed); and re-acquires
/// it during resume reinitialization, before any post-resume tick. A
/// failure at either acquisition point fails closed
/// ([`DaemonError::SleepCoordination`]): a daemon whose suspend safety
/// cannot be coordinated must stop rather than keep sampling.
///
/// The production adapter decision is recorded in
/// `docs/impl-log/phase-4.5-suspend-resume-viability.md` Slice 4.5.3;
/// notification-source failure is modeled here too (notification delivery
/// and inhibition are one subsystem in production, and
/// [`SignalSource::poll`] is infallible by design).
pub trait SleepInhibitor {
    /// # Errors
    ///
    /// Returns a bounded, structured detail string when the inhibitor
    /// cannot be acquired; the runtime stops rather than running without
    /// sleep coordination.
    fn acquire(&mut self) -> Result<(), SleepInhibitorError>;

    /// Releases the held inhibitor. Infallible: release is a best-effort
    /// handoff to the sleep machinery, and the runtime has nothing safe to
    /// do about a failed release beyond proceeding to wait for resume.
    fn release(&mut self);
}

/// A structured sleep-inhibitor acquisition failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SleepInhibitorError {
    pub detail: String,
}

/// How a trace sink participates in the sleep lifecycle (Phase 4.5 Slice
/// 4.5.3). The defaults are correct for discard and in-memory test sinks;
/// the production file sink overrides both (durability barrier at quiesce,
/// owner-only segment rotation at resume -- see
/// `observe::TraceSink`'s own doc comments for the recorded decision).
pub trait TraceSinkLifecycle: Write {
    /// Quiesce-time durability barrier, called after the last pre-suspend
    /// record and before the inhibitor is released.
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O failure; the runtime stops
    /// ([`DaemonError::Sink`]) rather than sleeping with unpersisted
    /// evidence.
    fn quiesce(&mut self) -> io::Result<()> {
        self.flush()
    }

    /// Called once per completed resume, before any post-resume record.
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O failure; the runtime stops
    /// ([`DaemonError::Sink`]) rather than writing post-resume records
    /// into a sink of unknown state.
    fn begin_resume_segment(&mut self) -> io::Result<ResumeSegment> {
        Ok(ResumeSegment::Continued)
    }
}

/// [`TraceSinkLifecycle::begin_resume_segment`]'s outcome: whether the sink
/// rotated to a fresh segment (which must then begin with its own metadata
/// record) or simply continues in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeSegment {
    /// A new segment was started; the runtime writes a fresh
    /// [`TraceRecord::Metadata`] header so the segment is independently
    /// replayable (`crate::replay` rejects a mid-stream metadata record,
    /// so rotation -- not in-place append -- is what keeps recorded runs
    /// replayable across resume).
    Rotated,
    /// The same sink continues (discard and in-memory sinks).
    Continued,
}

/// [`std::io::sink`] is the mutating mode's discard trace sink (design
/// §16: no `--record` invocation form there); the trait defaults --
/// flush-on-quiesce, continue-in-place on resume -- are exactly right
/// for a sink that keeps nothing.
impl TraceSinkLifecycle for io::Sink {}

/// Every typed log event this runtime can produce (design §18).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogEvent {
    /// Emitted exactly once, at startup, from the already-resolved
    /// [`TraceContext`] this runtime was given -- this module performs no
    /// platform re-verification of its own (that already happened in the
    /// caller that resolved the context, mirroring [`crate::record::resolve_context`]'s
    /// established split of "resolve context" from "run the loop").
    PlatformVerified {
        platform: crate::trace::TracePlatformFingerprint,
    },
    /// Mutating mode only, emitted once at startup after the lock is held:
    /// a reference to the profile stop-time recovery will use, not a fresh
    /// snapshot read (the real boot-scoped snapshot capture happens inside
    /// [`crate::transaction::apply_profile`]/[`crate::snapshot::capture_original_snapshot`]
    /// on the first real apply, reused rather than duplicated here).
    BaselineCaptureReference { baseline_profile_name: String },
    /// Emitted whenever a planned action is not [`PlannedAction::NoAction`]:
    /// the profile this runtime last proposed/applied (`None` before the
    /// first ever action) and the newly proposed one.
    ThermalConfiguration {
        current_profile_name: Option<String>,
        proposed_profile_name: String,
    },
    /// One reducer decision, exactly the [`TraceDecision`] this tick also
    /// records -- reused, not duplicated, so a presentation layer can format
    /// it with [`crate::explain::explain_recorded_decision`] directly
    /// without re-deriving anything (see
    /// [`tests::profile_transition_log_event_is_directly_explainable`] --
    /// Phase 4 Slice 4.7 addendum, 2026-07-19: corrected from a
    /// `mutating::tests::` path that never existed; this module's tests
    /// all live in one flat `tests` module, and this particular test
    /// happens to drive `observe::run_daemon`, not `mutating::run_daemon`).
    ProfileTransition(TraceDecision),
    /// Mutating mode only: emitted whenever the executor was actually
    /// called this tick (observe mode's planner never returns an
    /// executor outcome at all, so it never logs this).
    ReadbackVerification {
        profile_name: String,
        outcome: ReadbackOutcomeLog,
    },
    /// The reducer entered `Degraded` this tick.
    Degraded { issue_count: u32 },
    /// The reducer recovered from `Degraded` to `Responsive` this tick.
    Recovered,
    /// A `SIGHUP` reload fully validated and was applied.
    ConfigurationReloadSucceeded { digest: String },
    /// A `SIGHUP` reload failed syntax or semantic validation, or its text
    /// could not be read; the prior configuration is unchanged.
    ConfigurationReloadFailed { detail: String },
    /// Mutating mode only: the lock seam reported loss; all further applies
    /// are suppressed for the remainder of this run.
    MutationLockLost,
    /// [`Signal::SleepEntering`] was observed and quiescing completed: the
    /// trace sink is flushed and no further sample, decision, trace record,
    /// non-lifecycle log event, or executor call will begin until resume
    /// (Phase 4.5 Slice 4.5.1). Emitted after the flush so its presence in
    /// captured stderr/journald is itself evidence the daemon reached a
    /// safe boundary before the kernel entered sleep.
    SleepQuiesced,
    /// [`Signal::SleepLeft`] was observed while quiesced and resume
    /// reinitialization completed: telemetry was rediscovered, planner and
    /// policy state reset (the reducer restarts in `Degraded` so fresh
    /// consecutive valid samples are required before any write-permitting
    /// state), and the scheduling origin restarted from the current clock
    /// (no catch-up burst).
    SleepResumed,
    /// Graceful shutdown, with what (if anything) the stop-time path did.
    GracefulShutdown {
        reason: ShutdownReasonLog,
        action: StopAction,
    },
}

/// Mirrors [`crate::action::mutating::ExecutorOutcome`] for logging: a
/// narrow, bounded projection (candidate diffs collapse to their variant
/// name; refusal/ambiguity detail is the executor's own bounded `String`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadbackOutcomeLog {
    Applied,
    NoOpAlreadyMatching,
    AppliedAutomaticControlNotConfirmed,
    Refused { detail: String },
    Ambiguous { detail: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownReasonLog {
    Cancelled,
    Terminated,
}

/// What the graceful-stop path did (or did not do), mutating-mode aware.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopAction {
    /// Observe mode: write-free by construction, always this variant.
    ObserveWriteFree,
    /// Mutating mode, but `stop_behavior` was absent from configuration
    /// (Slice 4.1's whole-item-optional design) -- this slice's adjudicated
    /// rule: treat absence as "no final action", not as an implicit
    /// baseline.
    NotConfigured,
    /// Mutating mode, but the mutation lock was already lost -- the same
    /// suppression rule applied to every ordinary tick's applies extends to
    /// the stop-time action too.
    LockLostSuppressed,
    /// Mutating mode, but the stop arrived while quiesced for system sleep
    /// (Phase 4.5 Slice 4.5.1): post-quiesce telemetry and EC state are
    /// unproven, so the stop-time apply is suppressed exactly like every
    /// other write between [`Signal::SleepEntering`] and a completed
    /// resume.
    SuspendedSuppressed,
    /// Mutating mode, `stop_behavior = "baseline"`, lock held: the planner
    /// was asked to apply the baseline but returned
    /// [`PlannedAction::NoAction`] (already confirmed as the baseline, or
    /// suppressed by an earlier refusal for the same profile -- the planner
    /// does not distinguish these two cases and this module does not
    /// second-guess it).
    NoActionTaken,
    /// Mutating mode, `stop_behavior = "baseline"`, lock held: the executor
    /// was actually called for the baseline profile.
    Executed(ReadbackOutcomeLog),
}

// ---------------------------------------------------------------------
// Outcomes and errors
// ---------------------------------------------------------------------

/// [`observe::run_daemon`]/[`mutating::run_daemon`] finished without error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonOutcome {
    Cancelled,
    Terminated,
}

/// Why the runtime stopped before an ordinary graceful stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonError {
    /// The scheduling clock or sleeper failed; see [`ScheduleError`].
    Schedule(ScheduleError),
    /// [`TelemetrySource::sample`] returned a hard, source-level failure.
    TelemetrySource(io::ErrorKind),
    /// This tick's telemetry could not be converted into the bounded
    /// on-disk trace schema (mirrors [`crate::record::RecordError::Conversion`]:
    /// treated identically to a hard source failure, since it also cannot
    /// be safely recorded).
    Conversion(TraceConversionError),
    /// Writing or flushing a trace record to the sink failed.
    Sink(io::ErrorKind),
    /// A record could not be encoded (for example, a non-finite number).
    Encode(TraceEncodeError),
    /// Mutating mode only: the mutation lock could not be acquired at
    /// startup. No loop iteration and no write of any kind (trace or log)
    /// happens before this is returned.
    LockAcquire(crate::lock::LockError),
    /// The sleep-delay inhibitor could not be acquired (at startup, before
    /// any tick or write of any kind; or during resume reinitialization,
    /// where a trailing error record is attempted first). The runtime
    /// fails closed rather than sampling without sleep coordination
    /// (Phase 4.5 Slice 4.5.3).
    SleepCoordination(SleepInhibitorError),
}

impl fmt::Display for DaemonError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Schedule(error) => write!(formatter, "{error}"),
            Self::TelemetrySource(kind) => write!(formatter, "telemetry source failed: {kind:?}"),
            Self::Conversion(error) => {
                write!(
                    formatter,
                    "sample could not be converted for recording: {error:?}"
                )
            }
            Self::Sink(kind) => write!(formatter, "trace sink write failed: {kind:?}"),
            Self::Encode(error) => {
                write!(formatter, "record could not be encoded: {error:?}")
            }
            Self::LockAcquire(error) => {
                write!(formatter, "cannot acquire the mutation lock: {error}")
            }
            Self::SleepCoordination(error) => {
                write!(
                    formatter,
                    "cannot acquire the sleep-delay inhibitor: {}",
                    error.detail
                )
            }
        }
    }
}

// ---------------------------------------------------------------------
// Trace sink helpers (duplicated from crate::record's own emit/write
// conventions, exactly the way crate::record itself duplicates
// crate::watch's scheduling arithmetic -- see this module's own top-of-file
// doc comment).
// ---------------------------------------------------------------------

enum EmitError {
    Encode(TraceEncodeError),
    Sink(io::ErrorKind),
}

fn emit(sink: &mut impl Write, record: &TraceRecord) -> Result<(), EmitError> {
    let mut text = crate::trace::encode_record(record).map_err(EmitError::Encode)?;
    text.push('\n');
    sink.write_all(text.as_bytes())
        .and_then(|()| sink.flush())
        .map_err(|error| EmitError::Sink(error.kind()))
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

/// Attempts one trailing [`TraceRecord::Error`] describing why the runtime
/// is about to stop, then returns the error the caller should report -- see
/// [`crate::record::stop_with_error_record`]'s identical precedent (`record.rs`'s
/// own private helper; duplicated here for the same reason its own scheduler
/// arithmetic is).
fn stop_with_error_record(
    sink: &mut impl Write,
    context: &TraceContext,
    monotonic_ns: u64,
    category: &str,
    message: &str,
    primary: DaemonError,
) -> DaemonError {
    match emit(
        sink,
        &error_record(context, monotonic_ns, category, message),
    ) {
        Err(EmitError::Sink(kind)) => DaemonError::Sink(kind),
        Ok(()) | Err(EmitError::Encode(_)) => primary,
    }
}

/// Writes one record, mapping a sink failure directly and an encode failure
/// through [`stop_with_error_record`] (non-fatal categories still stop the
/// runtime, since a record that cannot be encoded cannot be safely recorded
/// at all -- mirrors [`crate::record::run_record`]'s identical treatment).
fn write_record(
    sink: &mut impl Write,
    context: &TraceContext,
    monotonic_ns: u64,
    record: &TraceRecord,
) -> Result<(), DaemonError> {
    match emit(sink, record) {
        Ok(()) => Ok(()),
        Err(EmitError::Sink(kind)) => Err(DaemonError::Sink(kind)),
        Err(EmitError::Encode(error)) => {
            let message = format!("{error:?}");
            Err(stop_with_error_record(
                sink,
                context,
                monotonic_ns,
                "encode",
                &message,
                DaemonError::Encode(error),
            ))
        }
    }
}

/// Selects the first fixed deadline after `finished_at`, `O(1)` even across a
/// large or maximal clock jump. Duplicated verbatim from
/// [`crate::watch`]/[`crate::record`]'s own identical private function --
/// see this module's top-of-file doc comment.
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

fn next_epoch(epoch: u64) -> Result<u64, ScheduleError> {
    epoch.checked_add(1).ok_or(ScheduleError::ClockOverflow)
}

/// Best-effort "previous" endpoints for a [`TraceRecord::ProposedAction`]:
/// this runtime performs no live EC read of its own (observe mode cannot,
/// and mutating mode's proposal is logged/recorded *before* the executor's
/// own live read resolves the real previous value -- see
/// [`crate::action`]'s own `trace_action_for_profile` doc comment,
/// "observe mode has no live read of its own; a future runtime loop
/// supplies its own already-sampled value"). This is that runtime-supplied
/// value: the last profile this runtime itself proposed (observe mode) or
/// had *confirmed* applied (mutating mode -- `current_profile_name` only
/// advances on an [`action::mutating::ExecutorOutcome::confirms_profile`]
/// outcome, exactly mirroring [`action::mutating::MutatingPlanner`]'s own
/// `last_confirmed_profile`; a `Refused`/`Ambiguous` attempt leaves the EC
/// unchanged, so it must not advance this guess either -- see the call site
/// in [`run_loop`]), or the configured baseline before the first ever
/// action/confirmation (the assumed starting point). Only the *candidate*
/// endpoints participate in [`crate::replay::replay_records`]'s
/// proposed/completed matching rule (`sensor_index` + candidate Kelvin only
/// -- verified against `src/replay.rs`'s `validate_trace_structure`), so
/// this guess never needs to be exact for replay validity, only
/// documentary.
fn previous_endpoints_guess(
    configuration: &Configuration,
    current_profile_name: Option<&str>,
) -> (Kelvin, Kelvin) {
    let profile = current_profile_name
        .and_then(|name| action::resolve_profile(configuration, name))
        .unwrap_or_else(|| configuration.baseline_profile());
    (profile.fan_off_kelvin(), profile.fan_max_kelvin())
}

// ---------------------------------------------------------------------
// Shared per-tick engine
// ---------------------------------------------------------------------

/// Bridges [`action::observe::ObservePlanner`]/[`action::mutating::MutatingPlanner`]
/// for [`run_loop`]. Observe mode's `verify_drift` is always meaningless (no
/// executor to verify against); mutating mode's cadence is
/// [`action::mutating::MutatingPlanner::plan_tick_with_pending_drift_check`]'s
/// own decision (Phase 4 Slice 4.9; see this module's top-of-file doc
/// comment, "Drift-verification cadence").
trait TickPlanner {
    fn plan_tick(
        &mut self,
        decision: &Decision,
        epoch: SampleEpoch,
    ) -> (PlannedAction, Option<action::mutating::ExecutorOutcome>);
    fn configuration(&self) -> &Configuration;
    fn reload(&mut self, configuration: &Configuration) -> Result<(), PlannerConstructionError>;
    /// Infallible post-resume reset (Phase 4.5 Slice 4.5.1): forget every
    /// tracked proposal/confirmation/suppression so the next decision
    /// re-establishes desired state from scratch, exactly the state part of
    /// [`Self::reload`] without a configuration swap.
    fn reset_for_resume(&mut self);
}

impl TickPlanner for action::observe::ObservePlanner {
    fn plan_tick(
        &mut self,
        decision: &Decision,
        _epoch: SampleEpoch,
    ) -> (PlannedAction, Option<action::mutating::ExecutorOutcome>) {
        (self.plan(decision), None)
    }
    fn configuration(&self) -> &Configuration {
        self.configuration()
    }
    fn reload(&mut self, configuration: &Configuration) -> Result<(), PlannerConstructionError> {
        self.reload(configuration)
    }
    fn reset_for_resume(&mut self) {
        self.reset_for_resume();
    }
}

impl<X: action::mutating::ActionExecutor> TickPlanner for action::mutating::MutatingPlanner<X> {
    fn plan_tick(
        &mut self,
        decision: &Decision,
        epoch: SampleEpoch,
    ) -> (PlannedAction, Option<action::mutating::ExecutorOutcome>) {
        // Phase 4 Slice 4.9: the drift-verification cadence decision lives
        // on `MutatingPlanner` itself (`plan_tick_with_pending_drift_check`'s
        // own doc comment has the full adjudication and honest scope note),
        // not here -- this bridge only forwards to it.
        self.plan_tick_with_pending_drift_check(decision, epoch)
    }
    fn configuration(&self) -> &Configuration {
        self.configuration()
    }
    fn reload(&mut self, configuration: &Configuration) -> Result<(), PlannerConstructionError> {
        self.reload(configuration)
    }
    fn reset_for_resume(&mut self) {
        self.reset_for_resume();
    }
}

/// Whether writes are currently suppressed this tick, distinguishing the
/// exact tick suppression began (so [`run_loop`] logs/records
/// [`LogEvent::MutationLockLost`] exactly once) from every subsequent tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SuppressionState {
    NotSuppressed,
    NewlyLost,
    StillLost,
}

impl SuppressionState {
    const fn suppressed(self) -> bool {
        !matches!(self, Self::NotSuppressed)
    }
}

/// Mode-specific behavior [`run_loop`] cannot express generically: whether
/// writes are currently suppressed, an optional startup-only log event, and
/// the graceful-stop path.
trait ModeHooks<P: TickPlanner> {
    fn writes_suppressed(&mut self) -> SuppressionState {
        SuppressionState::NotSuppressed
    }

    fn startup_extra_log(&self, configuration: &Configuration) -> Option<LogEvent> {
        let _ = configuration;
        None
    }

    /// Called once at graceful stop, after the ordinary loop ends. May
    /// plan+execute a final action through `planner` and write its trace
    /// records to `sink` (mirroring the ordinary per-tick recording path).
    /// `suspended` is `true` when the stop arrived while quiesced for
    /// system sleep (Phase 4.5 Slice 4.5.1): a mode whose stop-time path
    /// can write must suppress that write, since post-quiesce telemetry
    /// and EC state are unproven.
    #[allow(clippy::too_many_arguments)]
    fn on_stop<W: Write>(
        &mut self,
        planner: &mut P,
        epoch: SampleEpoch,
        context: &TraceContext,
        last_timestamp: u64,
        current_profile_name: Option<&str>,
        suspended: bool,
        sink: &mut W,
    ) -> Result<StopAction, DaemonError>;
}

fn readback_outcome_log(outcome: &action::mutating::ExecutorOutcome) -> ReadbackOutcomeLog {
    use action::mutating::ExecutorOutcome as E;
    match outcome {
        E::Applied(_) => ReadbackOutcomeLog::Applied,
        E::NoOpAlreadyMatching(_) => ReadbackOutcomeLog::NoOpAlreadyMatching,
        E::AppliedAutomaticControlNotConfirmed(_) => {
            ReadbackOutcomeLog::AppliedAutomaticControlNotConfirmed
        }
        E::Refused(kind) => ReadbackOutcomeLog::Refused {
            detail: kind.detail.clone(),
        },
        E::Ambiguous(detail) => ReadbackOutcomeLog::Ambiguous {
            detail: detail.clone(),
        },
    }
}

fn executor_outcome_diff(outcome: &action::mutating::ExecutorOutcome) -> Option<&CandidateDiff> {
    use action::mutating::ExecutorOutcome as E;
    match outcome {
        E::Applied(diff)
        | E::NoOpAlreadyMatching(diff)
        | E::AppliedAutomaticControlNotConfirmed(diff) => Some(diff),
        E::Refused(_) | E::Ambiguous(_) => None,
    }
}

fn planned_action_profile_name(planned: &PlannedAction) -> Option<&str> {
    match planned {
        PlannedAction::NoAction => None,
        PlannedAction::ProposeProfile { profile_name }
        | PlannedAction::ApplyProfile { profile_name } => Some(profile_name.as_str()),
    }
}

/// Reads, parses, and validates a replacement configuration
/// (`config::parse` then `config::validate` -- never a partial check),
/// atomically swapping the planner and, when the digest changed, emitting a
/// fresh metadata record (see this module's top-of-file doc comment,
/// "Reload semantics"). On any failure, `context`/`planner` are left
/// unchanged.
fn attempt_reload<P: TickPlanner>(
    context: &mut TraceContext,
    planner: &mut P,
    policy_profile: &ProfilePolicy,
    reload_reader: &mut impl ConfigReloadReader,
    log: &mut impl LogSink,
    sink: &mut impl Write,
    last_timestamp: u64,
) -> Result<(), DaemonError> {
    let outcome = (|| -> Result<Configuration, String> {
        let text = reload_reader.read().map_err(|error| format!("{error}"))?;
        let document = crate::config::parse(&text).map_err(|error| format!("{error}"))?;
        crate::config::validate(&document, policy_profile).map_err(|error| format!("{error}"))
    })();

    match outcome {
        Ok(configuration) => {
            if let Err(error) = planner.reload(&configuration) {
                log.log(LogEvent::ConfigurationReloadFailed {
                    detail: error.to_string(),
                });
                return write_record(
                    sink,
                    context,
                    last_timestamp,
                    &error_record(context, last_timestamp, "config_reload", &error.to_string()),
                );
            }
            let digest = crate::trace::ConfigurationDigest::from_configuration(&configuration);
            if digest != context.configuration_digest {
                context.configuration_digest = digest.clone();
                write_record(
                    sink,
                    context,
                    last_timestamp,
                    &TraceRecord::Metadata(context.clone()),
                )?;
            }
            log.log(LogEvent::ConfigurationReloadSucceeded {
                digest: digest.as_str().to_owned(),
            });
            Ok(())
        }
        Err(detail) => {
            log.log(LogEvent::ConfigurationReloadFailed {
                detail: detail.clone(),
            });
            write_record(
                sink,
                context,
                last_timestamp,
                &error_record(context, last_timestamp, "config_reload", &detail),
            )
        }
    }
}

/// How a quiesced-for-sleep wait ended (Phase 4.5 Slice 4.5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SuspendedOutcome {
    /// [`Signal::SleepLeft`] arrived; the caller must reinitialize before
    /// admitting any new tick.
    Resumed,
    Cancelled,
    Terminated,
}

/// Blocks tick admission while quiesced for system sleep (Phase 4.5 Slice
/// 4.5.1). Only cancellation, signals, the scheduler clock, and the sleeper
/// are touched -- no telemetry, policy, planner, log, or trace access of
/// any kind, so nothing observable can begin while suspended. A
/// [`Signal::ReloadConfig`] received here is deferred (reported through the
/// returned flag, applied by the caller after resume) rather than dropped
/// or applied against a quiesced runtime; a repeated
/// [`Signal::SleepEntering`] is idempotent.
fn wait_while_suspended(
    clock: &mut impl ScheduleClock,
    sleeper: &mut impl Sleeper,
    cancellation: &mut impl Cancellation,
    signals: &mut impl SignalSource,
    interval: Duration,
) -> Result<(SuspendedOutcome, bool), DaemonError> {
    let mut pending_reload = false;
    loop {
        if cancellation.is_cancelled() {
            return Ok((SuspendedOutcome::Cancelled, pending_reload));
        }
        match signals.poll() {
            Some(Signal::Terminate) => {
                return Ok((SuspendedOutcome::Terminated, pending_reload));
            }
            Some(Signal::ReloadConfig) => pending_reload = true,
            Some(Signal::SleepEntering) => {}
            Some(Signal::SleepLeft) => return Ok((SuspendedOutcome::Resumed, pending_reload)),
            None => {
                let now = clock.now().map_err(DaemonError::Schedule)?;
                let deadline = now
                    .get()
                    .checked_add(interval)
                    .map(MonotonicTime::new)
                    .ok_or(DaemonError::Schedule(ScheduleError::ClockOverflow))?;
                match sleeper.sleep_until(deadline) {
                    // An interrupted wait re-polls exactly like a completed
                    // one; promptness, not cadence, is all that matters
                    // while suspended.
                    Ok(SleepOutcome::Slept | SleepOutcome::Interrupted) => {}
                    Err(error) => return Err(DaemonError::Schedule(error)),
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn run_loop<P: TickPlanner, H: ModeHooks<P>>(
    mut context: TraceContext,
    planner: &mut P,
    policy_profile: &ProfilePolicy,
    hooks: &mut H,
    telemetry: &mut impl TelemetrySource,
    clock: &mut impl ScheduleClock,
    sleeper: &mut impl Sleeper,
    cancellation: &mut impl Cancellation,
    signals: &mut impl SignalSource,
    inhibitor: &mut impl SleepInhibitor,
    reload_reader: &mut impl ConfigReloadReader,
    log: &mut impl LogSink,
    sink: &mut impl TraceSinkLifecycle,
) -> Result<DaemonOutcome, DaemonError> {
    // The sleep-delay inhibitor is held before any tick is admitted and
    // before any write of any kind (trace or log), mirroring the mutation
    // lock's own startup precedent: a daemon that cannot coordinate with
    // system sleep fails closed instead of sampling (Phase 4.5 Slice
    // 4.5.3).
    inhibitor
        .acquire()
        .map_err(DaemonError::SleepCoordination)?;
    write_record(sink, &context, 0, &TraceRecord::Metadata(context.clone()))?;
    log.log(LogEvent::PlatformVerified {
        platform: context.platform.clone(),
    });
    if let Some(event) = hooks.startup_extra_log(planner.configuration()) {
        log.log(event);
    }

    let mapper = StandardIssueMapper;
    let interval = Duration::from_secs(1);
    let mut policy_state = PolicyState::initial();
    let mut current_profile_name: Option<String> = None;
    let mut epoch = 0_u64;
    let mut scheduled_at = clock.now().map_err(DaemonError::Schedule)?;
    let mut last_timestamp = 0_u64;

    loop {
        // Checkpoint 1: before sampling.
        if cancellation.is_cancelled() {
            return graceful_stop(
                DaemonOutcome::Cancelled,
                planner,
                hooks,
                log,
                sink,
                &context,
                SampleEpoch::new(epoch),
                last_timestamp,
                current_profile_name.as_deref(),
                false,
            );
        }
        match signals.poll() {
            Some(Signal::Terminate) => {
                return graceful_stop(
                    DaemonOutcome::Terminated,
                    planner,
                    hooks,
                    log,
                    sink,
                    &context,
                    SampleEpoch::new(epoch),
                    last_timestamp,
                    current_profile_name.as_deref(),
                    false,
                );
            }
            Some(Signal::ReloadConfig) => {
                attempt_reload(
                    &mut context,
                    planner,
                    policy_profile,
                    reload_reader,
                    log,
                    sink,
                    last_timestamp,
                )?;
            }
            Some(Signal::SleepEntering) => {
                // Quiesce (Phase 4.5 Slice 4.5.1): the previous tick already
                // completed its full all-or-nothing record set, so the
                // sink's quiesce barrier here leaves the trace durable at a
                // well-defined boundary; after the `SleepQuiesced` log
                // event, no sample, decision, trace record, non-lifecycle
                // log event, or executor call begins until a completed
                // resume. Only then is the delay inhibitor released, so
                // sleep cannot proceed past an unquiesced daemon (Phase
                // 4.5 Slice 4.5.3); a repeated `SleepEntering` while
                // suspended never reaches this arm, so the release happens
                // exactly once per suspend.
                if let Err(error) = sink.quiesce() {
                    return Err(DaemonError::Sink(error.kind()));
                }
                log.log(LogEvent::SleepQuiesced);
                inhibitor.release();
                let (suspended_outcome, pending_reload) =
                    wait_while_suspended(clock, sleeper, cancellation, signals, interval)?;
                match suspended_outcome {
                    SuspendedOutcome::Cancelled => {
                        return graceful_stop(
                            DaemonOutcome::Cancelled,
                            planner,
                            hooks,
                            log,
                            sink,
                            &context,
                            SampleEpoch::new(epoch),
                            last_timestamp,
                            current_profile_name.as_deref(),
                            true,
                        );
                    }
                    SuspendedOutcome::Terminated => {
                        return graceful_stop(
                            DaemonOutcome::Terminated,
                            planner,
                            hooks,
                            log,
                            sink,
                            &context,
                            SampleEpoch::new(epoch),
                            last_timestamp,
                            current_profile_name.as_deref(),
                            true,
                        );
                    }
                    SuspendedOutcome::Resumed => {}
                }
                // Resume reinitialization: nothing sampled, decided,
                // discovered, or scheduled before the suspend may be reused
                // as fresh input. Telemetry rediscovers from scratch (fail
                // closed on error), the planner forgets proposals/
                // confirmations, the reducer restarts in `Degraded` so
                // fresh consecutive valid samples are required before any
                // write-permitting state, and the scheduling origin
                // restarts from the current clock so an expired pre-suspend
                // deadline cannot produce a catch-up burst.
                if let Err(error) = telemetry.reinitialize() {
                    return Err(stop_with_error_record(
                        sink,
                        &context,
                        last_timestamp,
                        "resume_reinitialize",
                        &format!("{:?}", error.kind),
                        DaemonError::TelemetrySource(error.kind),
                    ));
                }
                if let Err(error) = inhibitor.acquire() {
                    let detail = error.detail.clone();
                    return Err(stop_with_error_record(
                        sink,
                        &context,
                        last_timestamp,
                        "sleep_coordination",
                        &detail,
                        DaemonError::SleepCoordination(error),
                    ));
                }
                match sink.begin_resume_segment() {
                    // A rotated segment must be independently replayable,
                    // so it begins with its own metadata header before any
                    // post-resume record (including a deferred reload's
                    // fresh metadata, which would land after this one).
                    Ok(ResumeSegment::Rotated) => {
                        write_record(
                            sink,
                            &context,
                            last_timestamp,
                            &TraceRecord::Metadata(context.clone()),
                        )?;
                    }
                    Ok(ResumeSegment::Continued) => {}
                    Err(error) => return Err(DaemonError::Sink(error.kind())),
                }
                planner.reset_for_resume();
                policy_state = PolicyState::Degraded {
                    consecutive_valid_samples: 0,
                    previous: PreviousPolicyState::Responsive,
                };
                current_profile_name = None;
                log.log(LogEvent::SleepResumed);
                scheduled_at = clock.now().map_err(DaemonError::Schedule)?;
                if pending_reload {
                    attempt_reload(
                        &mut context,
                        planner,
                        policy_profile,
                        reload_reader,
                        log,
                        sink,
                        last_timestamp,
                    )?;
                }
                // Back to the top-of-loop checkpoint rather than falling
                // through: cancellation/terminate arriving with resume is
                // observed before the first post-resume sample begins.
                continue;
            }
            // `SleepLeft` here is a resume without a preceding suspend
            // notification: nothing was quiesced, so there is nothing to
            // reinitialize; deliberately ignored (tested) rather than
            // treated as a fresh epoch.
            Some(Signal::SleepLeft) | None => {}
        }

        let sample_epoch = SampleEpoch::new(epoch);
        let telemetry_sample = telemetry.sample(sample_epoch).map_err(|error| {
            stop_with_error_record(
                sink,
                &context,
                last_timestamp,
                "telemetry_source",
                &format!("{:?}", error.kind),
                DaemonError::TelemetrySource(error.kind),
            )
        })?;
        let trace_sample = TraceSample::from_telemetry(context.clone(), &telemetry_sample, &mapper)
            .map_err(|error| {
                let message = format!("{error:?}");
                stop_with_error_record(
                    sink,
                    &context,
                    last_timestamp,
                    "conversion",
                    &message,
                    DaemonError::Conversion(error),
                )
            })?;
        last_timestamp = trace_sample.monotonic_ns;

        let policy_input = PolicyInput::from_telemetry_sample(&telemetry_sample);
        let policy_config = planner
            .configuration()
            .policy()
            .expect("TickPlanner invariant: policy always present");
        let previous_state = policy_state;
        let decision = policy::step(policy_config, &policy_state, &policy_input);
        policy_state = decision.next_state;

        // Checkpoint 2: after reducing, before anything derived from this
        // decision is logged or recorded.
        if cancellation.is_cancelled() {
            return graceful_stop(
                DaemonOutcome::Cancelled,
                planner,
                hooks,
                log,
                sink,
                &context,
                sample_epoch,
                last_timestamp,
                current_profile_name.as_deref(),
                false,
            );
        }

        let trace_decision =
            action::trace_decision(context.clone(), last_timestamp, previous_state, &decision);
        log.log(LogEvent::ProfileTransition(trace_decision.clone()));
        match &decision.reason {
            Reason::EnteringDegraded { issue_count, .. } => {
                log.log(LogEvent::Degraded {
                    issue_count: *issue_count,
                });
            }
            Reason::RecoveringFromDegraded { .. } => log.log(LogEvent::Recovered),
            _ => {}
        }

        let suppression = hooks.writes_suppressed();
        if suppression == SuppressionState::NewlyLost {
            log.log(LogEvent::MutationLockLost);
            write_record(
                sink,
                &context,
                last_timestamp,
                &error_record(
                    &context,
                    last_timestamp,
                    "lock_lost",
                    "mutation lock lost; suppressing further applies",
                ),
            )?;
        }
        let (taken_action, executor_outcome) = if suppression.suppressed() {
            (PlannedAction::NoAction, None)
        } else {
            planner.plan_tick(&decision, sample_epoch)
        };

        let mut proposed_record = None;
        let mut completed_record = None;
        if let Some(profile_name) = planned_action_profile_name(&taken_action) {
            log.log(LogEvent::ThermalConfiguration {
                current_profile_name: current_profile_name.clone(),
                proposed_profile_name: profile_name.to_owned(),
            });
            let previous =
                previous_endpoints_guess(planner.configuration(), current_profile_name.as_deref());
            proposed_record = action::trace_action_for_profile(
                context.clone(),
                last_timestamp,
                planner.configuration(),
                profile_name,
                previous,
            );
            // Advance the runtime's own "last profile" bookkeeping only
            // when this tick's attempt is trustworthy: observe mode never
            // has an `executor_outcome` at all (its `ProposeProfile` is
            // documentary only, so tracking the last *proposed* profile is
            // the intended behavior, preserved here by the `None` arm);
            // mutating mode's `ApplyProfile` must advance only on the same
            // `ExecutorOutcome::confirms_profile` outcomes that
            // `MutatingPlanner::last_confirmed_profile` itself advances
            // on -- a `Refused`/`Ambiguous` outcome leaves the EC
            // unchanged, so `current_profile_name` must stay put too, or a
            // later tick's `previous_endpoints_guess` documents a profile
            // that was never actually applied.
            let advance = executor_outcome
                .as_ref()
                .is_none_or(action::mutating::ExecutorOutcome::confirms_profile);
            if advance {
                current_profile_name = Some(profile_name.to_owned());
            }
        }
        if let Some(outcome) = &executor_outcome {
            let profile_name = planned_action_profile_name(&taken_action)
                .unwrap_or_default()
                .to_owned();
            log.log(LogEvent::ReadbackVerification {
                profile_name,
                outcome: readback_outcome_log(outcome),
            });
            if let Some(diff) = executor_outcome_diff(outcome) {
                completed_record = Some(action::trace_action_from_diff(
                    context.clone(),
                    last_timestamp,
                    diff,
                ));
            }
        }

        write_record(
            sink,
            &context,
            last_timestamp,
            &TraceRecord::Sample(trace_sample),
        )?;
        write_record(
            sink,
            &context,
            last_timestamp,
            &TraceRecord::Decision(trace_decision),
        )?;
        if let Some(record) = proposed_record {
            write_record(
                sink,
                &context,
                last_timestamp,
                &TraceRecord::ProposedAction(record),
            )?;
        }
        if let Some(record) = completed_record {
            write_record(
                sink,
                &context,
                last_timestamp,
                &TraceRecord::CompletedAction(record),
            )?;
        }

        epoch = next_epoch(epoch).map_err(DaemonError::Schedule)?;
        let finished_at = clock.now().map_err(DaemonError::Schedule)?;
        if finished_at < scheduled_at {
            return Err(DaemonError::Schedule(ScheduleError::ClockBackwards));
        }
        let deadline =
            next_deadline(scheduled_at, finished_at, interval).map_err(DaemonError::Schedule)?;
        loop {
            // Checkpoint 3: during the inter-tick sleep.
            if cancellation.is_cancelled() {
                return graceful_stop(
                    DaemonOutcome::Cancelled,
                    planner,
                    hooks,
                    log,
                    sink,
                    &context,
                    SampleEpoch::new(epoch),
                    last_timestamp,
                    current_profile_name.as_deref(),
                    false,
                );
            }
            match sleeper.sleep_until(deadline) {
                Ok(SleepOutcome::Slept) => break,
                Ok(SleepOutcome::Interrupted) => {}
                Err(error) => return Err(DaemonError::Schedule(error)),
            }
        }
        scheduled_at = deadline;
    }
}

#[allow(clippy::too_many_arguments)]
fn graceful_stop<P: TickPlanner, H: ModeHooks<P>>(
    outcome: DaemonOutcome,
    planner: &mut P,
    hooks: &mut H,
    log: &mut impl LogSink,
    sink: &mut impl Write,
    context: &TraceContext,
    epoch: SampleEpoch,
    last_timestamp: u64,
    current_profile_name: Option<&str>,
    suspended: bool,
) -> Result<DaemonOutcome, DaemonError> {
    let stop_action = hooks.on_stop(
        planner,
        epoch,
        context,
        last_timestamp,
        current_profile_name,
        suspended,
        sink,
    )?;
    log.log(LogEvent::GracefulShutdown {
        reason: match outcome {
            DaemonOutcome::Cancelled => ShutdownReasonLog::Cancelled,
            DaemonOutcome::Terminated => ShutdownReasonLog::Terminated,
        },
        action: stop_action,
    });
    Ok(outcome)
}

// ---------------------------------------------------------------------
// Observe mode: structurally write-free (mirrors crate::action::observe's
// own "no executor field or type parameter" precedent -- this module's
// observe entry point never names a write-capable executor type either).
// ---------------------------------------------------------------------

pub mod observe {
    use super::{
        ConfigReloadReader, Configuration, DaemonError, DaemonOutcome, LevelFilter, LogEvent,
        LogLevel, LogSink, ModeHooks, ProfilePolicy, ResumeSegment, SampleEpoch, SignalSource,
        SleepInhibitor, StopAction, TelemetrySource, TickPlanner, TraceContext, TraceSinkLifecycle,
        Write, run_loop,
    };
    use crate::action::observe::ObservePlanner;
    use crate::status::ExitCode;
    use crate::watch::{Cancellation, ScheduleClock, Sleeper};
    use std::io;

    struct ObserveHooks;

    impl<P: TickPlanner> ModeHooks<P> for ObserveHooks {
        fn on_stop<W: Write>(
            &mut self,
            _planner: &mut P,
            _epoch: SampleEpoch,
            _context: &TraceContext,
            _last_timestamp: u64,
            _current_profile_name: Option<&str>,
            _suspended: bool,
            _sink: &mut W,
        ) -> Result<StopAction, DaemonError> {
            Ok(StopAction::ObserveWriteFree)
        }
    }

    /// Runs the observe-mode foreground runtime. Never touches
    /// `crate::ec`/`crate::transaction`, never acquires the mutation lock
    /// (concurrent read-only access remains allowed, mirroring
    /// `crate::lock`'s own established "`crate::status` never references
    /// this module at all" precedent -- this function has no `crate::lock`
    /// import either), and its `PlannedAction` is structurally never
    /// [`PlannedAction::ApplyProfile`] (see [`ObservePlanner`]'s own doc
    /// comment).
    ///
    /// # Errors
    ///
    /// Returns [`DaemonError`] for a scheduling failure, a hard telemetry
    /// source failure, a trace conversion/encode/sink failure, or a clock
    /// anomaly -- see [`DaemonError`]'s own variant docs.
    #[allow(clippy::too_many_arguments)]
    pub fn run_daemon(
        context: TraceContext,
        planner: &mut ObservePlanner,
        policy_profile: &ProfilePolicy,
        telemetry: &mut impl TelemetrySource,
        clock: &mut impl ScheduleClock,
        sleeper: &mut impl Sleeper,
        cancellation: &mut impl Cancellation,
        signals: &mut impl SignalSource,
        inhibitor: &mut impl SleepInhibitor,
        reload_reader: &mut impl ConfigReloadReader,
        log: &mut impl LogSink,
        sink: &mut impl TraceSinkLifecycle,
    ) -> Result<DaemonOutcome, DaemonError> {
        let mut hooks = ObserveHooks;
        run_loop(
            context,
            planner,
            policy_profile,
            &mut hooks,
            telemetry,
            clock,
            sleeper,
            cancellation,
            signals,
            inhibitor,
            reload_reader,
            log,
            sink,
        )
    }

    // -------------------------------------------------------------------
    // Phase 4 Slice 4.8: the `framework-fand --observe` binary's testable
    // CLI seam, and the production adapters it wires into `run_daemon`
    // above. This section imports neither `crate::ec` nor
    // `crate::transaction` (`grep`-confirmed, mirroring
    // `crate::record`/`crate::action::observe`'s own established
    // "structurally write-free" proof): [`run_cli`]/[`run_production_cli`]
    // construct only an [`ObservePlanner`] and call this module's own
    // [`run_daemon`], so the mode restriction below (refusing to run
    // without `--observe`) is not what keeps this path write-free -- the
    // *type* it constructs is. A future Slice 4.9 mutating arm will live
    // beside this one, generic over `crate::action::mutating::MutatingPlanner`,
    // but is deliberately absent here so this file's own import list stays
    // the structural proof.
    // -------------------------------------------------------------------

    /// One line of human-readable text for one [`LogEvent`] (design §18).
    ///
    /// [`LogEvent::ProfileTransition`] reuses
    /// [`crate::explain::explain_recorded_decision`] directly -- the exact
    /// [`crate::explain::Explanation`]/`Display` path `framework-fanctl
    /// explain` and replay presentation already use (design §18: "A single
    /// `explain` presentation path should format both live and replayed
    /// policy decisions") -- rather than re-deriving a second decision
    /// rendering here. Every other variant is rendered directly from its
    /// own already-typed fields (`Debug` for the small closed enums this
    /// module itself defines -- `ReadbackOutcomeLog`/`ShutdownReasonLog`/
    /// `StopAction` -- which carry no unrelated system data, only this
    /// module's own bounded types).
    #[must_use]
    pub fn render_log_event(event: &LogEvent) -> String {
        match event {
            LogEvent::PlatformVerified { platform } => format!(
                "platform verified: {} {} (EC {})",
                platform.sys_vendor, platform.product_name, platform.ec_build
            ),
            LogEvent::BaselineCaptureReference {
                baseline_profile_name,
            } => format!("baseline capture reference: {baseline_profile_name}"),
            LogEvent::ThermalConfiguration {
                current_profile_name,
                proposed_profile_name,
            } => format!(
                "thermal configuration: {} -> {proposed_profile_name}",
                current_profile_name.as_deref().unwrap_or("(none)")
            ),
            LogEvent::ProfileTransition(decision) => {
                crate::explain::explain_recorded_decision(decision)
                    .to_string()
                    .trim_end_matches('\n')
                    .to_owned()
            }
            LogEvent::ReadbackVerification {
                profile_name,
                outcome,
            } => format!("readback verification: {profile_name}: {outcome:?}"),
            LogEvent::Degraded { issue_count } => {
                format!("degraded: telemetry invalid, {issue_count} issues")
            }
            LogEvent::Recovered => "recovered: telemetry valid again".to_owned(),
            LogEvent::ConfigurationReloadSucceeded { digest } => {
                format!("configuration reload succeeded: {digest}")
            }
            LogEvent::ConfigurationReloadFailed { detail } => {
                format!("configuration reload failed: {detail}")
            }
            LogEvent::MutationLockLost => {
                "mutation lock lost; suppressing further applies".to_owned()
            }
            LogEvent::SleepQuiesced => {
                "sleep: quiesced (trace flushed; no sampling, decisions, or writes until resume)"
                    .to_owned()
            }
            LogEvent::SleepResumed => {
                "sleep: resumed (telemetry rediscovered; policy state and scheduling origin reset)"
                    .to_owned()
            }
            LogEvent::GracefulShutdown { reason, action } => {
                format!("graceful shutdown: {reason:?}: {action:?}")
            }
        }
    }

    /// A trace sink that either writes to a real, owner-only-created file
    /// (`--record OUTPUT.jsonl` given) or discards every write (`--record`
    /// absent -- design's own "logs still flow, but --record is optional"
    /// decision for this slice, recorded in `docs/design.md` §16/17). An
    /// ordinary, always-compiled, directly testable type -- unlike this
    /// module's `#[cfg(not(test))]` production adapters below, discarding
    /// bytes or writing to an already-open [`std::fs::File`] has no OS/
    /// process-boundary seam to keep out of the default test build.
    /// `pub(super)` rather than private (like [`record_open_error_code`]
    /// below): the sibling `daemon::tests` module pins the discard
    /// lifecycle arms and the segment-open error mapping directly.
    pub(super) enum TraceSink {
        File {
            file: std::fs::File,
            /// The `--record` path as given; each resume segment appends
            /// `.resume-N` to it (see [`TraceSinkLifecycle`] below).
            base_path: std::path::PathBuf,
            /// How many resume segments this run has opened so far.
            resume_index: u32,
        },
        Discard,
    }

    impl Write for TraceSink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            match self {
                Self::File { file, .. } => file.write(buf),
                Self::Discard => Ok(buf.len()),
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            match self {
                Self::File { file, .. } => file.flush(),
                Self::Discard => Ok(()),
            }
        }
    }

    /// The recorded Slice 4.5.3 trace-across-resume decision: a recorded
    /// run **rotates** to a new owner-only segment per resume --
    /// `OUTPUT.jsonl.resume-1`, `.resume-2`, ... -- because `crate::replay`
    /// rejects a mid-stream metadata record (`UnexpectedMetadata`), so
    /// appending post-resume records (whose fresh header marks the new
    /// telemetry epoch) to the same file would make the trace
    /// non-replayable; and it never silently overwrites: each segment is
    /// opened with [`crate::record::open_record_output`]'s owner-only,
    /// refuse-to-overwrite semantics, so a leftover path from an earlier
    /// run stops the daemon with a structured transport failure instead of
    /// clobbering evidence. Quiesce is a real durability barrier
    /// (`File::sync_all`, not just a stream flush): the R5 suspend hangs
    /// truncated the journal at/before `Filesystems sync`, so the trace's
    /// last pre-suspend record must be on disk before the inhibitor is
    /// released and the system is allowed to proceed into sleep.
    impl TraceSinkLifecycle for TraceSink {
        fn quiesce(&mut self) -> io::Result<()> {
            match self {
                Self::File { file, .. } => file.sync_all(),
                Self::Discard => Ok(()),
            }
        }

        fn begin_resume_segment(&mut self) -> io::Result<ResumeSegment> {
            match self {
                Self::File {
                    file,
                    base_path,
                    resume_index,
                } => {
                    *resume_index += 1;
                    let mut segment_path = base_path.clone().into_os_string();
                    segment_path.push(format!(".resume-{resume_index}"));
                    let segment =
                        crate::record::open_record_output(std::path::Path::new(&segment_path))
                            .map_err(|error| match error {
                                crate::record::RecordOpenError::AlreadyExists => {
                                    io::Error::from(io::ErrorKind::AlreadyExists)
                                }
                                crate::record::RecordOpenError::Io(kind) => io::Error::from(kind),
                            })?;
                    *file = segment;
                    Ok(ResumeSegment::Rotated)
                }
                Self::Discard => Ok(ResumeSegment::Continued),
            }
        }
    }

    /// `pub(super)` rather than private: covered directly (mirroring
    /// `record.rs`'s identically-shaped `record_open_error_code` golden
    /// test) from this crate's single top-level `daemon::tests` module,
    /// which sits as a sibling of this `observe` module rather than a
    /// descendant of it -- Slice 4.8 coverage-gate follow-up
    /// (2026-07-19).
    pub(super) fn record_open_error_code(error: crate::record::RecordOpenError) -> ExitCode {
        match error {
            crate::record::RecordOpenError::AlreadyExists => ExitCode::PolicyRefusal,
            crate::record::RecordOpenError::Io(io::ErrorKind::PermissionDenied) => {
                ExitCode::Permission
            }
            crate::record::RecordOpenError::Io(_) => ExitCode::Transport,
        }
    }

    /// Opens this run's trace sink: [`crate::record::open_record_output`]'s
    /// owner-only, refuse-to-overwrite semantics when `--record` names a
    /// path (the exact opener `framework-fanctl record` already uses, cited
    /// and reused rather than re-implemented), or [`TraceSink::Discard`]
    /// when `--record` was absent.
    pub(super) fn open_sink(record_path: Option<&str>) -> Result<TraceSink, (ExitCode, String)> {
        match record_path {
            Some(path) => crate::record::open_record_output(std::path::Path::new(path))
                .map(|file| TraceSink::File {
                    file,
                    base_path: std::path::PathBuf::from(path),
                    resume_index: 0,
                })
                .map_err(|error| {
                    (
                        record_open_error_code(error),
                        format!("framework-fand: error\nerror: {error}\n"),
                    )
                }),
            None => Ok(TraceSink::Discard),
        }
    }

    fn construct_planner(
        configuration: &Configuration,
    ) -> Result<ObservePlanner, (ExitCode, String)> {
        ObservePlanner::new(configuration).map_err(|error| {
            (
                ExitCode::InvalidConfigSemantics,
                format!("framework-fand: error\nerror: {error}\n"),
            )
        })
    }

    /// `pub(super)`: see [`record_open_error_code`]'s identical rationale.
    pub(super) fn io_error_code(error: &io::Error) -> ExitCode {
        if error.kind() == io::ErrorKind::PermissionDenied {
            ExitCode::Permission
        } else {
            ExitCode::Transport
        }
    }

    /// Resolves this run's [`TraceContext`] and validated [`Configuration`]:
    /// reads and validates configuration, then reads and matches platform
    /// identity against [`crate::platform::SUPPORTED_PLATFORM`]. Mirrors
    /// [`crate::record::resolve_context`]'s identical shape and ordering
    /// (`src/record.rs`) -- not reused directly because that function's own
    /// presentation text is hardcoded with the `record` subcommand's own
    /// name and because it discards the validated [`Configuration`] after
    /// computing its digest, whereas this binary also needs the
    /// `Configuration` itself to construct an [`ObservePlanner`].
    fn resolve_context<R>(
        config_path: &str,
        read_config: R,
        policy: &ProfilePolicy,
        read_identity: impl FnOnce() -> Result<
            crate::platform::PlatformIdentity,
            crate::host::IdentityError,
        >,
    ) -> Result<(TraceContext, Configuration), (ExitCode, String)>
    where
        R: FnOnce(&str) -> io::Result<String>,
    {
        let source = read_config(config_path).map_err(|error| {
            (
                io_error_code(&error),
                format!("framework-fand: error\nerror: failed to read configuration: {error}\n"),
            )
        })?;
        let document = crate::config::parse(&source).map_err(|error| {
            (
                ExitCode::InvalidConfigSyntax,
                format!("framework-fand: error\nerror: invalid configuration syntax at {error}\n"),
            )
        })?;
        let configuration = crate::config::validate(&document, policy).map_err(|errors| {
            use std::fmt::Write as _;
            let code = crate::config::semantic_error_code(&errors);
            let mut text = String::from("framework-fand: error\nerror: invalid configuration:\n");
            for violation in errors.violations() {
                writeln!(text, "  - {violation}").expect("string write");
            }
            (code, text)
        })?;
        let digest = crate::trace::ConfigurationDigest::from_configuration(&configuration);
        let identity = read_identity().map_err(|error| {
            (
                crate::status::exit_code(crate::status::identity_error_category(&error)),
                format!("framework-fand: error\nerror: {error}\n"),
            )
        })?;
        let fingerprint = crate::platform::SUPPORTED_PLATFORM
            .match_identity(&identity)
            .map_err(|mismatch| {
                (
                    ExitCode::Unsupported,
                    format!("framework-fand: error\nerror: {mismatch}\n"),
                )
            })?;
        Ok((
            TraceContext {
                platform: crate::trace::TracePlatformFingerprint::from(&fingerprint),
                configuration_digest: digest,
            },
            configuration,
        ))
    }

    /// `pub(super)`: see [`record_open_error_code`]'s identical rationale.
    /// Also lets a direct test reach the `LockAcquire` arm, which is
    /// unreachable through this module's own `run_daemon` (see the arm's
    /// own comment below) and so can only be exercised as a direct call.
    pub(super) fn daemon_error_code(error: &DaemonError) -> ExitCode {
        match error {
            DaemonError::Schedule(_) | DaemonError::Conversion(_) | DaemonError::Encode(_) => {
                ExitCode::Verification
            }
            // `LockAcquire` is unreachable through this module's own
            // `run_daemon` (observe mode never acquires a mutation lock --
            // this module has no `crate::lock` import), but `DaemonError`
            // is shared with `mutating::run_daemon`, so this match must
            // stay exhaustive; it maps to the same `Transport` code as an
            // ordinary telemetry/sink transport failure.
            DaemonError::TelemetrySource(_)
            | DaemonError::Sink(_)
            | DaemonError::LockAcquire(_)
            | DaemonError::SleepCoordination(_) => ExitCode::Transport,
        }
    }

    /// `pub(super)`: see [`record_open_error_code`]'s identical rationale.
    pub(super) fn write_text_or_exit(
        output: &mut impl Write,
        text: &str,
        code: ExitCode,
    ) -> ExitCode {
        match output.write_all(text.as_bytes()) {
            Ok(()) => code,
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::Success,
            Err(_) => ExitCode::Presentation,
        }
    }

    fn usage_error(output: &mut impl Write) -> ExitCode {
        write_text_or_exit(
            output,
            "usage: framework-fand --config FILE --observe --foreground [--record OUTPUT.jsonl] [--log-level info|debug]\n",
            ExitCode::Usage,
        )
    }

    const MODE_REFUSAL_TEXT: &str = "framework-fand: error\nerror: mutating mode is not implemented in this slice; pass --observe\n";

    struct ObserveArguments {
        config_path: String,
        observe: bool,
        foreground: bool,
        record_path: Option<String>,
        log_level: LogLevel,
    }

    /// Parses `--config FILE --observe --foreground [--record OUTPUT.jsonl]
    /// [--log-level info|debug]` in any flag order (design §16). Returns
    /// `None` for any unrecognized token/value, a flag missing its value, or
    /// a missing `--config`.
    fn parse_observe_arguments<S: AsRef<str>>(arguments: &[S]) -> Option<ObserveArguments> {
        let mut config_path = None;
        let mut observe = false;
        let mut foreground = false;
        let mut record_path = None;
        let mut log_level = LogLevel::Info;
        let mut iterator = arguments.iter();
        while let Some(token) = iterator.next() {
            match token.as_ref() {
                "--config" => config_path = Some(iterator.next()?.as_ref().to_owned()),
                "--observe" => observe = true,
                "--foreground" => foreground = true,
                "--record" => record_path = Some(iterator.next()?.as_ref().to_owned()),
                "--log-level" => log_level = LogLevel::parse(iterator.next()?.as_ref())?,
                _ => return None,
            }
        }
        Some(ObserveArguments {
            config_path: config_path?,
            observe,
            foreground,
            record_path,
            log_level,
        })
    }

    /// Validates `--config FILE --observe --foreground [--record OUTPUT.jsonl]
    /// [--log-level info|debug]`
    /// and orchestrates the observe-mode runtime through fully injected
    /// seams (mirroring every other subcommand's `run_cli`/`run_production_cli`
    /// split established by `crate::record`/`crate::replay`/`crate::watch`).
    ///
    /// **Mode restriction (Phase 4 Slice 4.8):** this binary refuses to run
    /// without `--observe` -- mutating mode is Slice 4.9's own job -- with a
    /// structured error and [`ExitCode::PolicyRefusal`], distinct from an
    /// ordinary [`ExitCode::Usage`] flag error. `--foreground` is the only
    /// supported mode and its absence is an ordinary usage error. Both
    /// checks happen before configuration is even read, so every injected
    /// seam is provably untouched on a refused invocation (see this
    /// module's own `run_never_touched_cli`-based tests).
    #[allow(clippy::too_many_arguments)]
    pub fn run_cli<A, S, R>(
        arguments: A,
        read_config: R,
        policy: &ProfilePolicy,
        read_identity: impl FnOnce() -> Result<
            crate::platform::PlatformIdentity,
            crate::host::IdentityError,
        >,
        telemetry: &mut impl TelemetrySource,
        clock: &mut impl ScheduleClock,
        sleeper: &mut impl Sleeper,
        cancellation: &mut impl Cancellation,
        signals: &mut impl SignalSource,
        inhibitor: &mut impl SleepInhibitor,
        reload_reader: &mut impl ConfigReloadReader,
        log: &mut impl LogSink,
        output: &mut impl Write,
    ) -> ExitCode
    where
        A: IntoIterator<Item = S>,
        S: AsRef<str>,
        R: FnOnce(&str) -> io::Result<String>,
    {
        let arguments: Vec<S> = arguments.into_iter().collect();
        let Some(parsed) = parse_observe_arguments(&arguments) else {
            return usage_error(output);
        };
        if !parsed.foreground {
            return usage_error(output);
        }
        if !parsed.observe {
            return write_text_or_exit(output, MODE_REFUSAL_TEXT, ExitCode::PolicyRefusal);
        }
        let (context, configuration) =
            match resolve_context(&parsed.config_path, read_config, policy, read_identity) {
                Ok(value) => value,
                Err((code, message)) => return write_text_or_exit(output, &message, code),
            };
        let mut planner = match construct_planner(&configuration) {
            Ok(planner) => planner,
            Err((code, message)) => return write_text_or_exit(output, &message, code),
        };
        let mut sink = match open_sink(parsed.record_path.as_deref()) {
            Ok(sink) => sink,
            Err((code, message)) => return write_text_or_exit(output, &message, code),
        };
        let mut filtered_log = LevelFilter::new(log, parsed.log_level);
        match run_daemon(
            context,
            &mut planner,
            policy,
            telemetry,
            clock,
            sleeper,
            cancellation,
            signals,
            inhibitor,
            reload_reader,
            &mut filtered_log,
            &mut sink,
        ) {
            Ok(DaemonOutcome::Cancelled) => {
                write_text_or_exit(output, "framework-fand: cancelled\n", ExitCode::Success)
            }
            Ok(DaemonOutcome::Terminated) => {
                write_text_or_exit(output, "framework-fand: terminated\n", ExitCode::Success)
            }
            Err(error) => write_text_or_exit(
                output,
                &format!("framework-fand: error\nerror: {error}\n"),
                daemon_error_code(&error),
            ),
        }
    }

    /// Opens the identical read-only hwmon/proc/power-supply root chain
    /// [`crate::record::LiveRecordSource::open`] (`src/record.rs`,
    /// `#[cfg(not(test))]`) uses, duplicated here rather than widened into a
    /// shared crate-visible helper: this codebase already independently
    /// duplicates this exact chain twice (`crate::watch::LiveWatchSource::open`
    /// and `crate::record::LiveRecordSource::open`), each with its own
    /// small `LiveOpenError` shape, so a third small duplication follows
    /// the already-established precedent rather than introducing a new
    /// shared abstraction for three call sites whose real difference is
    /// each caller's own result type
    /// (`crate::record::TraceConversionError` there, this module's
    /// [`TelemetrySourceError`] here).
    #[cfg(not(test))]
    struct LiveDaemonTelemetrySource {
        hwmon: crate::host::SecureRoot,
        device: crate::hwmon::HwmonDevice,
        proc_root: crate::host::SecureRoot,
        power_root: crate::host::SecureRoot,
        sampler: crate::sampler::TelemetrySampler<ProductionTelemetryClock>,
    }

    #[cfg(not(test))]
    impl LiveDaemonTelemetrySource {
        fn open() -> Result<Self, LiveOpenError> {
            let (hwmon, device) =
                crate::hwmon::discover_default_cros_ec().map_err(|error| LiveOpenError {
                    code: crate::status::exit_code(crate::status::hwmon_error_category(&error)),
                    message: format!("cannot open read-only hwmon telemetry: {error}"),
                    io_kind: io::ErrorKind::NotFound,
                })?;
            let proc_root = crate::host::SecureRoot::open("/proc")
                .map_err(|error| LiveOpenError::from_io(&error))?;
            let mut power_root = crate::host::SecureRoot::open("/sys/class/power_supply")
                .map_err(|error| LiveOpenError::from_io(&error))?;
            power_root
                .allow_canonical_target("/sys/devices")
                .map_err(|error| LiveOpenError::from_io(&error))?;
            Ok(Self {
                hwmon,
                device,
                proc_root,
                power_root,
                sampler: crate::sampler::TelemetrySampler::new(ProductionTelemetryClock::new()),
            })
        }
    }

    #[cfg(not(test))]
    impl TelemetrySource for LiveDaemonTelemetrySource {
        fn sample(
            &mut self,
            epoch: SampleEpoch,
        ) -> Result<super::TelemetrySample, super::TelemetrySourceError> {
            let mut observer = crate::sampler::FilesystemObserver::new(
                &self.hwmon,
                &self.device,
                &self.proc_root,
                &self.power_root,
            );
            // Infallible in practice, mirroring `crate::record::LiveRecordSource`:
            // every component read that can fail becomes a classified
            // `TelemetryIssue`/invalid sample inside `TelemetrySampler::sample`
            // itself, never an `Err` here. `TelemetrySourceError` remains a
            // real, typed seam (exercised by this module's fakes) for a
            // future source that genuinely can hard-fail.
            Ok(self.sampler.sample(&mut observer, epoch).sample)
        }

        fn reinitialize(&mut self) -> Result<(), super::TelemetrySourceError> {
            // Full rediscovery, not a partial reset: hwmon device numbering
            // and power-supply topology may legitimately differ after a
            // resume, and the fresh `TelemetrySampler` inside `open()`
            // guarantees no pre-suspend CPU counter, APU-rise pairing, or
            // discovery survives into post-resume samples. A failure keeps
            // the previous (now-distrusted) source in place, but the caller
            // fails closed before sampling it again.
            match Self::open() {
                Ok(reopened) => {
                    *self = reopened;
                    Ok(())
                }
                Err(error) => Err(super::TelemetrySourceError {
                    kind: error.io_kind,
                }),
            }
        }
    }

    #[cfg(not(test))]
    struct LiveOpenError {
        code: ExitCode,
        message: String,
        io_kind: io::ErrorKind,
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
                io_kind: error.kind(),
            }
        }
    }

    #[cfg(not(test))]
    impl std::fmt::Display for LiveOpenError {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str(&self.message)
        }
    }

    #[cfg(not(test))]
    struct ProductionTelemetryClock {
        origin: std::time::Instant,
    }

    #[cfg(not(test))]
    impl ProductionTelemetryClock {
        fn new() -> Self {
            Self {
                origin: std::time::Instant::now(),
            }
        }
    }

    #[cfg(not(test))]
    impl crate::sampler::MonotonicClock for ProductionTelemetryClock {
        fn now(&mut self) -> crate::telemetry::MonotonicTime {
            crate::telemetry::MonotonicTime::new(self.origin.elapsed())
        }
    }

    /// Duplicated verbatim from `crate::record`/`crate::watch`'s own
    /// identical `ProductionScheduleClock` (each module keeps its own copy;
    /// see this module's top-of-file doc comment on duplicated scheduler
    /// arithmetic for the established precedent this follows).
    #[cfg(not(test))]
    struct ProductionScheduleClock {
        origin: std::time::Instant,
    }

    #[cfg(not(test))]
    impl ProductionScheduleClock {
        fn new() -> Self {
            Self {
                origin: std::time::Instant::now(),
            }
        }
    }

    #[cfg(not(test))]
    impl ScheduleClock for ProductionScheduleClock {
        fn now(&mut self) -> Result<crate::telemetry::MonotonicTime, crate::watch::ScheduleError> {
            Ok(crate::telemetry::MonotonicTime::new(self.origin.elapsed()))
        }
    }

    #[cfg(not(test))]
    struct ProductionSleeper {
        origin: std::time::Instant,
    }

    #[cfg(not(test))]
    impl Sleeper for ProductionSleeper {
        fn sleep_until(
            &mut self,
            deadline: crate::telemetry::MonotonicTime,
        ) -> Result<crate::watch::SleepOutcome, crate::watch::ScheduleError> {
            let now = self.origin.elapsed();
            if let Some(remaining) = deadline.get().checked_sub(now) {
                std::thread::sleep(remaining);
            }
            Ok(crate::watch::SleepOutcome::Slept)
        }
    }

    /// Inert by design, mirroring [`crate::record`]/[`crate::watch`]'s own
    /// identical `ProcessCancellation` precedent (`is_cancelled` always
    /// returns `false` in production there too). The Phase 4 Slice 4.8
    /// "no real signal delivery" gap this used to co-document is closed:
    /// real `SIGTERM`/`SIGHUP`/`SIGUSR1`/`SIGUSR2` now arrive through
    /// [`crate::signal`]'s installed handlers as [`SignalSource`] polls
    /// (Phase 4.5 Slice 4.5.3B), so graceful termination flows through
    /// `Signal::Terminate` rather than this seam.
    #[cfg(not(test))]
    struct ProcessCancellation;

    #[cfg(not(test))]
    impl Cancellation for ProcessCancellation {
        fn is_cancelled(&mut self) -> bool {
            false
        }
    }

    /// Re-reads the daemon's own `--config` path on each `SIGHUP`-driven
    /// reload request -- exactly the bytes [`run_loop`]'s
    /// full-validate-then-swap reload seam expects. An ordinary,
    /// always-compiled, directly testable type (reading an existing file
    /// has no OS/process-boundary seam worth faking), unlike this module's
    /// `#[cfg(not(test))]` production adapters below. Shared with
    /// `mutating::run_production_cli` (which reuses it via `pub(super)`
    /// rather than duplicating: unlike the duplicated zero-behavior
    /// stand-ins it replaces, this adapter has real, tested behavior).
    pub(super) struct FileReloadReader {
        pub(super) path: String,
    }

    impl ConfigReloadReader for FileReloadReader {
        fn read(&mut self) -> io::Result<String> {
            std::fs::read_to_string(&self.path)
        }
    }

    #[cfg(not(test))]
    struct StderrLogSink;

    #[cfg(not(test))]
    impl LogSink for StderrLogSink {
        fn log(&mut self, event: LogEvent) {
            eprintln!("{}", render_log_event(&event));
        }
    }

    /// Production, observe-only `framework-fand` adapter. Opens only
    /// read-only `/proc`, power-supply sysfs, and the established
    /// read-only cros-EC hwmon tree to sample telemetry (via
    /// [`LiveDaemonTelemetrySource`]), plus the caller-named configuration
    /// and (optional) `--record` output paths; it never opens
    /// `/dev/cros_ec` and constructs only an [`ObservePlanner`], so it
    /// cannot issue an EC `SET`/`AUTO_FAN_CTRL` command (see this module's
    /// own "structurally write-free" doc note above).
    ///
    /// Since Phase 4.5 Slice 4.5.3B this wrapper wires the real lifecycle
    /// adapters: [`crate::signal`]'s installed `SIGTERM`/`SIGHUP`/
    /// `SIGUSR1`/`SIGUSR2` handlers as the [`SignalSource`], the
    /// [`crate::signal::QuiesceMarker`] sleep-hook handshake as the
    /// [`super::SleepInhibitor`] (which is why this wrapper now resolves
    /// `XDG_RUNTIME_DIR` -- observe mode previously never needed it), and
    /// [`FileReloadReader`] over the given `--config` path. Each failing
    /// prerequisite is a structured refusal before telemetry is opened.
    /// Arch-gated exactly like `mutating::run_production_cli`: the signal
    /// numbers in [`crate::signal::install`] are x86-64 Linux values, and
    /// `framework-fand`'s binary entry point is already gated identically.
    #[cfg(all(not(test), target_os = "linux", target_arch = "x86_64"))]
    pub fn run_production_cli<A, S>(arguments: A, output: &mut impl Write) -> ExitCode
    where
        A: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let arguments: Vec<S> = arguments.into_iter().collect();
        let Some(parsed) = parse_observe_arguments(&arguments) else {
            return usage_error(output);
        };
        if !parsed.foreground {
            return usage_error(output);
        }
        if !parsed.observe {
            return write_text_or_exit(output, MODE_REFUSAL_TEXT, ExitCode::PolicyRefusal);
        }
        let policy = crate::platform::direct_apu_profile_policy();
        let (context, configuration) = match resolve_context(
            &parsed.config_path,
            |path: &str| std::fs::read_to_string(path),
            &policy,
            crate::host::read_default_platform_identity,
        ) {
            Ok(value) => value,
            Err((code, message)) => return write_text_or_exit(output, &message, code),
        };
        let mut planner = match construct_planner(&configuration) {
            Ok(planner) => planner,
            Err((code, message)) => return write_text_or_exit(output, &message, code),
        };
        let runtime_dir_value = std::env::var("XDG_RUNTIME_DIR").ok();
        let runtime_dir = match crate::snapshot::resolve_runtime_dir(runtime_dir_value.as_deref()) {
            Ok(dir) => dir,
            Err(error) => {
                return write_text_or_exit(
                    output,
                    &format!("framework-fand: error\nerror: {error}\n"),
                    super::mutating::runtime_dir_error_code(&error),
                );
            }
        };
        let mut signals = match crate::signal::install::install_default_handlers() {
            Ok(source) => source,
            Err(detail) => {
                return write_text_or_exit(
                    output,
                    &format!("framework-fand: error\nerror: {detail}\n"),
                    ExitCode::Transport,
                );
            }
        };
        let mut sink = match open_sink(parsed.record_path.as_deref()) {
            Ok(sink) => sink,
            Err((code, message)) => return write_text_or_exit(output, &message, code),
        };
        let mut telemetry = match LiveDaemonTelemetrySource::open() {
            Ok(source) => source,
            Err(error) => {
                return write_text_or_exit(
                    output,
                    &format!("framework-fand: error\nerror: {error}\n"),
                    error.code,
                );
            }
        };
        let mut clock = ProductionScheduleClock::new();
        let mut sleeper = ProductionSleeper {
            origin: clock.origin,
        };
        let mut cancellation = ProcessCancellation;
        let mut inhibitor = crate::signal::QuiesceMarker::in_runtime_dir(&runtime_dir);
        let mut reload_reader = FileReloadReader {
            path: parsed.config_path.clone(),
        };
        let mut log = StderrLogSink;
        match run_daemon(
            context,
            &mut planner,
            &policy,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut inhibitor,
            &mut reload_reader,
            &mut log,
            &mut sink,
        ) {
            Ok(DaemonOutcome::Cancelled) => {
                write_text_or_exit(output, "framework-fand: cancelled\n", ExitCode::Success)
            }
            Ok(DaemonOutcome::Terminated) => {
                write_text_or_exit(output, "framework-fand: terminated\n", ExitCode::Success)
            }
            Err(error) => write_text_or_exit(
                output,
                &format!("framework-fand: error\nerror: {error}\n"),
                daemon_error_code(&error),
            ),
        }
    }
}

// ---------------------------------------------------------------------
// Mutating mode: the only place in this module that can reach a write.
// ---------------------------------------------------------------------

pub mod mutating {
    use super::{
        ConfigReloadReader, Configuration, DaemonError, DaemonOutcome, LevelFilter, LogEvent,
        LogLevel, LogSink, ModeHooks, MutationLock, ProfilePolicy, SampleEpoch, SignalSource,
        SleepInhibitor, StopAction, TelemetrySource, TraceContext, TraceSinkLifecycle, Write,
        action, executor_outcome_diff, planned_action_profile_name, previous_endpoints_guess,
        readback_outcome_log, run_loop, write_record,
    };
    use crate::action::mutating::{ActionExecutor, MutatingPlanner, SharedLockGuard};
    use crate::policy::{Decision, PolicyState, Reason, WriteDisposition};
    use crate::status::ExitCode;
    use crate::trace::TraceRecord;
    use crate::watch::{Cancellation, ScheduleClock, Sleeper};
    use std::io;

    struct MutatingHooks<L: MutationLock> {
        lock: L,
        lock_lost: bool,
    }

    impl<X: ActionExecutor, L: MutationLock> ModeHooks<MutatingPlanner<X>> for MutatingHooks<L> {
        fn writes_suppressed(&mut self) -> super::SuppressionState {
            if self.lock_lost {
                return super::SuppressionState::StillLost;
            }
            if self.lock.poll_lost() {
                self.lock_lost = true;
                super::SuppressionState::NewlyLost
            } else {
                super::SuppressionState::NotSuppressed
            }
        }

        fn startup_extra_log(&self, configuration: &Configuration) -> Option<LogEvent> {
            Some(LogEvent::BaselineCaptureReference {
                baseline_profile_name: configuration.baseline_profile_name().to_owned(),
            })
        }

        fn on_stop<W: Write>(
            &mut self,
            planner: &mut MutatingPlanner<X>,
            epoch: SampleEpoch,
            context: &TraceContext,
            last_timestamp: u64,
            current_profile_name: Option<&str>,
            suspended: bool,
            sink: &mut W,
        ) -> Result<StopAction, DaemonError> {
            // Checked before the lock: quiesced-for-sleep is the broader
            // safety condition (Phase 4.5 Slice 4.5.1) -- even a held lock
            // must not authorize a stop-time write against post-quiesce EC
            // state of unproven validity.
            if suspended {
                return Ok(StopAction::SuspendedSuppressed);
            }
            if self.lock_lost {
                return Ok(StopAction::LockLostSuppressed);
            }
            let configuration = planner.configuration().clone();
            if configuration.stop_behavior() != Some(crate::config::StopBehavior::Baseline) {
                return Ok(StopAction::NotConfigured);
            }
            let baseline_name = configuration.baseline_profile_name().to_owned();
            // Synthetic: this decision only drives `MutatingPlanner::plan`'s
            // executor call. `next_state`/`reason` are never logged or
            // recorded for it -- only the resulting `ProposedAction`/
            // `CompletedAction` (built from the real `ExecutorOutcome`) and
            // `LogEvent::GracefulShutdown` describe this stop-time action.
            let synthetic_decision = Decision {
                next_state: PolicyState::initial(),
                disposition: WriteDisposition::DesiredProfile(baseline_name.clone()),
                reason: Reason::RemainingResponsive,
            };
            let (taken_action, outcome) = planner.plan(&synthetic_decision, epoch, false);
            let Some(profile_name) = planned_action_profile_name(&taken_action) else {
                return Ok(StopAction::NoActionTaken);
            };
            // `MutatingPlanner::plan` (see its own doc comment and match
            // arms in `crate::action::mutating`) has exactly two return
            // shapes: `(PlannedAction::NoAction, None)` or
            // `(PlannedAction::ApplyProfile { .. }, Some(outcome))` -- there
            // is no third shape pairing `ApplyProfile` with `None`. Having
            // already matched `taken_action` to a named profile above,
            // `outcome` is therefore always `Some` here; treating it as
            // independently optional was a proven-unreachable defensive
            // branch (Phase 4 Slice 4.7 addendum, 2026-07-19), deleted
            // outright rather than carrying a mutation-testing exclusion for
            // it -- mirroring Slice 4.3's `exact_millidegrees_per_second`
            // precedent of removing a guard once proven equivalent/dead
            // rather than documenting around it.
            let outcome = outcome.expect(
                "MutatingPlanner::plan only pairs PlannedAction::ApplyProfile with Some(outcome)",
            );
            let previous = previous_endpoints_guess(&configuration, current_profile_name);
            if let Some(record) = action::trace_action_for_profile(
                context.clone(),
                last_timestamp,
                &configuration,
                profile_name,
                previous,
            ) {
                write_record(
                    sink,
                    context,
                    last_timestamp,
                    &TraceRecord::ProposedAction(record),
                )?;
            }
            if let Some(diff) = executor_outcome_diff(&outcome) {
                let record = action::trace_action_from_diff(context.clone(), last_timestamp, diff);
                write_record(
                    sink,
                    context,
                    last_timestamp,
                    &TraceRecord::CompletedAction(record),
                )?;
            }
            Ok(StopAction::Executed(readback_outcome_log(&outcome)))
        }
    }

    /// Runs the mutating-mode foreground runtime. Acquires `lock` once,
    /// before any loop iteration or write of any kind; on failure, returns
    /// [`DaemonError::LockAcquire`] immediately (no trace or log write at
    /// all). `lock` is owned (not borrowed) so it is held for exactly this
    /// function's lifetime and dropped -- releasing it -- on every return
    /// path, including an early error return.
    ///
    /// This function does not modify `crate::transaction` and does not
    /// weaken its own per-apply lock acquisition; the real
    /// daemon-lock/transaction-lock interaction is Slice 4.9's own recorded
    /// design task (see this module's parent doc comment).
    ///
    /// # Errors
    ///
    /// Returns [`DaemonError::LockAcquire`] when the lock cannot be
    /// acquired at startup, or [`DaemonError`] for a scheduling failure, a
    /// hard telemetry source failure, or a trace conversion/encode/sink
    /// failure during the loop -- see [`DaemonError`]'s own variant docs.
    #[allow(clippy::too_many_arguments)]
    pub fn run_daemon<X: ActionExecutor, L: MutationLock>(
        context: TraceContext,
        planner: &mut MutatingPlanner<X>,
        policy_profile: &ProfilePolicy,
        mut lock: L,
        telemetry: &mut impl TelemetrySource,
        clock: &mut impl ScheduleClock,
        sleeper: &mut impl Sleeper,
        cancellation: &mut impl Cancellation,
        signals: &mut impl SignalSource,
        inhibitor: &mut impl SleepInhibitor,
        reload_reader: &mut impl ConfigReloadReader,
        log: &mut impl LogSink,
        sink: &mut impl TraceSinkLifecycle,
    ) -> Result<DaemonOutcome, DaemonError> {
        lock.acquire().map_err(DaemonError::LockAcquire)?;
        let mut hooks = MutatingHooks {
            lock,
            lock_lost: false,
        };
        run_loop(
            context,
            planner,
            policy_profile,
            &mut hooks,
            telemetry,
            clock,
            sleeper,
            cancellation,
            signals,
            inhibitor,
            reload_reader,
            log,
            sink,
        )
        // `hooks` (and the `lock` it owns) drops here on every return path.
    }

    // -------------------------------------------------------------------
    // Phase 4 Slice 4.9: the `framework-fand` (non-`--observe`) binary's
    // testable CLI seam, and the production adapters it wires into
    // `run_daemon` above.
    //
    // # Daemon-lock design, wired end to end
    //
    // Design §21 requires `framework-fand` to hold the mutation lock for its
    // entire lifetime. [`run_cli`]/[`run_production_cli`] perform the real,
    // once-only [`crate::lock::acquire_lock`] call themselves -- *before*
    // the write-capable EC transport is ever opened (`build_executor` is
    // called strictly after the lock succeeds, satisfying "every
    // prerequisite failure is a structured startup refusal before any EC
    // open/write") -- and hand the resulting guard to both
    // [`action::mutating::LinuxActionExecutor`] (via a
    // [`SharedLockGuard`], borrowed once per `apply` and passed to
    // [`crate::transaction::apply_profile_with_lock`]) and this module's own
    // [`PreAcquiredMutationLock`] (which `run_daemon`'s own
    // `lock.acquire()` call then merely confirms, since
    // `crate::lock::acquire_lock` is not reentrant within one process and
    // must only ever be called once for the lock the daemon holds). See
    // `crate::action::mutating::LinuxActionExecutor`'s own doc comment and
    // `crate::transaction::apply_profile_with_lock`'s own doc comment for
    // the full mechanism.
    //
    // # Observe's structural write-freedom proof survives unchanged
    //
    // This section imports `crate::ec` and `crate::transaction` freely --
    // `grep`-confirmed, and expected: this is the mutating arm, whose entire
    // job is reaching those write-capable APIs. The `observe` module above
    // is completely untouched by this slice (`git diff` proof: only new
    // text was added inside `pub mod mutating` and this module's own
    // top-of-file/`MutationLock` doc comments) and still imports neither
    // `crate::ec` nor `crate::transaction` anywhere -- the structural proof
    // is a *module-level* property (`observe`'s own import list), not a
    // property of the binary as a whole, so `framework-fand` gaining a
    // mutating arm beside it changes nothing about what `--observe` can
    // reach. `src/bin/framework-fand.rs`'s `main` dispatches to exactly one
    // of `observe::run_production_cli`/`mutating::run_production_cli` based
    // on `--observe`'s presence in `argv`, never both, so an `--observe`
    // invocation never even references this module's symbols.
    // -------------------------------------------------------------------

    /// Resolves this run's [`TraceContext`] and validated [`Configuration`].
    /// A near-duplicate of `observe::resolve_context` (private to that
    /// module, and not reused per this module's own duplication precedent
    /// -- see the top-of-file doc comment's "Drift-verification cadence"/
    /// "Mutation lock" sections for the same established practice of a
    /// small, independent copy over a new cross-module dependency).
    fn resolve_context<R>(
        config_path: &str,
        read_config: R,
        policy: &ProfilePolicy,
        read_identity: impl FnOnce() -> Result<
            crate::platform::PlatformIdentity,
            crate::host::IdentityError,
        >,
    ) -> Result<(TraceContext, Configuration), (ExitCode, String)>
    where
        R: FnOnce(&str) -> io::Result<String>,
    {
        let source = read_config(config_path).map_err(|error| {
            (
                super::observe::io_error_code(&error),
                format!("framework-fand: error\nerror: failed to read configuration: {error}\n"),
            )
        })?;
        let document = crate::config::parse(&source).map_err(|error| {
            (
                ExitCode::InvalidConfigSyntax,
                format!("framework-fand: error\nerror: invalid configuration syntax at {error}\n"),
            )
        })?;
        let configuration = crate::config::validate(&document, policy).map_err(|errors| {
            use std::fmt::Write as _;
            let code = crate::config::semantic_error_code(&errors);
            let mut text = String::from("framework-fand: error\nerror: invalid configuration:\n");
            for violation in errors.violations() {
                writeln!(text, "  - {violation}").expect("string write");
            }
            (code, text)
        })?;
        let digest = crate::trace::ConfigurationDigest::from_configuration(&configuration);
        let identity = read_identity().map_err(|error| {
            (
                crate::status::exit_code(crate::status::identity_error_category(&error)),
                format!("framework-fand: error\nerror: {error}\n"),
            )
        })?;
        let fingerprint = crate::platform::SUPPORTED_PLATFORM
            .match_identity(&identity)
            .map_err(|mismatch| {
                (
                    ExitCode::Unsupported,
                    format!("framework-fand: error\nerror: {mismatch}\n"),
                )
            })?;
        Ok((
            TraceContext {
                platform: crate::trace::TracePlatformFingerprint::from(&fingerprint),
                configuration_digest: digest,
            },
            configuration,
        ))
    }

    /// Maps a startup-time [`crate::snapshot::SnapshotError`] (resolving
    /// `--runtime-dir`/`XDG_RUNTIME_DIR` before the lock can even be
    /// attempted) to an exit code. Not sub-classified as finely as
    /// `crate::transaction`'s own private `snapshot_error_category` (not
    /// reachable from this module): every shape here is an environment/
    /// filesystem prerequisite failure, distinct from every other named
    /// startup-refusal class (`Usage`/`InvalidConfigSyntax`/
    /// `InvalidConfigSemantics`/`Unsupported`/`LockContention`), so
    /// [`ExitCode::Transport`] is this module's adjudicated, sufficient
    /// choice; the exact cause remains in the printed `Display` text.
    pub(super) fn runtime_dir_error_code(_error: &crate::snapshot::SnapshotError) -> ExitCode {
        ExitCode::Transport
    }

    /// Maps a startup-time [`crate::lock::LockError`] (the real,
    /// once-only [`crate::lock::acquire_lock`] call `run_cli` performs
    /// before opening any EC transport) to an exit code.
    /// [`crate::lock::LockError::Contended`] is design §21's own "fail
    /// clearly" case and gets its own distinct
    /// [`ExitCode::LockContention`]; every other lock-file I/O/directory
    /// shape collapses to [`ExitCode::Transport`], mirroring
    /// [`runtime_dir_error_code`]'s identical reasoning.
    pub(super) fn lock_error_code(error: &crate::lock::LockError) -> ExitCode {
        match error {
            crate::lock::LockError::Contended { .. } => ExitCode::LockContention,
            crate::lock::LockError::Directory(_) | crate::lock::LockError::Io(_) => {
                ExitCode::Transport
            }
        }
    }

    /// Maps every [`DaemonError`] variant to an exit code. A near-duplicate
    /// of `observe::daemon_error_code` (see [`resolve_context`]'s own
    /// duplication rationale): unlike observe, [`DaemonError::LockAcquire`]
    /// *is* reachable here (`run_daemon`'s own `lock.acquire()` call, via
    /// [`PreAcquiredMutationLock`]) -- though in practice it can only ever
    /// observe the already-resolved, already-populated guard as `Some` (see
    /// [`PreAcquiredMutationLock::acquire`]'s own doc comment), since
    /// `run_cli` itself already performed and mapped the real acquisition
    /// failure before this point. Kept real (not `unreachable!()`) as a
    /// defensive, exhaustively-typed fallback, mapped to the same
    /// [`ExitCode::LockContention`] a genuine startup contention gets.
    pub(super) fn daemon_error_code(error: &DaemonError) -> ExitCode {
        match error {
            DaemonError::Schedule(_) | DaemonError::Conversion(_) | DaemonError::Encode(_) => {
                ExitCode::Verification
            }
            DaemonError::TelemetrySource(_)
            | DaemonError::Sink(_)
            | DaemonError::SleepCoordination(_) => ExitCode::Transport,
            DaemonError::LockAcquire(_) => ExitCode::LockContention,
        }
    }

    fn usage_error(output: &mut impl Write) -> ExitCode {
        super::observe::write_text_or_exit(
            output,
            "usage: framework-fand --config FILE --foreground [--log-level info|debug]\n",
            ExitCode::Usage,
        )
    }

    struct MutatingArguments {
        config_path: String,
        foreground: bool,
        log_level: LogLevel,
    }

    /// Parses `--config FILE --foreground [--log-level info|debug]` in any
    /// flag order (design §16).
    /// Returns `None` for any unrecognized token (including `--observe` and
    /// `--record`, neither of which this mode accepts -- design's own two
    /// invocation forms are distinct, and `src/bin/framework-fand.rs`'s
    /// `main` never forwards `--observe`'s presence to this parser at all),
    /// a flag missing its value, or a missing `--config`.
    fn parse_mutating_arguments<S: AsRef<str>>(arguments: &[S]) -> Option<MutatingArguments> {
        let mut config_path = None;
        let mut foreground = false;
        let mut log_level = LogLevel::Info;
        let mut iterator = arguments.iter();
        while let Some(token) = iterator.next() {
            match token.as_ref() {
                "--config" => config_path = Some(iterator.next()?.as_ref().to_owned()),
                "--foreground" => foreground = true,
                "--log-level" => log_level = LogLevel::parse(iterator.next()?.as_ref())?,
                _ => return None,
            }
        }
        Some(MutatingArguments {
            config_path: config_path?,
            foreground,
            log_level,
        })
    }

    /// Wraps an already-acquired `crate::lock::LockGuard`, shared (via
    /// [`SharedLockGuard`]) with this run's
    /// [`action::mutating::LinuxActionExecutor`]. `run_cli`/
    /// `run_production_cli` perform the real, once-only
    /// [`crate::lock::acquire_lock`] call themselves, strictly before
    /// opening the write-capable EC transport, then hand the
    /// already-populated guard to this wrapper so [`run_daemon`]'s own
    /// `lock.acquire()` call (its first statement, by that function's own
    /// contract, unchanged from Slice 4.7) becomes a pure confirmation
    /// rather than a second, self-contending acquisition attempt
    /// (`crate::lock::acquire_lock` is not reentrant within one process).
    pub(super) struct PreAcquiredMutationLock {
        pub(super) guard: SharedLockGuard,
    }

    impl MutationLock for PreAcquiredMutationLock {
        fn acquire(&mut self) -> Result<(), crate::lock::LockError> {
            if self.guard.borrow().is_some() {
                Ok(())
            } else {
                // Unreachable through `run_cli`/`run_production_cli`, which
                // always populate `guard` before constructing this wrapper
                // (see this type's own doc comment); kept as a real,
                // honestly-typed error rather than `unreachable!()` so this
                // type remains total.
                Err(crate::lock::LockError::Contended { holder_pid: None })
            }
        }

        /// No liveness channel exists for this mechanism (see
        /// `crate::lock`'s own module doc comment -- a pure acquire-time,
        /// `/proc`-staleness-probed primitive, not a live liveness signal).
        /// Honestly recorded gap, the same "always returns a fixed value"
        /// class as `observe::ProcessCancellation::is_cancelled` (always
        /// `false`):
        /// lock loss is never detected by this production implementation
        /// today, so [`LogEvent::MutationLockLost`] is unreachable through
        /// it -- the existing Slice 4.7 fake-lock-loss seam behavior
        /// (`FakeMutationLock::with_loss`, this module's own test suite)
        /// remains the only tested proof of that path.
        fn poll_lost(&mut self) -> bool {
            false
        }
    }

    /// Validates `--config FILE --foreground [--log-level info|debug]` and orchestrates the
    /// mutating-mode runtime through fully injected seams (mirroring
    /// `observe::run_cli`'s established `run_cli`/`run_production_cli`
    /// split, and every other subcommand's identical convention).
    ///
    /// **Ordering (every prerequisite failure before any EC open/write):**
    /// usage -> configuration read/parse/validate -> platform identity
    /// match -> `[policy]` table presence -> runtime-directory resolution
    /// -> mutation-lock acquisition -> `build_executor` (the only step that
    /// can open a real EC transport) -> planner construction -> the
    /// runtime loop. `build_executor` is called exactly once, and only
    /// after the lock has been acquired -- proven by this module's own
    /// `run_mutating_cli_expecting_a_startup_refusal`-driven test suite
    /// below (`mutating_cli_rejects_missing_config_flag_as_a_usage_error`
    /// through `mutating_cli_lock_already_held_is_a_structured_contended_refusal_with_a_distinct_exit_code`),
    /// each of which drives a distinct refusing prerequisite through a
    /// `build_executor` closure (`panicking_build_executor`) that panics if
    /// ever called, mirroring `observe`'s own `run_never_touched_cli`
    /// "never-called seam" test style extended to this module's own extra
    /// `build_executor` seam. `mutating_cli_maps_a_build_executor_failure_to_the_expected_exit_code_and_still_releases_the_lock`
    /// then separately proves `build_executor` *is* reached, and mapped
    /// correctly, once every earlier prerequisite has genuinely succeeded.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub fn run_cli<A, S, R, X: ActionExecutor>(
        arguments: A,
        read_config: R,
        policy: &ProfilePolicy,
        read_identity: impl FnOnce() -> Result<
            crate::platform::PlatformIdentity,
            crate::host::IdentityError,
        >,
        runtime_dir_value: Option<&str>,
        build_executor: impl FnOnce(
            SharedLockGuard,
            &std::path::Path,
            &Configuration,
        ) -> Result<X, crate::ec::EcError>,
        telemetry: &mut impl TelemetrySource,
        clock: &mut impl ScheduleClock,
        sleeper: &mut impl Sleeper,
        cancellation: &mut impl Cancellation,
        signals: &mut impl SignalSource,
        inhibitor: &mut impl SleepInhibitor,
        reload_reader: &mut impl ConfigReloadReader,
        log: &mut impl LogSink,
        output: &mut impl Write,
    ) -> ExitCode
    where
        A: IntoIterator<Item = S>,
        S: AsRef<str>,
        R: FnOnce(&str) -> io::Result<String>,
    {
        let arguments: Vec<S> = arguments.into_iter().collect();
        let Some(parsed) = parse_mutating_arguments(&arguments) else {
            return usage_error(output);
        };
        if !parsed.foreground {
            return usage_error(output);
        }
        let (context, configuration) =
            match resolve_context(&parsed.config_path, read_config, policy, read_identity) {
                Ok(value) => value,
                Err((code, message)) => {
                    return super::observe::write_text_or_exit(output, &message, code);
                }
            };
        if configuration.policy().is_none() {
            let message = format!(
                "framework-fand: error\nerror: {}\n",
                crate::action::PlannerConstructionError::MissingPolicyConfig
            );
            return super::observe::write_text_or_exit(
                output,
                &message,
                ExitCode::InvalidConfigSemantics,
            );
        }
        let runtime_dir = match crate::snapshot::resolve_runtime_dir(runtime_dir_value) {
            Ok(dir) => dir,
            Err(error) => {
                return super::observe::write_text_or_exit(
                    output,
                    &format!("framework-fand: error\nerror: {error}\n"),
                    runtime_dir_error_code(&error),
                );
            }
        };
        let guard = match crate::lock::acquire_lock(&runtime_dir) {
            Ok(guard) => guard,
            Err(error) => {
                return super::observe::write_text_or_exit(
                    output,
                    &format!("framework-fand: error\nerror: {error}\n"),
                    lock_error_code(&error),
                );
            }
        };
        let shared: SharedLockGuard = std::rc::Rc::new(std::cell::RefCell::new(Some(guard)));

        let executor = match build_executor(shared.clone(), &runtime_dir, &configuration) {
            Ok(executor) => executor,
            Err(error) => {
                return super::observe::write_text_or_exit(
                    output,
                    &format!(
                        "framework-fand: error\nerror: cannot open the EC for writing: {error}\n"
                    ),
                    crate::status::exit_code(crate::status::ec_error_category(&error)),
                );
            }
        };
        let mut planner = match MutatingPlanner::new(&configuration, executor) {
            Ok(planner) => planner,
            Err(error) => {
                return super::observe::write_text_or_exit(
                    output,
                    &format!("framework-fand: error\nerror: {error}\n"),
                    ExitCode::InvalidConfigSemantics,
                );
            }
        };
        let lock = PreAcquiredMutationLock { guard: shared };
        // No `--record` for mutating mode in this slice (design §16's
        // second invocation form has no such flag); every trace record is
        // discarded rather than persisted, matching `std::io::sink`'s own
        // "always succeeds, keeps nothing" contract. Structured logs still
        // flow through `log` regardless (design §18), exactly like
        // observe's own "logs still flow, but --record is optional"
        // decision (`docs/design.md` §16).
        let mut sink = io::sink();

        let mut filtered_log = LevelFilter::new(log, parsed.log_level);
        match run_daemon(
            context,
            &mut planner,
            policy,
            lock,
            telemetry,
            clock,
            sleeper,
            cancellation,
            signals,
            inhibitor,
            reload_reader,
            &mut filtered_log,
            &mut sink,
        ) {
            Ok(DaemonOutcome::Cancelled) => super::observe::write_text_or_exit(
                output,
                "framework-fand: cancelled\n",
                ExitCode::Success,
            ),
            Ok(DaemonOutcome::Terminated) => super::observe::write_text_or_exit(
                output,
                "framework-fand: terminated\n",
                ExitCode::Success,
            ),
            Err(error) => super::observe::write_text_or_exit(
                output,
                &format!("framework-fand: error\nerror: {error}\n"),
                daemon_error_code(&error),
            ),
        }
    }

    /// Opens the identical read-only hwmon/proc/power-supply root chain
    /// `observe::LiveDaemonTelemetrySource::open` uses, duplicated here
    /// rather than widened into a shared, cross-module type -- this
    /// codebase already independently duplicates this exact chain three
    /// times (`crate::watch`/`crate::record`/`daemon::observe`, each with
    /// its own small `LiveOpenError` shape); this is the fourth, following
    /// the same established precedent (see this module's parent doc
    /// comment) rather than introducing a new shared abstraction.
    #[cfg(not(test))]
    struct LiveMutatingTelemetrySource {
        hwmon: crate::host::SecureRoot,
        device: crate::hwmon::HwmonDevice,
        proc_root: crate::host::SecureRoot,
        power_root: crate::host::SecureRoot,
        sampler: crate::sampler::TelemetrySampler<ProductionTelemetryClock>,
    }

    #[cfg(not(test))]
    impl LiveMutatingTelemetrySource {
        fn open() -> Result<Self, LiveOpenError> {
            let (hwmon, device) =
                crate::hwmon::discover_default_cros_ec().map_err(|error| LiveOpenError {
                    code: crate::status::exit_code(crate::status::hwmon_error_category(&error)),
                    message: format!("cannot open read-only hwmon telemetry: {error}"),
                    io_kind: io::ErrorKind::NotFound,
                })?;
            let proc_root = crate::host::SecureRoot::open("/proc")
                .map_err(|error| LiveOpenError::from_io(&error))?;
            let mut power_root = crate::host::SecureRoot::open("/sys/class/power_supply")
                .map_err(|error| LiveOpenError::from_io(&error))?;
            power_root
                .allow_canonical_target("/sys/devices")
                .map_err(|error| LiveOpenError::from_io(&error))?;
            Ok(Self {
                hwmon,
                device,
                proc_root,
                power_root,
                sampler: crate::sampler::TelemetrySampler::new(ProductionTelemetryClock::new()),
            })
        }
    }

    #[cfg(not(test))]
    impl TelemetrySource for LiveMutatingTelemetrySource {
        fn sample(
            &mut self,
            epoch: SampleEpoch,
        ) -> Result<super::TelemetrySample, super::TelemetrySourceError> {
            let mut observer = crate::sampler::FilesystemObserver::new(
                &self.hwmon,
                &self.device,
                &self.proc_root,
                &self.power_root,
            );
            // Infallible in practice, mirroring `observe::LiveDaemonTelemetrySource`.
            Ok(self.sampler.sample(&mut observer, epoch).sample)
        }

        fn reinitialize(&mut self) -> Result<(), super::TelemetrySourceError> {
            // Mirrors `observe::LiveDaemonTelemetrySource::reinitialize`
            // exactly: full rediscovery plus a fresh sampler, so no
            // pre-suspend history or discovery survives into post-resume
            // samples; the caller fails closed on error.
            match Self::open() {
                Ok(reopened) => {
                    *self = reopened;
                    Ok(())
                }
                Err(error) => Err(super::TelemetrySourceError {
                    kind: error.io_kind,
                }),
            }
        }
    }

    #[cfg(not(test))]
    struct LiveOpenError {
        code: ExitCode,
        message: String,
        io_kind: io::ErrorKind,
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
                io_kind: error.kind(),
            }
        }
    }

    #[cfg(not(test))]
    impl std::fmt::Display for LiveOpenError {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str(&self.message)
        }
    }

    #[cfg(not(test))]
    struct ProductionTelemetryClock {
        origin: std::time::Instant,
    }

    #[cfg(not(test))]
    impl ProductionTelemetryClock {
        fn new() -> Self {
            Self {
                origin: std::time::Instant::now(),
            }
        }
    }

    #[cfg(not(test))]
    impl crate::sampler::MonotonicClock for ProductionTelemetryClock {
        fn now(&mut self) -> crate::telemetry::MonotonicTime {
            crate::telemetry::MonotonicTime::new(self.origin.elapsed())
        }
    }

    /// Duplicated verbatim from `daemon::observe`/`crate::record`/
    /// `crate::watch`'s own identical `ProductionScheduleClock` (each
    /// module keeps its own copy; see this module's parent doc comment).
    #[cfg(not(test))]
    struct ProductionScheduleClock {
        origin: std::time::Instant,
    }

    #[cfg(not(test))]
    impl ProductionScheduleClock {
        fn new() -> Self {
            Self {
                origin: std::time::Instant::now(),
            }
        }
    }

    #[cfg(not(test))]
    impl ScheduleClock for ProductionScheduleClock {
        fn now(&mut self) -> Result<crate::telemetry::MonotonicTime, crate::watch::ScheduleError> {
            Ok(crate::telemetry::MonotonicTime::new(self.origin.elapsed()))
        }
    }

    #[cfg(not(test))]
    struct ProductionSleeper {
        origin: std::time::Instant,
    }

    #[cfg(not(test))]
    impl Sleeper for ProductionSleeper {
        fn sleep_until(
            &mut self,
            deadline: crate::telemetry::MonotonicTime,
        ) -> Result<crate::watch::SleepOutcome, crate::watch::ScheduleError> {
            let now = self.origin.elapsed();
            if let Some(remaining) = deadline.get().checked_sub(now) {
                std::thread::sleep(remaining);
            }
            Ok(crate::watch::SleepOutcome::Slept)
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

    /// Thin production log sink: renders through `observe::render_log_event`
    /// directly (already `pub`, already fully tested) rather than
    /// duplicating any rendering logic -- only the sink *type* is
    /// duplicated (see this module's parent doc comment), not the text it
    /// produces.
    #[cfg(not(test))]
    struct StderrLogSink;

    #[cfg(not(test))]
    impl LogSink for StderrLogSink {
        fn log(&mut self, event: LogEvent) {
            eprintln!("{}", super::observe::render_log_event(&event));
        }
    }

    /// Production, mutating `framework-fand` adapter. Every prerequisite --
    /// configuration, platform identity, `[policy]` presence, runtime
    /// directory, and the mutation lock -- is validated/acquired (via
    /// [`run_cli`]) strictly before this function's `build_executor`
    /// closure ever calls [`crate::ec::open_default_thermal_writer`], the
    /// one real `/dev/cros_ec` open this binary performs.
    ///
    /// Lifecycle adapters mirror `observe::run_production_cli`'s Slice
    /// 4.5.3B wiring exactly (see its doc comment): real signal delivery,
    /// the quiesce-marker sleep handshake, and a real `--config` reload
    /// reader. Two wrapper-level details differ from observe: the runtime
    /// directory is resolved here *in addition to* [`run_cli`]'s own
    /// resolution (the marker inhibitor is an injected parameter, so it
    /// must be built before `run_cli` runs; both resolutions see the same
    /// environment value), and the arguments are pre-parsed once, only to
    /// extract the `--config` path for the reload reader -- a parse
    /// failure defers entirely to `run_cli`'s own usage error, which
    /// refuses before any injected seam is touched.
    #[cfg(all(not(test), target_os = "linux", target_arch = "x86_64"))]
    pub fn run_production_cli<A, S>(arguments: A, output: &mut impl Write) -> ExitCode
    where
        A: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let arguments: Vec<S> = arguments.into_iter().collect();
        let policy = crate::platform::direct_apu_profile_policy();
        let runtime_dir_value = std::env::var("XDG_RUNTIME_DIR").ok();
        let runtime_dir = match crate::snapshot::resolve_runtime_dir(runtime_dir_value.as_deref()) {
            Ok(dir) => dir,
            Err(error) => {
                return super::observe::write_text_or_exit(
                    output,
                    &format!("framework-fand: error\nerror: {error}\n"),
                    runtime_dir_error_code(&error),
                );
            }
        };
        let mut signals = match crate::signal::install::install_default_handlers() {
            Ok(source) => source,
            Err(detail) => {
                return super::observe::write_text_or_exit(
                    output,
                    &format!("framework-fand: error\nerror: {detail}\n"),
                    ExitCode::Transport,
                );
            }
        };
        let config_path = parse_mutating_arguments(&arguments)
            .map(|parsed| parsed.config_path)
            .unwrap_or_default();
        let mut telemetry = match LiveMutatingTelemetrySource::open() {
            Ok(source) => source,
            Err(error) => {
                return super::observe::write_text_or_exit(
                    output,
                    &format!("framework-fand: error\nerror: {error}\n"),
                    error.code,
                );
            }
        };
        let mut clock = ProductionScheduleClock::new();
        let mut sleeper = ProductionSleeper {
            origin: clock.origin,
        };
        let mut cancellation = ProcessCancellation;
        let mut inhibitor = crate::signal::QuiesceMarker::in_runtime_dir(&runtime_dir);
        let mut reload_reader = super::observe::FileReloadReader { path: config_path };
        let mut log = StderrLogSink;

        run_cli(
            arguments,
            |path: &str| std::fs::read_to_string(path),
            &policy,
            crate::host::read_default_platform_identity,
            runtime_dir_value.as_deref(),
            |lock, runtime_dir, configuration| {
                let ec = crate::ec::open_default_thermal_writer()?;
                Ok(action::mutating::LinuxActionExecutor::new(
                    ec,
                    crate::transaction::LinuxTransactionHost,
                    runtime_dir.to_path_buf(),
                    configuration.clone(),
                    policy,
                    lock,
                ))
            },
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut inhibitor,
            &mut reload_reader,
            &mut log,
            output,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::mutating::{
        ActionExecutor, ExecutorOutcome, FakeActionExecutor, MutatingPlanner, RefusalCategory,
        RefusalKind, SharedLockGuard,
    };
    use crate::action::observe::ObservePlanner;
    use crate::cpu::parse_proc_stat;
    use crate::host::{ReadFailure, ReadFailureKind, RootedFileReader};
    use crate::hwmon::{HwmonSample, discover_cros_ec, read_sample};
    use crate::platform::direct_apu_profile_policy;
    use crate::replay::NullDecisionConsumer;
    use crate::sampler::{EpochValue, PowerState, RawObservation, convert_observation};
    use crate::status::ExitCode;
    use crate::thermal::{Celsius, SensorIndex};
    use crate::trace::{
        ConfigurationDigest, TraceCpuUtilization, TracePlatformFingerprint, TraceValidity,
    };
    use std::cell::RefCell;
    use std::collections::{BTreeMap, VecDeque};
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    // ---- Configuration / context fixtures --------------------------------

    fn config_source(stop_behavior: Option<&str>) -> String {
        let stop = stop_behavior
            .map(|value| format!("stop_behavior = \"{value}\"\n"))
            .unwrap_or_default();
        format!(
            "version = 1\n\
             baseline_profile = \"responsive\"\n\
             {stop}\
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
             recovery_valid_samples = 2\n\
             boost_profile = \"boost\"\n"
        )
    }

    fn policy() -> crate::platform::ProfilePolicy {
        direct_apu_profile_policy()
    }

    fn configuration(stop_behavior: Option<&str>) -> Configuration {
        let document = crate::config::parse(&config_source(stop_behavior)).expect("valid syntax");
        crate::config::validate(&document, &policy()).expect("valid semantics")
    }

    /// A second, still-valid configuration whose digest differs from
    /// [`configuration`]'s (a different `enter_cpu_percent` threshold).
    fn reloaded_config_source(stop_behavior: Option<&str>) -> String {
        config_source(stop_behavior).replace("enter_cpu_percent = 20.0", "enter_cpu_percent = 25.0")
    }

    fn invalid_syntax_source() -> &'static str {
        "version = 1\nbaseline_profile = \"responsive\"\n[profiles.responsive.apu\n"
    }

    /// Valid syntax, but fails semantic validation: `exit_cpu_percent` is not
    /// strictly below `enter_cpu_percent` (design §15's invariant).
    fn invalid_semantic_source() -> String {
        config_source(None).replace("exit_cpu_percent = 10.0", "exit_cpu_percent = 20.0")
    }

    /// Fully valid syntax and semantics on its own (`[policy]` is optional
    /// at whole-item granularity, per `crate::config`'s Slice 4.1 design --
    /// see its own `policy_absent_configuration_has_no_policy_or_stop_behavior`
    /// test), but rejected by `TickPlanner::reload` (both planners require a
    /// `[policy]` table): this is the third, distinct reload-failure branch
    /// -- `crate::config::parse`/`validate` succeed, but
    /// `ObservePlanner::reload`/`MutatingPlanner::reload` themselves refuse
    /// it -- separate from a parse or semantic-validation failure.
    fn config_source_without_policy() -> String {
        "version = 1\n\
         baseline_profile = \"responsive\"\n\
         \n\
         [profiles.responsive.apu]\n\
         fan_off_c = 55\n\
         fan_max_c = 85\n"
            .to_owned()
    }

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

    fn context_for(configuration: &Configuration) -> TraceContext {
        TraceContext {
            platform: platform_fingerprint(),
            configuration_digest: ConfigurationDigest::from_configuration(configuration),
        }
    }

    // ---- TelemetrySample fixtures (RawObservation -> convert_observation,
    // mirroring src/policy.rs's own established test fixture pattern) ------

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
    fn hwmon_sample(epoch: SampleEpoch, apu: &str) -> HwmonSample {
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
        let device = discover_cros_ec(&reader).expect("device");
        read_sample(&reader, &device, epoch).expect("sample")
    }
    fn cpu_snapshot(user: u64, idle: u64) -> crate::cpu::CpuSnapshot {
        parse_proc_stat(format!("cpu {user} 0 0 {idle}\ncpu0 {user} 0 0 {idle}\n").as_bytes())
            .expect("valid /proc/stat text")
    }
    fn raw_observation(
        epoch: u64,
        seconds: u64,
        apu_millicelsius: &str,
        cpu: crate::cpu::CpuSnapshot,
    ) -> RawObservation {
        let epoch = SampleEpoch::new(epoch);
        RawObservation {
            epoch,
            sampled_at: MonotonicTime::new(Duration::from_secs(seconds)),
            hwmon: EpochValue {
                epoch,
                value: Ok(hwmon_sample(epoch, apu_millicelsius)),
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

    /// A fresh, fully valid `TelemetrySample` at the given epoch/second,
    /// independent of any prior sample (no APU-rise pairing).
    fn valid_sample(epoch: u64, seconds: u64) -> TelemetrySample {
        convert_observation(
            raw_observation(epoch, seconds, "60000\n", cpu_snapshot(1_000, 500)),
            None,
        )
        .sample
    }

    /// A high-load valid sample paired against `previous`, engineered to
    /// trigger `Responsive` -> `Boost` entry (40% aggregate CPU utilization,
    /// well above the fixture policy's 20% threshold).
    fn boost_triggering_sample(
        epoch: u64,
        seconds: u64,
        previous: &TelemetrySample,
    ) -> TelemetrySample {
        convert_observation(
            raw_observation(epoch, seconds, "60000\n", cpu_snapshot(1_400, 1_100)),
            Some(previous),
        )
        .sample
    }

    fn invalid_sample(epoch: u64) -> TelemetrySample {
        let mut raw = raw_observation(epoch, epoch, "60000\n", cpu_snapshot(1_000, 500));
        raw.hwmon.epoch = SampleEpoch::new(9_999);
        raw.cpu.epoch = SampleEpoch::new(9_999);
        raw.power.epoch = SampleEpoch::new(9_999);
        convert_observation(raw, None).sample
    }

    // ---- Seam fakes --------------------------------------------------

    fn time(seconds: u64) -> MonotonicTime {
        MonotonicTime::new(Duration::from_secs(seconds))
    }

    type OrderLog = Rc<RefCell<Vec<String>>>;

    struct FakeTelemetrySource {
        results: VecDeque<Result<TelemetrySample, TelemetrySourceError>>,
        epochs: Vec<SampleEpoch>,
        reinitialize_results: VecDeque<Result<(), TelemetrySourceError>>,
        reinitialize_calls: usize,
        order: Option<OrderLog>,
    }
    impl FakeTelemetrySource {
        fn new(
            results: impl IntoIterator<Item = Result<TelemetrySample, TelemetrySourceError>>,
        ) -> Self {
            Self {
                results: results.into_iter().collect(),
                epochs: Vec::new(),
                reinitialize_results: VecDeque::new(),
                reinitialize_calls: 0,
                order: None,
            }
        }
        fn with_order(mut self, order: OrderLog) -> Self {
            self.order = Some(order);
            self
        }
        fn with_reinitialize_results(
            mut self,
            results: impl IntoIterator<Item = Result<(), TelemetrySourceError>>,
        ) -> Self {
            self.reinitialize_results = results.into_iter().collect();
            self
        }
    }
    impl TelemetrySource for FakeTelemetrySource {
        fn sample(&mut self, epoch: SampleEpoch) -> Result<TelemetrySample, TelemetrySourceError> {
            self.epochs.push(epoch);
            if let Some(order) = &self.order {
                order.borrow_mut().push("sample".to_owned());
            }
            self.results
                .pop_front()
                .expect("telemetry source exhausted")
        }
        fn reinitialize(&mut self) -> Result<(), TelemetrySourceError> {
            self.reinitialize_calls += 1;
            if let Some(order) = &self.order {
                order.borrow_mut().push("reinitialize".to_owned());
            }
            self.reinitialize_results.pop_front().unwrap_or(Ok(()))
        }
    }

    struct FakeScheduleClock {
        values: VecDeque<Result<MonotonicTime, ScheduleError>>,
        order: Option<OrderLog>,
    }
    impl FakeScheduleClock {
        fn new(values: impl IntoIterator<Item = u64>) -> Self {
            Self {
                values: values.into_iter().map(|value| Ok(time(value))).collect(),
                order: None,
            }
        }
        fn with_order(mut self, order: OrderLog) -> Self {
            self.order = Some(order);
            self
        }
    }
    impl ScheduleClock for FakeScheduleClock {
        fn now(&mut self) -> Result<MonotonicTime, ScheduleError> {
            if let Some(order) = &self.order {
                order.borrow_mut().push("clock_now".to_owned());
            }
            self.values.pop_front().expect("clock exhausted")
        }
    }

    #[derive(Default)]
    struct FakeSleeper {
        outcomes: VecDeque<Result<SleepOutcome, ScheduleError>>,
        deadlines: Vec<MonotonicTime>,
        order: Option<OrderLog>,
    }
    impl FakeSleeper {
        fn with_order(mut self, order: OrderLog) -> Self {
            self.order = Some(order);
            self
        }
    }
    impl Sleeper for FakeSleeper {
        fn sleep_until(&mut self, deadline: MonotonicTime) -> Result<SleepOutcome, ScheduleError> {
            self.deadlines.push(deadline);
            if let Some(order) = &self.order {
                order.borrow_mut().push("sleep".to_owned());
            }
            self.outcomes.pop_front().unwrap_or(Ok(SleepOutcome::Slept))
        }
    }

    struct FakeCancellation {
        values: VecDeque<bool>,
        order: Option<OrderLog>,
    }
    impl FakeCancellation {
        fn new(values: impl IntoIterator<Item = bool>) -> Self {
            Self {
                values: values.into_iter().collect(),
                order: None,
            }
        }
        fn with_order(mut self, order: OrderLog) -> Self {
            self.order = Some(order);
            self
        }
    }
    impl Cancellation for FakeCancellation {
        fn is_cancelled(&mut self) -> bool {
            if let Some(order) = &self.order {
                order.borrow_mut().push("cancel_check".to_owned());
            }
            self.values.pop_front().unwrap_or(false)
        }
    }

    struct FakeSignalSource {
        values: VecDeque<Option<Signal>>,
        order: Option<OrderLog>,
    }
    impl FakeSignalSource {
        fn new(values: impl IntoIterator<Item = Option<Signal>>) -> Self {
            Self {
                values: values.into_iter().collect(),
                order: None,
            }
        }
        fn with_order(mut self, order: OrderLog) -> Self {
            self.order = Some(order);
            self
        }
    }
    impl SignalSource for FakeSignalSource {
        fn poll(&mut self) -> Option<Signal> {
            if let Some(order) = &self.order {
                order.borrow_mut().push("signal_poll".to_owned());
            }
            self.values.pop_front().unwrap_or(None)
        }
    }

    /// `Vec<u8>` is the standard in-memory trace sink throughout this
    /// tests module; the lifecycle defaults (flush-on-quiesce,
    /// continue-in-place) are exactly right for it.
    impl TraceSinkLifecycle for Vec<u8> {}

    /// The default inhibitor stand-in for tests that are not about the
    /// sleep lifecycle: acquisition always succeeds, so it changes no
    /// pre-4.5.3 test's behavior. Tests that pin the acquire/release
    /// protocol itself use [`FakeSleepInhibitor`] instead.
    struct AlwaysHeldInhibitor;
    impl SleepInhibitor for AlwaysHeldInhibitor {
        fn acquire(&mut self) -> Result<(), SleepInhibitorError> {
            Ok(())
        }
        fn release(&mut self) {}
    }

    /// Scripted inhibitor: each `acquire` consumes the next scripted
    /// result (exhaustion panics, so a test cannot silently under-specify
    /// the protocol), and both calls are counted and order-logged.
    struct FakeSleepInhibitor {
        acquire_results: VecDeque<Result<(), SleepInhibitorError>>,
        acquire_calls: usize,
        release_calls: usize,
        order: Option<OrderLog>,
    }
    impl FakeSleepInhibitor {
        fn new(acquire_results: impl IntoIterator<Item = Result<(), SleepInhibitorError>>) -> Self {
            Self {
                acquire_results: acquire_results.into_iter().collect(),
                acquire_calls: 0,
                release_calls: 0,
                order: None,
            }
        }
        fn with_order(mut self, order: OrderLog) -> Self {
            self.order = Some(order);
            self
        }
    }
    impl SleepInhibitor for FakeSleepInhibitor {
        fn acquire(&mut self) -> Result<(), SleepInhibitorError> {
            if let Some(order) = &self.order {
                order.borrow_mut().push("inhibitor_acquire".to_owned());
            }
            self.acquire_calls += 1;
            self.acquire_results
                .pop_front()
                .expect("inhibitor acquire script exhausted")
        }
        fn release(&mut self) {
            if let Some(order) = &self.order {
                order.borrow_mut().push("inhibitor_release".to_owned());
            }
            self.release_calls += 1;
        }
    }

    /// Scripted [`TraceSinkLifecycle`] sink: bytes land in the current
    /// segment of `segments`, `quiesce`/`begin_resume_segment` consume
    /// scripted results (defaulting to `Ok(())`/`Ok(Continued)` when
    /// unscripted), and a `Rotated` outcome starts a new segment -- so a
    /// test can pin exactly which records land before and after a resume
    /// rotation, the way the production file sink's `.resume-N` segments
    /// separate them.
    struct FakeLifecycleSink {
        segments: Vec<Vec<u8>>,
        quiesce_results: VecDeque<io::Result<()>>,
        quiesce_calls: usize,
        resume_results: VecDeque<io::Result<ResumeSegment>>,
        resume_calls: usize,
        order: Option<OrderLog>,
    }
    impl FakeLifecycleSink {
        fn new() -> Self {
            Self {
                segments: vec![Vec::new()],
                quiesce_results: VecDeque::new(),
                quiesce_calls: 0,
                resume_results: VecDeque::new(),
                resume_calls: 0,
                order: None,
            }
        }
        fn with_quiesce_results(
            mut self,
            results: impl IntoIterator<Item = io::Result<()>>,
        ) -> Self {
            self.quiesce_results = results.into_iter().collect();
            self
        }
        fn with_resume_results(
            mut self,
            results: impl IntoIterator<Item = io::Result<ResumeSegment>>,
        ) -> Self {
            self.resume_results = results.into_iter().collect();
            self
        }
        fn with_order(mut self, order: OrderLog) -> Self {
            self.order = Some(order);
            self
        }
    }
    impl Write for FakeLifecycleSink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if let Some(order) = &self.order {
                order.borrow_mut().push("sink_write".to_owned());
            }
            self.segments
                .last_mut()
                .expect("at least one segment")
                .extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl TraceSinkLifecycle for FakeLifecycleSink {
        fn quiesce(&mut self) -> io::Result<()> {
            if let Some(order) = &self.order {
                order.borrow_mut().push("sink_quiesce".to_owned());
            }
            self.quiesce_calls += 1;
            self.quiesce_results.pop_front().unwrap_or(Ok(()))
        }
        fn begin_resume_segment(&mut self) -> io::Result<ResumeSegment> {
            if let Some(order) = &self.order {
                order
                    .borrow_mut()
                    .push("sink_begin_resume_segment".to_owned());
            }
            self.resume_calls += 1;
            let outcome = self
                .resume_results
                .pop_front()
                .unwrap_or(Ok(ResumeSegment::Continued));
            if let Ok(ResumeSegment::Rotated) = outcome {
                self.segments.push(Vec::new());
            }
            outcome
        }
    }

    struct FakeConfigReloadReader {
        values: VecDeque<io::Result<String>>,
    }
    impl FakeConfigReloadReader {
        fn new(values: impl IntoIterator<Item = io::Result<String>>) -> Self {
            Self {
                values: values.into_iter().collect(),
            }
        }
    }
    impl ConfigReloadReader for FakeConfigReloadReader {
        fn read(&mut self) -> io::Result<String> {
            self.values.pop_front().expect("reload reader exhausted")
        }
    }

    #[derive(Default)]
    struct RecordingLogSink {
        events: Vec<LogEvent>,
        order: Option<OrderLog>,
    }
    impl RecordingLogSink {
        fn with_order(order: OrderLog) -> Self {
            Self {
                events: Vec::new(),
                order: Some(order),
            }
        }
    }
    impl LogSink for RecordingLogSink {
        fn log(&mut self, event: LogEvent) {
            if let Some(order) = &self.order {
                order
                    .borrow_mut()
                    .push(format!("log:{}", log_event_tag(&event)));
            }
            self.events.push(event);
        }
    }

    fn log_event_tag(event: &LogEvent) -> &'static str {
        match event {
            LogEvent::PlatformVerified { .. } => "PlatformVerified",
            LogEvent::BaselineCaptureReference { .. } => "BaselineCaptureReference",
            LogEvent::ThermalConfiguration { .. } => "ThermalConfiguration",
            LogEvent::ProfileTransition(_) => "ProfileTransition",
            LogEvent::ReadbackVerification { .. } => "ReadbackVerification",
            LogEvent::Degraded { .. } => "Degraded",
            LogEvent::Recovered => "Recovered",
            LogEvent::ConfigurationReloadSucceeded { .. } => "ConfigurationReloadSucceeded",
            LogEvent::ConfigurationReloadFailed { .. } => "ConfigurationReloadFailed",
            LogEvent::MutationLockLost => "MutationLockLost",
            LogEvent::SleepQuiesced => "SleepQuiesced",
            LogEvent::SleepResumed => "SleepResumed",
            LogEvent::GracefulShutdown { .. } => "GracefulShutdown",
        }
    }

    /// Tracks whether it was dropped through a shared flag, proving RAII
    /// release of the mutation lock at the end of [`mutating::run_daemon`].
    struct FakeMutationLock {
        acquire_result: Option<Result<(), crate::lock::LockError>>,
        lost: VecDeque<bool>,
        dropped: Rc<RefCell<bool>>,
    }
    impl FakeMutationLock {
        fn acquires_ok(dropped: Rc<RefCell<bool>>) -> Self {
            Self {
                acquire_result: Some(Ok(())),
                lost: VecDeque::new(),
                dropped,
            }
        }
        fn fails_to_acquire(error: crate::lock::LockError, dropped: Rc<RefCell<bool>>) -> Self {
            Self {
                acquire_result: Some(Err(error)),
                lost: VecDeque::new(),
                dropped,
            }
        }
        fn with_loss(mut self, values: impl IntoIterator<Item = bool>) -> Self {
            self.lost = values.into_iter().collect();
            self
        }
    }
    impl MutationLock for FakeMutationLock {
        fn acquire(&mut self) -> Result<(), crate::lock::LockError> {
            self.acquire_result.take().expect("acquire called once")
        }
        fn poll_lost(&mut self) -> bool {
            self.lost.pop_front().unwrap_or(false)
        }
    }
    impl Drop for FakeMutationLock {
        fn drop(&mut self) {
            *self.dropped.borrow_mut() = true;
        }
    }

    fn decode(bytes: &[u8]) -> Vec<TraceRecord> {
        crate::trace::decode_json_lines(std::str::from_utf8(bytes).expect("utf8 trace"))
            .expect("well-formed trace")
    }

    // ---- observe mode --------------------------------------------------

    #[test]
    fn observe_start_emits_metadata_and_platform_verified_exactly_once() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, true]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();

        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));

        let records = decode(&sink);
        assert_eq!(records[0], TraceRecord::Metadata(context.clone()));
        assert_eq!(
            records
                .iter()
                .filter(|r| matches!(r, TraceRecord::Metadata(_)))
                .count(),
            1
        );
        assert_eq!(
            log.events
                .iter()
                .filter(|e| matches!(e, LogEvent::PlatformVerified { .. }))
                .count(),
            1
        );
        assert!(matches!(
            log.events.first(),
            Some(LogEvent::PlatformVerified { .. })
        ));
    }

    #[test]
    fn observe_loop_order_is_exact_across_two_ticks_then_terminate() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let order: OrderLog = Rc::new(RefCell::new(Vec::new()));
        let first = valid_sample(0, 0);
        let second = valid_sample(1, 1);
        let mut telemetry =
            FakeTelemetrySource::new([Ok(first), Ok(second)]).with_order(order.clone());
        let mut clock = FakeScheduleClock::new([0, 1, 2]).with_order(order.clone());
        let mut sleeper = FakeSleeper::default().with_order(order.clone());
        let mut cancellation =
            FakeCancellation::new([false, false, false, false, false, false, false])
                .with_order(order.clone());
        let mut signals =
            FakeSignalSource::new([None, None, Some(Signal::Terminate)]).with_order(order.clone());
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::with_order(order.clone());
        let mut sink = Vec::new();

        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));

        let sequence = order.borrow().clone();
        assert_eq!(
            sequence,
            vec![
                "log:PlatformVerified".to_owned(),
                "clock_now".to_owned(),
                "cancel_check".to_owned(),
                "signal_poll".to_owned(),
                "sample".to_owned(),
                "cancel_check".to_owned(),
                "log:ProfileTransition".to_owned(),
                "log:ThermalConfiguration".to_owned(),
                "clock_now".to_owned(),
                "cancel_check".to_owned(),
                "sleep".to_owned(),
                "cancel_check".to_owned(),
                "signal_poll".to_owned(),
                "sample".to_owned(),
                "cancel_check".to_owned(),
                "log:ProfileTransition".to_owned(),
                "clock_now".to_owned(),
                "cancel_check".to_owned(),
                "sleep".to_owned(),
                "cancel_check".to_owned(),
                "signal_poll".to_owned(),
                "log:GracefulShutdown".to_owned(),
            ]
        );
    }

    #[test]
    fn observe_delayed_sampling_uses_fixed_deadlines_and_skips_missed_intervals() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, true]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert_eq!(sleeper.deadlines, vec![time(3)]);
    }

    #[test]
    fn observe_clock_backwards_and_overflow_are_structured_schedule_errors() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([2, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(
            outcome,
            Err(DaemonError::Schedule(ScheduleError::ClockBackwards))
        );

        let mut planner2 = ObservePlanner::new(&config).unwrap();
        let mut telemetry2 = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock2 = FakeScheduleClock {
            values: [
                Ok(MonotonicTime::new(Duration::MAX)),
                Ok(MonotonicTime::new(Duration::MAX)),
            ]
            .into(),
            order: None,
        };
        let mut sleeper2 = FakeSleeper::default();
        let mut cancellation2 = FakeCancellation::new([false, false]);
        let mut signals2 = FakeSignalSource::new([None]);
        let mut reload2 = FakeConfigReloadReader::new([]);
        let mut log2 = RecordingLogSink::default();
        let mut sink2 = Vec::new();
        let outcome2 = observe::run_daemon(
            context,
            &mut planner2,
            &policy(),
            &mut telemetry2,
            &mut clock2,
            &mut sleeper2,
            &mut cancellation2,
            &mut signals2,
            &mut AlwaysHeldInhibitor,
            &mut reload2,
            &mut log2,
            &mut sink2,
        );
        assert_eq!(
            outcome2,
            Err(DaemonError::Schedule(ScheduleError::ClockOverflow))
        );
    }

    #[test]
    fn observe_telemetry_hard_failure_stops_with_an_error_record() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Err(TelemetrySourceError {
            kind: io::ErrorKind::Other,
        })]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(
            outcome,
            Err(DaemonError::TelemetrySource(io::ErrorKind::Other))
        );
        let records = decode(&sink);
        let [TraceRecord::Metadata(_), TraceRecord::Error(error)] = records.as_slice() else {
            panic!("expected metadata then a trailing error record: {records:?}");
        };
        assert_eq!(error.context, context);
        assert_eq!(error.category, "telemetry_source");
    }

    #[test]
    fn observe_invalid_sample_enters_degraded_and_continues_rather_than_stopping() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry =
            FakeTelemetrySource::new([Ok(invalid_sample(0)), Ok(valid_sample(1, 1))]);
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation =
            FakeCancellation::new([false, false, false, false, false, false, true]);
        let mut signals = FakeSignalSource::new([None, None, None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert!(
            log.events
                .iter()
                .any(|e| matches!(e, LogEvent::Degraded { .. }))
        );
        let records = decode(&sink);
        assert!(matches!(records[0], TraceRecord::Metadata(_)));
        assert!(!records.iter().any(|r| matches!(
            r,
            TraceRecord::ProposedAction(_) | TraceRecord::CompletedAction(_)
        )));
    }

    #[test]
    fn observe_cancellation_before_sampling_leaves_no_further_trace_records() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([true]);
        let mut signals = FakeSignalSource::new([]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert_eq!(decode(&sink), vec![TraceRecord::Metadata(context)]);
        assert_eq!(telemetry.epochs.len(), 0);
    }

    #[test]
    fn observe_cancellation_after_reducing_emits_no_log_or_trace_record_for_that_tick() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, true]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert_eq!(decode(&sink), vec![TraceRecord::Metadata(context)]);
        assert!(
            !log.events
                .iter()
                .any(|e| matches!(e, LogEvent::ProfileTransition(_)))
        );
        assert_eq!(telemetry.epochs.len(), 1);
    }

    #[test]
    fn observe_cancellation_during_the_inter_tick_sleep_stops_cleanly() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper {
            outcomes: [Ok(SleepOutcome::Interrupted)].into(),
            deadlines: Vec::new(),
            order: None,
        };
        let mut cancellation = FakeCancellation::new([false, false, false, true]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert_eq!(telemetry.epochs.len(), 1);
    }

    #[test]
    fn observe_sighup_reload_with_unchanged_digest_succeeds_without_fresh_metadata() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, true]);
        let mut signals = FakeSignalSource::new([Some(Signal::ReloadConfig)]);
        let mut reload = FakeConfigReloadReader::new([Ok(config_source(None))]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert!(
            log.events
                .iter()
                .any(|e| matches!(e, LogEvent::ConfigurationReloadSucceeded { .. }))
        );
        let records = decode(&sink);
        assert_eq!(
            records
                .iter()
                .filter(|r| matches!(r, TraceRecord::Metadata(_)))
                .count(),
            1
        );
    }

    #[test]
    fn observe_sighup_reload_with_changed_digest_emits_fresh_metadata_and_swaps_context() {
        let config = configuration(None);
        let context = context_for(&config);
        let reloaded = {
            let document =
                crate::config::parse(&reloaded_config_source(None)).expect("valid syntax");
            crate::config::validate(&document, &policy()).expect("valid semantics")
        };
        let new_context = context_for(&reloaded);
        assert_ne!(
            context.configuration_digest,
            new_context.configuration_digest
        );

        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, true]);
        let mut signals = FakeSignalSource::new([Some(Signal::ReloadConfig)]);
        let mut reload = FakeConfigReloadReader::new([Ok(reloaded_config_source(None))]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        let records = decode(&sink);
        let metadata: Vec<_> = records
            .iter()
            .filter_map(|record| match record {
                TraceRecord::Metadata(context) => Some(context.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(metadata, vec![context, new_context.clone()]);
        match &records[2] {
            TraceRecord::Sample(sample) => assert_eq!(sample.context, new_context),
            other => panic!("expected a sample record after the fresh metadata: {other:?}"),
        }
    }

    #[test]
    fn observe_sighup_reload_failure_keeps_prior_configuration_and_records_a_structured_error() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, true]);
        let mut signals = FakeSignalSource::new([Some(Signal::ReloadConfig)]);
        let mut reload = FakeConfigReloadReader::new([Ok(invalid_syntax_source().to_owned())]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert!(
            log.events
                .iter()
                .any(|e| matches!(e, LogEvent::ConfigurationReloadFailed { .. }))
        );
        assert_eq!(*planner.configuration(), config);
        let records = decode(&sink);
        assert!(matches!(records[1], TraceRecord::Error(_)));

        let mut planner2 = ObservePlanner::new(&config).unwrap();
        let mut telemetry2 = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock2 = FakeScheduleClock::new([0, 1]);
        let mut sleeper2 = FakeSleeper::default();
        let mut cancellation2 = FakeCancellation::new([false, false, false, true]);
        let mut signals2 = FakeSignalSource::new([Some(Signal::ReloadConfig)]);
        let mut reload2 = FakeConfigReloadReader::new([Ok(invalid_semantic_source())]);
        let mut log2 = RecordingLogSink::default();
        let mut sink2 = Vec::new();
        let outcome2 = observe::run_daemon(
            context,
            &mut planner2,
            &policy(),
            &mut telemetry2,
            &mut clock2,
            &mut sleeper2,
            &mut cancellation2,
            &mut signals2,
            &mut AlwaysHeldInhibitor,
            &mut reload2,
            &mut log2,
            &mut sink2,
        );
        assert_eq!(outcome2, Ok(DaemonOutcome::Cancelled));
        assert!(
            log2.events
                .iter()
                .any(|e| matches!(e, LogEvent::ConfigurationReloadFailed { .. }))
        );
        assert_eq!(*planner2.configuration(), config);
    }

    #[test]
    fn observe_sighup_reload_resets_planner_proposal_state_so_the_same_profile_is_reproposed() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry =
            FakeTelemetrySource::new([Ok(valid_sample(0, 0)), Ok(valid_sample(1, 1))]);
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation =
            FakeCancellation::new([false, false, false, false, false, false, true]);
        let mut signals = FakeSignalSource::new([None, Some(Signal::ReloadConfig)]);
        let mut reload = FakeConfigReloadReader::new([Ok(config_source(None))]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        let proposals = log
            .events
            .iter()
            .filter(|event| matches!(event, LogEvent::ThermalConfiguration { .. }))
            .count();
        assert_eq!(
            proposals, 2,
            "reload must reset tracked proposal state so the unchanged profile is proposed again"
        );
    }

    #[test]
    fn observe_recorded_trace_is_replay_valid_for_a_scripted_sequence() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let first = valid_sample(0, 0);
        let boosting = boost_triggering_sample(1, 1, &first);
        let mut telemetry = FakeTelemetrySource::new([Ok(first), Ok(boosting)]);
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation =
            FakeCancellation::new([false, false, false, false, false, false, true]);
        let mut signals = FakeSignalSource::new([None, None, None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        let records = decode(&sink);
        let mut consumer = NullDecisionConsumer;
        let replayed = crate::replay::replay_records(&records, &mut consumer, false)
            .expect("replay-valid trace");
        assert_eq!(replayed.records.len(), records.len());
    }

    #[test]
    fn observe_sink_write_failure_is_reported_and_never_silently_dropped() {
        struct FailingWriter(usize);
        impl Write for FailingWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if self.0 == 0 {
                    return Err(io::Error::from(io::ErrorKind::Other));
                }
                self.0 -= 1;
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        impl TraceSinkLifecycle for FailingWriter {}
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        // The metadata line is allowed to succeed; nothing after it is.
        let mut sink = FailingWriter(1);
        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Err(DaemonError::Sink(io::ErrorKind::Other)));
    }

    // ---- observe::run_cli (Phase 4 Slice 4.8: the framework-fand binary's
    // testable CLI seam) --------------------------------------------------

    fn identity() -> crate::platform::PlatformIdentity {
        crate::platform::PlatformIdentity {
            sys_vendor: "Framework".into(),
            product_name: "Laptop 13 (AMD Ryzen 7040Series)".into(),
            product_version: "A7".into(),
            board_vendor: "Framework".into(),
            board_name: "FRANMDCP07".into(),
            board_version: "A7".into(),
            bios_vendor: "INSYDE Corp.".into(),
            bios_version: "03.20".into(),
            ec_version: crate::platform::EcVersion::new("e0a4f2".into(), 10, "raw report".into()),
        }
    }

    fn mismatched_identity() -> crate::platform::PlatformIdentity {
        let mut value = identity();
        value.sys_vendor = "Other".into();
        value
    }

    struct NeverTelemetrySource;
    impl TelemetrySource for NeverTelemetrySource {
        fn sample(&mut self, _: SampleEpoch) -> Result<TelemetrySample, TelemetrySourceError> {
            panic!("telemetry must not be sampled before mode/usage validation succeeds")
        }
        fn reinitialize(&mut self) -> Result<(), TelemetrySourceError> {
            panic!("telemetry must not be reinitialized before mode/usage validation succeeds")
        }
    }
    struct NeverScheduleClock;
    impl ScheduleClock for NeverScheduleClock {
        fn now(&mut self) -> Result<MonotonicTime, ScheduleError> {
            panic!("clock must not be read before mode/usage validation succeeds")
        }
    }
    struct NeverSleeper;
    impl Sleeper for NeverSleeper {
        fn sleep_until(&mut self, _: MonotonicTime) -> Result<SleepOutcome, ScheduleError> {
            panic!("sleeper must not be used before mode/usage validation succeeds")
        }
    }
    struct NeverCancellation;
    impl Cancellation for NeverCancellation {
        fn is_cancelled(&mut self) -> bool {
            panic!("cancellation must not be polled before mode/usage validation succeeds")
        }
    }
    struct NeverSignalSource;
    impl SignalSource for NeverSignalSource {
        fn poll(&mut self) -> Option<Signal> {
            panic!("signals must not be polled before mode/usage validation succeeds")
        }
    }
    struct NeverConfigReloadReader;
    impl ConfigReloadReader for NeverConfigReloadReader {
        fn read(&mut self) -> io::Result<String> {
            panic!("reload reader must not be used before mode/usage validation succeeds")
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_never_touched_cli(arguments: &[&str]) -> ExitCode {
        observe::run_cli(
            arguments.to_vec(),
            |path: &str| std::fs::read_to_string(path),
            &policy(),
            || Ok(identity()),
            &mut NeverTelemetrySource,
            &mut NeverScheduleClock,
            &mut NeverSleeper,
            &mut NeverCancellation,
            &mut NeverSignalSource,
            &mut AlwaysHeldInhibitor,
            &mut NeverConfigReloadReader,
            &mut RecordingLogSink::default(),
            &mut Vec::new(),
        )
    }

    #[test]
    fn observe_cli_rejects_missing_config_flag_as_a_usage_error() {
        let code = run_never_touched_cli(&["--observe", "--foreground"]);
        assert_eq!(code, ExitCode::Usage);
    }

    #[test]
    fn observe_cli_rejects_an_unknown_flag_as_a_usage_error() {
        let code =
            run_never_touched_cli(&["--config", "cfg.toml", "--observe", "--foreground", "--wat"]);
        assert_eq!(code, ExitCode::Usage);
    }

    #[test]
    fn observe_cli_rejects_an_unknown_log_level_before_touching_runtime_seams() {
        let code = run_never_touched_cli(&[
            "--config",
            "cfg.toml",
            "--observe",
            "--foreground",
            "--log-level",
            "trace",
        ]);
        assert_eq!(code, ExitCode::Usage);
    }

    #[test]
    fn observe_cli_requires_foreground_and_reports_a_usage_error_when_absent() {
        let code = run_never_touched_cli(&["--config", "cfg.toml", "--observe"]);
        assert_eq!(code, ExitCode::Usage);
    }

    #[test]
    fn observe_cli_refuses_non_observe_mode_with_a_distinct_exit_code_and_touches_no_seam() {
        // Mutating mode is Slice 4.9's; this slice's binary refuses it with
        // a structured, distinct-from-usage exit code, and every seam is a
        // panics-if-called fake -- proving the refusal happens before any
        // daemon logic (telemetry, clock, signals, ...) ever runs.
        let code = run_never_touched_cli(&["--config", "cfg.toml", "--foreground"]);
        assert_eq!(code, ExitCode::PolicyRefusal);
        assert_ne!(code, ExitCode::Usage);
    }

    #[test]
    fn observe_cli_maps_invalid_configuration_syntax_to_the_expected_exit_code() {
        let mut output = Vec::new();
        let code = observe::run_cli(
            ["--config", "cfg.toml", "--observe", "--foreground"],
            |_: &str| Ok("not valid toml [[[".to_owned()),
            &policy(),
            || Ok(identity()),
            &mut NeverTelemetrySource,
            &mut NeverScheduleClock,
            &mut NeverSleeper,
            &mut NeverCancellation,
            &mut NeverSignalSource,
            &mut AlwaysHeldInhibitor,
            &mut NeverConfigReloadReader,
            &mut RecordingLogSink::default(),
            &mut output,
        );
        assert_eq!(code, ExitCode::InvalidConfigSyntax);
    }

    #[test]
    fn observe_cli_rejects_a_configuration_with_no_policy_table() {
        let mut output = Vec::new();
        let code = observe::run_cli(
            ["--config", "cfg.toml", "--observe", "--foreground"],
            |_: &str| Ok(config_source_without_policy()),
            &policy(),
            || Ok(identity()),
            &mut NeverTelemetrySource,
            &mut NeverScheduleClock,
            &mut NeverSleeper,
            &mut NeverCancellation,
            &mut NeverSignalSource,
            &mut AlwaysHeldInhibitor,
            &mut NeverConfigReloadReader,
            &mut RecordingLogSink::default(),
            &mut output,
        );
        assert_eq!(code, ExitCode::InvalidConfigSemantics);
    }

    #[test]
    fn observe_cli_maps_a_platform_mismatch_to_unsupported() {
        let mut output = Vec::new();
        let code = observe::run_cli(
            ["--config", "cfg.toml", "--observe", "--foreground"],
            |_: &str| Ok(config_source(None)),
            &policy(),
            || Ok(mismatched_identity()),
            &mut NeverTelemetrySource,
            &mut NeverScheduleClock,
            &mut NeverSleeper,
            &mut NeverCancellation,
            &mut NeverSignalSource,
            &mut AlwaysHeldInhibitor,
            &mut NeverConfigReloadReader,
            &mut RecordingLogSink::default(),
            &mut output,
        );
        assert_eq!(code, ExitCode::Unsupported);
    }

    #[test]
    fn observe_cli_runs_to_cancellation_without_record_and_still_logs() {
        let mut log = RecordingLogSink::default();
        let mut output = Vec::new();
        let code = observe::run_cli(
            ["--config", "cfg.toml", "--observe", "--foreground"],
            |_: &str| Ok(config_source(None)),
            &policy(),
            || Ok(identity()),
            &mut FakeTelemetrySource::new(Vec::new()),
            &mut FakeScheduleClock::new([0]),
            &mut FakeSleeper::default(),
            &mut FakeCancellation::new([true]),
            &mut FakeSignalSource::new([None]),
            &mut AlwaysHeldInhibitor,
            &mut FakeConfigReloadReader::new([]),
            &mut log,
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);
        // No --record was given; the trace sink is discarded, but logs still
        // flow (design's own "logs still flow" requirement for this slice).
        assert!(
            log.events
                .iter()
                .any(|event| matches!(event, LogEvent::PlatformVerified { .. }))
        );
    }

    #[test]
    fn observe_cli_defaults_to_event_only_logs_and_debug_restores_per_tick_decisions() {
        fn run(arguments: &[&str]) -> Vec<LogEvent> {
            let mut log = RecordingLogSink::default();
            let code = observe::run_cli(
                arguments.to_vec(),
                |_: &str| Ok(config_source(None)),
                &policy(),
                || Ok(identity()),
                &mut FakeTelemetrySource::new([Ok(valid_sample(0, 0)), Ok(valid_sample(1, 1))]),
                &mut FakeScheduleClock::new([0, 1, 2]),
                &mut FakeSleeper::default(),
                &mut FakeCancellation::new([]),
                &mut FakeSignalSource::new([None, None, Some(Signal::Terminate)]),
                &mut AlwaysHeldInhibitor,
                &mut FakeConfigReloadReader::new([]),
                &mut log,
                &mut Vec::new(),
            );
            assert_eq!(code, ExitCode::Success);
            log.events
        }

        let info = run(&["--config", "cfg.toml", "--observe", "--foreground"]);
        assert_eq!(
            info.iter()
                .filter(|event| matches!(event, LogEvent::ProfileTransition(_)))
                .count(),
            0
        );

        let debug = run(&[
            "--config",
            "cfg.toml",
            "--observe",
            "--foreground",
            "--log-level",
            "debug",
        ]);
        assert_eq!(
            debug
                .iter()
                .filter(|event| matches!(event, LogEvent::ProfileTransition(_)))
                .count(),
            2
        );
    }

    #[test]
    fn observe_cli_with_record_creates_an_owner_only_trace_file_with_content() {
        let sequence = NEXT_DAEMON_CLI_FIXTURE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "framework-fan-daemon-cli-{}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).expect("fixture directory");
        let output_path = dir.join("trace.jsonl");
        let output_arg = output_path.to_str().expect("utf8 path").to_owned();

        let mut output = Vec::new();
        let code = observe::run_cli(
            [
                "--config",
                "cfg.toml",
                "--observe",
                "--foreground",
                "--record",
                &output_arg,
            ],
            |_: &str| Ok(config_source(None)),
            &policy(),
            || Ok(identity()),
            &mut FakeTelemetrySource::new(Vec::new()),
            &mut FakeScheduleClock::new([0]),
            &mut FakeSleeper::default(),
            &mut FakeCancellation::new([true]),
            &mut FakeSignalSource::new([None]),
            &mut AlwaysHeldInhibitor,
            &mut FakeConfigReloadReader::new([]),
            &mut RecordingLogSink::default(),
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);
        let bytes = std::fs::read(&output_path).expect("trace file created");
        let records = decode(&bytes);
        assert!(matches!(records.first(), Some(TraceRecord::Metadata(_))));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&output_path)
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_file(&output_path).ok();
        std::fs::remove_dir(&dir).ok();
    }

    #[test]
    fn observe_cli_with_record_refuses_to_overwrite_an_existing_destination() {
        let sequence = NEXT_DAEMON_CLI_FIXTURE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "framework-fan-daemon-cli-{}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).expect("fixture directory");
        let output_path = dir.join("trace.jsonl");
        std::fs::write(&output_path, b"existing").expect("pre-existing file");
        let output_arg = output_path.to_str().expect("utf8 path").to_owned();

        let mut output = Vec::new();
        let code = observe::run_cli(
            [
                "--config",
                "cfg.toml",
                "--observe",
                "--foreground",
                "--record",
                &output_arg,
            ],
            |_: &str| Ok(config_source(None)),
            &policy(),
            || Ok(identity()),
            &mut NeverTelemetrySource,
            &mut NeverScheduleClock,
            &mut NeverSleeper,
            &mut NeverCancellation,
            &mut NeverSignalSource,
            &mut AlwaysHeldInhibitor,
            &mut NeverConfigReloadReader,
            &mut RecordingLogSink::default(),
            &mut output,
        );
        assert_eq!(code, ExitCode::PolicyRefusal);
        std::fs::remove_file(&output_path).ok();
        std::fs::remove_dir(&dir).ok();
    }

    #[test]
    fn observe_cli_record_rotates_to_owner_only_resume_segments_across_suspends() {
        let sequence = NEXT_DAEMON_CLI_FIXTURE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "framework-fan-daemon-cli-{}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).expect("fixture directory");
        let output_path = dir.join("trace.jsonl");
        let output_arg = output_path.to_str().expect("utf8 path").to_owned();
        let resume_1 = dir.join("trace.jsonl.resume-1");
        let resume_2 = dir.join("trace.jsonl.resume-2");

        let mut output = Vec::new();
        let code = observe::run_cli(
            [
                "--config",
                "cfg.toml",
                "--observe",
                "--foreground",
                "--record",
                &output_arg,
            ],
            |_: &str| Ok(config_source(None)),
            &policy(),
            || Ok(identity()),
            &mut FakeTelemetrySource::new([
                Ok(valid_sample(0, 0)),
                Ok(valid_sample(1, 11)),
                Ok(valid_sample(2, 12)),
            ]),
            &mut FakeScheduleClock {
                values: [
                    Ok(time(0)),
                    Ok(time(0)),
                    Ok(MonotonicTime::new(Duration::from_millis(10_500))),
                    Ok(MonotonicTime::new(Duration::from_millis(10_600))),
                    Ok(MonotonicTime::new(Duration::from_millis(20_500))),
                    Ok(MonotonicTime::new(Duration::from_millis(20_600))),
                ]
                .into(),
                order: None,
            },
            &mut FakeSleeper::default(),
            &mut FakeCancellation::new([]),
            &mut FakeSignalSource::new([
                None,
                Some(Signal::SleepEntering),
                Some(Signal::SleepLeft),
                None,
                Some(Signal::SleepEntering),
                Some(Signal::SleepLeft),
                None,
                Some(Signal::Terminate),
            ]),
            &mut AlwaysHeldInhibitor,
            &mut FakeConfigReloadReader::new([]),
            &mut RecordingLogSink::default(),
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);

        // The base file ends exactly at the first quiesced tick boundary;
        // each resume rotated to its own owner-only `.resume-N` segment
        // beginning with a fresh metadata header (each post-resume tick is
        // degraded -- fresh valid-sample dwell -- so it records no
        // proposal), keeping every segment independently replayable.
        let base = decode(&std::fs::read(&output_path).expect("base trace"));
        assert_eq!(base.len(), 4);
        assert!(matches!(base[0], TraceRecord::Metadata(_)));
        assert!(matches!(base[3], TraceRecord::ProposedAction(_)));
        for segment_path in [&resume_1, &resume_2] {
            let records = decode(&std::fs::read(segment_path).expect("resume segment"));
            assert_eq!(records.len(), 3, "{}", segment_path.display());
            assert!(matches!(records[0], TraceRecord::Metadata(_)));
            assert!(matches!(records[1], TraceRecord::Sample(_)));
            assert!(matches!(records[2], TraceRecord::Decision(_)));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(segment_path)
                    .expect("metadata")
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o777, 0o600, "{}", segment_path.display());
            }
        }

        std::fs::remove_file(&output_path).ok();
        std::fs::remove_file(&resume_1).ok();
        std::fs::remove_file(&resume_2).ok();
        std::fs::remove_dir(&dir).ok();
    }

    #[test]
    fn observe_cli_record_never_overwrites_an_existing_resume_segment() {
        let sequence = NEXT_DAEMON_CLI_FIXTURE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "framework-fan-daemon-cli-{}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).expect("fixture directory");
        let output_path = dir.join("trace.jsonl");
        let output_arg = output_path.to_str().expect("utf8 path").to_owned();
        let resume_1 = dir.join("trace.jsonl.resume-1");
        std::fs::write(&resume_1, b"existing").expect("pre-existing segment");

        let mut output = Vec::new();
        let code = observe::run_cli(
            [
                "--config",
                "cfg.toml",
                "--observe",
                "--foreground",
                "--record",
                &output_arg,
            ],
            |_: &str| Ok(config_source(None)),
            &policy(),
            || Ok(identity()),
            &mut FakeTelemetrySource::new([Ok(valid_sample(0, 0))]),
            &mut FakeScheduleClock::new([0, 0]),
            &mut FakeSleeper::default(),
            &mut FakeCancellation::new([]),
            &mut FakeSignalSource::new([
                None,
                Some(Signal::SleepEntering),
                Some(Signal::SleepLeft),
            ]),
            &mut AlwaysHeldInhibitor,
            &mut FakeConfigReloadReader::new([]),
            &mut RecordingLogSink::default(),
            &mut output,
        );
        // "Never silently overwrite or produce ambiguous trace chronology"
        // (Slice 4.5.3): a leftover segment from some earlier run is a
        // structured transport failure, not a clobber.
        assert_eq!(code, ExitCode::Transport);
        assert_eq!(
            std::fs::read(&resume_1).expect("pre-existing segment intact"),
            b"existing"
        );
        let base = decode(&std::fs::read(&output_path).expect("base trace"));
        assert_eq!(base.len(), 4);

        std::fs::remove_file(&output_path).ok();
        std::fs::remove_file(&resume_1).ok();
        std::fs::remove_dir(&dir).ok();
    }

    #[test]
    fn discard_sink_lifecycle_is_a_no_op_barrier_that_continues_in_place() {
        // The no-`--record` daemon keeps a discard sink across suspend:
        // its quiesce barrier has nothing to persist and resume never
        // rotates -- the exact production shape of the Slice 4.5.4
        // "observe without --record" first live attempt.
        let mut sink = observe::open_sink(None).expect("discard sink");
        assert!(matches!(sink.quiesce(), Ok(())));
        assert!(matches!(
            sink.begin_resume_segment(),
            Ok(ResumeSegment::Continued)
        ));
    }

    #[test]
    fn resume_segment_open_failure_surfaces_the_real_io_error_kind() {
        let sequence = NEXT_DAEMON_CLI_FIXTURE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "framework-fan-daemon-cli-{}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).expect("fixture directory");
        let output_path = dir.join("trace.jsonl");
        let mut sink =
            observe::open_sink(Some(output_path.to_str().expect("utf8 path"))).expect("file sink");

        // A rotation refused for a reason other than "segment already
        // exists" (here: the directory became unwritable) keeps its real
        // io kind, distinct from the `AlreadyExists` mapping the
        // `observe_cli_record_never_overwrites_an_existing_resume_segment`
        // test pins end to end.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500))
                .expect("read-only directory");
            let error = sink.begin_resume_segment().expect_err("open must fail");
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                .expect("restore permissions");
        }

        std::fs::remove_file(&output_path).ok();
        std::fs::remove_dir(&dir).ok();
    }

    #[test]
    fn file_reload_reader_returns_the_config_bytes_or_the_underlying_io_error() {
        let sequence = NEXT_DAEMON_CLI_FIXTURE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "framework-fan-daemon-cli-{}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).expect("fixture directory");
        let config_path = dir.join("config.toml");
        std::fs::write(&config_path, "contents\n").expect("config file");

        let mut reader = observe::FileReloadReader {
            path: config_path.to_str().expect("utf8 path").to_owned(),
        };
        assert_eq!(reader.read().expect("existing file"), "contents\n");

        std::fs::remove_file(&config_path).expect("remove config");
        assert_eq!(
            reader.read().expect_err("missing file").kind(),
            io::ErrorKind::NotFound
        );
        std::fs::remove_dir(&dir).ok();
    }

    static NEXT_DAEMON_CLI_FIXTURE: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);

    // ---- render_log_event: shared human-text log formatter ---------------

    #[test]
    fn render_log_event_reuses_the_shared_explain_formatter_for_profile_transitions() {
        let trace_decision = crate::trace::TraceDecision {
            context: context_for(&configuration(None)),
            monotonic_ns: 5_000_000_000,
            previous_state: "responsive".to_owned(),
            next_state: "boost".to_owned(),
            desired_profile: "boost".to_owned(),
            reason: "entering boost (cpu 40% >= threshold 20%; rise not triggered)".to_owned(),
        };
        let rendered =
            observe::render_log_event(&LogEvent::ProfileTransition(trace_decision.clone()));
        let expected = crate::explain::explain_recorded_decision(&trace_decision)
            .to_string()
            .trim_end_matches('\n')
            .to_owned();
        assert_eq!(rendered, expected);
    }

    #[test]
    fn render_log_event_covers_every_variant_with_nonempty_text() {
        let events = [
            LogEvent::PlatformVerified {
                platform: platform_fingerprint(),
            },
            LogEvent::BaselineCaptureReference {
                baseline_profile_name: "responsive".to_owned(),
            },
            LogEvent::ThermalConfiguration {
                current_profile_name: None,
                proposed_profile_name: "boost".to_owned(),
            },
            LogEvent::ReadbackVerification {
                profile_name: "boost".to_owned(),
                outcome: ReadbackOutcomeLog::Applied,
            },
            LogEvent::Degraded { issue_count: 2 },
            LogEvent::Recovered,
            LogEvent::ConfigurationReloadSucceeded {
                digest: "fnv1a64:0000000000000001".to_owned(),
            },
            LogEvent::ConfigurationReloadFailed {
                detail: "bad config".to_owned(),
            },
            LogEvent::MutationLockLost,
            LogEvent::SleepQuiesced,
            LogEvent::SleepResumed,
            LogEvent::GracefulShutdown {
                reason: ShutdownReasonLog::Cancelled,
                action: StopAction::ObserveWriteFree,
            },
            LogEvent::GracefulShutdown {
                reason: ShutdownReasonLog::Terminated,
                action: StopAction::SuspendedSuppressed,
            },
        ];
        for event in events {
            let rendered = observe::render_log_event(&event);
            assert!(!rendered.is_empty(), "{event:?}");
            assert!(!rendered.contains('\0'), "{event:?}");
        }
    }

    // ---- mutating mode --------------------------------------------------

    fn kelvin_c(value: i32) -> Kelvin {
        Kelvin::from(Celsius::new(value).expect("fixture value is valid"))
    }

    fn diff(sensor: u32, previous: (i32, i32), candidate: (i32, i32)) -> CandidateDiff {
        let sensor = SensorIndex::new(sensor).expect("fixture sensor");
        let safety = crate::ec::protocol::ThermalSafetyThresholds::new(
            [kelvin_c(96), kelvin_c(101), kelvin_c(105)],
            [kelvin_c(90), kelvin_c(95), kelvin_c(100)],
        )
        .expect("fixture safety thresholds are valid");
        let original = crate::ec::protocol::ThermalConfig::new(
            safety,
            kelvin_c(previous.0),
            kelvin_c(previous.1),
        )
        .expect("fixture original config is valid");
        let candidate = crate::ec::protocol::ThermalConfig::new(
            safety,
            kelvin_c(candidate.0),
            kelvin_c(candidate.1),
        )
        .expect("fixture candidate config is valid");
        CandidateDiff::for_restore(sensor, original, candidate)
    }

    // ---- Phase 4 Slice 4.9: fake-EC-backed mutating executor ------------
    //
    // Every test above this point drives `MutatingPlanner`/`mutating::run_daemon`
    // through `FakeActionExecutor`, a pure stand-in with no EC awareness at
    // all -- it proves the planner's *own* logic (suppression, refusal
    // categorization, reload) but never exercises the real EC-mapping code
    // `LinuxActionExecutor` delegates to. `FakeEcBackedExecutor` below wraps
    // `crate::action::mutating::ActionExecutorCore` (the always-compiled
    // core that type delegates to -- see its own doc comment in
    // `src/action.rs`) over a real `crate::ec::fake::FakeEcTransport` and a
    // real, temp-dir-acquired `crate::lock::LockGuard`, so the tests below
    // prove the real mapping/safety/lock-sharing logic end to end.

    fn ec_sensor(value: u32) -> SensorIndex {
        SensorIndex::new(value).expect("fixture sensor")
    }

    fn ec_thermal_config(fan_off: i32, fan_max: i32) -> crate::ec::protocol::ThermalConfig {
        let safety = crate::ec::protocol::ThermalSafetyThresholds::new(
            [kelvin_c(96), kelvin_c(101), kelvin_c(105)],
            [kelvin_c(90), kelvin_c(95), kelvin_c(100)],
        )
        .expect("fixture safety thresholds are valid");
        crate::ec::protocol::ThermalConfig::new(safety, kelvin_c(fan_off), kelvin_c(fan_max))
            .expect("fixture configuration is valid")
    }

    /// A fresh fake with every supported sensor initialized; sensor 3 (the
    /// `apu` sensor `configuration`'s `responsive`/`boost` profiles target)
    /// uses `apu_fan_off`/`apu_fan_max`.
    fn mutating_fake_ec_with_apu(
        apu_fan_off: i32,
        apu_fan_max: i32,
    ) -> crate::ec::fake::FakeEcTransport {
        crate::ec::fake::FakeEcTransport::try_new([
            (ec_sensor(0), ec_thermal_config(41, 90)),
            (ec_sensor(1), ec_thermal_config(42, 91)),
            (ec_sensor(2), ec_thermal_config(128, 128)),
            (ec_sensor(3), ec_thermal_config(apu_fan_off, apu_fan_max)),
        ])
        .expect("fixture sensors are unique")
    }

    fn ec_set_count(fake: &crate::ec::fake::FakeEcTransport) -> usize {
        fake.journal()
            .iter()
            .filter(|command| command.command_id() == 0x0050)
            .count()
    }

    fn ec_auto_control_count(fake: &crate::ec::fake::FakeEcTransport) -> usize {
        fake.journal()
            .iter()
            .filter(|command| command.command_id() == 0x0052)
            .count()
    }

    struct DaemonTransactionHost;

    impl crate::transaction::TransactionHost for DaemonTransactionHost {
        fn read_identity(
            &mut self,
        ) -> Result<crate::platform::PlatformIdentity, crate::host::IdentityError> {
            Ok(identity())
        }

        fn read_telemetry(
            &mut self,
            epoch: SampleEpoch,
        ) -> Result<HwmonSample, crate::hwmon::HwmonError> {
            Ok(hwmon_sample(epoch, "60000\n"))
        }
    }

    /// A real temporary runtime directory, mirroring
    /// `crate::lock::tests::RuntimeFixture`/`crate::transaction::tests::RuntimeFixture`
    /// -- this module's own small copy of the same established fixture
    /// precedent (every module that needs one keeps its own, per this
    /// module's already-established "duplicated scheduler arithmetic"/
    /// production-adapter precedent).
    struct DaemonRuntimeFixture(PathBuf);

    impl DaemonRuntimeFixture {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "framework-fan-daemon-{}-{sequence}",
                std::process::id()
            ));
            std::fs::create_dir(&path).expect("unique temp directory");
            Self(path)
        }

        fn root(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for DaemonRuntimeFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mutating_seed_baseline(runtime_dir: &Path, fake: &crate::ec::fake::FakeEcTransport) {
        let sensors = [
            fake.configuration(ec_sensor(0)).unwrap(),
            fake.configuration(ec_sensor(1)).unwrap(),
            fake.configuration(ec_sensor(2)).unwrap(),
            fake.configuration(ec_sensor(3)).unwrap(),
        ];
        let fingerprint = crate::platform::SUPPORTED_PLATFORM
            .match_identity(&identity())
            .expect("fixture identity is supported");
        crate::snapshot::capture_original_snapshot(runtime_dir, &fingerprint, sensors, || {
            1_700_000_000
        })
        .expect("fixture baseline capture succeeds");
    }

    /// Wraps `crate::action::mutating::ActionExecutorCore` over a borrowed
    /// `crate::ec::fake::FakeEcTransport` and a real, temp-dir-acquired
    /// `crate::lock::LockGuard`, implementing [`ActionExecutor`] so it can
    /// be driven through [`MutatingPlanner`]/`mutating::run_daemon` exactly
    /// like [`FakeActionExecutor`], but with the real EC-mapping logic
    /// underneath.
    struct FakeEcBackedExecutor<'a> {
        core: action::mutating::ActionExecutorCore<
            crate::ec::TransportThermalEc<'a, crate::ec::fake::FakeEcTransport>,
            DaemonTransactionHost,
        >,
        guard: crate::lock::LockGuard,
    }

    impl<'a> FakeEcBackedExecutor<'a> {
        fn new(
            fake: &'a mut crate::ec::fake::FakeEcTransport,
            runtime_dir: PathBuf,
            configuration: Configuration,
            guard: crate::lock::LockGuard,
        ) -> Self {
            Self {
                core: action::mutating::ActionExecutorCore::new(
                    crate::ec::TransportThermalEc::new(fake),
                    DaemonTransactionHost,
                    runtime_dir,
                    configuration,
                    policy(),
                ),
                guard,
            }
        }
    }

    impl ActionExecutor for FakeEcBackedExecutor<'_> {
        fn apply(
            &mut self,
            profile_name: &str,
            epoch: SampleEpoch,
        ) -> action::mutating::ExecutorOutcome {
            self.core.apply_with_lock(&self.guard, profile_name, epoch)
        }
    }

    /// Runs `config`'s real reducer one tick forward from `state` against
    /// `sample`, mirroring exactly what `run_loop`'s own tick does
    /// (`PolicyInput::from_telemetry_sample` + `policy::step`) -- so these
    /// tests exercise genuine reducer-produced `Decision`s, not hand-typed
    /// stand-ins, matching `action::mutating::tests::degraded_decision_from_the_real_reducer_never_reaches_the_executor`'s
    /// established "prove it through the real reducer" precedent.
    fn step_real_decision(
        config: &Configuration,
        state: PolicyState,
        sample: &TelemetrySample,
    ) -> Decision {
        let policy_config = config.policy().expect("fixture configuration has [policy]");
        policy::step(
            policy_config,
            &state,
            &PolicyInput::from_telemetry_sample(sample),
        )
    }

    #[test]
    fn mutating_initial_profile_apply_on_startup_asserts_automatic_fan_control_via_fake_ec() {
        // The fake starts drifted from the configured baseline
        // ("responsive", 55/85 °C), so the very first tick's apply is a
        // real SET (not the idempotent no-op path, which never asserts
        // automatic fan control -- see `crate::transaction::apply_profile`'s
        // own doc comment).
        let config = configuration(None);
        let context = context_for(&config);
        let runtime = DaemonRuntimeFixture::new();
        let mut fake = mutating_fake_ec_with_apu(60, 90);
        let guard = crate::lock::acquire_lock(runtime.root()).expect("acquire fixture lock");
        let executor = FakeEcBackedExecutor::new(
            &mut fake,
            runtime.root().to_path_buf(),
            config.clone(),
            guard,
        );
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped);
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, true]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();

        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert_eq!(
            fake.configuration(ec_sensor(3)),
            Some(ec_thermal_config(55, 85)),
            "the configured baseline profile was applied"
        );
        assert_eq!(ec_set_count(&fake), 1);
        assert_eq!(
            ec_auto_control_count(&fake),
            1,
            "automatic fan control must be asserted after the verified apply"
        );
    }

    /// Phase 4 Slice 4.9's aggressiveness/safety invariant proof at the
    /// *daemon-path composition* level: design §5 invariants 3-6 (the six
    /// safety fields preserved byte-for-byte, only `temp_fan_off`/
    /// `temp_fan_max` ever change) and design §14/§15's "dynamic profiles
    /// only as aggressive as, or more aggressive than, baseline" bound are
    /// each already exhaustively proven, once, by
    /// `crate::thermal::validate_candidate`'s own property/grid suite
    /// (`src/thermal.rs`) and `crate::config`'s `ProfilePolicy` bounds
    /// validation (`src/config.rs`) -- neither is re-derived or re-proven
    /// here. This test's own job is narrower and different: proving that
    /// the *daemon's* composition (`MutatingPlanner` ->
    /// `crate::action::mutating::ActionExecutorCore` ->
    /// `crate::transaction::apply_profile_with_lock`) actually *routes*
    /// every mutating-mode `SET` through that already-proven validator
    /// rather than bypassing it -- the sibling-sensor and safety-field
    /// equality assertions below are the observable, EC-level evidence that
    /// no shortcut exists on this path.
    #[test]
    fn mutating_transitions_responsive_boost_responsive_produce_the_expected_set_sequence_with_only_sensor_3_changing()
     {
        let config = configuration(None);
        let runtime = DaemonRuntimeFixture::new();
        let mut fake = mutating_fake_ec_with_apu(55, 85); // already at the responsive baseline
        mutating_seed_baseline(runtime.root(), &fake);
        let siblings_before = [
            fake.configuration(ec_sensor(0)).unwrap(),
            fake.configuration(ec_sensor(1)).unwrap(),
            fake.configuration(ec_sensor(2)).unwrap(),
        ];
        let guard = crate::lock::acquire_lock(runtime.root()).expect("acquire fixture lock");
        let executor = FakeEcBackedExecutor::new(
            &mut fake,
            runtime.root().to_path_buf(),
            config.clone(),
            guard,
        );
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();

        let mut state = PolicyState::initial();
        let sample0 = valid_sample(0, 0);
        let responsive_first = step_real_decision(&config, state, &sample0);
        state = responsive_first.next_state;
        let (_, outcome0) = planner.plan(&responsive_first, SampleEpoch::new(0), false);
        assert!(matches!(
            outcome0,
            Some(action::mutating::ExecutorOutcome::NoOpAlreadyMatching(_))
        ));

        let sample1 = boost_triggering_sample(1, 1, &sample0);
        let entering_boost = step_real_decision(&config, state, &sample1);
        assert_eq!(
            entering_boost.disposition,
            crate::policy::WriteDisposition::DesiredProfile("boost".to_owned())
        );
        let (_, outcome1) = planner.plan(&entering_boost, SampleEpoch::new(1), false);
        let Some(action::mutating::ExecutorOutcome::Applied(entering_diff)) = outcome1 else {
            panic!("expected an applied boost-entry diff, got {outcome1:?}");
        };
        assert_eq!(entering_diff.candidate(), ec_thermal_config(50, 80));

        // A hand-built "return to responsive" decision -- this test's own
        // job is proving the EC command sequence for a transition, not
        // re-deriving the reducer's exact boost-exit dwell/timing
        // arithmetic (already exhaustively covered by `src/policy.rs`'s own
        // suite).
        let exiting_boost = Decision {
            next_state: PolicyState::initial(),
            disposition: crate::policy::WriteDisposition::DesiredProfile("responsive".to_owned()),
            reason: crate::policy::Reason::RemainingResponsive,
        };
        let (_, outcome2) = planner.plan(&exiting_boost, SampleEpoch::new(2), false);
        assert!(matches!(
            outcome2,
            Some(action::mutating::ExecutorOutcome::Applied(_))
        ));

        assert_eq!(
            fake.configuration(ec_sensor(3)),
            Some(ec_thermal_config(55, 85)),
            "back to the responsive baseline"
        );
        // Only sensor 3 (the `apu` sensor every profile targets) ever
        // changed; every sibling sensor's stored configuration -- including
        // its own three safety fields -- is byte-identical to before any
        // tick ran.
        assert_eq!(fake.configuration(ec_sensor(0)), Some(siblings_before[0]));
        assert_eq!(fake.configuration(ec_sensor(1)), Some(siblings_before[1]));
        assert_eq!(fake.configuration(ec_sensor(2)), Some(siblings_before[2]));

        // Exactly two `SET`s (boost entry, responsive exit; the first tick
        // was an idempotent no-op) and two automatic-fan-control
        // reassertions, one per verified `SET`.
        assert_eq!(ec_set_count(&fake), 2);
        assert_eq!(ec_auto_control_count(&fake), 2);
    }

    #[test]
    fn mutating_degraded_suppression_produces_no_further_ec_commands_until_recovery_via_fake_ec() {
        let config = configuration(None);
        let runtime = DaemonRuntimeFixture::new();
        let mut fake = mutating_fake_ec_with_apu(55, 85);
        mutating_seed_baseline(runtime.root(), &fake);
        let guard = crate::lock::acquire_lock(runtime.root()).expect("acquire fixture lock");
        let executor = FakeEcBackedExecutor::new(
            &mut fake,
            runtime.root().to_path_buf(),
            config.clone(),
            guard,
        );
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();

        let mut state = PolicyState::initial();
        let valid0 = valid_sample(0, 0);
        let responsive = step_real_decision(&config, state, &valid0);
        state = responsive.next_state;
        let (_, confirmed) = planner.plan(&responsive, SampleEpoch::new(0), false);
        assert!(matches!(
            confirmed,
            Some(action::mutating::ExecutorOutcome::NoOpAlreadyMatching(_))
        ));
        // The already-baselined fake is unchanged, so this first tick is an
        // idempotent no-op: exactly one EC command (the live `GET`; see
        // `crate::transaction::apply_profile`'s own doc comment -- a no-op
        // reads but never writes or reasserts automatic control).
        let commands_before_degraded = 1;

        // Several consecutive invalid samples: the real reducer enters and
        // remains in `Degraded` (`WriteDisposition::NoWrite`), and no tick
        // reaches the executor at all -- the fake's command journal must
        // stay exactly where it was.
        for epoch in 1..=3u64 {
            let invalid = invalid_sample(epoch);
            let degraded = step_real_decision(&config, state, &invalid);
            state = degraded.next_state;
            assert_eq!(
                degraded.disposition,
                crate::policy::WriteDisposition::NoWrite,
                "epoch {epoch}: an invalid sample must produce a write-free decision"
            );
            let (taken, outcome) = planner.plan(&degraded, SampleEpoch::new(epoch), false);
            assert_eq!(taken, PlannedAction::NoAction);
            assert_eq!(outcome, None);
        }

        // Recovery: enough consecutive valid samples bring the reducer back
        // to `Responsive`, and since the confirmed profile is unchanged
        // ("responsive" was already confirmed above), the planner still
        // does not call the executor again -- consistent with `crate::action`'s
        // own "does not rewrite the same profile every second" precedent.
        let mut recovered = None;
        for epoch in 4..=6u64 {
            let valid = valid_sample(epoch, epoch);
            let decision = step_real_decision(&config, state, &valid);
            state = decision.next_state;
            let (taken, outcome) = planner.plan(&decision, SampleEpoch::new(epoch), false);
            if matches!(state, PolicyState::Responsive) {
                recovered = Some((taken, outcome));
                break;
            }
        }
        let (recovered_taken, recovered_outcome) =
            recovered.expect("fixture policy config recovers within 3 consecutive valid samples");
        assert_eq!(recovered_taken, PlannedAction::NoAction);
        assert_eq!(recovered_outcome, None);
        assert_eq!(
            fake.journal().len(),
            commands_before_degraded,
            "recovery to the already-confirmed profile issues no EC command either"
        );
    }

    #[test]
    fn mutating_ambiguous_outcome_latches_suppression_with_exactly_one_set_attempt_via_fake_ec() {
        let config = configuration(None);
        let runtime = DaemonRuntimeFixture::new();
        let mut fake = mutating_fake_ec_with_apu(55, 85);
        mutating_seed_baseline(runtime.root(), &fake);
        // GET(target) and `SET` both pass through with their real bytes;
        // the verifying readback `GET` fails -- mirroring
        // `transaction::tests::apply_is_ambiguous_when_the_readback_fails`.
        fake.queue_response(ec_thermal_config(55, 85).encode_get_response());
        fake.queue_response(Vec::new());
        fake.queue_syscall_failure(crate::ec::SyscallFailure {
            operation: crate::ec::SyscallOperation::Command,
            raw_os_error: Some(5),
        });
        let guard = crate::lock::acquire_lock(runtime.root()).expect("acquire fixture lock");
        let executor = FakeEcBackedExecutor::new(
            &mut fake,
            runtime.root().to_path_buf(),
            config.clone(),
            guard,
        );
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();

        let boost = Decision {
            next_state: PolicyState::initial(),
            disposition: crate::policy::WriteDisposition::DesiredProfile("boost".to_owned()),
            reason: crate::policy::Reason::RemainingResponsive,
        };
        let (taken1, outcome1) = planner.plan(&boost, SampleEpoch::new(0), false);
        assert!(matches!(taken1, PlannedAction::ApplyProfile { .. }));
        assert!(matches!(
            outcome1,
            Some(action::mutating::ExecutorOutcome::Ambiguous(_))
        ));

        // The identical decision does not retry automatically -- the
        // suppression latch this module's own doc comment documents for
        // `ExecutorOutcome::Ambiguous`.
        let (taken2, outcome2) = planner.plan(&boost, SampleEpoch::new(1), false);
        assert_eq!(taken2, PlannedAction::NoAction);
        assert_eq!(outcome2, None);

        assert_eq!(
            ec_set_count(&fake),
            1,
            "no blind retry after an ambiguous outcome"
        );
    }

    #[test]
    fn mutating_readback_drift_then_repair_through_a_verifying_call_via_fake_ec() {
        let config = configuration(None);
        let runtime = DaemonRuntimeFixture::new();
        let mut fake = mutating_fake_ec_with_apu(55, 85);
        mutating_seed_baseline(runtime.root(), &fake);
        let guard = crate::lock::acquire_lock(runtime.root()).expect("acquire fixture lock");
        let executor = FakeEcBackedExecutor::new(
            &mut fake,
            runtime.root().to_path_buf(),
            config.clone(),
            guard,
        );
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();

        let boost = Decision {
            next_state: PolicyState::initial(),
            disposition: crate::policy::WriteDisposition::DesiredProfile("boost".to_owned()),
            reason: crate::policy::Reason::RemainingResponsive,
        };
        let (_, first) = planner.plan(&boost, SampleEpoch::new(0), false);
        assert!(matches!(
            first,
            Some(action::mutating::ExecutorOutcome::Applied(_))
        ));

        // Identical decision, no verification requested: no call at all
        // (proven directly by `taken`/`outcome`), so external drift is not
        // yet caught.
        let (unverified_taken, unverified_outcome) =
            planner.plan(&boost, SampleEpoch::new(1), false);
        assert_eq!(unverified_taken, PlannedAction::NoAction);
        assert_eq!(unverified_outcome, None);

        // Identical decision, verification requested: `apply_profile_with_lock`'s
        // own live `GET` finds the live value already matches -- an
        // ordinary `NoOp`, not a repair, since nothing actually drifted
        // yet. Confirms `verify_drift: true` genuinely reaches the real EC
        // through this executor.
        let (verify_taken, verify_outcome) = planner.plan(&boost, SampleEpoch::new(2), true);
        assert_eq!(
            verify_taken,
            PlannedAction::ApplyProfile {
                profile_name: "boost".to_owned()
            }
        );
        assert!(matches!(
            verify_outcome,
            Some(action::mutating::ExecutorOutcome::NoOpAlreadyMatching(_))
        ));
        assert_eq!(
            ec_set_count(&fake),
            1,
            "a verifying call against undrifted live state issues no new SET"
        );
    }

    #[test]
    fn mutating_graceful_baseline_stop_applies_the_baseline_through_the_real_ec_and_asserts_automatic_control()
     {
        let config = configuration(Some("baseline"));
        let context = context_for(&config);
        let runtime = DaemonRuntimeFixture::new();
        let mut fake = mutating_fake_ec_with_apu(55, 85); // already at the responsive baseline
        mutating_seed_baseline(runtime.root(), &fake);
        let guard = crate::lock::acquire_lock(runtime.root()).expect("acquire fixture lock");
        let executor = FakeEcBackedExecutor::new(
            &mut fake,
            runtime.root().to_path_buf(),
            config.clone(),
            guard,
        );
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped);
        let first = valid_sample(0, 0);
        let boosting = boost_triggering_sample(1, 1, &first);
        let mut telemetry = FakeTelemetrySource::new([Ok(first), Ok(boosting)]);
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation =
            FakeCancellation::new([false, false, false, false, false, false, false]);
        let mut signals = FakeSignalSource::new([None, None, Some(Signal::Terminate)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();

        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));
        assert!(matches!(
            log.events.last(),
            Some(LogEvent::GracefulShutdown {
                action: StopAction::Executed(ReadbackOutcomeLog::Applied),
                reason: ShutdownReasonLog::Terminated,
            })
        ));

        // Tick 1 (responsive, already matching): no-op, no SET/AUTO.
        // Tick 2 (boost, triggered by the load sample): SET + AUTO.
        // Stop (baseline behavior): SET back to responsive + AUTO.
        assert_eq!(
            fake.configuration(ec_sensor(3)),
            Some(ec_thermal_config(55, 85)),
            "the final live configuration is exactly the configured baseline"
        );
        assert_eq!(ec_set_count(&fake), 2);
        assert_eq!(
            ec_auto_control_count(&fake),
            2,
            "automatic fan control reasserted after both the boost apply and the baseline stop"
        );
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "two full daemon runs (run 1 captures/applies, run 2 must not overwrite) \
                  against the same runtime directory, matching this module's own established \
                  test-verbosity style for an exhaustive fake-harness sequence rather than a \
                  refactor-worthy control-flow problem"
    )]
    fn mutating_restart_cannot_overwrite_the_boot_scoped_original_snapshot() {
        let config = configuration(None);
        let context = context_for(&config);
        let runtime = DaemonRuntimeFixture::new();
        let snapshot_path = runtime
            .root()
            .join(crate::snapshot::SNAPSHOT_DIR_NAME)
            .join(crate::snapshot::SNAPSHOT_FILE_NAME);

        // "Run 1": the fake starts drifted from the baseline, so the first
        // (and only) tick captures the boot-scoped original snapshot and
        // applies the baseline.
        {
            let mut fake = mutating_fake_ec_with_apu(60, 90);
            let guard = crate::lock::acquire_lock(runtime.root()).expect("run 1 acquires the lock");
            let executor = FakeEcBackedExecutor::new(
                &mut fake,
                runtime.root().to_path_buf(),
                config.clone(),
                guard,
            );
            let mut planner = MutatingPlanner::new(&config, executor).unwrap();
            let dropped = Rc::new(RefCell::new(false));
            let lock = FakeMutationLock::acquires_ok(dropped);
            let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
            let mut clock = FakeScheduleClock::new([0, 1]);
            let mut sleeper = FakeSleeper::default();
            let mut cancellation = FakeCancellation::new([false, false, false, true]);
            let mut signals = FakeSignalSource::new([None]);
            let mut reload = FakeConfigReloadReader::new([]);
            let mut log = RecordingLogSink::default();
            let mut sink = Vec::new();
            let outcome = mutating::run_daemon(
                context.clone(),
                &mut planner,
                &policy(),
                lock,
                &mut telemetry,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                &mut signals,
                &mut AlwaysHeldInhibitor,
                &mut reload,
                &mut log,
                &mut sink,
            );
            assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
            assert_eq!(
                fake.configuration(ec_sensor(3)),
                Some(ec_thermal_config(55, 85))
            );
        }
        assert!(snapshot_path.exists(), "run 1 captured the baseline");
        let bytes_after_run_1 = std::fs::read(&snapshot_path).expect("read captured snapshot");
        let loaded_after_run_1 = crate::snapshot::load_original_snapshot(runtime.root())
            .expect("run 1's snapshot loads back");
        assert_eq!(
            loaded_after_run_1.sensors()[3],
            ec_thermal_config(60, 90),
            "run 1's snapshot records the pre-apply (drifted) original, not the baseline it applied"
        );

        // "Run 2": a second, independent daemon invocation (a fresh
        // `FakeEcTransport`, standing in for the process having restarted)
        // against the *same* runtime directory. The fake starts at a third,
        // still-different state, simulating live EC state the previous run
        // left behind (its own applied baseline) diverging from what a real
        // restart might observe -- irrelevant to this test's own claim,
        // which is about the *snapshot file*, not live EC continuity.
        {
            let mut fake = mutating_fake_ec_with_apu(70, 95);
            let guard = crate::lock::acquire_lock(runtime.root()).expect("run 2 acquires the lock");
            let executor = FakeEcBackedExecutor::new(
                &mut fake,
                runtime.root().to_path_buf(),
                config.clone(),
                guard,
            );
            let mut planner = MutatingPlanner::new(&config, executor).unwrap();
            let dropped = Rc::new(RefCell::new(false));
            let lock = FakeMutationLock::acquires_ok(dropped);
            let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
            let mut clock = FakeScheduleClock::new([0, 1]);
            let mut sleeper = FakeSleeper::default();
            let mut cancellation = FakeCancellation::new([false, false, false, true]);
            let mut signals = FakeSignalSource::new([None]);
            let mut reload = FakeConfigReloadReader::new([]);
            let mut log = RecordingLogSink::default();
            let mut sink = Vec::new();
            let outcome = mutating::run_daemon(
                context,
                &mut planner,
                &policy(),
                lock,
                &mut telemetry,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                &mut signals,
                &mut AlwaysHeldInhibitor,
                &mut reload,
                &mut log,
                &mut sink,
            );
            assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
            assert_eq!(
                fake.configuration(ec_sensor(3)),
                Some(ec_thermal_config(55, 85)),
                "run 2 still applies the baseline"
            );
        }

        let bytes_after_run_2 = std::fs::read(&snapshot_path).expect("snapshot still present");
        assert_eq!(
            bytes_after_run_2, bytes_after_run_1,
            "run 2 must not overwrite run 1's boot-scoped original snapshot"
        );
        let loaded_after_run_2 = crate::snapshot::load_original_snapshot(runtime.root())
            .expect("snapshot still loads back after run 2");
        assert_eq!(
            loaded_after_run_2.sensors()[3],
            ec_thermal_config(60, 90),
            "the recovery reference is still run 1's original (60/90), never run 2's (70/95)"
        );
    }

    #[test]
    fn mutating_lock_acquire_failure_is_a_structured_startup_refusal_with_no_writes() {
        let config = configuration(Some("baseline"));
        let context = context_for(&config);
        let mut planner = MutatingPlanner::new(&config, FakeActionExecutor::new()).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::fails_to_acquire(
            crate::lock::LockError::Contended {
                holder_pid: Some(42),
            },
            dropped.clone(),
        );
        let mut telemetry = FakeTelemetrySource::new([]);
        let mut clock = FakeScheduleClock::new([]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert!(matches!(outcome, Err(DaemonError::LockAcquire(_))));
        assert!(sink.is_empty());
        assert!(log.events.is_empty());
        assert_eq!(telemetry.epochs.len(), 0);
        assert!(
            *dropped.borrow(),
            "lock must be released (RAII) even when acquisition itself failed"
        );
    }

    #[test]
    fn mutating_start_acquires_lock_logs_baseline_reference_and_releases_lock_on_return() {
        let config = configuration(Some("baseline"));
        let context = context_for(&config);
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped.clone());
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, true]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert!(matches!(
            log.events.first(),
            Some(LogEvent::PlatformVerified { .. })
        ));
        match log.events.get(1) {
            Some(LogEvent::BaselineCaptureReference {
                baseline_profile_name,
            }) => {
                assert_eq!(baseline_profile_name.as_str(), "responsive");
            }
            other => panic!("expected BaselineCaptureReference second: {other:?}"),
        }
        assert!(log.events.iter().any(|event| matches!(
            event,
            LogEvent::ReadbackVerification {
                outcome: ReadbackOutcomeLog::Applied,
                ..
            }
        )));
        assert!(
            *dropped.borrow(),
            "lock must be released after the loop ends"
        );
        let records = decode(&sink);
        assert!(
            records
                .iter()
                .any(|record| matches!(record, TraceRecord::CompletedAction(_)))
        );
    }

    /// Action/executor errors (design §14/`crate::action`'s own refusal
    /// taxonomy): the planner already returns the typed outcome; this
    /// runtime only logs+records it and keeps looping (4.6's suppression
    /// rules govern whether/when a retry happens, unchanged here).
    #[test]
    fn mutating_readback_verification_reflects_refused_and_ambiguous_executor_outcomes() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Refused(RefusalKind {
            category: RefusalCategory::Transient,
            detail: "candidate rejected".to_owned(),
        }));
        executor.queue(ExecutorOutcome::Ambiguous("readback failed".to_owned()));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped);
        let first = valid_sample(0, 0);
        let boosting = boost_triggering_sample(1, 1, &first);
        let mut telemetry = FakeTelemetrySource::new([Ok(first), Ok(boosting)]);
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation =
            FakeCancellation::new([false, false, false, false, false, false, true]);
        let mut signals = FakeSignalSource::new([None, None, None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        let outcomes: Vec<&ReadbackOutcomeLog> = log
            .events
            .iter()
            .filter_map(|event| match event {
                LogEvent::ReadbackVerification { outcome, .. } => Some(outcome),
                _ => None,
            })
            .collect();
        assert_eq!(outcomes.len(), 2);
        assert!(matches!(outcomes[0], ReadbackOutcomeLog::Refused { .. }));
        assert!(matches!(outcomes[1], ReadbackOutcomeLog::Ambiguous { .. }));
        // Neither a refusal nor an ambiguous outcome carries a `CandidateDiff`,
        // so neither produces a `TraceRecord::CompletedAction` -- only the
        // `ProposedAction` each tick's proposal still recorded.
        let records = decode(&sink);
        assert!(
            !records
                .iter()
                .any(|record| matches!(record, TraceRecord::CompletedAction(_)))
        );
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record, TraceRecord::ProposedAction(_)))
                .count(),
            2
        );
    }

    /// Reviewer finding (Phase 4 consolidated review, trace-fidelity,
    /// minor): `current_profile_name` must not advance past a `boost` apply
    /// attempt the executor refused -- mirroring `MutatingPlanner`'s own
    /// `last_confirmed_profile`, which correctly stays put on exactly the
    /// outcomes `ExecutorOutcome::confirms_profile` rejects. Scenario: tick
    /// 1 confirms `responsive` (the baseline) applied; tick 2's `boost`
    /// apply is refused (transient), so the EC is still at `responsive`;
    /// tick 3's decision still desires `boost` (`minimum_boost_seconds`
    /// hasn't elapsed) and the planner retries the executor since `boost`
    /// was never confirmed -- but *before* that retry, this tick's own
    /// `ProposedAction` record's documentary "previous" endpoints must
    /// still reflect `responsive`, not the never-applied `boost` profile.
    #[test]
    fn mutating_proposed_action_previous_endpoints_do_not_advance_past_a_refused_apply() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        executor.queue(ExecutorOutcome::Refused(RefusalKind {
            category: RefusalCategory::Transient,
            detail: "candidate rejected".to_owned(),
        }));
        executor.queue(ExecutorOutcome::Refused(RefusalKind {
            category: RefusalCategory::Transient,
            detail: "candidate rejected".to_owned(),
        }));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped);
        let first = valid_sample(0, 0);
        let boosting = boost_triggering_sample(1, 1, &first);
        let still_boosting = boost_triggering_sample(2, 2, &boosting);
        let mut telemetry = FakeTelemetrySource::new([Ok(first), Ok(boosting), Ok(still_boosting)]);
        let mut clock = FakeScheduleClock::new([0, 1, 2, 3]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([
            false, false, false, false, false, false, false, false, false, true,
        ]);
        let mut signals = FakeSignalSource::new([None, None, None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        let records = decode(&sink);
        let proposed: Vec<_> = records
            .iter()
            .filter_map(|record| match record {
                TraceRecord::ProposedAction(action) => Some(action),
                _ => None,
            })
            .collect();
        assert_eq!(
            proposed.len(),
            3,
            "one proposal per tick: responsive confirmed, then boost refused twice"
        );
        assert_eq!(
            proposed[2].previous_fan_off_kelvin,
            kelvin_c(55).get(),
            "boost was refused on tick 2, never confirmed applied -- tick \
             3's documentary previous endpoints must still be responsive's \
             (the baseline), not the never-applied boost profile's"
        );
        assert_eq!(proposed[2].previous_fan_max_kelvin, kelvin_c(85).get());
    }

    #[test]
    fn mutating_lock_loss_mid_run_suppresses_further_applies_and_continues_observing() {
        let config = configuration(Some("baseline"));
        let context = context_for(&config);
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped.clone()).with_loss([false, true]);
        let first = valid_sample(0, 0);
        let boosting = boost_triggering_sample(1, 1, &first);
        let mut telemetry = FakeTelemetrySource::new([Ok(first), Ok(boosting)]);
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation =
            FakeCancellation::new([false, false, false, false, false, false, true]);
        let mut signals = FakeSignalSource::new([None, None, None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        let readbacks = log
            .events
            .iter()
            .filter(|event| matches!(event, LogEvent::ReadbackVerification { .. }))
            .count();
        assert_eq!(
            readbacks, 1,
            "only the first tick's apply should reach the executor; the second must be suppressed by lock loss"
        );
        assert!(
            log.events
                .iter()
                .any(|event| matches!(event, LogEvent::MutationLockLost))
        );
        let records = decode(&sink);
        assert!(records.iter().any(
            |record| matches!(record, TraceRecord::Error(error) if error.category == "lock_lost")
        ));
    }

    #[test]
    fn mutating_stop_with_baseline_behavior_applies_the_baseline_through_the_same_planner_executor_path()
     {
        let config = configuration(Some("baseline"));
        let context = context_for(&config);
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (50, 80))));
        executor.queue(ExecutorOutcome::Applied(diff(3, (50, 80), (55, 85))));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped.clone());
        let first = valid_sample(0, 0);
        let boosting = boost_triggering_sample(1, 1, &first);
        let mut telemetry = FakeTelemetrySource::new([Ok(first), Ok(boosting)]);
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation =
            FakeCancellation::new([false, false, false, false, false, false, false]);
        let mut signals = FakeSignalSource::new([None, None, Some(Signal::Terminate)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));
        assert!(matches!(
            log.events.last(),
            Some(LogEvent::GracefulShutdown {
                action: StopAction::Executed(ReadbackOutcomeLog::Applied),
                reason: ShutdownReasonLog::Terminated,
            })
        ));
        let records = decode(&sink);
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record, TraceRecord::CompletedAction(_)))
                .count(),
            3
        );
    }

    #[test]
    fn mutating_stop_without_configured_stop_behavior_takes_no_final_action() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped.clone());
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, false]);
        let mut signals = FakeSignalSource::new([None, Some(Signal::Terminate)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));
        assert!(matches!(
            log.events.last(),
            Some(LogEvent::GracefulShutdown {
                action: StopAction::NotConfigured,
                ..
            })
        ));
        let records = decode(&sink);
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record, TraceRecord::CompletedAction(_)))
                .count(),
            1
        );
    }

    #[test]
    fn mutating_stop_with_lock_already_lost_suppresses_the_final_apply() {
        let config = configuration(Some("baseline"));
        let context = context_for(&config);
        let executor = FakeActionExecutor::new();
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped.clone()).with_loss([true]);
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, false]);
        let mut signals = FakeSignalSource::new([None, Some(Signal::Terminate)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));
        assert!(
            log.events
                .iter()
                .any(|event| matches!(event, LogEvent::MutationLockLost))
        );
        assert!(matches!(
            log.events.last(),
            Some(LogEvent::GracefulShutdown {
                action: StopAction::LockLostSuppressed,
                ..
            })
        ));
        assert!(!decode(&sink).iter().any(|record| matches!(
            record,
            TraceRecord::ProposedAction(_) | TraceRecord::CompletedAction(_)
        )));
    }

    #[test]
    fn mutating_recorded_trace_is_replay_valid_for_a_scripted_sequence() {
        let config = configuration(Some("baseline"));
        let context = context_for(&config);
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped);
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, true]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        let records = decode(&sink);
        let mut consumer = NullDecisionConsumer;
        let replayed = crate::replay::replay_records(&records, &mut consumer, false)
            .expect("replay-valid trace");
        assert_eq!(replayed.records.len(), records.len());
    }

    #[test]
    fn mutating_reload_resets_confirmed_state_so_the_same_profile_is_reapplied() {
        let config = configuration(Some("baseline"));
        let context = context_for(&config);
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped);
        let mut telemetry =
            FakeTelemetrySource::new([Ok(valid_sample(0, 0)), Ok(valid_sample(1, 1))]);
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation =
            FakeCancellation::new([false, false, false, false, false, false, true]);
        let mut signals = FakeSignalSource::new([None, Some(Signal::ReloadConfig)]);
        let mut reload = FakeConfigReloadReader::new([Ok(config_source(Some("baseline")))]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        let applies = log
            .events
            .iter()
            .filter(|event| matches!(event, LogEvent::ReadbackVerification { .. }))
            .count();
        assert_eq!(
            applies, 2,
            "reload must reset the confirmed profile so the executor is called again for the same profile"
        );
    }

    /// Every [`LogEvent::ProfileTransition`] carries exactly the
    /// [`TraceDecision`] a presentation layer can format directly with
    /// [`crate::explain::explain_recorded_decision`], reused rather than
    /// duplicated.
    #[test]
    fn profile_transition_log_event_is_directly_explainable() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, true]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        )
        .expect("fixture run completes");
        let transition = log
            .events
            .into_iter()
            .find_map(|event| match event {
                LogEvent::ProfileTransition(decision) => Some(decision),
                _ => None,
            })
            .expect("a profile transition was logged");
        let explanation = crate::explain::explain_recorded_decision(&transition);
        assert_eq!(explanation.monotonic_ns, transition.monotonic_ns);
        assert!(!explanation.to_string().is_empty());
    }

    /// [`LogEvent`]'s own shape is the proof this module's top-of-file doc
    /// comment claims: [`TelemetrySourceError`] carries only a bounded
    /// [`io::ErrorKind`] (never a path or raw [`io::Error`]), and a reload
    /// failure's detail text never repeats the replacement configuration
    /// text verbatim (bounded, typed-error-derived text only).
    #[test]
    fn log_events_never_carry_raw_io_errors_or_full_configuration_text() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, true]);
        let mut signals = FakeSignalSource::new([Some(Signal::ReloadConfig)]);
        let long_marker = "x".repeat(4096);
        let mut reload =
            FakeConfigReloadReader::new([Ok(format!("{long_marker}\nnot valid toml"))]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        )
        .expect("fixture run completes");
        for event in &log.events {
            if let LogEvent::ConfigurationReloadFailed { detail } = event {
                assert!(
                    !detail.contains(&long_marker),
                    "reload failure detail must not echo raw replacement configuration text: {detail}"
                );
            }
        }
    }

    // ---- Slice 4.7 addendum: parent-gate coverage/mutation follow-ups
    // (2026-07-19) -----------------------------------------------------

    /// Kills the missed mutant replacing [`DaemonError`]'s [`fmt::Display`]
    /// body wholesale: every variant's exact wording, mirroring
    /// `record.rs`'s own `RecordError`/golden-`Display`-string precedent.
    #[test]
    fn daemon_error_display_has_a_stable_golden_string_for_every_variant() {
        assert_eq!(
            DaemonError::Schedule(ScheduleError::ClockBackwards).to_string(),
            "watch scheduler clock moved backwards"
        );
        assert_eq!(
            DaemonError::TelemetrySource(io::ErrorKind::Other).to_string(),
            "telemetry source failed: Other"
        );
        assert_eq!(
            DaemonError::Conversion(TraceConversionError::TooManyIssues).to_string(),
            "sample could not be converted for recording: TooManyIssues"
        );
        assert_eq!(
            DaemonError::Sink(io::ErrorKind::Other).to_string(),
            "trace sink write failed: Other"
        );
        assert_eq!(
            DaemonError::Encode(TraceEncodeError::NonFiniteNumber).to_string(),
            "record could not be encoded: NonFiniteNumber"
        );
        assert_eq!(
            DaemonError::LockAcquire(crate::lock::LockError::Contended {
                holder_pid: Some(42)
            })
            .to_string(),
            "cannot acquire the mutation lock: the mutation lock is held by process 42"
        );
        assert_eq!(
            DaemonError::SleepCoordination(SleepInhibitorError {
                detail: "sleep hook unavailable".to_owned()
            })
            .to_string(),
            "cannot acquire the sleep-delay inhibitor: sleep hook unavailable"
        );
    }

    /// Direct unit test of the private `next_epoch`/`next_deadline`
    /// scheduling arithmetic, mirroring `record.rs`'s own
    /// `epoch_and_clock_overflow_at_the_scheduler_boundary_stop_with_a_structured_error`
    /// precedent for this exact duplicated arithmetic (see this module's
    /// top-of-file doc comment on why the duplication exists). A
    /// zero-interval `next_deadline` call can never happen through
    /// `run_daemon` itself (the interval is hardcoded to one second), so
    /// only a direct call can exercise it at all.
    #[test]
    fn next_epoch_and_next_deadline_direct_boundary_cases() {
        assert_eq!(next_epoch(u64::MAX), Err(ScheduleError::ClockOverflow));
        assert_eq!(next_epoch(41), Ok(42));

        assert_eq!(
            next_deadline(
                MonotonicTime::new(Duration::MAX),
                MonotonicTime::new(Duration::MAX),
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
        assert_eq!(
            next_deadline(time(0), time(0), Duration::from_secs(1)),
            Ok(time(1))
        );
    }

    /// The default [`ModeHooks::startup_extra_log`] (observe mode never
    /// overrides it) must never emit [`LogEvent::BaselineCaptureReference`]
    /// -- that log event is mutating-mode-only (see
    /// [`mutating_start_acquires_lock_logs_baseline_reference_and_releases_lock_on_return`]
    /// for the positive case).
    #[test]
    fn observe_startup_logs_only_platform_verified_never_baseline_capture_reference() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([true]);
        let mut signals = FakeSignalSource::new([]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert!(
            !log.events
                .iter()
                .any(|event| matches!(event, LogEvent::BaselineCaptureReference { .. }))
        );
        assert_eq!(
            log.events
                .iter()
                .filter(|event| matches!(event, LogEvent::PlatformVerified { .. }))
                .count(),
            1
        );
    }

    /// Drives a real `Responsive` -> `Degraded` -> `Responsive` recovery
    /// sequence (one invalid sample, then `recovery_valid_samples` (2 in the
    /// fixture policy) consecutive valid samples) through the loop and
    /// asserts [`LogEvent::Recovered`] is logged exactly once, on the tick
    /// the reducer actually returns [`Reason::RecoveringFromDegraded`] --
    /// kills the missed mutant deleting that match arm.
    #[test]
    fn observe_degraded_then_recovering_sequence_logs_recovered_exactly_once() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([
            Ok(invalid_sample(0)),
            Ok(valid_sample(1, 1)),
            Ok(valid_sample(2, 2)),
        ]);
        let mut clock = FakeScheduleClock::new([0, 1, 2, 3]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([
            false, false, false, false, false, false, false, false, false, true,
        ]);
        let mut signals = FakeSignalSource::new([None, None, None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert_eq!(
            log.events
                .iter()
                .filter(|event| matches!(event, LogEvent::Degraded { .. }))
                .count(),
            1
        );
        assert_eq!(
            log.events
                .iter()
                .filter(|event| matches!(event, LogEvent::Recovered))
                .count(),
            1,
            "exactly one Degraded->Responsive recovery must be logged: {:?}",
            log.events
        );
    }

    /// [`write_record`]'s `Err(EmitError::Encode(_))` arm, tested as a
    /// direct unit call (this module's `record.rs`-style private-fn
    /// convention) rather than driven through `run_daemon`: every field of
    /// a genuinely `TelemetrySample`-derived `TraceSample` is already
    /// guaranteed finite and range-checked before this runtime ever sees it
    /// -- `crate::cpu::CpuUtilization::new` is a checked constructor
    /// enforcing `NonFinite`/`OutOfRange` at the point every percentage is
    /// created, and the delta arithmetic in `crate::cpu::utilization_delta`
    /// can only ever produce a value already inside `[0, 100]` -- so
    /// `TraceEncodeError::NonFiniteNumber`/`CpuUtilizationOutOfRange` are
    /// genuinely unreachable through this runtime's real telemetry -> trace
    /// pipeline (see `TraceCpuUtilization`'s `pub` fields, which is exactly
    /// what makes this direct fixture construction possible at all).
    #[test]
    fn write_record_encode_failure_writes_a_trailing_error_record_and_returns_the_encode_error() {
        let config = configuration(None);
        let context = context_for(&config);
        let bad_sample = TraceSample {
            context: context.clone(),
            monotonic_ns: 0,
            elapsed_ns: None,
            age_ns: 0,
            temperatures_millicelsius: None,
            fan_actual_rpm: None,
            fan_target_rpm: None,
            cpu_utilization: Some(TraceCpuUtilization {
                aggregate_percent: Some(f64::NAN),
                cores: Vec::new(),
            }),
            power: None,
            apu_rise: None,
            validity: TraceValidity {
                valid: true,
                issues: Vec::new(),
            },
        };
        let mut sink = Vec::new();
        let outcome = write_record(&mut sink, &context, 7, &TraceRecord::Sample(bad_sample));
        assert_eq!(
            outcome,
            Err(DaemonError::Encode(TraceEncodeError::NonFiniteNumber))
        );
        let records = decode(&sink);
        let [TraceRecord::Error(error)] = records.as_slice() else {
            panic!("expected exactly one trailing error record: {records:?}");
        };
        assert_eq!(error.category, "encode");
        assert_eq!(error.monotonic_ns, 7);
    }

    /// [`mutating::MutatingHooks::writes_suppressed`]'s `NewlyLost` arm is
    /// already covered elsewhere; this adds the `NoOpAlreadyMatching`/
    /// `AppliedAutomaticControlNotConfirmed` arms of
    /// [`readback_outcome_log`]/[`executor_outcome_diff`] (`Applied` is
    /// covered by `mutating_start_acquires_lock_logs_baseline_reference_and_releases_lock_on_return`,
    /// `Refused`/`Ambiguous` by
    /// `mutating_readback_verification_reflects_refused_and_ambiguous_executor_outcomes`)
    /// -- both remaining variants still confirm the profile and still carry
    /// a `CandidateDiff`, so both must still produce a `CompletedAction`
    /// trace record, and the whole trace must still replay-validate.
    #[test]
    fn mutating_readback_verification_reflects_noop_and_automatic_control_not_confirmed_outcomes() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::NoOpAlreadyMatching(diff(
            3,
            (55, 85),
            (55, 85),
        )));
        executor.queue(ExecutorOutcome::AppliedAutomaticControlNotConfirmed(diff(
            3,
            (55, 85),
            (50, 80),
        )));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped);
        let first = valid_sample(0, 0);
        let boosting = boost_triggering_sample(1, 1, &first);
        let mut telemetry = FakeTelemetrySource::new([Ok(first), Ok(boosting)]);
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation =
            FakeCancellation::new([false, false, false, false, false, false, true]);
        let mut signals = FakeSignalSource::new([None, None, None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        let outcomes: Vec<&ReadbackOutcomeLog> = log
            .events
            .iter()
            .filter_map(|event| match event {
                LogEvent::ReadbackVerification { outcome, .. } => Some(outcome),
                _ => None,
            })
            .collect();
        assert_eq!(outcomes.len(), 2);
        assert!(matches!(
            outcomes[0],
            ReadbackOutcomeLog::NoOpAlreadyMatching
        ));
        assert!(matches!(
            outcomes[1],
            ReadbackOutcomeLog::AppliedAutomaticControlNotConfirmed
        ));
        let records = decode(&sink);
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record, TraceRecord::CompletedAction(_)))
                .count(),
            2,
            "both confirming outcomes carry a CandidateDiff and must each produce a CompletedAction record"
        );
        let mut consumer = NullDecisionConsumer;
        let replayed = crate::replay::replay_records(&records, &mut consumer, false)
            .expect("replay-valid trace");
        assert_eq!(replayed.records.len(), records.len());
    }

    /// The third, distinct reload-failure branch: replacement text that
    /// parses and validates fine on its own (no `[policy]` table is a fully
    /// valid document, Slice 4.1's whole-item-optional design) but is
    /// refused by `ObservePlanner::reload` itself -- separate from the
    /// parse-failure/semantic-failure cases already covered by
    /// `observe_sighup_reload_failure_keeps_prior_configuration_and_records_a_structured_error`.
    #[test]
    fn observe_sighup_reload_rejected_by_the_planner_keeps_prior_configuration_and_records_a_structured_error()
     {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, true]);
        let mut signals = FakeSignalSource::new([Some(Signal::ReloadConfig)]);
        let mut reload = FakeConfigReloadReader::new([Ok(config_source_without_policy())]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert!(
            log.events
                .iter()
                .any(|e| matches!(e, LogEvent::ConfigurationReloadFailed { .. }))
        );
        assert_eq!(*planner.configuration(), config);
        let records = decode(&sink);
        assert!(records.iter().any(
            |record| matches!(record, TraceRecord::Error(error) if error.category == "config_reload")
        ));
    }

    /// Mutating-mode counterpart of
    /// `observe_sighup_reload_with_changed_digest_emits_fresh_metadata_and_swaps_context`
    /// -- this module's own top-of-file doc comment ("Reload semantics")
    /// claims a mutating-mode test for this case, but none previously
    /// existed (a stale doc reference, corrected alongside this test).
    #[test]
    fn mutating_sighup_reload_with_changed_digest_emits_fresh_metadata_and_swaps_context() {
        let config = configuration(Some("baseline"));
        let context = context_for(&config);
        let reloaded = {
            let document = crate::config::parse(&reloaded_config_source(Some("baseline")))
                .expect("valid syntax");
            crate::config::validate(&document, &policy()).expect("valid semantics")
        };
        let new_context = context_for(&reloaded);
        assert_ne!(
            context.configuration_digest,
            new_context.configuration_digest
        );

        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped);
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, true]);
        let mut signals = FakeSignalSource::new([Some(Signal::ReloadConfig)]);
        let mut reload =
            FakeConfigReloadReader::new([Ok(reloaded_config_source(Some("baseline")))]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        let records = decode(&sink);
        let metadata: Vec<_> = records
            .iter()
            .filter_map(|record| match record {
                TraceRecord::Metadata(context) => Some(context.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(metadata, vec![context, new_context]);
    }

    /// A genuinely reachable [`TraceConversionError`] through this
    /// runtime's real telemetry -> trace pipeline: `TelemetrySample`'s
    /// fields are private and only constructible via `convert_observation`,
    /// which -- unlike `record.rs`'s own telemetry seam, whose `FakeSource`
    /// injects `TraceConversionError` directly at an already-converted seam
    /// -- yields at most a handful of `TelemetryIssue`s per sample (one per
    /// hwmon/cpu/power/interval component), never the 32+ needed for
    /// `TraceConversionError::TooManyIssues`. A timestamp whose `Duration`
    /// cannot fit `u64` nanoseconds is reachable instead.
    #[test]
    fn observe_conversion_failure_from_a_duration_overflowing_timestamp_stops_with_an_error_record()
    {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let overflowing = convert_observation(
            raw_observation(0, u64::MAX, "60000\n", cpu_snapshot(1_000, 500)),
            None,
        )
        .sample;
        let mut telemetry = FakeTelemetrySource::new([Ok(overflowing)]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(
            outcome,
            Err(DaemonError::Conversion(
                TraceConversionError::DurationNanosecondsOverflow
            ))
        );
        let records = decode(&sink);
        let [TraceRecord::Metadata(_), TraceRecord::Error(error)] = records.as_slice() else {
            panic!("expected metadata then a trailing error record: {records:?}");
        };
        assert_eq!(error.context, context);
        assert_eq!(error.category, "conversion");
    }

    /// [`stop_with_error_record`]'s own `Err(EmitError::Sink(kind))` arm:
    /// the sink itself fails while writing the *trailing* error record that
    /// explains a primary failure (here, a hard telemetry-source failure),
    /// so the sink error must replace the primary one in the returned
    /// [`DaemonError`] rather than being silently swallowed.
    #[test]
    fn telemetry_hard_failure_then_sink_failure_while_writing_the_trailing_error_record_reports_the_sink_error()
     {
        struct FailAfterWriter(usize);
        impl Write for FailAfterWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if self.0 == 0 {
                    return Err(io::Error::from(io::ErrorKind::Other));
                }
                self.0 -= 1;
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        impl TraceSinkLifecycle for FailAfterWriter {}
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Err(TelemetrySourceError {
            kind: io::ErrorKind::PermissionDenied,
        })]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        // The startup metadata line is allowed to succeed; the trailing
        // error record `stop_with_error_record` tries to write next is not.
        let mut sink = FailAfterWriter(1);
        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Err(DaemonError::Sink(io::ErrorKind::Other)));
    }

    /// The inner sleep-retry loop's `Ok(SleepOutcome::Interrupted) => {}`
    /// arm followed by a later `Ok(SleepOutcome::Slept) => break`: an
    /// interrupted sleep must be retried against the exact same fixed
    /// deadline (not a freshly recomputed one), and the loop must actually
    /// proceed to the next tick once the sleep eventually succeeds. The
    /// existing cancellation-during-sleep test only ever observes one
    /// `Interrupted` immediately followed by cancellation, never a second,
    /// successful `sleep_until` call.
    #[test]
    fn observe_sleep_interruption_is_retried_against_the_same_deadline_then_proceeds_to_the_next_tick()
     {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let first = valid_sample(0, 0);
        let second = valid_sample(1, 1);
        let mut telemetry = FakeTelemetrySource::new([Ok(first), Ok(second)]);
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper {
            outcomes: [Ok(SleepOutcome::Interrupted), Ok(SleepOutcome::Slept)].into(),
            deadlines: Vec::new(),
            order: None,
        };
        let mut cancellation = FakeCancellation::new([
            false, false, false, false, // tick 1: 2 checkpoints + 2 sleep-loop checks
            false, false, false, // tick 2: 2 checkpoints + 1 sleep-loop check
            true,
        ]);
        let mut signals = FakeSignalSource::new([None, None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert_eq!(sleeper.deadlines.len(), 3);
        assert_eq!(
            sleeper.deadlines[0], sleeper.deadlines[1],
            "an interrupted sleep must be retried against the exact same fixed deadline"
        );
        assert_eq!(sleeper.deadlines[0], time(2));
        assert_eq!(sleeper.deadlines[2], time(3));
        assert_eq!(
            telemetry.epochs.len(),
            2,
            "the loop must actually reach a second tick once the sleep eventually succeeds"
        );
    }

    /// [`SuppressionState::StillLost`]: once the lock is lost, every
    /// subsequent tick must stay suppressed *without* re-logging
    /// [`LogEvent::MutationLockLost`] or re-writing the `lock_lost` trace
    /// error record -- the existing lock-loss test only ever runs one tick
    /// past the loss, never proving the *second* suppressed tick stays
    /// silent.
    #[test]
    fn mutating_lock_still_lost_on_a_later_tick_does_not_duplicate_the_lock_lost_log_or_record() {
        let config = configuration(Some("baseline"));
        let context = context_for(&config);
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped).with_loss([false, true]);
        let first = valid_sample(0, 0);
        let second = valid_sample(1, 1);
        let third = valid_sample(2, 2);
        let mut telemetry = FakeTelemetrySource::new([Ok(first), Ok(second), Ok(third)]);
        let mut clock = FakeScheduleClock::new([0, 1, 2, 3]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([
            false, false, false, false, false, false, false, false, false, true,
        ]);
        let mut signals = FakeSignalSource::new([None, None, None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));
        assert_eq!(
            log.events
                .iter()
                .filter(|event| matches!(event, LogEvent::MutationLockLost))
                .count(),
            1,
            "a lock lost on tick 2 and still lost on tick 3 must log MutationLockLost exactly once: {:?}",
            log.events
        );
        assert_eq!(
            log.events
                .iter()
                .filter(|event| matches!(event, LogEvent::ReadbackVerification { .. }))
                .count(),
            1,
            "only tick 1's apply reaches the executor; ticks 2 and 3 stay suppressed"
        );
        let records = decode(&sink);
        assert_eq!(
            records
                .iter()
                .filter(
                    |record| matches!(record, TraceRecord::Error(error) if error.category == "lock_lost")
                )
                .count(),
            1,
            "the trailing lock-lost error record must also not be duplicated on tick 3"
        );
    }

    /// [`mutating::MutatingHooks::on_stop`]'s reachable
    /// [`StopAction::NoActionTaken`] arm: `stop_behavior = "baseline"`, lock
    /// held, but the baseline profile is already the last-confirmed one, so
    /// the synthetic stop-time decision's `MutatingPlanner::plan` call
    /// returns `(PlannedAction::NoAction, None)` without reaching the
    /// executor a second time. Distinct from
    /// `mutating_stop_without_configured_stop_behavior_takes_no_final_action`
    /// (`StopAction::NotConfigured`, a different arm entirely).
    #[test]
    fn mutating_stop_with_baseline_behavior_already_confirmed_takes_no_final_action() {
        let config = configuration(Some("baseline"));
        let context = context_for(&config);
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped);
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 1]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, false, false]);
        let mut signals = FakeSignalSource::new([None, Some(Signal::Terminate)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));
        assert!(matches!(
            log.events.last(),
            Some(LogEvent::GracefulShutdown {
                action: StopAction::NoActionTaken,
                ..
            })
        ));
        let records = decode(&sink);
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record, TraceRecord::CompletedAction(_)))
                .count(),
            1,
            "only tick 1's own apply produced a CompletedAction; the stop-time synthetic \
             baseline decision found it already confirmed and took no further action"
        );
    }

    #[test]
    fn mutating_stop_with_baseline_behavior_writes_no_completed_action_record_when_the_final_apply_is_refused()
     {
        // Every other graceful-stop test above queues an `Applied`-family
        // outcome for the stop-time synthetic apply, so
        // `MutatingHooks::on_stop`'s own
        // `if let Some(diff) = executor_outcome_diff(&outcome)` branch
        // always takes its `Some` arm there. This test drives the `None`
        // arm instead: a refused stop-time apply still logs
        // `StopAction::Executed(ReadbackOutcomeLog::Refused { .. })` (the
        // attempt genuinely happened, and still produces a `ProposedAction`
        // record), but writes no `CompletedAction` record, since a refusal
        // carries no diff to report.
        let config = configuration(Some("baseline"));
        let context = context_for(&config);
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (50, 80))));
        executor.queue(ExecutorOutcome::Refused(RefusalKind {
            category: RefusalCategory::Transient,
            detail: "simulated transient stop-time refusal".to_owned(),
        }));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped);
        let first = valid_sample(0, 0);
        let boosting = boost_triggering_sample(1, 1, &first);
        let mut telemetry = FakeTelemetrySource::new([Ok(first), Ok(boosting)]);
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation =
            FakeCancellation::new([false, false, false, false, false, false, false]);
        let mut signals = FakeSignalSource::new([None, None, Some(Signal::Terminate)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        let outcome = mutating::run_daemon(
            context,
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));
        assert!(matches!(
            log.events.last(),
            Some(LogEvent::GracefulShutdown {
                action: StopAction::Executed(ReadbackOutcomeLog::Refused { .. }),
                ..
            })
        ));
        let records = decode(&sink);
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record, TraceRecord::CompletedAction(_)))
                .count(),
            2,
            "only tick 1 and tick 2's own applies produced CompletedAction records; the \
             stop-time refusal produced a ProposedAction (the attempt itself) but no \
             CompletedAction (there is no diff to report)"
        );
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record, TraceRecord::ProposedAction(_)))
                .count(),
            3,
            "every attempted apply -- including the refused stop-time one -- still \
             produces a ProposedAction record"
        );
    }

    /// Exhaustive coverage of [`log_event_tag`]'s match arms (used only by
    /// [`RecordingLogSink`]'s order-tracking tests, which never exercise
    /// every variant): every [`LogEvent`] variant must map to its own
    /// distinct tag string.
    #[test]
    fn log_event_tag_covers_every_log_event_variant() {
        let config = configuration(None);
        let decision = TraceDecision {
            context: context_for(&config),
            monotonic_ns: 0,
            previous_state: "responsive".to_owned(),
            next_state: "responsive".to_owned(),
            desired_profile: "responsive".to_owned(),
            reason: "remaining_responsive".to_owned(),
        };
        let cases: Vec<(LogEvent, &str)> = vec![
            (
                LogEvent::PlatformVerified {
                    platform: platform_fingerprint(),
                },
                "PlatformVerified",
            ),
            (
                LogEvent::BaselineCaptureReference {
                    baseline_profile_name: "responsive".to_owned(),
                },
                "BaselineCaptureReference",
            ),
            (
                LogEvent::ThermalConfiguration {
                    current_profile_name: None,
                    proposed_profile_name: "responsive".to_owned(),
                },
                "ThermalConfiguration",
            ),
            (LogEvent::ProfileTransition(decision), "ProfileTransition"),
            (
                LogEvent::ReadbackVerification {
                    profile_name: "responsive".to_owned(),
                    outcome: ReadbackOutcomeLog::Applied,
                },
                "ReadbackVerification",
            ),
            (LogEvent::Degraded { issue_count: 1 }, "Degraded"),
            (LogEvent::Recovered, "Recovered"),
            (
                LogEvent::ConfigurationReloadSucceeded {
                    digest: "d".to_owned(),
                },
                "ConfigurationReloadSucceeded",
            ),
            (
                LogEvent::ConfigurationReloadFailed {
                    detail: "d".to_owned(),
                },
                "ConfigurationReloadFailed",
            ),
            (LogEvent::MutationLockLost, "MutationLockLost"),
            (LogEvent::SleepQuiesced, "SleepQuiesced"),
            (LogEvent::SleepResumed, "SleepResumed"),
            (
                LogEvent::GracefulShutdown {
                    reason: ShutdownReasonLog::Cancelled,
                    action: StopAction::ObserveWriteFree,
                },
                "GracefulShutdown",
            ),
        ];
        for (event, expected) in cases {
            assert_eq!(log_event_tag(&event), expected);
        }
    }

    #[test]
    fn info_log_filter_emits_state_changes_and_suppresses_steady_state_ticks() {
        let config = configuration(None);
        let steady = LogEvent::ProfileTransition(TraceDecision {
            context: context_for(&config),
            monotonic_ns: 1,
            previous_state: "responsive".to_owned(),
            next_state: "responsive".to_owned(),
            desired_profile: "responsive".to_owned(),
            reason: "remaining responsive".to_owned(),
        });
        let changed = LogEvent::ProfileTransition(TraceDecision {
            context: context_for(&config),
            monotonic_ns: 2,
            previous_state: "responsive".to_owned(),
            next_state: "boost".to_owned(),
            desired_profile: "boost".to_owned(),
            reason: "entering boost".to_owned(),
        });
        let mut recorded = RecordingLogSink::default();
        {
            let mut filtered = LevelFilter::new(&mut recorded, LogLevel::Info);
            filtered.log(steady);
            filtered.log(changed.clone());
            filtered.log(LogEvent::SleepQuiesced);
        }
        assert_eq!(recorded.events, [changed, LogEvent::SleepQuiesced]);
    }

    #[test]
    fn debug_log_filter_emits_every_tick_decision() {
        let config = configuration(None);
        let steady = LogEvent::ProfileTransition(TraceDecision {
            context: context_for(&config),
            monotonic_ns: 1,
            previous_state: "responsive".to_owned(),
            next_state: "responsive".to_owned(),
            desired_profile: "responsive".to_owned(),
            reason: "remaining responsive".to_owned(),
        });
        let mut recorded = RecordingLogSink::default();
        {
            let mut filtered = LevelFilter::new(&mut recorded, LogLevel::Debug);
            filtered.log(steady.clone());
        }
        assert_eq!(recorded.events, [steady]);
    }

    // ---- Slice 4.8 coverage-gate follow-ups (2026-07-19): observe::run_cli's
    // presentation/exit-code seams, mirroring record.rs's identically-shaped
    // `record_open_error_code`/`io_error_code`/`daemon_error_code`/
    // `write_text_or_exit` golden tests. `mod observe`'s four helpers were
    // widened from private to `pub(super)` (see each fn's own doc comment)
    // purely to let this direct style reach them from this crate's single
    // top-level `tests` module, a sibling of `observe` rather than a
    // descendant of it -- unlike record.rs, whose equivalents already sit at
    // file-module scope alongside its own `mod tests`. -------------------

    #[test]
    fn record_open_error_code_maps_each_variant_to_the_expected_exit_code() {
        assert_eq!(
            observe::record_open_error_code(crate::record::RecordOpenError::AlreadyExists),
            ExitCode::PolicyRefusal
        );
        assert_eq!(
            observe::record_open_error_code(crate::record::RecordOpenError::Io(
                io::ErrorKind::PermissionDenied
            )),
            ExitCode::Permission
        );
        assert_eq!(
            observe::record_open_error_code(crate::record::RecordOpenError::Io(
                io::ErrorKind::Other
            )),
            ExitCode::Transport
        );
    }

    #[test]
    fn io_error_code_maps_permission_denied_to_permission_and_everything_else_to_transport() {
        assert_eq!(
            observe::io_error_code(&io::Error::from(io::ErrorKind::PermissionDenied)),
            ExitCode::Permission
        );
        assert_eq!(
            observe::io_error_code(&io::Error::from(io::ErrorKind::NotFound)),
            ExitCode::Transport
        );
    }

    #[test]
    fn daemon_error_code_maps_every_variant_to_the_expected_exit_code() {
        assert_eq!(
            observe::daemon_error_code(&DaemonError::Schedule(ScheduleError::ClockBackwards)),
            ExitCode::Verification
        );
        assert_eq!(
            observe::daemon_error_code(&DaemonError::TelemetrySource(io::ErrorKind::Other)),
            ExitCode::Transport
        );
        assert_eq!(
            observe::daemon_error_code(&DaemonError::Conversion(
                TraceConversionError::TooManyIssues
            )),
            ExitCode::Verification
        );
        assert_eq!(
            observe::daemon_error_code(&DaemonError::Sink(io::ErrorKind::BrokenPipe)),
            ExitCode::Transport
        );
        assert_eq!(
            observe::daemon_error_code(&DaemonError::Encode(TraceEncodeError::NonFiniteNumber)),
            ExitCode::Verification
        );
        // `LockAcquire` is unreachable through this module's own `run_daemon`
        // (see `daemon_error_code`'s own comment on the arm) -- a direct
        // call is the only way to exercise it at all.
        assert_eq!(
            observe::daemon_error_code(&DaemonError::LockAcquire(crate::lock::LockError::Io(
                io::ErrorKind::Other
            ))),
            ExitCode::Transport
        );
        assert_eq!(
            observe::daemon_error_code(&DaemonError::SleepCoordination(SleepInhibitorError {
                detail: "sleep hook unavailable".to_owned()
            })),
            ExitCode::Transport
        );
    }

    /// A writer that always fails every write with a caller-chosen
    /// [`io::ErrorKind`], mirroring `record.rs`'s own `ExactFailingWriter`
    /// broken-pipe/failing-writer test pattern (distinct from this module's
    /// own `FailingWriter`, which succeeds a fixed number of times before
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
    impl TraceSinkLifecycle for ExactFailingWriter {}

    #[test]
    fn write_text_or_exit_reports_broken_pipe_as_success_and_other_errors_as_presentation() {
        assert_eq!(
            observe::write_text_or_exit(
                &mut ExactFailingWriter(io::ErrorKind::BrokenPipe),
                "text",
                ExitCode::Verification
            ),
            ExitCode::Success
        );
        assert_eq!(
            observe::write_text_or_exit(
                &mut ExactFailingWriter(io::ErrorKind::Other),
                "text",
                ExitCode::Verification
            ),
            ExitCode::Presentation
        );
        let mut buffer = Vec::new();
        assert_eq!(
            observe::write_text_or_exit(&mut buffer, "text", ExitCode::Verification),
            ExitCode::Verification
        );
        assert_eq!(buffer, b"text");
    }

    #[test]
    fn observe_cli_reports_broken_pipe_on_the_output_writer_as_a_clean_success() {
        // Exercises the same `write_text_or_exit` BrokenPipe arm through a
        // natural `run_cli` call whose output writer breaks, per record.rs's
        // established direct-and-through-run_cli test convention. Empty
        // arguments fail parsing immediately, so this never touches config,
        // identity, or any daemon seam.
        let code = observe::run_cli(
            Vec::<&str>::new(),
            |path: &str| std::fs::read_to_string(path),
            &policy(),
            || Ok(identity()),
            &mut NeverTelemetrySource,
            &mut NeverScheduleClock,
            &mut NeverSleeper,
            &mut NeverCancellation,
            &mut NeverSignalSource,
            &mut AlwaysHeldInhibitor,
            &mut NeverConfigReloadReader,
            &mut RecordingLogSink::default(),
            &mut ExactFailingWriter(io::ErrorKind::BrokenPipe),
        );
        assert_eq!(code, ExitCode::Success);
    }

    #[test]
    fn observe_cli_maps_a_semantic_configuration_violation_reached_via_resolve_context_to_invalid_config_semantics()
     {
        // Distinct from `observe_cli_rejects_a_configuration_with_no_policy_table`,
        // which reaches the same `ExitCode::InvalidConfigSemantics` value
        // through `construct_planner`'s own error branch instead: this
        // fixture fails `crate::config::validate` itself (`exit_cpu_percent`
        // not below `enter_cpu_percent`), exercising `resolve_context`'s own
        // `semantic_error_code` call site.
        let mut output = Vec::new();
        let code = observe::run_cli(
            ["--config", "cfg.toml", "--observe", "--foreground"],
            |_: &str| Ok(invalid_semantic_source()),
            &policy(),
            || Ok(identity()),
            &mut NeverTelemetrySource,
            &mut NeverScheduleClock,
            &mut NeverSleeper,
            &mut NeverCancellation,
            &mut NeverSignalSource,
            &mut AlwaysHeldInhibitor,
            &mut NeverConfigReloadReader,
            &mut RecordingLogSink::default(),
            &mut output,
        );
        assert_eq!(code, ExitCode::InvalidConfigSemantics);
    }

    #[test]
    fn observe_cli_maps_a_configuration_read_failure_to_permission_or_transport() {
        let mut output = Vec::new();
        let code = observe::run_cli(
            ["--config", "cfg.toml", "--observe", "--foreground"],
            |_: &str| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            &policy(),
            || Ok(identity()),
            &mut NeverTelemetrySource,
            &mut NeverScheduleClock,
            &mut NeverSleeper,
            &mut NeverCancellation,
            &mut NeverSignalSource,
            &mut AlwaysHeldInhibitor,
            &mut NeverConfigReloadReader,
            &mut RecordingLogSink::default(),
            &mut output,
        );
        assert_eq!(code, ExitCode::Permission);

        let mut output = Vec::new();
        let code = observe::run_cli(
            ["--config", "cfg.toml", "--observe", "--foreground"],
            |_: &str| Err(io::Error::from(io::ErrorKind::NotFound)),
            &policy(),
            || Ok(identity()),
            &mut NeverTelemetrySource,
            &mut NeverScheduleClock,
            &mut NeverSleeper,
            &mut NeverCancellation,
            &mut NeverSignalSource,
            &mut AlwaysHeldInhibitor,
            &mut NeverConfigReloadReader,
            &mut RecordingLogSink::default(),
            &mut output,
        );
        assert_eq!(code, ExitCode::Transport);
    }

    #[test]
    fn observe_cli_runs_to_termination_via_signal_and_reports_the_terminated_message() {
        // Mirrors `observe_cli_runs_to_cancellation_without_record_and_still_logs`'s
        // shape but drives the loop's `Signal::Terminate` checkpoint instead
        // of the cancellation checkpoint, reaching `run_cli`'s own
        // `DaemonOutcome::Terminated` presentation arm (distinct from the
        // `Cancelled` arm the other test already covers).
        let mut log = RecordingLogSink::default();
        let mut output = Vec::new();
        let code = observe::run_cli(
            ["--config", "cfg.toml", "--observe", "--foreground"],
            |_: &str| Ok(config_source(None)),
            &policy(),
            || Ok(identity()),
            &mut FakeTelemetrySource::new(Vec::new()),
            &mut FakeScheduleClock::new([0]),
            &mut FakeSleeper::default(),
            &mut FakeCancellation::new([false]),
            &mut FakeSignalSource::new([Some(Signal::Terminate)]),
            &mut AlwaysHeldInhibitor,
            &mut FakeConfigReloadReader::new([]),
            &mut log,
            &mut output,
        );
        assert_eq!(code, ExitCode::Success);
        assert_eq!(
            String::from_utf8(output).expect("utf8 output"),
            "framework-fand: terminated\n"
        );
    }

    #[test]
    fn observe_cli_maps_a_platform_identity_read_failure_to_the_expected_exit_code() {
        // Distinct from `observe_cli_maps_a_platform_mismatch_to_unsupported`,
        // which reaches `ExitCode::Unsupported` through
        // `SUPPORTED_PLATFORM::match_identity`'s own refusal: this fixture
        // fails the identity *read* itself (`read_identity`'s closure
        // returns `Err`), exercising `resolve_context`'s own
        // `identity_error_category`/`exit_code` call site, previously
        // untested through the CLI seam.
        let mut output = Vec::new();
        let code = observe::run_cli(
            ["--config", "cfg.toml", "--observe", "--foreground"],
            |_: &str| Ok(config_source(None)),
            &policy(),
            || {
                Err(crate::host::IdentityError::Read {
                    field: crate::platform::IdentityField::SysVendor,
                    kind: ReadFailureKind::Missing,
                })
            },
            &mut NeverTelemetrySource,
            &mut NeverScheduleClock,
            &mut NeverSleeper,
            &mut NeverCancellation,
            &mut NeverSignalSource,
            &mut AlwaysHeldInhibitor,
            &mut NeverConfigReloadReader,
            &mut RecordingLogSink::default(),
            &mut output,
        );
        assert_eq!(code, ExitCode::Transport);
    }

    #[test]
    fn observe_cli_maps_a_run_daemon_error_to_the_expected_exit_code_through_the_cli_seam() {
        // Every earlier `observe_cli_*` test above drives `run_cli` only
        // through `DaemonOutcome::Cancelled`/`Terminated`; this is the
        // first to reach `run_cli`'s own `Err(error) => ...` presentation
        // arm, proving `daemon_error_code`'s mapping is wired through the
        // CLI seam itself (`daemon_error_code_maps_every_variant_to_the_expected_exit_code`
        // above only calls the mapping function directly).
        let mut output = Vec::new();
        let code = observe::run_cli(
            ["--config", "cfg.toml", "--observe", "--foreground"],
            |_: &str| Ok(config_source(None)),
            &policy(),
            || Ok(identity()),
            &mut FakeTelemetrySource::new([Err(TelemetrySourceError {
                kind: io::ErrorKind::Other,
            })]),
            &mut FakeScheduleClock::new([0]),
            &mut FakeSleeper::default(),
            &mut FakeCancellation::new([false]),
            &mut FakeSignalSource::new([None]),
            &mut AlwaysHeldInhibitor,
            &mut FakeConfigReloadReader::new([]),
            &mut RecordingLogSink::default(),
            &mut output,
        );
        assert_eq!(code, ExitCode::Transport);
        assert!(
            String::from_utf8(output)
                .expect("utf8 output")
                .starts_with("framework-fand: error\n")
        );
    }

    // ---- mutating::run_cli (Phase 4 Slice 4.9: the framework-fand
    // binary's testable CLI seam) -------------------------------------------
    //
    // Mirrors `observe::run_cli`'s own test suite above, extended for this
    // module's two extra prerequisites (`[policy]` presence and the real
    // mutation lock) and its one extra seam (`build_executor`). Every
    // startup-refusal test below drives `build_executor` through
    // `panicking_build_executor`, which panics if ever called -- together
    // these are the "never calls `build_executor` when a prerequisite
    // refuses" proof `run_cli`'s own doc comment cites, one refusing
    // prerequisite per test rather than a single combined one, mirroring
    // `observe::run_never_touched_cli`'s identical bundling style.

    /// A [`crate::action::mutating::ActionExecutor`] `build_executor` must
    /// never legitimately call once any earlier startup prerequisite has
    /// already refused -- this module's own extension of `observe`'s
    /// `Never*` panics-if-called fakes to `mutating::run_cli`'s one extra
    /// seam.
    fn panicking_build_executor(
        _guard: SharedLockGuard,
        _runtime_dir: &Path,
        _configuration: &Configuration,
    ) -> Result<FakeActionExecutor, crate::ec::EcError> {
        panic!("build_executor must not be called before every startup prerequisite succeeds")
    }

    #[allow(clippy::too_many_arguments)]
    fn run_never_touched_mutating_cli(arguments: &[&str]) -> ExitCode {
        mutating::run_cli(
            arguments.to_vec(),
            |path: &str| std::fs::read_to_string(path),
            &policy(),
            || Ok(identity()),
            None,
            panicking_build_executor,
            &mut NeverTelemetrySource,
            &mut NeverScheduleClock,
            &mut NeverSleeper,
            &mut NeverCancellation,
            &mut NeverSignalSource,
            &mut AlwaysHeldInhibitor,
            &mut NeverConfigReloadReader,
            &mut RecordingLogSink::default(),
            &mut Vec::new(),
        )
    }

    #[test]
    fn mutating_cli_rejects_missing_config_flag_as_a_usage_error() {
        let code = run_never_touched_mutating_cli(&["--foreground"]);
        assert_eq!(code, ExitCode::Usage);
    }

    #[test]
    fn mutating_cli_rejects_an_unknown_flag_as_a_usage_error() {
        let code =
            run_never_touched_mutating_cli(&["--config", "cfg.toml", "--foreground", "--wat"]);
        assert_eq!(code, ExitCode::Usage);
    }

    #[test]
    fn mutating_cli_rejects_the_observe_flag_as_an_ordinary_usage_error() {
        // `--observe` names the *other* invocation form (`observe::run_cli`);
        // `parse_mutating_arguments` does not recognize it at all -- an
        // ordinary usage error, not a distinct refusal code, and
        // `src/bin/framework-fand.rs`'s own `main` never forwards
        // `--observe`'s presence into this parser in the first place (this
        // module's own `parse_mutating_arguments` doc comment).
        let code =
            run_never_touched_mutating_cli(&["--config", "cfg.toml", "--foreground", "--observe"]);
        assert_eq!(code, ExitCode::Usage);
    }

    #[test]
    fn mutating_cli_rejects_a_record_flag_as_an_ordinary_usage_error() {
        // Mirrors the `--observe` test above: `--record` is observe mode's
        // own flag (design §16's second invocation form has no such flag),
        // and `parse_mutating_arguments` does not recognize it either.
        let code = run_never_touched_mutating_cli(&[
            "--config",
            "cfg.toml",
            "--foreground",
            "--record",
            "out.jsonl",
        ]);
        assert_eq!(code, ExitCode::Usage);
    }

    #[test]
    fn mutating_cli_requires_foreground_and_reports_a_usage_error_when_absent() {
        let code = run_never_touched_mutating_cli(&["--config", "cfg.toml"]);
        assert_eq!(code, ExitCode::Usage);
    }

    #[allow(clippy::too_many_arguments)]
    fn run_mutating_cli_expecting_a_startup_refusal<R>(
        read_config: R,
        read_identity: impl FnOnce() -> Result<
            crate::platform::PlatformIdentity,
            crate::host::IdentityError,
        >,
        runtime_dir_value: Option<&str>,
    ) -> ExitCode
    where
        R: FnOnce(&str) -> io::Result<String>,
    {
        mutating::run_cli(
            ["--config", "cfg.toml", "--foreground"],
            read_config,
            &policy(),
            read_identity,
            runtime_dir_value,
            panicking_build_executor,
            &mut NeverTelemetrySource,
            &mut NeverScheduleClock,
            &mut NeverSleeper,
            &mut NeverCancellation,
            &mut NeverSignalSource,
            &mut AlwaysHeldInhibitor,
            &mut NeverConfigReloadReader,
            &mut RecordingLogSink::default(),
            &mut Vec::new(),
        )
    }

    #[test]
    fn mutating_cli_maps_invalid_configuration_syntax_to_the_expected_exit_code() {
        let code = run_mutating_cli_expecting_a_startup_refusal(
            |_: &str| Ok("not valid toml [[[".to_owned()),
            || Ok(identity()),
            None,
        );
        assert_eq!(code, ExitCode::InvalidConfigSyntax);
    }

    #[test]
    fn mutating_cli_maps_a_semantic_configuration_violation_to_invalid_config_semantics() {
        let code = run_mutating_cli_expecting_a_startup_refusal(
            |_: &str| Ok(invalid_semantic_source()),
            || Ok(identity()),
            None,
        );
        assert_eq!(code, ExitCode::InvalidConfigSemantics);
    }

    #[test]
    fn mutating_cli_maps_a_configuration_read_failure_to_permission_or_transport() {
        let code = run_mutating_cli_expecting_a_startup_refusal(
            |_: &str| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            || Ok(identity()),
            None,
        );
        assert_eq!(code, ExitCode::Permission);

        let code = run_mutating_cli_expecting_a_startup_refusal(
            |_: &str| Err(io::Error::from(io::ErrorKind::NotFound)),
            || Ok(identity()),
            None,
        );
        assert_eq!(code, ExitCode::Transport);
    }

    #[test]
    fn mutating_cli_rejects_a_configuration_with_no_policy_table() {
        // Distinct from `mutating_cli_maps_a_semantic_configuration_violation_to_invalid_config_semantics`
        // above, which fails `crate::config::validate` itself:
        // `config_source_without_policy` is fully valid syntax and
        // semantics on its own, but `run_cli`'s own explicit
        // `configuration.policy().is_none()` check (this module's own extra
        // prerequisite beyond `observe::run_cli`'s) refuses it before the
        // runtime directory is even resolved.
        let code = run_mutating_cli_expecting_a_startup_refusal(
            |_: &str| Ok(config_source_without_policy()),
            || Ok(identity()),
            None,
        );
        assert_eq!(code, ExitCode::InvalidConfigSemantics);
    }

    #[test]
    fn mutating_cli_maps_a_platform_identity_read_failure_to_the_expected_exit_code() {
        let code = run_mutating_cli_expecting_a_startup_refusal(
            |_: &str| Ok(config_source(None)),
            || {
                Err(crate::host::IdentityError::Read {
                    field: crate::platform::IdentityField::SysVendor,
                    kind: ReadFailureKind::Missing,
                })
            },
            None,
        );
        assert_eq!(code, ExitCode::Transport);
    }

    #[test]
    fn mutating_cli_maps_a_platform_mismatch_to_unsupported() {
        let code = run_mutating_cli_expecting_a_startup_refusal(
            |_: &str| Ok(config_source(None)),
            || Ok(mismatched_identity()),
            None,
        );
        assert_eq!(code, ExitCode::Unsupported);
    }

    #[test]
    fn mutating_cli_maps_a_runtime_directory_resolution_failure_to_transport() {
        // `runtime_dir_value: None` mirrors `crate::snapshot::resolve_runtime_dir`'s
        // own `RuntimeDirNotSet` case, reached only after configuration,
        // `[policy]`, and platform identity have already succeeded.
        let code = run_mutating_cli_expecting_a_startup_refusal(
            |_: &str| Ok(config_source(None)),
            || Ok(identity()),
            None,
        );
        assert_eq!(code, ExitCode::Transport);
    }

    #[test]
    fn mutating_cli_lock_already_held_is_a_structured_contended_refusal_with_a_distinct_exit_code()
    {
        // Pre-acquires the real, temp-dir-scoped mutation lock (mirroring
        // `crate::lock::tests::a_second_acquisition_while_the_first_guard_is_held_is_rejected_with_our_own_pid`'s
        // own established fixture pattern) so `run_cli`'s own real
        // `crate::lock::acquire_lock` call genuinely contends against a
        // live holder in this same process -- a distinct exit code from
        // every earlier refusal above (`ExitCode::LockContention`, not
        // `Usage`/`InvalidConfigSyntax`/`InvalidConfigSemantics`/
        // `Unsupported`/`Transport`).
        let runtime = DaemonRuntimeFixture::new();
        let _holder = crate::lock::acquire_lock(runtime.root()).expect("acquire fixture lock");
        let runtime_dir = runtime.root().to_str().expect("utf8 path").to_owned();
        let code = run_mutating_cli_expecting_a_startup_refusal(
            |_: &str| Ok(config_source(None)),
            || Ok(identity()),
            Some(runtime_dir.as_str()),
        );
        assert_eq!(code, ExitCode::LockContention);
        assert_ne!(code, ExitCode::Usage);
    }

    #[test]
    fn mutating_cli_maps_a_build_executor_failure_to_the_expected_exit_code_and_still_releases_the_lock()
     {
        let runtime = DaemonRuntimeFixture::new();
        let runtime_dir = runtime.root().to_str().expect("utf8 path").to_owned();
        let mut output = Vec::new();
        let code = mutating::run_cli(
            ["--config", "cfg.toml", "--foreground"],
            |_: &str| Ok(config_source(None)),
            &policy(),
            || Ok(identity()),
            Some(runtime_dir.as_str()),
            |_guard: SharedLockGuard,
             _dir: &Path,
             _cfg: &Configuration|
             -> Result<FakeActionExecutor, crate::ec::EcError> {
                Err(crate::ec::EcError::Syscall(crate::ec::SyscallFailure {
                    operation: crate::ec::SyscallOperation::Open,
                    raw_os_error: Some(2),
                }))
            },
            &mut NeverTelemetrySource,
            &mut NeverScheduleClock,
            &mut NeverSleeper,
            &mut NeverCancellation,
            &mut NeverSignalSource,
            &mut AlwaysHeldInhibitor,
            &mut NeverConfigReloadReader,
            &mut RecordingLogSink::default(),
            &mut output,
        );
        assert_eq!(code, ExitCode::Transport);
        assert!(
            String::from_utf8(output)
                .expect("utf8 output")
                .contains("cannot open the EC for writing")
        );
        // The lock must be released even though `build_executor` failed
        // strictly after `run_cli`'s own real acquisition succeeded: a
        // fresh acquisition against the same runtime directory succeeds
        // immediately.
        let _reacquired = crate::lock::acquire_lock(runtime.root())
            .expect("lock released after a build_executor failure");
    }

    /// Wraps a [`FakeActionExecutor`] plus an externally shared call log, so
    /// the happy-path test below can assert on executor calls even though
    /// the executor `build_executor` constructs is consumed inside
    /// `run_cli` and never handed back to the caller (unlike a direct
    /// `mutating::run_daemon` test, which owns its planner/executor
    /// throughout).
    struct RecordingBuildExecutor {
        fake: FakeActionExecutor,
        calls: Rc<RefCell<Vec<(String, SampleEpoch)>>>,
    }
    impl ActionExecutor for RecordingBuildExecutor {
        fn apply(&mut self, profile_name: &str, epoch: SampleEpoch) -> ExecutorOutcome {
            self.calls
                .borrow_mut()
                .push((profile_name.to_owned(), epoch));
            self.fake.apply(profile_name, epoch)
        }
    }

    #[test]
    fn mutating_cli_runs_two_ticks_to_termination_via_a_fake_build_executor_and_records_every_apply_call()
     {
        // The full happy path: every prerequisite genuinely succeeds,
        // `build_executor` is called exactly once with the real, held lock
        // and the parsed configuration, and the runtime loop then drives
        // two real ticks (responsive, then a boost-triggering sample)
        // before a `Signal::Terminate` -- mirroring
        // `mutating_stop_with_baseline_behavior_applies_the_baseline_through_the_same_planner_executor_path`'s
        // proven-correct cadence, but reached through the CLI seam
        // end-to-end rather than a direct `mutating::run_daemon` call.
        let runtime = DaemonRuntimeFixture::new();
        let runtime_dir = runtime.root().to_str().expect("utf8 path").to_owned();
        let mut fake_executor = FakeActionExecutor::new();
        fake_executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        fake_executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (50, 80))));
        let calls: Rc<RefCell<Vec<(String, SampleEpoch)>>> = Rc::new(RefCell::new(Vec::new()));
        let calls_for_closure = Rc::clone(&calls);

        let first = valid_sample(0, 0);
        let boosting = boost_triggering_sample(1, 1, &first);
        let mut telemetry = FakeTelemetrySource::new([Ok(first), Ok(boosting)]);
        let mut clock = FakeScheduleClock::new([0, 1, 2]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation =
            FakeCancellation::new([false, false, false, false, false, false, false]);
        let mut signals = FakeSignalSource::new([None, None, Some(Signal::Terminate)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut output = Vec::new();

        let code = mutating::run_cli(
            ["--config", "cfg.toml", "--foreground"],
            |_: &str| Ok(config_source(None)),
            &policy(),
            || Ok(identity()),
            Some(runtime_dir.as_str()),
            move |_guard: SharedLockGuard, _dir: &Path, _cfg: &Configuration| {
                Ok::<_, crate::ec::EcError>(RecordingBuildExecutor {
                    fake: fake_executor,
                    calls: calls_for_closure,
                })
            },
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut output,
        );

        assert_eq!(code, ExitCode::Success);
        assert_eq!(
            String::from_utf8(output).expect("utf8 output"),
            "framework-fand: terminated\n"
        );
        assert!(matches!(
            log.events.first(),
            Some(LogEvent::PlatformVerified { .. })
        ));
        assert!(
            log.events
                .iter()
                .any(|event| matches!(event, LogEvent::BaselineCaptureReference { .. })),
            "mutating mode's own startup_extra_log fires through the CLI seam too"
        );
        assert!(
            log.events.iter().any(|event| matches!(
                event,
                LogEvent::ReadbackVerification {
                    outcome: ReadbackOutcomeLog::Applied,
                    ..
                }
            )),
            "both real applies are logged with a confirmed readback outcome"
        );
        assert_eq!(
            calls.borrow().as_slice(),
            &[
                ("responsive".to_owned(), SampleEpoch::new(0)),
                ("boost".to_owned(), SampleEpoch::new(1)),
            ]
        );
        // The lock is released on return, exactly like every direct
        // `mutating::run_daemon` test above.
        let _reacquired =
            crate::lock::acquire_lock(runtime.root()).expect("lock released after run_cli returns");
    }

    #[test]
    fn mutating_error_code_helpers_map_every_variant_to_the_expected_exit_code() {
        // Golden mapping tests for the mutating module's own private
        // helpers, mirroring `daemon_error_code_maps_every_variant_to_the_expected_exit_code`
        // for observe's equivalent.
        assert_eq!(
            mutating::lock_error_code(&crate::lock::LockError::Contended { holder_pid: None }),
            ExitCode::LockContention
        );
        assert_eq!(
            mutating::lock_error_code(&crate::lock::LockError::Io(io::ErrorKind::Other)),
            ExitCode::Transport
        );
        assert_eq!(
            mutating::lock_error_code(&crate::lock::LockError::Directory(
                crate::snapshot::SnapshotError::RuntimeDirEscape
            )),
            ExitCode::Transport
        );
        assert_eq!(
            mutating::runtime_dir_error_code(&crate::snapshot::SnapshotError::RuntimeDirEscape),
            ExitCode::Transport
        );
        assert_eq!(
            mutating::daemon_error_code(&DaemonError::Schedule(ScheduleError::ClockBackwards)),
            ExitCode::Verification
        );
        assert_eq!(
            mutating::daemon_error_code(&DaemonError::TelemetrySource(io::ErrorKind::Other)),
            ExitCode::Transport
        );
        assert_eq!(
            mutating::daemon_error_code(&DaemonError::Sink(io::ErrorKind::Other)),
            ExitCode::Transport
        );
        assert_eq!(
            mutating::daemon_error_code(&DaemonError::LockAcquire(
                crate::lock::LockError::Contended { holder_pid: None }
            )),
            ExitCode::LockContention
        );
        assert_eq!(
            mutating::daemon_error_code(&DaemonError::SleepCoordination(SleepInhibitorError {
                detail: "sleep hook unavailable".to_owned()
            })),
            ExitCode::Transport
        );
    }

    #[test]
    fn pre_acquired_mutation_lock_refuses_confirmation_when_the_guard_is_absent() {
        // The defensive arm `run_cli` itself can never reach (it always
        // populates the guard before constructing the wrapper): an empty
        // shared guard must confirm as contended, never Ok.
        let mut lock = mutating::PreAcquiredMutationLock {
            guard: Rc::new(RefCell::new(None)),
        };
        assert!(matches!(
            lock.acquire(),
            Err(crate::lock::LockError::Contended { holder_pid: None })
        ));
        assert!(!lock.poll_lost());
    }

    #[test]
    fn mutating_cli_reports_cancellation_with_a_clean_success_exit() {
        // `Ok(DaemonOutcome::Cancelled)` presentation arm: cancellation at
        // the first checkpoint ends the run before any sample.
        let runtime = DaemonRuntimeFixture::new();
        let runtime_dir = runtime.root().to_str().expect("utf8 path").to_owned();
        let mut telemetry = FakeTelemetrySource::new([]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([true]);
        let mut signals = FakeSignalSource::new([]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut output = Vec::new();

        let code = mutating::run_cli(
            ["--config", "cfg.toml", "--foreground"],
            |_: &str| Ok(config_source(None)),
            &policy(),
            || Ok(identity()),
            Some(runtime_dir.as_str()),
            |_guard: SharedLockGuard, _dir: &Path, _cfg: &Configuration| {
                Ok::<_, crate::ec::EcError>(FakeActionExecutor::new())
            },
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut output,
        );

        assert_eq!(code, ExitCode::Success);
        assert_eq!(
            String::from_utf8(output).expect("utf8 output"),
            "framework-fand: cancelled\n"
        );
    }

    #[test]
    fn mutating_cli_maps_a_runtime_loop_error_through_its_own_daemon_error_code() {
        // `Err(error)` presentation arm: a hard telemetry source failure
        // mid-run surfaces as a structured error with the mapped exit code.
        let runtime = DaemonRuntimeFixture::new();
        let runtime_dir = runtime.root().to_str().expect("utf8 path").to_owned();
        let mut telemetry = FakeTelemetrySource::new([Err(TelemetrySourceError {
            kind: io::ErrorKind::Other,
        })]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false]);
        let mut signals = FakeSignalSource::new([None]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut output = Vec::new();

        let code = mutating::run_cli(
            ["--config", "cfg.toml", "--foreground"],
            |_: &str| Ok(config_source(None)),
            &policy(),
            || Ok(identity()),
            Some(runtime_dir.as_str()),
            |_guard: SharedLockGuard, _dir: &Path, _cfg: &Configuration| {
                Ok::<_, crate::ec::EcError>(FakeActionExecutor::new())
            },
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut output,
        );

        assert_eq!(code, ExitCode::Transport);
        let text = String::from_utf8(output).expect("utf8 output");
        assert!(
            text.starts_with("framework-fand: error\n"),
            "unexpected presentation: {text}"
        );
    }

    // ---- Phase 4.5 Slice 4.5.1: suspend/resume lifecycle contract --------
    //
    // These tests are the regression specification for
    // `docs/impl-log/phase-4.5-suspend-resume-viability.md` Slice 4.5.1:
    // once quiescing starts, no new sample, policy decision, trace record,
    // non-lifecycle log event, or executor call may begin, and resume must
    // never reuse pre-suspend CPU counters, sysfs discovery, policy dwell,
    // or an expired pre-suspend deadline as fresh input.

    #[test]
    fn sleep_entering_before_any_tick_quiesces_without_sampling() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([]);
        let mut clock = FakeScheduleClock::new([0, 5]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([
            Some(Signal::SleepEntering),
            Some(Signal::SleepLeft),
            Some(Signal::Terminate),
        ]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();

        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));

        // No sample ever began: quiescing preceded the first tick's
        // sampling, and the post-resume terminate arrived at the
        // top-of-loop checkpoint before any post-resume sample.
        assert!(telemetry.epochs.is_empty());
        assert_eq!(telemetry.reinitialize_calls, 1);
        assert!(sleeper.deadlines.is_empty());

        // The trace holds startup metadata only: no sample, decision,
        // action, or error record was written after quiescing started.
        assert_eq!(decode(&sink), vec![TraceRecord::Metadata(context)]);

        // Exact lifecycle log sequence, nothing else.
        assert_eq!(log.events.len(), 4);
        assert!(matches!(log.events[0], LogEvent::PlatformVerified { .. }));
        assert_eq!(log.events[1], LogEvent::SleepQuiesced);
        assert_eq!(log.events[2], LogEvent::SleepResumed);
        assert_eq!(
            log.events[3],
            LogEvent::GracefulShutdown {
                reason: ShutdownReasonLog::Terminated,
                action: StopAction::ObserveWriteFree,
            }
        );
    }

    /// Convenience: the `(previous_state, next_state)` labels of every
    /// decision record in `records`, in order.
    fn decision_state_labels(records: &[TraceRecord]) -> Vec<(String, String)> {
        records
            .iter()
            .filter_map(|record| match record {
                TraceRecord::Decision(decision) => {
                    Some((decision.previous_state.clone(), decision.next_state.clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// Convenience: the `(candidate_fan_off_kelvin, candidate_fan_max_kelvin)`
    /// endpoints of every proposed-action record in `records`, in order
    /// (the trace schema identifies a proposal by its candidate endpoints,
    /// not a profile name).
    fn proposed_candidates(records: &[TraceRecord]) -> Vec<(u32, u32)> {
        records
            .iter()
            .filter_map(|record| match record {
                TraceRecord::ProposedAction(action) => Some((
                    action.candidate_fan_off_kelvin,
                    action.candidate_fan_max_kelvin,
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn sleep_after_a_completed_tick_preserves_its_full_record_set_and_resumes_a_fresh_epoch() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([
            Ok(valid_sample(0, 0)),
            Ok(valid_sample(1, 11)),
            Ok(valid_sample(2, 12)),
        ]);
        // Initial origin 0; tick 0 finishes at 0; resume origin 10.5s;
        // tick 1 finishes at 10.6s; tick 2 finishes at 11.9s.
        let mut clock = FakeScheduleClock {
            values: [
                Ok(time(0)),
                Ok(time(0)),
                Ok(MonotonicTime::new(Duration::from_millis(10_500))),
                Ok(MonotonicTime::new(Duration::from_millis(10_600))),
                Ok(MonotonicTime::new(Duration::from_millis(11_900))),
            ]
            .into(),
            order: None,
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([
            None,
            Some(Signal::SleepEntering),
            Some(Signal::SleepLeft),
            None,
            None,
            Some(Signal::Terminate),
        ]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();

        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));

        // Tick 0's full all-or-nothing record set survived the mid-run
        // sleep notification; nothing was recorded between quiesce and
        // resume; ticks 1-2's records follow the resume.
        let records = decode(&sink);
        assert_eq!(records.len(), 9);
        assert!(matches!(records[0], TraceRecord::Metadata(_)));
        assert!(matches!(records[1], TraceRecord::Sample(_)));
        assert!(matches!(records[2], TraceRecord::Decision(_)));
        assert!(matches!(records[3], TraceRecord::ProposedAction(_)));
        assert!(matches!(records[4], TraceRecord::Sample(_)));
        assert!(matches!(records[5], TraceRecord::Decision(_)));
        assert!(matches!(records[6], TraceRecord::Sample(_)));
        assert!(matches!(records[7], TraceRecord::Decision(_)));
        assert!(matches!(records[8], TraceRecord::ProposedAction(_)));

        // The pre-suspend tick ran responsive; the first post-resume tick
        // starts a fresh telemetry epoch in `degraded` (fresh valid-sample
        // dwell required before any write-permitting state), so it
        // proposes nothing; the second earns recovery.
        assert_eq!(
            decision_state_labels(&records),
            [
                ("responsive".to_owned(), "responsive".to_owned()),
                ("degraded".to_owned(), "degraded".to_owned()),
                ("degraded".to_owned(), "responsive".to_owned()),
            ]
        );
        // The recovery tick re-proposes the *same* responsive endpoints the
        // pre-suspend tick proposed: without the resume-time planner reset,
        // that identical proposal would have been suppressed as a repeat.
        let proposals = proposed_candidates(&records);
        assert_eq!(proposals.len(), 2);
        assert_eq!(proposals[0], proposals[1]);

        // Epochs continue monotonically across the suspend -- a pre-suspend
        // epoch number is never reused -- and telemetry was reinitialized
        // exactly once.
        assert_eq!(
            telemetry.epochs,
            [
                SampleEpoch::new(0),
                SampleEpoch::new(1),
                SampleEpoch::new(2)
            ]
        );
        assert_eq!(telemetry.reinitialize_calls, 1);

        // The scheduling origin restarted from the fresh post-resume clock
        // reading (10.5s), so tick 1's deadline is 11.5s -- not the 11.0s a
        // pre-suspend-aligned origin would produce, and with no catch-up
        // burst of extra deadlines.
        assert_eq!(
            sleeper.deadlines,
            [
                time(1),
                MonotonicTime::new(Duration::from_millis(11_500)),
                MonotonicTime::new(Duration::from_millis(12_500)),
            ]
        );

        // Exact log sequence around the lifecycle events.
        let tags: Vec<&str> = log.events.iter().map(log_event_tag).collect();
        assert_eq!(
            tags,
            [
                "PlatformVerified",
                "ProfileTransition",
                "ThermalConfiguration",
                "SleepQuiesced",
                "SleepResumed",
                "ProfileTransition",
                "ProfileTransition",
                "Recovered",
                "ThermalConfiguration",
                "GracefulShutdown",
            ]
        );
    }

    #[test]
    fn resume_discards_pre_suspend_boost_dwell_and_requires_fresh_valid_samples_to_recover() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let first = valid_sample(0, 0);
        let boosting = boost_triggering_sample(1, 1, &first);
        let mut telemetry = FakeTelemetrySource::new([
            Ok(first),
            Ok(boosting),
            Ok(valid_sample(2, 20)),
            Ok(valid_sample(3, 21)),
        ]);
        let mut clock = FakeScheduleClock::new([0, 0, 1, 20, 20, 21]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([
            None,
            None,
            Some(Signal::SleepEntering),
            Some(Signal::SleepLeft),
            None,
            None,
            Some(Signal::Terminate),
        ]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();

        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));

        // Pre-suspend: responsive, then a genuine boost entry. Post-resume:
        // the boost dwell (minimum duration, low-load dwell, boost start
        // time) is gone -- the reducer restarts degraded and must earn
        // `recovery_valid_samples = 2` fresh consecutive valid samples
        // before returning to responsive. No post-resume decision is ever
        // `boost` without re-satisfying entry criteria from scratch.
        let records = decode(&sink);
        assert_eq!(
            decision_state_labels(&records),
            [
                ("responsive".to_owned(), "responsive".to_owned()),
                ("responsive".to_owned(), "boost".to_owned()),
                ("degraded".to_owned(), "degraded".to_owned()),
                ("degraded".to_owned(), "responsive".to_owned()),
            ]
        );
        // The planner's pre-suspend proposal state was reset too: the
        // recovery tick re-proposes the responsive endpoints from scratch
        // (third proposal, identical to the first) instead of staying
        // suppressed by pre-suspend bookkeeping.
        let proposals = proposed_candidates(&records);
        assert_eq!(proposals.len(), 3);
        assert_eq!(
            proposals[0], proposals[2],
            "recovery re-proposes responsive"
        );
        assert_ne!(proposals[0], proposals[1], "boost endpoints differ");
        assert_eq!(telemetry.reinitialize_calls, 1);
        assert_eq!(sleeper.deadlines, [time(1), time(2), time(21), time(22)]);
        // Recovery is logged; there is deliberately no `Degraded` log event
        // for the resume itself (the reducer was reset, not fed an invalid
        // sample -- `LogEvent::SleepResumed` is the lifecycle evidence).
        let tags: Vec<&str> = log.events.iter().map(log_event_tag).collect();
        assert!(tags.contains(&"Recovered"));
        assert!(!tags.contains(&"Degraded"));
    }

    #[test]
    fn sleep_left_without_a_preceding_suspend_notification_is_ignored() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, true]);
        let mut signals = FakeSignalSource::new([Some(Signal::SleepLeft)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();

        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));

        // The tick proceeded normally: nothing was quiesced, so nothing
        // was reinitialized or treated as a fresh epoch.
        assert_eq!(telemetry.epochs, [SampleEpoch::new(0)]);
        assert_eq!(telemetry.reinitialize_calls, 0);
        let tags: Vec<&str> = log.events.iter().map(log_event_tag).collect();
        assert!(!tags.contains(&"SleepQuiesced"));
        assert!(!tags.contains(&"SleepResumed"));
        let records = decode(&sink);
        assert!(matches!(records[1], TraceRecord::Sample(_)));
    }

    #[test]
    fn repeated_sleep_entering_is_idempotent_and_cancellation_while_suspended_stops_gracefully() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([false, false, true]);
        let mut signals =
            FakeSignalSource::new([Some(Signal::SleepEntering), Some(Signal::SleepEntering)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();

        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Cancelled));

        assert!(telemetry.epochs.is_empty());
        assert_eq!(telemetry.reinitialize_calls, 0);
        assert_eq!(decode(&sink), vec![TraceRecord::Metadata(context)]);
        // Exactly one quiesce event despite the repeated notification, and
        // no resume event: the stop happened while still suspended.
        let tags: Vec<&str> = log.events.iter().map(log_event_tag).collect();
        assert_eq!(
            tags,
            ["PlatformVerified", "SleepQuiesced", "GracefulShutdown"]
        );
    }

    #[test]
    fn mutating_stop_while_suspended_suppresses_the_stop_time_apply_and_every_executor_call() {
        let config = configuration(Some("baseline"));
        let context = context_for(&config);
        let executor = FakeActionExecutor::new();
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped);
        let mut telemetry = FakeTelemetrySource::new([]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals =
            FakeSignalSource::new([Some(Signal::SleepEntering), Some(Signal::Terminate)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();

        let outcome = mutating::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));

        // No executor call of any kind -- not per-tick (no tick began after
        // quiescing) and not the `stop_behavior = "baseline"` stop-time
        // apply, which is suppressed because the stop arrived while
        // suspended and post-quiesce EC state is unproven.
        assert_eq!(planner.executor().call_count(), 0);
        assert_eq!(decode(&sink), vec![TraceRecord::Metadata(context)]);
        assert_eq!(
            log.events.last(),
            Some(&LogEvent::GracefulShutdown {
                reason: ShutdownReasonLog::Terminated,
                action: StopAction::SuspendedSuppressed,
            })
        );
    }

    #[test]
    fn reload_signal_while_suspended_is_deferred_until_after_resume() {
        let config = configuration(None);
        let context = context_for(&config);
        let reloaded = {
            let document =
                crate::config::parse(&reloaded_config_source(None)).expect("valid syntax");
            crate::config::validate(&document, &policy()).expect("valid semantics")
        };
        let new_context = context_for(&reloaded);
        assert_ne!(
            context.configuration_digest,
            new_context.configuration_digest
        );
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 5, 5]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([
            Some(Signal::SleepEntering),
            Some(Signal::ReloadConfig),
            Some(Signal::SleepLeft),
            None,
            Some(Signal::Terminate),
        ]);
        let mut reload = FakeConfigReloadReader::new([Ok(reloaded_config_source(None))]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();

        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));

        // The reload was neither dropped nor applied against the quiesced
        // runtime: it happened exactly once, after resume, emitting the
        // fresh metadata record before the first post-resume sample.
        let records = decode(&sink);
        assert_eq!(records.len(), 4);
        assert_eq!(records[0], TraceRecord::Metadata(context));
        assert_eq!(records[1], TraceRecord::Metadata(new_context));
        assert!(matches!(records[2], TraceRecord::Sample(_)));
        assert!(matches!(records[3], TraceRecord::Decision(_)));
        let tags: Vec<&str> = log.events.iter().map(log_event_tag).collect();
        assert_eq!(
            tags,
            [
                "PlatformVerified",
                "SleepQuiesced",
                "SleepResumed",
                "ConfigurationReloadSucceeded",
                "ProfileTransition",
                "GracefulShutdown",
            ]
        );
    }

    #[test]
    fn resume_reinitialization_failure_fails_closed_with_a_trailing_error_record() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry =
            FakeTelemetrySource::new([]).with_reinitialize_results([Err(TelemetrySourceError {
                kind: io::ErrorKind::PermissionDenied,
            })]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals =
            FakeSignalSource::new([Some(Signal::SleepEntering), Some(Signal::SleepLeft)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();

        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(
            outcome,
            Err(DaemonError::TelemetrySource(
                io::ErrorKind::PermissionDenied
            ))
        );

        // Fail closed: no sample was ever taken through the source whose
        // post-resume validity could not be established, and the trace ends
        // with a structured error record naming the resume path.
        assert!(telemetry.epochs.is_empty());
        let records = decode(&sink);
        assert_eq!(records.len(), 2);
        match &records[1] {
            TraceRecord::Error(error) => {
                assert_eq!(error.category, "resume_reinitialize");
                assert!(error.message.contains("PermissionDenied"));
            }
            other => panic!("expected a trailing error record, got {other:?}"),
        }
        // Quiesced but never resumed: the lifecycle log reflects exactly
        // what completed.
        let tags: Vec<&str> = log.events.iter().map(log_event_tag).collect();
        assert_eq!(tags, ["PlatformVerified", "SleepQuiesced"]);
    }

    #[test]
    fn suspended_wait_schedule_failures_are_structured_errors() {
        // Clock failure while waiting suspended.
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([]);
        let mut clock = FakeScheduleClock {
            values: [Ok(time(0)), Err(ScheduleError::SleepFailed)].into(),
            order: None,
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([Some(Signal::SleepEntering)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        assert_eq!(
            observe::run_daemon(
                context.clone(),
                &mut planner,
                &policy(),
                &mut telemetry,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                &mut signals,
                &mut AlwaysHeldInhibitor,
                &mut reload,
                &mut log,
                &mut sink,
            ),
            Err(DaemonError::Schedule(ScheduleError::SleepFailed))
        );

        // Sleeper failure while waiting suspended.
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([]);
        let mut clock = FakeScheduleClock::new([0, 5]);
        let mut sleeper = FakeSleeper {
            outcomes: [Err(ScheduleError::SleepFailed)].into(),
            deadlines: Vec::new(),
            order: None,
        };
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([Some(Signal::SleepEntering)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        assert_eq!(
            observe::run_daemon(
                context.clone(),
                &mut planner,
                &policy(),
                &mut telemetry,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                &mut signals,
                &mut AlwaysHeldInhibitor,
                &mut reload,
                &mut log,
                &mut sink,
            ),
            Err(DaemonError::Schedule(ScheduleError::SleepFailed))
        );
        // The suspended wait polls one interval at a time from the current
        // clock reading.
        assert_eq!(sleeper.deadlines, [time(6)]);

        // Deadline overflow while waiting suspended.
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([]);
        let mut clock = FakeScheduleClock {
            values: [Ok(time(0)), Ok(MonotonicTime::new(Duration::MAX))].into(),
            order: None,
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([Some(Signal::SleepEntering)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();
        assert_eq!(
            observe::run_daemon(
                context.clone(),
                &mut planner,
                &policy(),
                &mut telemetry,
                &mut clock,
                &mut sleeper,
                &mut cancellation,
                &mut signals,
                &mut AlwaysHeldInhibitor,
                &mut reload,
                &mut log,
                &mut sink,
            ),
            Err(DaemonError::Schedule(ScheduleError::ClockOverflow))
        );
    }

    #[test]
    fn interrupted_suspended_wait_re_polls_and_still_resumes() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([]);
        let mut clock = FakeScheduleClock::new([0, 5, 7]);
        let mut sleeper = FakeSleeper {
            outcomes: [Ok(SleepOutcome::Interrupted)].into(),
            deadlines: Vec::new(),
            order: None,
        };
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([
            Some(Signal::SleepEntering),
            None,
            Some(Signal::SleepLeft),
            Some(Signal::Terminate),
        ]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();

        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));
        assert_eq!(sleeper.deadlines, [time(6)]);
        assert_eq!(telemetry.reinitialize_calls, 1);
    }

    #[test]
    fn quiesce_time_sink_flush_failure_is_a_structured_sink_error() {
        /// Writes succeed; the first flush (startup metadata) succeeds; the
        /// second flush -- the quiesce-time boundary flush -- fails.
        struct SecondFlushFails {
            flushes: usize,
        }
        impl Write for SecondFlushFails {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                self.flushes += 1;
                if self.flushes >= 2 {
                    Err(io::Error::from(io::ErrorKind::WriteZero))
                } else {
                    Ok(())
                }
            }
        }
        impl TraceSinkLifecycle for SecondFlushFails {}

        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([]);
        let mut clock = FakeScheduleClock::new([0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([Some(Signal::SleepEntering)]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = SecondFlushFails { flushes: 0 };

        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Err(DaemonError::Sink(io::ErrorKind::WriteZero)));
        // The failure happened before the quiesce completed: no
        // `SleepQuiesced` event was logged for a boundary that was never
        // reached.
        let tags: Vec<&str> = log.events.iter().map(log_event_tag).collect();
        assert_eq!(tags, ["PlatformVerified"]);
    }

    #[test]
    fn mutating_resume_requires_fresh_valid_dwell_before_the_next_executor_call() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
        let mut planner = MutatingPlanner::new(&config, executor).unwrap();
        let dropped = Rc::new(RefCell::new(false));
        let lock = FakeMutationLock::acquires_ok(dropped);
        let mut telemetry = FakeTelemetrySource::new([
            Ok(valid_sample(0, 0)),
            Ok(valid_sample(1, 20)),
            Ok(valid_sample(2, 21)),
        ]);
        let mut clock = FakeScheduleClock::new([0, 0, 19, 19, 20]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([
            None,
            Some(Signal::SleepEntering),
            Some(Signal::SleepLeft),
            None,
            None,
            Some(Signal::Terminate),
        ]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = Vec::new();

        let outcome = mutating::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            lock,
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut AlwaysHeldInhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));

        // Exactly two executor calls: the pre-suspend initial apply
        // (epoch 0) and the post-recovery re-apply (epoch 2). The first
        // post-resume tick (epoch 1) is degraded -- fresh valid-sample
        // dwell is required before any mutating proposal -- so it must not
        // call the executor even though the pre-suspend confirmation named
        // the very same profile (the planner reset forgets it).
        assert_eq!(
            planner.executor().calls(),
            [
                ("responsive".to_owned(), SampleEpoch::new(0)),
                ("responsive".to_owned(), SampleEpoch::new(2)),
            ]
        );
        let records = decode(&sink);
        assert_eq!(
            decision_state_labels(&records),
            [
                ("responsive".to_owned(), "responsive".to_owned()),
                ("degraded".to_owned(), "degraded".to_owned()),
                ("degraded".to_owned(), "responsive".to_owned()),
            ]
        );
        assert_eq!(telemetry.reinitialize_calls, 1);
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record, TraceRecord::CompletedAction(_)))
                .count(),
            2
        );
    }

    // ---- sleep coordination: inhibitor + trace-sink lifecycle (4.5.3A) --

    #[test]
    fn sleep_inhibitor_is_held_before_any_write_released_after_the_quiesce_barrier_and_reacquired_on_resume()
     {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let order: OrderLog = Rc::new(RefCell::new(Vec::new()));
        let mut telemetry =
            FakeTelemetrySource::new([Ok(valid_sample(0, 0)), Ok(valid_sample(1, 11))])
                .with_order(order.clone());
        let mut clock = FakeScheduleClock {
            values: [
                Ok(time(0)),
                Ok(time(0)),
                Ok(MonotonicTime::new(Duration::from_millis(10_500))),
                Ok(MonotonicTime::new(Duration::from_millis(10_600))),
            ]
            .into(),
            order: None,
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([
            None,
            Some(Signal::SleepEntering),
            Some(Signal::SleepLeft),
            None,
            Some(Signal::Terminate),
        ]);
        let mut inhibitor = FakeSleepInhibitor::new([Ok(()), Ok(())]).with_order(order.clone());
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = FakeLifecycleSink::new().with_order(order.clone());

        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut inhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));

        // Exactly one suspend: acquired at startup and once more on
        // resume, released exactly once, quiesced exactly once, resume
        // segment consulted exactly once (`Continued` keeps one segment).
        assert_eq!(inhibitor.acquire_calls, 2);
        assert_eq!(inhibitor.release_calls, 1);
        assert_eq!(sink.quiesce_calls, 1);
        assert_eq!(sink.resume_calls, 1);
        assert_eq!(sink.segments.len(), 1);

        // The startup acquisition precedes every other seam call --
        // including the metadata write -- mirroring the mutation lock's
        // own "no write of any kind before it is held" startup precedent.
        let sequence = order.borrow().clone();
        assert_eq!(
            sequence.first().map(String::as_str),
            Some("inhibitor_acquire")
        );

        // The full lifecycle protocol, in order: quiesce barrier strictly
        // before release (sleep can never proceed past an unquiesced
        // trace), and on resume: telemetry reinitialization, then
        // re-acquisition, then the segment decision -- all strictly before
        // the first post-resume sample.
        let lifecycle: Vec<&str> = sequence
            .iter()
            .map(String::as_str)
            .filter(|label| {
                matches!(
                    *label,
                    "inhibitor_acquire"
                        | "inhibitor_release"
                        | "sink_quiesce"
                        | "sink_begin_resume_segment"
                        | "reinitialize"
                        | "sample"
                )
            })
            .collect();
        assert_eq!(
            lifecycle,
            [
                "inhibitor_acquire",
                "sample",
                "sink_quiesce",
                "inhibitor_release",
                "reinitialize",
                "inhibitor_acquire",
                "sink_begin_resume_segment",
                "sample",
            ]
        );
    }

    #[test]
    fn startup_sleep_inhibitor_failure_fails_closed_before_any_record_log_or_sample() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([]);
        let mut clock = FakeScheduleClock::new([]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([]);
        let mut inhibitor = FakeSleepInhibitor::new([Err(SleepInhibitorError {
            detail: "sleep hook unavailable".to_owned(),
        })]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = FakeLifecycleSink::new();

        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut inhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(
            outcome,
            Err(DaemonError::SleepCoordination(SleepInhibitorError {
                detail: "sleep hook unavailable".to_owned()
            }))
        );
        // Fails closed before anything else: no trace bytes (not even
        // metadata), no log events, no sample, and nothing to release.
        assert_eq!(sink.segments, [Vec::<u8>::new()]);
        assert!(log.events.is_empty());
        assert!(telemetry.epochs.is_empty());
        assert_eq!(inhibitor.release_calls, 0);
    }

    #[test]
    fn resume_inhibitor_reacquisition_failure_fails_closed_with_a_trailing_error_record() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals =
            FakeSignalSource::new([None, Some(Signal::SleepEntering), Some(Signal::SleepLeft)]);
        let mut inhibitor = FakeSleepInhibitor::new([
            Ok(()),
            Err(SleepInhibitorError {
                detail: "sleep hook lost".to_owned(),
            }),
        ]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = FakeLifecycleSink::new();

        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut inhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(
            outcome,
            Err(DaemonError::SleepCoordination(SleepInhibitorError {
                detail: "sleep hook lost".to_owned()
            }))
        );

        // The pre-suspend records survive and the run ends with a
        // structured trailing error record; the resume never got far
        // enough to consult the segment decision or sample again.
        let records = decode(&sink.segments[0]);
        let Some(TraceRecord::Error(error)) = records.last() else {
            panic!("expected a trailing error record: {records:?}");
        };
        assert_eq!(error.context, context);
        assert_eq!(error.category, "sleep_coordination");
        assert_eq!(telemetry.epochs.len(), 1);
        assert_eq!(telemetry.reinitialize_calls, 1);
        assert_eq!(sink.resume_calls, 0);
        assert_eq!(inhibitor.acquire_calls, 2);
        assert_eq!(inhibitor.release_calls, 1);

        // Quiesced, but never resumed.
        let tags: Vec<&str> = log.events.iter().map(log_event_tag).collect();
        assert_eq!(
            tags,
            [
                "PlatformVerified",
                "ProfileTransition",
                "ThermalConfiguration",
                "SleepQuiesced",
            ]
        );
    }

    #[test]
    fn quiesce_barrier_failure_stops_before_releasing_the_inhibitor() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([None, Some(Signal::SleepEntering)]);
        let mut inhibitor = FakeSleepInhibitor::new([Ok(())]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = FakeLifecycleSink::new()
            .with_quiesce_results([Err(io::Error::from(io::ErrorKind::WriteZero))]);

        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut inhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Err(DaemonError::Sink(io::ErrorKind::WriteZero)));

        // The daemon must never hand the system to sleep with unpersisted
        // evidence: a failed durability barrier stops the run while the
        // inhibitor is still held, and `SleepQuiesced` is never logged.
        assert_eq!(inhibitor.release_calls, 0);
        let tags: Vec<&str> = log.events.iter().map(log_event_tag).collect();
        assert_eq!(
            tags,
            [
                "PlatformVerified",
                "ProfileTransition",
                "ThermalConfiguration"
            ]
        );
    }

    #[test]
    fn resume_rotation_starts_a_new_segment_with_a_fresh_metadata_header() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry =
            FakeTelemetrySource::new([Ok(valid_sample(0, 0)), Ok(valid_sample(1, 11))]);
        let mut clock = FakeScheduleClock {
            values: [
                Ok(time(0)),
                Ok(time(0)),
                Ok(MonotonicTime::new(Duration::from_millis(10_500))),
                Ok(MonotonicTime::new(Duration::from_millis(10_600))),
            ]
            .into(),
            order: None,
        };
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals = FakeSignalSource::new([
            None,
            Some(Signal::SleepEntering),
            Some(Signal::SleepLeft),
            None,
            Some(Signal::Terminate),
        ]);
        let mut inhibitor = FakeSleepInhibitor::new([Ok(()), Ok(())]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = FakeLifecycleSink::new().with_resume_results([Ok(ResumeSegment::Rotated)]);

        let outcome = observe::run_daemon(
            context.clone(),
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut inhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Ok(DaemonOutcome::Terminated));

        // The pre-suspend segment ends exactly at the quiesced tick
        // boundary -- no metadata is ever appended mid-stream, which is
        // what `crate::replay` would reject.
        assert_eq!(sink.segments.len(), 2);
        let first = decode(&sink.segments[0]);
        assert_eq!(first.len(), 4);
        assert!(matches!(first[0], TraceRecord::Metadata(_)));
        assert!(matches!(first[1], TraceRecord::Sample(_)));
        assert!(matches!(first[2], TraceRecord::Decision(_)));
        assert!(matches!(first[3], TraceRecord::ProposedAction(_)));

        // The rotated segment is independently replayable: it begins with
        // its own fresh metadata header before any post-resume record
        // (the first post-resume tick is degraded, so no proposal).
        let second = decode(&sink.segments[1]);
        assert_eq!(second.first(), Some(&TraceRecord::Metadata(context)));
        assert_eq!(second.len(), 3);
        assert!(matches!(second[1], TraceRecord::Sample(_)));
        assert!(matches!(second[2], TraceRecord::Decision(_)));
    }

    #[test]
    fn resume_segment_begin_failure_fails_closed_without_touching_the_unknown_sink() {
        let config = configuration(None);
        let context = context_for(&config);
        let mut planner = ObservePlanner::new(&config).unwrap();
        let mut telemetry = FakeTelemetrySource::new([Ok(valid_sample(0, 0))]);
        let mut clock = FakeScheduleClock::new([0, 0]);
        let mut sleeper = FakeSleeper::default();
        let mut cancellation = FakeCancellation::new([]);
        let mut signals =
            FakeSignalSource::new([None, Some(Signal::SleepEntering), Some(Signal::SleepLeft)]);
        let mut inhibitor = FakeSleepInhibitor::new([Ok(()), Ok(())]);
        let mut reload = FakeConfigReloadReader::new([]);
        let mut log = RecordingLogSink::default();
        let mut sink = FakeLifecycleSink::new()
            .with_resume_results([Err(io::Error::from(io::ErrorKind::Other))]);

        let outcome = observe::run_daemon(
            context,
            &mut planner,
            &policy(),
            &mut telemetry,
            &mut clock,
            &mut sleeper,
            &mut cancellation,
            &mut signals,
            &mut inhibitor,
            &mut reload,
            &mut log,
            &mut sink,
        );
        assert_eq!(outcome, Err(DaemonError::Sink(io::ErrorKind::Other)));

        // A sink whose post-resume state is unknown gets no further write
        // of any kind -- not even a trailing error record -- and no
        // post-resume sample happens.
        let records = decode(&sink.segments[0]);
        assert_eq!(records.len(), 4);
        assert!(!records.iter().any(|r| matches!(r, TraceRecord::Error(_))));
        assert_eq!(telemetry.epochs.len(), 1);
    }
}
