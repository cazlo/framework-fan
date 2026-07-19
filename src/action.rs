//! Phase 4 Slice 4.6: converts a pure [`crate::policy::Decision`] into a
//! runtime-mode-aware planned action, and executes mutating actions only
//! through Phase 2's already-verified [`crate::transaction`] service.
//!
//! # Two modes, two modules, one structural proof
//!
//! [`observe`] and [`mutating`] are deliberately separate submodules rather
//! than one type with a runtime flag. [`observe::ObservePlanner`] has no
//! executor field or type parameter of any kind -- an observe-mode value
//! *cannot name* a write-capable executor, let alone call one. This is a
//! structural (type-level) guarantee, not a runtime convention: the
//! `observe` submodule imports neither `crate::ec` nor `crate::transaction`
//! anywhere, `grep`-confirmed (recorded in
//! `docs/impl-log/phase-4-policy-daemon.md`'s Slice 4.6 completion
//! evidence), mirroring [`crate::record`]'s own established precedent
//! ("This module deliberately has no EC transport, transaction, `SET`, or
//! `AUTO_FAN_CTRL` import or capability"). [`observe::tests::never_produces_an_apply_profile_action`]
//! is this module's data-level companion to that grep proof, exactly
//! mirroring `record.rs`'s own
//! `run_record_never_emits_a_proposed_or_completed_action_or_decision_record`
//! test: a scripted grid of decisions is fed through [`observe::ObservePlanner`]
//! and every resulting [`PlannedAction`] is asserted to never be
//! [`PlannedAction::ApplyProfile`].
//!
//! [`mutating::MutatingPlanner`] is the only place in this module that can
//! reach a write. It is generic over [`mutating::ActionExecutor`], which
//! [`mutating::FakeActionExecutor`] (test-only) and the narrow, production-only
//! [`mutating::LinuxActionExecutor`] both implement; the latter is
//! `#[cfg(not(test))]` and requires a write-capable [`crate::ec::ThermalEc`]
//! to build at all, mirroring [`crate::transaction::LinuxTransactionHost`]'s
//! own established `#[cfg(not(test))]` shape.
//!
//! # Planning: idempotent by construction
//!
//! Both planners hold their own "last known profile" state so that a
//! sequence of identical decisions produces [`PlannedAction::NoAction`] after
//! the first, matching design §14's "does not rewrite the same profile every
//! second." [`WriteDisposition::NoWrite`] (Slice 4.5's `Degraded` output)
//! always produces [`PlannedAction::NoAction`] without even inspecting the
//! planner's tracked state -- proven end-to-end in
//! [`mutating::tests::degraded_decision_from_the_real_reducer_never_reaches_the_executor`]
//! by running an actually-invalid sample through [`crate::policy::step`]
//! itself, not a hand-built `Decision`.
//!
//! # Construction guard: no planner without a validated policy configuration
//!
//! [`observe::ObservePlanner::new`] and [`mutating::MutatingPlanner::new`]
//! both take `&`[`crate::config::Configuration`] and return
//! [`PlannerConstructionError::MissingPolicyConfig`] unless
//! [`crate::config::Configuration::policy`] is `Some` -- i.e. unless the
//! configuration is the one [`crate::config::validate`] produces when a
//! complete, semantically valid `[policy]` table was present. There is no
//! other constructor. An invalid or policy-absent configuration can
//! therefore never reach a planner at all; this is the adjudicated reading
//! of "the planner is only constructible from a validated `Configuration` +
//! `PolicyConfig`."
//!
//! # Refusal and ambiguity handling (adjudicated, Slice 4.6)
//!
//! [`mutating::ExecutorOutcome::Refused`] carries a
//! [`mutating::RefusalCategory`]:
//!
//! - **`Transient`** (most refusals: a rejected candidate, an unreadable
//!   baseline, sibling-sensor drift, ...): the planner does **not** update
//!   its last-confirmed profile, so the very next sample with the same
//!   desired profile calls the executor again -- an automatic retry with no
//!   extra bookkeeping. This is the adjudicated reading of "identical
//!   decision after refusal: refusals do not update last-applied state, so
//!   the next sample retries."
//! - **`Suppressing`** (lock loss -- [`crate::transaction::ApplyRefusal::LockContended`]
//!   -- and platform mismatch -- a [`crate::thermal::ThermalRejectionReason::UnsupportedPlatform`]
//!   reason inside the evaluation refusal): the planner additionally
//!   remembers the desired profile that was refused and returns
//!   [`PlannedAction::NoAction`] **without calling the executor again** for
//!   as long as the desired profile stays the same. A lost lock or an
//!   unsupported platform is not expected to resolve itself within one
//!   sample interval, so retrying every tick would only add log noise and
//!   contention; suppression lifts the moment the reducer's desired profile
//!   changes (a differing decision), exactly matching the acceptance
//!   criterion's "stops further applies until the profile changes."
//!
//! [`mutating::ExecutorOutcome::Ambiguous`] (`SET` may have reached the EC
//! but readback could not confirm it, mirroring
//! [`crate::transaction::AmbiguousApply`]) is treated the same as a
//! `Suppressing` refusal: the last-confirmed profile is not updated (the
//! state is genuinely unconfirmed) and further automatic applies for the
//! same desired profile are suppressed. This is this module's own
//! extension of the `Suppressing` rule, beyond the two named categories,
//! because blindly re-attempting an ambiguous transaction is exactly the
//! "second blind write" `crate::transaction`'s own module doc comment
//! forbids -- silently retrying it here would reintroduce that hazard one
//! layer up. Surfacing it as [`mutating::ExecutorOutcome::Ambiguous`]
//! (rather than resolving it automatically) is this slice's reading of
//! "must surface as ambiguous, never silently retried."
//!
//! # Readback drift and repair
//!
//! [`mutating::MutatingPlanner::plan`] takes an explicit `verify_drift: bool`
//! parameter. When `false` (the common case) and the desired profile has not
//! changed, the executor is not called at all -- this is what keeps a
//! steady-state decision sequence from writing every sample. When `true`
//! (a periodic drift check, whose cadence is a Slice 4.7 runtime-loop
//! decision, deliberately not made here), the executor is called even
//! though the desired profile is unchanged; [`crate::transaction::apply_profile`]
//! always performs its own live `GET` first and reports
//! [`crate::transaction::ApplyCompletion::NoOp`] when nothing had drifted or
//! [`crate::transaction::ApplyCompletion::Applied`] when it repaired a
//! drifted live configuration -- both map to [`mutating::ExecutorOutcome::Applied`]/
//! [`mutating::ExecutorOutcome::NoOpAlreadyMatching`], so "drift then repair"
//! is simply an ordinary apply outcome discovered on a verification-triggered
//! call rather than a distinct code path.
//!
//! # Automatic fan control: still exactly one write path
//!
//! [`crate::transaction::apply_profile`] already asserts `AUTO_FAN_CTRL`
//! (`0x0052`) immediately after every fully verified `SET`, and only then
//! (`src/transaction.rs`, its own "`AUTO_FAN_CTRL` placement" doc section,
//! and the `ec.enable_automatic_fan_control()` call inside `apply_profile`
//! itself). [`mutating::LinuxActionExecutor`] calls
//! `crate::transaction::apply_profile` and nothing else that can write to
//! the EC -- `grep`-confirmed, no `ThermalEc` method is invoked directly
//! anywhere in this module -- so this slice adds no second automatic-fan-
//! control write path. [`observe::ObservePlanner`] cannot assert automatic
//! fan control at all (it cannot even name a `ThermalEc`), matching design
//! §5 invariant 10's intent that only a mutating path ever writes it. A
//! standalone "assert automatic control once at process startup, before any
//! profile decision" invariant is out of this slice's scope -- there is no
//! process entry point yet (that is Slice 4.9's job, per its own checklist
//! item "test automatic fan control assertion, initial profile apply"); see
//! this module's completion log for the accompanying `docs/design.md` §5
//! amendment recording that invariant 10's assertion belongs to the
//! mutating path only.
//!
//! # Trace mapping
//!
//! [`trace_decision`] and [`trace_action_from_endpoints`] (plus its two
//! callers, [`trace_action_for_profile`] and [`trace_action_from_diff`]) are
//! the only place this module builds [`crate::trace::TraceRecord`] values.
//! They are pure, I/O-free, and live at this module's top level (not inside
//! `observe`, since `crate::trace` itself is not restricted, but the
//! functions themselves touch neither `crate::ec` nor `crate::transaction`).
//! [`trace_action_for_profile`] reuses [`crate::profile::Profile::fan_off_kelvin`]/
//! [`crate::profile::Profile::fan_max_kelvin`] (`src/profile.rs`) -- the
//! exact pure Celsius-to-Kelvin seam [`crate::transaction`]'s own candidate
//! construction is built on -- rather than re-deriving Kelvin values.
//! [`trace_action_from_diff`] reuses [`crate::thermal::CandidateDiff`]
//! directly (its `sensor`/`original`/`candidate` accessors), the same
//! seam [`crate::transaction::propose_apply`]/[`crate::transaction::apply_profile`]
//! themselves return via [`crate::thermal::ValidatedCandidate::diff`] --
//! reused, not duplicated, by [`mutating::LinuxActionExecutor`] and by test
//! fixtures via [`crate::thermal::CandidateDiff`]'s existing `pub(crate)`
//! [`crate::thermal::CandidateDiff::for_restore`] constructor (the same
//! constructor `crate::transaction`'s own restore path already reuses for
//! an analogous reason, per that module's doc comment).
//!
//! See `docs/impl-log/phase-4-policy-daemon.md`'s Slice 4.6 completion
//! evidence for the full round-trip proof (encode, decode, and
//! [`crate::replay::replay_records`] over a scripted decision sequence in
//! both modes) and every adjudicated decision recorded above.

use std::error::Error;
use std::fmt;

use crate::config::Configuration;
use crate::policy::{Decision, PolicyState, WriteDisposition};
use crate::profile::Profile;
use crate::thermal::{CandidateDiff, Kelvin, SensorIndex};
use crate::trace::{TraceAction, TraceContext, TraceDecision};

/// Why a planner could not be constructed. The only reachable variant today
/// -- see this module's own doc comment ("Construction guard").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlannerConstructionError {
    /// The supplied [`Configuration`] has no `[policy]` table
    /// ([`Configuration::policy`] is `None`).
    MissingPolicyConfig,
}

impl fmt::Display for PlannerConstructionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingPolicyConfig => formatter.write_str(
                "cannot construct an action planner from a configuration with no [policy] table",
            ),
        }
    }
}

impl Error for PlannerConstructionError {}

/// What one policy [`Decision`] resolves to at the action-planning layer.
///
/// Constructed by both [`observe::ObservePlanner::plan`] and
/// [`mutating::MutatingPlanner::plan`], but [`observe::ObservePlanner::plan`]
/// never constructs [`PlannedAction::ApplyProfile`] -- see this module's own
/// doc comment and [`observe::tests::never_produces_an_apply_profile_action`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedAction {
    /// Nothing changed: a [`WriteDisposition::NoWrite`] decision, or a
    /// [`WriteDisposition::DesiredProfile`] decision naming the same profile
    /// the planner last acted on (and, for [`mutating::MutatingPlanner`], no
    /// drift verification was requested this tick).
    NoAction,
    /// Observe mode: the desired profile changed since the last decision.
    /// Nothing was written; this only records the proposal.
    ProposeProfile {
        /// The newly desired profile's name.
        profile_name: String,
    },
    /// Mutating mode: the executor was called for this profile. See
    /// [`mutating::ExecutorOutcome`] for what actually happened.
    ApplyProfile {
        /// The profile the executor was asked to apply.
        profile_name: String,
    },
}

fn desired_profile_name(decision: &Decision) -> Option<&str> {
    match &decision.disposition {
        WriteDisposition::NoWrite => None,
        WriteDisposition::DesiredProfile(name) => Some(name.as_str()),
    }
}

/// Resolves a profile name against a validated [`Configuration`]'s already-
/// resolved profile table -- the same table [`Configuration::baseline_profile_name`]/
/// `PolicyConfig::boost_profile_name` are proven (by [`crate::config::validate`])
/// to resolve against, so a name taken from a [`Decision`]'s
/// [`WriteDisposition::DesiredProfile`] always resolves here.
#[must_use]
pub fn resolve_profile<'a>(configuration: &'a Configuration, name: &str) -> Option<&'a Profile> {
    configuration
        .profiles()
        .iter()
        .find(|(candidate, _)| candidate == name)
        .map(|(_, profile)| profile)
}

/// Builds the [`crate::trace::TraceRecord::Decision`] payload for one
/// reducer step. `previous_state` is the state passed into
/// [`crate::policy::step`]; `decision` is its result. The empty string is
/// this module's adjudicated sentinel for "no desired profile" (a
/// [`WriteDisposition::NoWrite`] decision) -- `TraceDecision::desired_profile`
/// has no `Option`, and an empty string can never collide with a real
/// profile name (TOML table keys are never empty).
#[must_use]
pub fn trace_decision(
    context: TraceContext,
    monotonic_ns: u64,
    previous_state: PolicyState,
    decision: &Decision,
) -> TraceDecision {
    TraceDecision {
        context,
        monotonic_ns,
        previous_state: previous_state.label().to_owned(),
        next_state: decision.next_state.label().to_owned(),
        desired_profile: desired_profile_name(decision)
            .unwrap_or_default()
            .to_owned(),
        reason: decision.reason.to_string(),
    }
}

/// Pure, I/O-free [`TraceAction`] construction from already-known Kelvin
/// endpoints. Every other trace-action builder in this module funnels
/// through this one function so the field layout is defined exactly once.
#[must_use]
pub fn trace_action_from_endpoints(
    context: TraceContext,
    monotonic_ns: u64,
    sensor: SensorIndex,
    previous: (Kelvin, Kelvin),
    candidate: (Kelvin, Kelvin),
) -> TraceAction {
    TraceAction {
        context,
        monotonic_ns,
        sensor_index: sensor.get(),
        previous_fan_off_kelvin: previous.0.get(),
        previous_fan_max_kelvin: previous.1.get(),
        candidate_fan_off_kelvin: candidate.0.get(),
        candidate_fan_max_kelvin: candidate.1.get(),
    }
}

/// Builds a [`TraceAction`] for a resolved profile without any EC access:
/// `previous` is caller-supplied (observe mode has no live read of its own;
/// a future runtime loop supplies its own already-sampled value), and
/// `candidate` is [`resolve_profile`]'s [`Profile::fan_off_kelvin`]/
/// [`Profile::fan_max_kelvin`] -- the pure Celsius-to-Kelvin seam this
/// module's own doc comment cites. Returns `None` when `profile_name` does
/// not resolve (never expected for a name taken from a [`Decision`], but not
/// assumed impossible here).
#[must_use]
pub fn trace_action_for_profile(
    context: TraceContext,
    monotonic_ns: u64,
    configuration: &Configuration,
    profile_name: &str,
    previous: (Kelvin, Kelvin),
) -> Option<TraceAction> {
    let profile = resolve_profile(configuration, profile_name)?;
    Some(trace_action_from_endpoints(
        context,
        monotonic_ns,
        profile.sensor(),
        previous,
        (profile.fan_off_kelvin(), profile.fan_max_kelvin()),
    ))
}

/// Builds a [`TraceAction`] directly from a [`CandidateDiff`] -- the exact
/// seam [`crate::transaction::propose_apply`]/[`crate::transaction::apply_profile`]
/// themselves return, reused verbatim by [`mutating::LinuxActionExecutor`]
/// (and, for test fixtures, buildable directly through
/// [`CandidateDiff::for_restore`], the same `pub(crate)` constructor
/// `crate::transaction`'s own restore path reuses).
#[must_use]
pub fn trace_action_from_diff(
    context: TraceContext,
    monotonic_ns: u64,
    diff: &CandidateDiff,
) -> TraceAction {
    trace_action_from_endpoints(
        context,
        monotonic_ns,
        diff.sensor(),
        (diff.original().fan_off(), diff.original().fan_max()),
        (diff.candidate().fan_off(), diff.candidate().fan_max()),
    )
}

// ---------------------------------------------------------------------
// Observe mode: structurally write-free.
//
// No `use crate::ec::...` or `use crate::transaction::...` appears anywhere
// below this line until the module closes -- grep-confirmed, recorded in
// this module's own top-of-file doc comment and in
// docs/impl-log/phase-4-policy-daemon.md's Slice 4.6 completion evidence.
// ---------------------------------------------------------------------

pub mod observe {
    use super::{PlannedAction, PlannerConstructionError, desired_profile_name};
    use crate::config::Configuration;
    use crate::policy::Decision;

    /// Converts decisions into [`PlannedAction`] with no ability to name,
    /// construct, or call a write-capable executor. See this module's
    /// parent doc comment for the structural argument.
    #[derive(Debug)]
    pub struct ObservePlanner {
        configuration: Configuration,
        last_proposed_profile: Option<String>,
    }

    impl ObservePlanner {
        /// Constructs a planner from an already-validated configuration.
        ///
        /// # Errors
        ///
        /// Returns [`PlannerConstructionError::MissingPolicyConfig`] when
        /// `configuration` has no `[policy]` table.
        pub fn new(configuration: &Configuration) -> Result<Self, PlannerConstructionError> {
            if configuration.policy().is_none() {
                return Err(PlannerConstructionError::MissingPolicyConfig);
            }
            Ok(Self {
                configuration: configuration.clone(),
                last_proposed_profile: None,
            })
        }

        /// Returns the validated configuration this planner was built from.
        #[must_use]
        pub fn configuration(&self) -> &Configuration {
            &self.configuration
        }

        /// Adopts a newly validated configuration and resets tracked
        /// proposal state (Phase 4 Slice 4.7: a runtime `SIGHUP`
        /// configuration reload). The next [`Self::plan`] call
        /// re-establishes desired state from scratch by proposing whatever
        /// the next decision's desired profile is, rather than silently
        /// comparing it against a profile proposed under the configuration
        /// that no longer applies -- see `src/daemon.rs`'s own reload
        /// documentation for the full rationale shared with
        /// [`super::mutating::MutatingPlanner::reload`].
        ///
        /// # Errors
        ///
        /// Returns [`PlannerConstructionError::MissingPolicyConfig`] when
        /// `configuration` has no `[policy]` table; this planner's own
        /// tracked state is left unchanged in that case.
        pub fn reload(
            &mut self,
            configuration: &Configuration,
        ) -> Result<(), PlannerConstructionError> {
            if configuration.policy().is_none() {
                return Err(PlannerConstructionError::MissingPolicyConfig);
            }
            self.configuration = configuration.clone();
            self.reset_for_resume();
            Ok(())
        }

        /// Forgets the last proposed profile without touching configuration
        /// (Phase 4.5 Slice 4.5.1: post-resume reset). Pre-suspend proposal
        /// state must never suppress the first post-resume proposal -- the
        /// next [`Self::plan`] call re-establishes desired state from
        /// scratch, exactly [`Self::reload`]'s own state reset without a
        /// configuration swap (reload delegates here).
        pub fn reset_for_resume(&mut self) {
            self.last_proposed_profile = None;
        }

        /// Converts one decision into a [`PlannedAction`]. Never returns
        /// [`PlannedAction::ApplyProfile`] -- there is no executor this type
        /// could call.
        pub fn plan(&mut self, decision: &Decision) -> PlannedAction {
            let Some(name) = desired_profile_name(decision) else {
                return PlannedAction::NoAction;
            };
            if self.last_proposed_profile.as_deref() == Some(name) {
                return PlannedAction::NoAction;
            }
            self.last_proposed_profile = Some(name.to_owned());
            PlannedAction::ProposeProfile {
                profile_name: name.to_owned(),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::policy::{PolicyState, PreviousPolicyState, Reason, WriteDisposition};

        fn configuration() -> Configuration {
            let source = "version = 1\n\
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
                 recovery_valid_samples = 2\n\
                 boost_profile = \"boost\"\n";
            let document = crate::config::parse(source).expect("valid syntax");
            crate::config::validate(&document, &crate::platform::direct_apu_profile_policy())
                .expect("valid semantics")
        }

        fn configuration_without_policy() -> Configuration {
            let source = "version = 1\n\
                 baseline_profile = \"responsive\"\n\
                 \n\
                 [profiles.responsive.apu]\n\
                 fan_off_c = 55\n\
                 fan_max_c = 85\n";
            let document = crate::config::parse(source).expect("valid syntax");
            crate::config::validate(&document, &crate::platform::direct_apu_profile_policy())
                .expect("valid semantics")
        }

        fn decision(disposition: WriteDisposition) -> Decision {
            Decision {
                next_state: PolicyState::Responsive,
                disposition,
                reason: Reason::RemainingResponsive,
            }
        }

        fn degraded_decision() -> Decision {
            Decision {
                next_state: PolicyState::Degraded {
                    consecutive_valid_samples: 0,
                    previous: PreviousPolicyState::Responsive,
                },
                disposition: WriteDisposition::NoWrite,
                reason: Reason::EnteringDegraded {
                    issue_count: 1,
                    previous: PreviousPolicyState::Responsive,
                },
            }
        }

        #[test]
        fn cannot_be_constructed_without_a_policy_configuration() {
            let error = ObservePlanner::new(&configuration_without_policy()).unwrap_err();
            assert_eq!(error, PlannerConstructionError::MissingPolicyConfig);
            // Golden string, not just variant equality: a mutation run
            // showed an empty `Display` output would otherwise survive.
            assert_eq!(
                error.to_string(),
                "cannot construct an action planner from a configuration with no [policy] table"
            );
        }

        #[test]
        fn a_constructed_planner_exposes_the_configuration_it_was_built_from() {
            let source_configuration = configuration();
            let planner = ObservePlanner::new(&source_configuration).unwrap();
            assert_eq!(*planner.configuration(), source_configuration);
        }

        #[test]
        fn no_write_disposition_produces_no_action() {
            let mut planner = ObservePlanner::new(&configuration()).unwrap();
            assert_eq!(planner.plan(&degraded_decision()), PlannedAction::NoAction);
        }

        #[test]
        fn a_new_desired_profile_produces_propose_profile() {
            let mut planner = ObservePlanner::new(&configuration()).unwrap();
            let decision = decision(WriteDisposition::DesiredProfile("responsive".to_owned()));
            assert_eq!(
                planner.plan(&decision),
                PlannedAction::ProposeProfile {
                    profile_name: "responsive".to_owned()
                }
            );
        }

        #[test]
        fn repeating_the_same_desired_profile_produces_no_action() {
            let mut planner = ObservePlanner::new(&configuration()).unwrap();
            let decision = decision(WriteDisposition::DesiredProfile("responsive".to_owned()));
            assert_ne!(planner.plan(&decision), PlannedAction::NoAction);
            assert_eq!(planner.plan(&decision), PlannedAction::NoAction);
            assert_eq!(planner.plan(&decision), PlannedAction::NoAction);
        }

        #[test]
        fn a_changed_desired_profile_produces_a_fresh_proposal() {
            let mut planner = ObservePlanner::new(&configuration()).unwrap();
            let responsive = decision(WriteDisposition::DesiredProfile("responsive".to_owned()));
            let boost = decision(WriteDisposition::DesiredProfile("boost".to_owned()));
            assert_ne!(planner.plan(&responsive), PlannedAction::NoAction);
            assert_eq!(
                planner.plan(&boost),
                PlannedAction::ProposeProfile {
                    profile_name: "boost".to_owned()
                }
            );
        }

        #[test]
        fn reload_resets_tracked_proposal_state_and_adopts_the_new_configuration() {
            let mut planner = ObservePlanner::new(&configuration()).unwrap();
            let decision = decision(WriteDisposition::DesiredProfile("boost".to_owned()));
            assert_ne!(planner.plan(&decision), PlannedAction::NoAction);
            // Without a reload, repeating the same decision is a no-op.
            assert_eq!(planner.plan(&decision), PlannedAction::NoAction);

            // A real reload always adopts a freshly re-validated
            // `Configuration`; reusing the same source here still exercises
            // the reset because the assertion above proves state existed.
            planner.reload(&configuration()).unwrap();
            assert_eq!(*planner.configuration(), configuration());
            // The next identical decision proposes again, from scratch,
            // rather than staying suppressed by pre-reload state.
            assert_eq!(
                planner.plan(&decision),
                PlannedAction::ProposeProfile {
                    profile_name: "boost".to_owned()
                }
            );
        }

        #[test]
        fn reset_for_resume_forgets_the_last_proposed_profile_without_touching_configuration() {
            let mut planner = ObservePlanner::new(&configuration()).unwrap();
            let decision = decision(WriteDisposition::DesiredProfile("boost".to_owned()));
            assert_ne!(planner.plan(&decision), PlannedAction::NoAction);
            // Without a reset, repeating the same decision is a no-op.
            assert_eq!(planner.plan(&decision), PlannedAction::NoAction);

            planner.reset_for_resume();
            // Configuration is untouched -- only proposal state resets --
            // and the identical decision proposes again from scratch: a
            // pre-suspend proposal must never suppress the first
            // post-resume one (Phase 4.5 Slice 4.5.1).
            assert_eq!(*planner.configuration(), configuration());
            assert_eq!(
                planner.plan(&decision),
                PlannedAction::ProposeProfile {
                    profile_name: "boost".to_owned()
                }
            );
        }

        #[test]
        fn reload_rejects_a_configuration_with_no_policy_table_and_leaves_state_unchanged() {
            let mut planner = ObservePlanner::new(&configuration()).unwrap();
            let decision = decision(WriteDisposition::DesiredProfile("boost".to_owned()));
            assert_ne!(planner.plan(&decision), PlannedAction::NoAction);

            let error = planner.reload(&configuration_without_policy()).unwrap_err();
            assert_eq!(error, PlannerConstructionError::MissingPolicyConfig);
            // Unchanged: the same decision is still suppressed as a repeat.
            assert_eq!(planner.plan(&decision), PlannedAction::NoAction);
            assert_eq!(*planner.configuration(), configuration());
        }

        #[test]
        fn never_produces_an_apply_profile_action() {
            // Data-level companion to this module's structural import-freedom
            // proof, mirroring `record.rs`'s
            // `run_record_never_emits_a_proposed_or_completed_action_or_decision_record`.
            let mut planner = ObservePlanner::new(&configuration()).unwrap();
            let names = ["responsive", "boost"];
            let mut produced_apply = false;
            for round in 0..8 {
                let name = names[round % names.len()];
                let outcome = if round % 3 == 0 {
                    planner.plan(&degraded_decision())
                } else {
                    planner.plan(&decision(WriteDisposition::DesiredProfile(name.to_owned())))
                };
                if matches!(outcome, PlannedAction::ApplyProfile { .. }) {
                    produced_apply = true;
                }
            }
            assert!(!produced_apply);
        }
    }
}

// ---------------------------------------------------------------------
// Mutating mode: the only place in this module that can reach a write.
// ---------------------------------------------------------------------

pub mod mutating {
    use super::{CandidateDiff, PlannedAction, PlannerConstructionError, desired_profile_name};
    use crate::config::Configuration;
    use crate::hwmon::SampleEpoch;
    use crate::policy::Decision;

    /// The seam [`super::mutating::MutatingPlanner`] calls through. Real
    /// production code (never test code) implements this by mapping to
    /// [`crate::transaction::apply_profile`] without re-validating or
    /// skipping any of its prerequisites -- see [`LinuxActionExecutor`].
    pub trait ActionExecutor {
        /// Attempts to make `profile_name` the live configuration, tagging
        /// the underlying telemetry read (if any) with `epoch`.
        fn apply(&mut self, profile_name: &str, epoch: SampleEpoch) -> ExecutorOutcome;
    }

    /// Why an [`ActionExecutor::apply`] call did not confirm a written,
    /// verified state. See this module's parent doc comment for the
    /// `Transient`/`Suppressing` distinction and its consequences.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum RefusalCategory {
        /// Expected to potentially succeed on the very next attempt; the
        /// planner does not suppress automatic retries.
        Transient,
        /// Not expected to resolve within one sample interval (a lost lock
        /// or an unsupported platform); the planner suppresses further
        /// automatic attempts for the same desired profile.
        Suppressing,
    }

    /// A refusal, categorized for planning purposes, with a human-readable
    /// detail for logs/traces.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct RefusalKind {
        pub category: RefusalCategory,
        pub detail: String,
    }

    /// [`ActionExecutor::apply`]'s complete typed result.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum ExecutorOutcome {
        /// The candidate was written and verified.
        Applied(CandidateDiff),
        /// The live configuration already matched; no write occurred.
        NoOpAlreadyMatching(CandidateDiff),
        /// Written and verified, but automatic fan control reassertion
        /// afterward was not confirmed (mirrors
        /// [`crate::transaction::ApplyCompletion::AppliedAutomaticControlNotConfirmed`]).
        /// The fan endpoints themselves are still proven correct.
        AppliedAutomaticControlNotConfirmed(CandidateDiff),
        /// Refused before any write was attempted; state is provably
        /// unchanged.
        Refused(RefusalKind),
        /// The transaction cannot honestly confirm the final state (mirrors
        /// [`crate::transaction::AmbiguousApply`]). Never silently retried;
        /// see this module's parent doc comment.
        Ambiguous(String),
    }

    impl ExecutorOutcome {
        /// Whether this outcome means the planner may treat `profile_name`
        /// as the confirmed, last-applied profile. `pub(crate)` so
        /// [`crate::daemon`]'s runtime loop can apply the exact same rule
        /// to its own `current_profile_name` bookkeeping (the documentary
        /// "previous" endpoints for the next tick's `ProposedAction`) that
        /// this planner already applies to `last_confirmed_profile` --
        /// see `crate::daemon::run_loop`'s own call site.
        #[must_use]
        pub(crate) const fn confirms_profile(&self) -> bool {
            matches!(
                self,
                Self::Applied(_)
                    | Self::NoOpAlreadyMatching(_)
                    | Self::AppliedAutomaticControlNotConfirmed(_)
            )
        }

        /// Whether this outcome should suppress further automatic applies
        /// for the same desired profile until it changes.
        #[must_use]
        fn suppresses_retries(&self) -> bool {
            matches!(
                self,
                Self::Ambiguous(_)
                    | Self::Refused(RefusalKind {
                        category: RefusalCategory::Suppressing,
                        ..
                    })
            )
        }
    }

    /// Converts decisions into [`PlannedAction`], calling `executor` only
    /// when the desired profile changes (or a caller-requested drift
    /// verification is due) and never for a [`crate::policy::WriteDisposition::NoWrite`]
    /// decision. See this module's parent doc comment for the refusal/
    /// ambiguity/suppression rules.
    #[derive(Debug)]
    pub struct MutatingPlanner<X: ActionExecutor> {
        configuration: Configuration,
        executor: X,
        last_confirmed_profile: Option<String>,
        suppressed_profile: Option<String>,
        pending_drift_verification: bool,
    }

    impl<X: ActionExecutor> MutatingPlanner<X> {
        /// Constructs a planner from an already-validated configuration and
        /// an executor.
        ///
        /// # Errors
        ///
        /// Returns [`PlannerConstructionError::MissingPolicyConfig`] when
        /// `configuration` has no `[policy]` table.
        pub fn new(
            configuration: &Configuration,
            executor: X,
        ) -> Result<Self, PlannerConstructionError> {
            if configuration.policy().is_none() {
                return Err(PlannerConstructionError::MissingPolicyConfig);
            }
            Ok(Self {
                configuration: configuration.clone(),
                executor,
                last_confirmed_profile: None,
                suppressed_profile: None,
                pending_drift_verification: true,
            })
        }

        /// Returns the validated configuration this planner was built from.
        #[must_use]
        pub fn configuration(&self) -> &Configuration {
            &self.configuration
        }

        /// Returns a reference to the wrapped executor, e.g. for a
        /// [`FakeActionExecutor`]'s call-count assertions in tests.
        pub const fn executor(&self) -> &X {
            &self.executor
        }

        /// Adopts a newly validated configuration and resets tracked
        /// confirmation/suppression state (Phase 4 Slice 4.7: a runtime
        /// `SIGHUP` configuration reload), mirroring
        /// [`super::observe::ObservePlanner::reload`]. The executor itself
        /// is left untouched -- it is not reconstructed, only the planner's
        /// own bookkeeping is reset -- so the next [`Self::plan`] call
        /// re-establishes desired state from scratch under the new
        /// configuration rather than comparing against a profile confirmed
        /// or suppressed under the configuration that no longer applies.
        ///
        /// # Errors
        ///
        /// Returns [`PlannerConstructionError::MissingPolicyConfig`] when
        /// `configuration` has no `[policy]` table; this planner's own
        /// tracked state (and executor) is left unchanged in that case.
        pub fn reload(
            &mut self,
            configuration: &Configuration,
        ) -> Result<(), PlannerConstructionError> {
            if configuration.policy().is_none() {
                return Err(PlannerConstructionError::MissingPolicyConfig);
            }
            self.configuration = configuration.clone();
            self.reset_for_resume();
            Ok(())
        }

        /// Forgets every tracked confirmation/suppression and re-arms the
        /// one-shot drift verification without touching configuration or
        /// the executor (Phase 4.5 Slice 4.5.1: post-resume reset). After a
        /// system sleep the EC's live state is unproven, so a pre-suspend
        /// confirmation must never suppress a post-resume apply, and the
        /// next applying tick must re-verify drift -- exactly
        /// [`Self::reload`]'s own state reset without a configuration swap
        /// (reload delegates here).
        pub fn reset_for_resume(&mut self) {
            self.last_confirmed_profile = None;
            self.suppressed_profile = None;
            self.pending_drift_verification = true;
        }

        /// Phase 4 Slice 4.9's daemon-loop drift-verification cadence
        /// decision (adjudicated; [`Self::plan`]'s own doc comment left "how
        /// often, and under what runtime condition" to this slice, and
        /// Phase 4 Slice 4.7 punted entirely -- `crate::daemon::run_loop`
        /// called [`Self::plan`] with `verify_drift: false` unconditionally,
        /// forever). Verifying every tick was rejected as too chatty (design
        /// §11's live `GET` on every steady-state tick, for no expected
        /// benefit); a fixed periodic interval was rejected as an invented
        /// tunable design §15 does not specify (`AGENTS.md`'s testing
        /// discipline warns against exactly this shape of magic constant --
        /// the same reasoning Slice 4.7 itself already recorded). This
        /// method's rule instead forces exactly one verifying [`Self::plan`]
        /// call -- the first tick after construction or [`Self::reload`]
        /// whose decision actually resolves to a desired profile -- then
        /// never again until the next [`Self::reload`]. A
        /// [`crate::policy::WriteDisposition::NoWrite`] tick cannot verify
        /// anything ([`Self::plan`]'s own `verify_drift` parameter is
        /// already unconditionally ignored for that disposition), so this
        /// method does not spend the one-shot check on a tick that could not
        /// have used it -- the flag stays pending until a tick that can.
        ///
        /// This rule is honestly recorded as *currently* a no-op in terms of
        /// observable `apply`/EC behavior: this planner's own tracked
        /// `last_confirmed_profile` starts (and, on [`Self::reload`], resets
        /// to) `None`, so the very
        /// first [`Self::plan`] call after either event already has
        /// `unchanged == false` and therefore already calls the executor
        /// regardless of `verify_drift`'s value -- `verify_drift` only
        /// changes behavior when `unchanged == true`, which cannot be true
        /// on that first call. This method still closes Slice 4.7's honest
        /// gap with a concrete, tested, forward-compatible seam (a real
        /// `verify_drift: true` value is now genuinely computed and passed,
        /// not permanently hardcoded `false`) rather than leaving the
        /// decision undecided; a future slice adding a genuinely periodic or
        /// event-triggered re-verification (for a *steady-state*,
        /// `unchanged == true` tick, which is the case this rule does not
        /// yet cover) can extend this same one-shot flag into a resettable
        /// one without changing this method's signature.
        /// [`tests::plan_tick_with_pending_drift_check_consumes_its_one_shot_flag_exactly_once`]
        /// proves the one property genuinely observable through `plan`'s own
        /// output (the flag does not stay permanently set); the underlying
        /// repair mechanism itself (`verify_drift: true` discovering and
        /// repairing genuine drift on an `unchanged` tick) is [`Self::plan`]'s
        /// own already-tested behavior
        /// (`tests::readback_drift_then_repair_is_an_ordinary_apply_outcome_on_a_verifying_call`),
        /// called directly here, not re-implemented.
        pub fn plan_tick_with_pending_drift_check(
            &mut self,
            decision: &Decision,
            epoch: SampleEpoch,
        ) -> (PlannedAction, Option<ExecutorOutcome>) {
            let verify_drift =
                self.pending_drift_verification && desired_profile_name(decision).is_some();
            if verify_drift {
                self.pending_drift_verification = false;
            }
            self.plan(decision, epoch, verify_drift)
        }

        /// Converts one decision into a [`PlannedAction`], calling the
        /// executor at most once. `verify_drift` forces a call even when the
        /// desired profile is unchanged (a Slice 4.7 runtime-loop decision
        /// about cadence, resolved by [`Self::plan_tick_with_pending_drift_check`]
        /// in Phase 4 Slice 4.9); it is ignored for
        /// [`crate::policy::WriteDisposition::NoWrite`].
        pub fn plan(
            &mut self,
            decision: &Decision,
            epoch: SampleEpoch,
            verify_drift: bool,
        ) -> (PlannedAction, Option<ExecutorOutcome>) {
            let Some(name) = desired_profile_name(decision) else {
                return (PlannedAction::NoAction, None);
            };

            let unchanged = self.last_confirmed_profile.as_deref() == Some(name);
            if unchanged && !verify_drift {
                return (PlannedAction::NoAction, None);
            }
            if self.suppressed_profile.as_deref() == Some(name) {
                return (PlannedAction::NoAction, None);
            }

            let outcome = self.executor.apply(name, epoch);
            if outcome.confirms_profile() {
                self.last_confirmed_profile = Some(name.to_owned());
                self.suppressed_profile = None;
            } else if outcome.suppresses_retries() {
                self.suppressed_profile = Some(name.to_owned());
            }

            (
                PlannedAction::ApplyProfile {
                    profile_name: name.to_owned(),
                },
                Some(outcome),
            )
        }
    }

    /// A deterministic in-memory [`ActionExecutor`] returning one caller-
    /// queued outcome per call, in order, and recording every call so tests
    /// can assert exact call counts and arguments. Never touches
    /// `crate::ec` or `crate::transaction`.
    #[cfg(test)]
    #[derive(Debug, Default)]
    pub struct FakeActionExecutor {
        queued: std::collections::VecDeque<ExecutorOutcome>,
        calls: Vec<(String, SampleEpoch)>,
    }

    #[cfg(test)]
    impl FakeActionExecutor {
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }

        /// Queues one outcome for the next [`ActionExecutor::apply`] call.
        pub fn queue(&mut self, outcome: ExecutorOutcome) {
            self.queued.push_back(outcome);
        }

        /// Returns the number of [`ActionExecutor::apply`] calls made.
        #[must_use]
        pub fn call_count(&self) -> usize {
            self.calls.len()
        }

        /// Returns every call made, in order.
        #[must_use]
        pub fn calls(&self) -> &[(String, SampleEpoch)] {
            &self.calls
        }
    }

    #[cfg(test)]
    impl ActionExecutor for FakeActionExecutor {
        fn apply(&mut self, profile_name: &str, epoch: SampleEpoch) -> ExecutorOutcome {
            self.calls.push((profile_name.to_owned(), epoch));
            self.queued
                .pop_front()
                .expect("test queued an outcome for every expected call")
        }
    }

    /// Categorizes a [`crate::transaction::ApplyRefusal`] into
    /// [`RefusalCategory`]. `pub(crate)` so this module's own tests can
    /// exercise it directly against real refusal values without duplicating
    /// the classification rule.
    #[cfg(not(test))]
    fn classify_refusal(refusal: &crate::transaction::ApplyRefusal) -> RefusalCategory {
        classify_refusal_impl(refusal)
    }

    #[cfg(test)]
    pub(crate) fn classify_refusal(refusal: &crate::transaction::ApplyRefusal) -> RefusalCategory {
        classify_refusal_impl(refusal)
    }

    fn classify_refusal_impl(refusal: &crate::transaction::ApplyRefusal) -> RefusalCategory {
        use crate::thermal::ThermalRejectionReason;
        use crate::transaction::{ApplyRefusal, ProposeRefusal};

        let is_platform_mismatch = matches!(
            refusal,
            ApplyRefusal::Evaluation(ProposeRefusal::Validation(thermal_refusal))
                if thermal_refusal
                    .reasons()
                    .iter()
                    .any(|reason| matches!(reason, ThermalRejectionReason::UnsupportedPlatform(_)))
        );

        if matches!(refusal, ApplyRefusal::LockContended(_)) || is_platform_mismatch {
            RefusalCategory::Suppressing
        } else {
            RefusalCategory::Transient
        }
    }

    /// Shared proof of an already-held [`crate::lock::LockGuard`] (Phase 4
    /// Slice 4.9's daemon-lock design): [`LinuxActionExecutor`] and its
    /// companion `crate::daemon::mutating::MutationLock` production
    /// implementation both need to reference the *same* held guard rather
    /// than each attempting its own acquisition
    /// (`crate::lock::acquire_lock` is not reentrant within one process --
    /// see that function's own module doc comment). A single-threaded
    /// `Rc<RefCell<..>>` is sufficient and adds no dependency: design §21's
    /// runtime is "a blocking one-second loop," never multi-threaded.
    pub type SharedLockGuard = std::rc::Rc<std::cell::RefCell<Option<crate::lock::LockGuard>>>;

    /// Always-compiled core of [`LinuxActionExecutor`]'s mapping logic:
    /// resolves `profile_name` against the validated configuration and maps
    /// [`crate::transaction::apply_profile_with_lock`]'s result into
    /// [`ExecutorOutcome`] -- identical logic [`LinuxActionExecutor::apply`]
    /// delegates to.
    ///
    /// This exists as a *separate*, deliberately not `#[cfg(not(test))]`
    /// type (Phase 4 Slice 4.9's own recorded decision) so this real mapping
    /// logic is directly testable against
    /// [`crate::ec::fake::FakeEcTransport`] without weakening
    /// [`LinuxActionExecutor`]'s own production-only gate: before this
    /// slice, every line of the mapping now in [`Self::apply_with_lock`]
    /// lived directly inside `LinuxActionExecutor::apply`, which is
    /// `#[cfg(not(test))]` and therefore compiled (via clippy/MSRV) but
    /// never executed by the ordinary test suite -- `make mutation-action`'s
    /// own `--exclude-re 'LinuxActionExecutor'` entry documents exactly this
    /// gap. `LinuxActionExecutor` itself stays `#[cfg(not(test))]`
    /// (unchanged reasoning: a concrete production type gated exactly like
    /// [`crate::transaction::LinuxTransactionHost`]), but the *generic
    /// mapping logic* is pulled out into this always-compiled core so a
    /// fake-backed test can drive it directly -- see
    /// `tests::action_executor_core_apply_with_lock_maps_a_successful_apply`
    /// and its siblings in `src/daemon.rs`'s own test module for the
    /// fake-EC-driven proof.
    pub(crate) struct ActionExecutorCore<E, H>
    where
        E: crate::ec::ThermalEc,
        H: crate::transaction::TransactionHost,
    {
        ec: E,
        host: H,
        runtime_dir: std::path::PathBuf,
        configuration: Configuration,
        policy: crate::platform::ProfilePolicy,
    }

    impl<E, H> ActionExecutorCore<E, H>
    where
        E: crate::ec::ThermalEc,
        H: crate::transaction::TransactionHost,
    {
        pub(crate) const fn new(
            ec: E,
            host: H,
            runtime_dir: std::path::PathBuf,
            configuration: Configuration,
            policy: crate::platform::ProfilePolicy,
        ) -> Self {
            Self {
                ec,
                host,
                runtime_dir,
                configuration,
                policy,
            }
        }

        /// Maps one `apply` call through
        /// [`crate::transaction::apply_profile_with_lock`], given proof of
        /// an already-held mutation lock. See this type's own doc comment.
        pub(crate) fn apply_with_lock(
            &mut self,
            lock: &crate::lock::LockGuard,
            profile_name: &str,
            epoch: SampleEpoch,
        ) -> ExecutorOutcome {
            use crate::transaction::{ApplyCompletion, ApplyOutcome};

            let Some(profile) = super::resolve_profile(&self.configuration, profile_name) else {
                return ExecutorOutcome::Refused(RefusalKind {
                    category: RefusalCategory::Transient,
                    detail: format!("{profile_name:?} does not name a configured profile"),
                });
            };

            let now_unix_seconds = || {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |duration| duration.as_secs())
            };

            match crate::transaction::apply_profile_with_lock(
                lock,
                &mut self.ec,
                &mut self.host,
                &self.runtime_dir,
                profile,
                &self.policy,
                epoch,
                now_unix_seconds,
            ) {
                ApplyOutcome::Completed(ApplyCompletion::NoOp(candidate)) => {
                    ExecutorOutcome::NoOpAlreadyMatching(candidate.diff())
                }
                ApplyOutcome::Completed(ApplyCompletion::Applied { candidate, .. }) => {
                    ExecutorOutcome::Applied(candidate.diff())
                }
                ApplyOutcome::Completed(ApplyCompletion::AppliedAutomaticControlNotConfirmed {
                    candidate,
                    ..
                }) => ExecutorOutcome::AppliedAutomaticControlNotConfirmed(candidate.diff()),
                ApplyOutcome::Refused(refusal) => ExecutorOutcome::Refused(RefusalKind {
                    category: classify_refusal(&refusal),
                    detail: refusal.to_string(),
                }),
                ApplyOutcome::Ambiguous(ambiguous) => {
                    ExecutorOutcome::Ambiguous(ambiguous.to_string())
                }
            }
        }
    }

    /// Narrow production [`ActionExecutor`]: requires a write-capable
    /// [`crate::ec::ThermalEc`] and a [`crate::transaction::TransactionHost`]
    /// to build at all, and maps every call through [`ActionExecutorCore`]
    /// (this module's own always-compiled, directly-tested mapping logic) to
    /// [`crate::transaction::apply_profile_with_lock`] without
    /// re-validating or skipping any of its prerequisites -- reusing, never
    /// duplicating or weakening, Phase 2's complete verified apply path
    /// (lock, baseline snapshot, platform/telemetry verification, `SET`,
    /// readback, `AUTO_FAN_CTRL`). `#[cfg(not(test))]` exactly like
    /// [`crate::transaction::LinuxTransactionHost`], so the ordinary test
    /// suite can never build or call this type.
    ///
    /// `lock` is a [`SharedLockGuard`] populated by the daemon's own startup
    /// sequence *before* this executor is constructed (see
    /// `crate::daemon::mutating`'s production wiring): the real, once-only
    /// `crate::lock::acquire_lock` call happens there, strictly before the
    /// write-capable EC transport is ever opened, and this type only ever
    /// borrows the already-held guard through the shared cell.
    #[cfg(not(test))]
    pub struct LinuxActionExecutor<E, H>
    where
        E: crate::ec::ThermalEc,
        H: crate::transaction::TransactionHost,
    {
        core: ActionExecutorCore<E, H>,
        lock: SharedLockGuard,
    }

    #[cfg(not(test))]
    impl<E, H> LinuxActionExecutor<E, H>
    where
        E: crate::ec::ThermalEc,
        H: crate::transaction::TransactionHost,
    {
        /// Builds an executor bound to an already-validated configuration
        /// and a [`SharedLockGuard`] the daemon's startup sequence has
        /// already populated (or will populate before the first `apply`
        /// call -- see this type's own doc comment).
        pub fn new(
            ec: E,
            host: H,
            runtime_dir: std::path::PathBuf,
            configuration: Configuration,
            policy: crate::platform::ProfilePolicy,
            lock: SharedLockGuard,
        ) -> Self {
            Self {
                core: ActionExecutorCore::new(ec, host, runtime_dir, configuration, policy),
                lock,
            }
        }
    }

    #[cfg(not(test))]
    impl<E, H> ActionExecutor for LinuxActionExecutor<E, H>
    where
        E: crate::ec::ThermalEc,
        H: crate::transaction::TransactionHost,
    {
        fn apply(&mut self, profile_name: &str, epoch: SampleEpoch) -> ExecutorOutcome {
            let borrowed = self.lock.borrow();
            let guard = borrowed.as_ref().expect(
                "crate::daemon::mutating's production wiring always populates the shared lock \
                 guard before constructing LinuxActionExecutor, and the daemon holds the \
                 mutation lock for its entire lifetime -- see that module's own doc comment",
            );
            self.core.apply_with_lock(guard, profile_name, epoch)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::policy::{PolicyState, Reason, WriteDisposition};

        fn configuration() -> Configuration {
            let source = "version = 1\n\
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
                 recovery_valid_samples = 2\n\
                 boost_profile = \"boost\"\n";
            let document = crate::config::parse(source).expect("valid syntax");
            crate::config::validate(&document, &crate::platform::direct_apu_profile_policy())
                .expect("valid semantics")
        }

        fn configuration_without_policy() -> Configuration {
            let source = "version = 1\n\
                 baseline_profile = \"responsive\"\n\
                 \n\
                 [profiles.responsive.apu]\n\
                 fan_off_c = 55\n\
                 fan_max_c = 85\n";
            let document = crate::config::parse(source).expect("valid syntax");
            crate::config::validate(&document, &crate::platform::direct_apu_profile_policy())
                .expect("valid semantics")
        }

        fn epoch() -> SampleEpoch {
            SampleEpoch::new(1)
        }

        fn kelvin_c(value: i32) -> Kelvin {
            Kelvin::from(crate::thermal::Celsius::new(value).expect("fixture value is valid"))
        }
        use crate::thermal::Kelvin;

        fn diff(sensor: u32, previous: (i32, i32), candidate: (i32, i32)) -> CandidateDiff {
            let sensor = crate::thermal::SensorIndex::new(sensor).expect("fixture sensor");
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

        fn decision(disposition: WriteDisposition) -> Decision {
            Decision {
                next_state: PolicyState::Responsive,
                disposition,
                reason: Reason::RemainingResponsive,
            }
        }

        fn desired(name: &str) -> Decision {
            decision(WriteDisposition::DesiredProfile(name.to_owned()))
        }

        #[test]
        fn cannot_be_constructed_without_a_policy_configuration() {
            assert_eq!(
                MutatingPlanner::new(&configuration_without_policy(), FakeActionExecutor::new())
                    .unwrap_err(),
                PlannerConstructionError::MissingPolicyConfig
            );
        }

        #[test]
        fn reload_resets_confirmed_and_suppressed_state_without_touching_the_executor() {
            let mut executor = FakeActionExecutor::new();
            // Both outcomes are queued up front: `MutatingPlanner` exposes no
            // mutable executor accessor (by design -- see this module's own
            // "no executor field or type parameter" precedent for
            // `ObservePlanner`; `MutatingPlanner` deliberately keeps the same
            // narrowness for its executor once constructed), so this test
            // proves reload keeps the *same* executor instance (and its
            // already-queued outcomes/call history) rather than replacing it.
            executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (50, 80))));
            executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (50, 80))));
            let mut planner = MutatingPlanner::new(&configuration(), executor).unwrap();

            let (taken, _) = planner.plan(&desired("boost"), epoch(), false);
            assert_eq!(
                taken,
                PlannedAction::ApplyProfile {
                    profile_name: "boost".to_owned()
                }
            );
            // Confirmed: repeating the same decision does not call the
            // executor again.
            let (taken_again, _) = planner.plan(&desired("boost"), epoch(), false);
            assert_eq!(taken_again, PlannedAction::NoAction);
            assert_eq!(planner.executor().call_count(), 1);

            planner.reload(&configuration()).unwrap();
            assert_eq!(*planner.configuration(), configuration());

            // Reset: the identical decision calls the executor again, from
            // scratch, since reload cleared the last-confirmed profile --
            // consuming the second outcome queued before construction,
            // proving the executor instance (and its call history) was
            // never replaced by reload.
            let (taken_after_reload, outcome_after_reload) =
                planner.plan(&desired("boost"), epoch(), false);
            assert_eq!(
                taken_after_reload,
                PlannedAction::ApplyProfile {
                    profile_name: "boost".to_owned()
                }
            );
            assert!(matches!(
                outcome_after_reload,
                Some(ExecutorOutcome::Applied(_))
            ));
            assert_eq!(planner.executor().call_count(), 2);
        }

        #[test]
        fn reset_for_resume_forgets_confirmation_and_suppression_and_rearms_drift_verification() {
            let mut executor = FakeActionExecutor::new();
            executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (50, 80))));
            executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (50, 80))));
            let mut planner = MutatingPlanner::new(&configuration(), executor).unwrap();

            // Consume the construction-time one-shot drift check and
            // confirm "boost"; a repeat is then suppressed as confirmed.
            let (taken, _) = planner.plan_tick_with_pending_drift_check(&desired("boost"), epoch());
            assert_eq!(
                taken,
                PlannedAction::ApplyProfile {
                    profile_name: "boost".to_owned()
                }
            );
            let (taken_again, _) =
                planner.plan_tick_with_pending_drift_check(&desired("boost"), epoch());
            assert_eq!(taken_again, PlannedAction::NoAction);
            assert_eq!(planner.executor().call_count(), 1);

            planner.reset_for_resume();
            // Post-resume EC state is unproven (Phase 4.5 Slice 4.5.1): the
            // pre-suspend confirmation no longer suppresses the identical
            // decision, and the one-shot drift verification is re-armed
            // exactly as after `reload` -- the same executor instance keeps
            // its call history, proving only planner bookkeeping reset.
            assert_eq!(*planner.configuration(), configuration());
            let (taken_after_resume, outcome_after_resume) =
                planner.plan_tick_with_pending_drift_check(&desired("boost"), epoch());
            assert_eq!(
                taken_after_resume,
                PlannedAction::ApplyProfile {
                    profile_name: "boost".to_owned()
                }
            );
            assert!(matches!(
                outcome_after_resume,
                Some(ExecutorOutcome::Applied(_))
            ));
            assert_eq!(planner.executor().call_count(), 2);
        }

        #[test]
        fn reload_rejects_a_configuration_with_no_policy_table_and_leaves_state_unchanged() {
            let mut executor = FakeActionExecutor::new();
            executor.queue(ExecutorOutcome::Refused(RefusalKind {
                category: RefusalCategory::Suppressing,
                detail: "lock contended".to_owned(),
            }));
            let mut planner = MutatingPlanner::new(&configuration(), executor).unwrap();
            let (_, outcome) = planner.plan(&desired("boost"), epoch(), false);
            assert!(matches!(
                outcome,
                Some(ExecutorOutcome::Refused(RefusalKind {
                    category: RefusalCategory::Suppressing,
                    ..
                }))
            ));

            let error = planner.reload(&configuration_without_policy()).unwrap_err();
            assert_eq!(error, PlannerConstructionError::MissingPolicyConfig);
            assert_eq!(*planner.configuration(), configuration());
            // Unchanged: the suppression from before the failed reload
            // attempt still blocks a retry of the same desired profile.
            let (still_suppressed, still_none) = planner.plan(&desired("boost"), epoch(), false);
            assert_eq!(still_suppressed, PlannedAction::NoAction);
            assert_eq!(still_none, None);
            assert_eq!(planner.executor().call_count(), 1);
        }

        #[test]
        fn degraded_decision_from_the_real_reducer_never_reaches_the_executor() {
            // End-to-end: an actually-invalid sample, run through the real
            // reducer, must never let the executor be called -- not just a
            // hand-built `Decision` claiming `NoWrite`.
            let policy_config = configuration().policy().expect("policy present").clone();
            let invalid_sample =
                crate::policy::PolicyInput::from_trace_sample(&crate::trace::TraceSample {
                    context: crate::trace::TraceContext {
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
                        configuration_digest: crate::trace::ConfigurationDigest::from_configuration(
                            &configuration(),
                        ),
                    },
                    monotonic_ns: 1,
                    elapsed_ns: Some(1_000_000_000),
                    age_ns: 0,
                    temperatures_millicelsius: None,
                    fan_actual_rpm: None,
                    fan_target_rpm: None,
                    cpu_utilization: None,
                    power: None,
                    apu_rise: None,
                    validity: crate::trace::TraceValidity {
                        valid: false,
                        issues: Vec::new(),
                    },
                })
                .expect("degraded fixture sample converts");
            let reducer_decision =
                crate::policy::step(&policy_config, &PolicyState::initial(), &invalid_sample);
            assert_eq!(
                reducer_decision.disposition,
                crate::policy::WriteDisposition::NoWrite
            );

            let mut executor = FakeActionExecutor::new();
            let mut planner =
                MutatingPlanner::new(&configuration(), std::mem::take(&mut executor)).unwrap();
            let (taken, outcome) = planner.plan(&reducer_decision, epoch(), false);
            assert_eq!(taken, PlannedAction::NoAction);
            assert_eq!(outcome, None);
            assert_eq!(planner.executor().call_count(), 0);
        }

        #[test]
        fn apply_success_confirms_the_profile_and_calls_the_executor_exactly_once() {
            let mut executor = FakeActionExecutor::new();
            executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (50, 80))));
            let mut planner = MutatingPlanner::new(&configuration(), executor).unwrap();

            let (taken, outcome) = planner.plan(&desired("boost"), epoch(), false);
            assert_eq!(
                taken,
                PlannedAction::ApplyProfile {
                    profile_name: "boost".to_owned()
                }
            );
            assert!(matches!(outcome, Some(ExecutorOutcome::Applied(_))));
            assert_eq!(planner.executor().call_count(), 1);
            assert_eq!(planner.executor().calls(), [("boost".to_owned(), epoch())]);
            assert_eq!(*planner.configuration(), configuration());

            // Repeating the identical decision does not call the executor
            // again: the profile is already confirmed.
            let (taken_again, outcome_again) = planner.plan(&desired("boost"), epoch(), false);
            assert_eq!(taken_again, PlannedAction::NoAction);
            assert_eq!(outcome_again, None);
            assert_eq!(planner.executor().call_count(), 1);
        }

        #[test]
        fn transient_refusal_does_not_update_last_applied_so_the_next_sample_retries() {
            let mut executor = FakeActionExecutor::new();
            executor.queue(ExecutorOutcome::Refused(RefusalKind {
                category: RefusalCategory::Transient,
                detail: "candidate rejected".to_owned(),
            }));
            executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (50, 80))));
            let mut planner = MutatingPlanner::new(&configuration(), executor).unwrap();

            let (taken, outcome) = planner.plan(&desired("boost"), epoch(), false);
            assert_eq!(
                taken,
                PlannedAction::ApplyProfile {
                    profile_name: "boost".to_owned()
                }
            );
            assert!(matches!(
                outcome,
                Some(ExecutorOutcome::Refused(RefusalKind {
                    category: RefusalCategory::Transient,
                    ..
                }))
            ));

            // Identical decision, next sample: retries automatically.
            let (taken_again, outcome_again) = planner.plan(&desired("boost"), epoch(), false);
            assert_eq!(
                taken_again,
                PlannedAction::ApplyProfile {
                    profile_name: "boost".to_owned()
                }
            );
            assert!(matches!(outcome_again, Some(ExecutorOutcome::Applied(_))));
            assert_eq!(planner.executor().call_count(), 2);
        }

        #[test]
        fn suppressing_refusal_e_g_lock_contended_blocks_retries_until_the_profile_changes() {
            let mut executor = FakeActionExecutor::new();
            executor.queue(ExecutorOutcome::Refused(RefusalKind {
                category: RefusalCategory::Suppressing,
                detail: "cannot acquire the mutation lock".to_owned(),
            }));
            let mut planner = MutatingPlanner::new(&configuration(), executor).unwrap();

            let (taken, _) = planner.plan(&desired("boost"), epoch(), false);
            assert_eq!(
                taken,
                PlannedAction::ApplyProfile {
                    profile_name: "boost".to_owned()
                }
            );
            assert_eq!(planner.executor().call_count(), 1);

            // Identical desired profile: suppressed, executor not called again.
            let (taken_again, outcome_again) = planner.plan(&desired("boost"), epoch(), false);
            assert_eq!(taken_again, PlannedAction::NoAction);
            assert_eq!(outcome_again, None);
            assert_eq!(planner.executor().call_count(), 1);

            // A differing decision lifts the suppression.
            planner
                .executor
                .queue(ExecutorOutcome::Applied(diff(3, (55, 85), (55, 85))));
            let (taken_changed, outcome_changed) =
                planner.plan(&desired("responsive"), epoch(), false);
            assert_eq!(
                taken_changed,
                PlannedAction::ApplyProfile {
                    profile_name: "responsive".to_owned()
                }
            );
            assert!(matches!(outcome_changed, Some(ExecutorOutcome::Applied(_))));
            assert_eq!(planner.executor().call_count(), 2);
        }

        #[test]
        fn ambiguous_failure_surfaces_distinctly_and_is_never_silently_retried() {
            let mut executor = FakeActionExecutor::new();
            executor.queue(ExecutorOutcome::Ambiguous(
                "SET may or may not have reached the EC".to_owned(),
            ));
            let mut planner = MutatingPlanner::new(&configuration(), executor).unwrap();

            let (_, outcome) = planner.plan(&desired("boost"), epoch(), false);
            assert!(matches!(outcome, Some(ExecutorOutcome::Ambiguous(_))));
            assert_eq!(planner.executor().call_count(), 1);

            // The identical decision does not retry automatically.
            let (taken_again, outcome_again) = planner.plan(&desired("boost"), epoch(), false);
            assert_eq!(taken_again, PlannedAction::NoAction);
            assert_eq!(outcome_again, None);
            assert_eq!(planner.executor().call_count(), 1);
        }

        #[test]
        fn readback_drift_then_repair_is_an_ordinary_apply_outcome_on_a_verifying_call() {
            let mut executor = FakeActionExecutor::new();
            executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (50, 80))));
            // A later verification call discovers the live sensor drifted
            // back and repairs it.
            executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (50, 80))));
            let mut planner = MutatingPlanner::new(&configuration(), executor).unwrap();

            let (_, first) = planner.plan(&desired("boost"), epoch(), false);
            assert!(matches!(first, Some(ExecutorOutcome::Applied(_))));

            // Identical decision, no verification requested: no call.
            let (no_verify_taken, no_verify_outcome) =
                planner.plan(&desired("boost"), epoch(), false);
            assert_eq!(no_verify_taken, PlannedAction::NoAction);
            assert_eq!(no_verify_outcome, None);
            assert_eq!(planner.executor().call_count(), 1);

            // Identical decision, verification requested: the executor is
            // called and reports the repair.
            let (verify_taken, verify_outcome) = planner.plan(&desired("boost"), epoch(), true);
            assert_eq!(
                verify_taken,
                PlannedAction::ApplyProfile {
                    profile_name: "boost".to_owned()
                }
            );
            assert!(matches!(verify_outcome, Some(ExecutorOutcome::Applied(_))));
            assert_eq!(planner.executor().call_count(), 2);
        }

        #[test]
        fn plan_tick_with_pending_drift_check_consumes_its_one_shot_flag_exactly_once() {
            // The only property of `plan_tick_with_pending_drift_check`'s
            // pending flag genuinely observable through `plan`'s own output
            // (see that method's doc comment's honest scope note: the flag
            // can only ever change behavior when `unchanged == true`, which
            // is never true on the very first post-construction/-reload
            // call, since `last_confirmed_profile` resets to `None` at
            // exactly those same moments) is that it does not stay
            // permanently set: a *second* identical tick must not also
            // verify. A regression that left the flag permanently `true`
            // would make tick 2 call the executor again here.
            let mut executor = FakeActionExecutor::new();
            executor.queue(ExecutorOutcome::Applied(diff(3, (55, 85), (50, 80))));
            let mut planner = MutatingPlanner::new(&configuration(), executor).unwrap();

            let (_, first) = planner.plan_tick_with_pending_drift_check(&desired("boost"), epoch());
            assert!(matches!(first, Some(ExecutorOutcome::Applied(_))));
            assert_eq!(planner.executor().call_count(), 1);

            let (second_taken, second_outcome) =
                planner.plan_tick_with_pending_drift_check(&desired("boost"), epoch());
            assert_eq!(second_taken, PlannedAction::NoAction);
            assert_eq!(second_outcome, None);
            assert_eq!(
                planner.executor().call_count(),
                1,
                "the pending drift-check flag must be consumed by the first call, not \
                 permanently set"
            );

            // A degraded (`NoWrite`) tick never calls the executor at all,
            // flag or not -- `plan`'s own established, unrelated behavior,
            // reconfirmed here so this method's own forwarding is proven not
            // to accidentally bypass it.
            let (degraded_taken, degraded_outcome) = planner
                .plan_tick_with_pending_drift_check(&decision(WriteDisposition::NoWrite), epoch());
            assert_eq!(degraded_taken, PlannedAction::NoAction);
            assert_eq!(degraded_outcome, None);
            assert_eq!(planner.executor().call_count(), 1);
        }

        #[test]
        fn classify_refusal_marks_lock_contended_as_suppressing() {
            let refusal = crate::transaction::ApplyRefusal::LockContended(
                crate::lock::LockError::Contended {
                    holder_pid: Some(123),
                },
            );
            assert_eq!(classify_refusal(&refusal), RefusalCategory::Suppressing);
        }

        #[test]
        fn classify_refusal_marks_unsupported_platform_as_suppressing() {
            let identity = crate::platform::PlatformIdentity {
                sys_vendor: "Unsupported".into(),
                product_name: "Unsupported".into(),
                product_version: "Unsupported".into(),
                board_vendor: "Unsupported".into(),
                board_name: "Unsupported".into(),
                board_version: "Unsupported".into(),
                bios_vendor: "Unsupported".into(),
                bios_version: "Unsupported".into(),
                ec_version: crate::platform::EcVersion::new(
                    "unsupported".into(),
                    0,
                    "unsupported".into(),
                ),
            };
            let platform = crate::platform::SUPPORTED_PLATFORM.match_identity(&identity);
            assert!(platform.is_err());

            let sensor = crate::thermal::SensorIndex::new(3).expect("fixture sensor");
            let live = crate::ec::protocol::ThermalConfig::new(
                crate::ec::protocol::ThermalSafetyThresholds::new(
                    [kelvin_c(96), kelvin_c(101), kelvin_c(105)],
                    [kelvin_c(90), kelvin_c(95), kelvin_c(100)],
                )
                .unwrap(),
                kelvin_c(55),
                kelvin_c(85),
            )
            .unwrap();
            let profile = crate::profile::Profile::new(
                sensor,
                crate::thermal::Celsius::new(55).unwrap(),
                crate::thermal::Celsius::new(85).unwrap(),
            )
            .unwrap();
            let outcome = crate::thermal::validate_candidate(
                &platform,
                &Err(crate::hwmon::HwmonError::CrosEcNotFound),
                epoch(),
                sensor,
                live,
                &profile,
                &crate::platform::direct_apu_profile_policy(),
            );
            let Err(thermal_refusal) = outcome else {
                panic!("unsupported platform must refuse");
            };
            let refusal = crate::transaction::ApplyRefusal::Evaluation(
                crate::transaction::ProposeRefusal::Validation(thermal_refusal),
            );
            assert_eq!(classify_refusal(&refusal), RefusalCategory::Suppressing);
        }

        #[test]
        fn classify_refusal_marks_everything_else_as_transient() {
            let refusal = crate::transaction::ApplyRefusal::Evaluation(
                crate::transaction::ProposeRefusal::IdentityUnreadable(
                    crate::host::IdentityError::Read {
                        field: crate::platform::IdentityField::SysVendor,
                        kind: crate::host::ReadFailureKind::Missing,
                    },
                ),
            );
            assert_eq!(classify_refusal(&refusal), RefusalCategory::Transient);
        }

        // ---- ActionExecutorCore::apply_with_lock (Phase 4 Slice 4.9) ----
        //
        // Drives the real EC-mapping logic `LinuxActionExecutor` delegates
        // to against `crate::ec::fake::FakeEcTransport`, proving the mapping
        // itself is correct without needing the `#[cfg(not(test))]`-gated
        // production type -- see `ActionExecutorCore`'s own doc comment.

        struct LockRuntimeFixture(std::path::PathBuf);

        impl LockRuntimeFixture {
            fn new() -> Self {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let path = std::env::temp_dir().join(format!(
                    "framework-fan-action-lock-{}-{sequence}",
                    std::process::id()
                ));
                std::fs::create_dir(&path).expect("unique temp directory");
                Self(path)
            }

            fn root(&self) -> &std::path::Path {
                &self.0
            }
        }

        impl Drop for LockRuntimeFixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        /// A minimal real hwmon fixture tree. This module has no access to
        /// `crate::transaction::tests::TelemetryFixture` (private to that
        /// module), so this is its own small copy -- the same duplication
        /// precedent `crate::daemon`'s production adapters already
        /// establish repeatedly for a fixture/adapter this small.
        struct TelemetryFixture(std::path::PathBuf);

        impl TelemetryFixture {
            fn new() -> Self {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let path = std::env::temp_dir().join(format!(
                    "framework-fan-action-hwmon-{}-{sequence}",
                    std::process::id()
                ));
                std::fs::create_dir(&path).expect("unique temp directory");
                let tree = Self(path);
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
                tree
            }

            fn root(&self) -> &std::path::Path {
                &self.0
            }

            fn write(&self, relative: &str, value: &str) {
                let path = self.0.join(relative);
                std::fs::create_dir_all(path.parent().expect("relative path has a parent"))
                    .expect("create fixture parent directories");
                std::fs::write(path, value).expect("write fixture file");
            }
        }

        impl Drop for TelemetryFixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        fn supported_identity() -> crate::platform::PlatformIdentity {
            crate::platform::PlatformIdentity {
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
                    "test report".into(),
                ),
            }
        }

        struct FakeTransactionHost {
            telemetry_tree: TelemetryFixture,
        }

        impl FakeTransactionHost {
            fn new() -> Self {
                Self {
                    telemetry_tree: TelemetryFixture::new(),
                }
            }
        }

        impl crate::transaction::TransactionHost for FakeTransactionHost {
            fn read_identity(
                &mut self,
            ) -> Result<crate::platform::PlatformIdentity, crate::host::IdentityError> {
                Ok(supported_identity())
            }

            fn read_telemetry(
                &mut self,
                epoch: SampleEpoch,
            ) -> Result<crate::hwmon::HwmonSample, crate::hwmon::HwmonError> {
                let root = crate::host::SecureRoot::open(self.telemetry_tree.root())
                    .expect("canonicalize fixture root");
                let device =
                    crate::hwmon::discover_cros_ec(&root).expect("fixture tree exposes cros_ec");
                crate::hwmon::read_sample(&root, &device, epoch)
            }
        }

        fn ec_sensor(value: u32) -> crate::thermal::SensorIndex {
            crate::thermal::SensorIndex::new(value).expect("fixture sensor")
        }

        fn ec_safety() -> crate::ec::protocol::ThermalSafetyThresholds {
            crate::ec::protocol::ThermalSafetyThresholds::new(
                [kelvin_c(96), kelvin_c(101), kelvin_c(105)],
                [kelvin_c(90), kelvin_c(95), kelvin_c(100)],
            )
            .expect("fixture safety thresholds are valid")
        }

        fn ec_thermal_config(fan_off: i32, fan_max: i32) -> crate::ec::protocol::ThermalConfig {
            crate::ec::protocol::ThermalConfig::new(
                ec_safety(),
                kelvin_c(fan_off),
                kelvin_c(fan_max),
            )
            .expect("fixture configuration is valid")
        }

        fn fake_with_apu(apu_fan_off: i32, apu_fan_max: i32) -> crate::ec::fake::FakeEcTransport {
            crate::ec::fake::FakeEcTransport::try_new([
                (ec_sensor(0), ec_thermal_config(41, 90)),
                (ec_sensor(1), ec_thermal_config(42, 91)),
                (ec_sensor(2), ec_thermal_config(128, 128)),
                (ec_sensor(3), ec_thermal_config(apu_fan_off, apu_fan_max)),
            ])
            .expect("fixture sensors are unique")
        }

        fn seed_baseline(runtime_dir: &std::path::Path, fake: &crate::ec::fake::FakeEcTransport) {
            let sensors = [
                fake.configuration(ec_sensor(0)).unwrap(),
                fake.configuration(ec_sensor(1)).unwrap(),
                fake.configuration(ec_sensor(2)).unwrap(),
                fake.configuration(ec_sensor(3)).unwrap(),
            ];
            let fingerprint = crate::platform::SUPPORTED_PLATFORM
                .match_identity(&supported_identity())
                .expect("fixture identity is supported");
            crate::snapshot::capture_original_snapshot(runtime_dir, &fingerprint, sensors, || {
                1_700_000_000
            })
            .expect("fixture baseline capture succeeds");
        }

        fn core_over(
            fake: &mut crate::ec::fake::FakeEcTransport,
            runtime_dir: std::path::PathBuf,
        ) -> ActionExecutorCore<
            crate::ec::TransportThermalEc<'_, crate::ec::fake::FakeEcTransport>,
            FakeTransactionHost,
        > {
            ActionExecutorCore::new(
                crate::ec::TransportThermalEc::new(fake),
                FakeTransactionHost::new(),
                runtime_dir,
                configuration(),
                crate::platform::direct_apu_profile_policy(),
            )
        }

        #[test]
        fn action_executor_core_apply_with_lock_maps_a_successful_apply() {
            let lock_fixture = LockRuntimeFixture::new();
            let guard =
                crate::lock::acquire_lock(lock_fixture.root()).expect("acquire lock fixture");
            let mut fake = fake_with_apu(55, 85);
            seed_baseline(lock_fixture.root(), &fake);
            let mut core = core_over(&mut fake, lock_fixture.root().to_path_buf());

            let outcome = core.apply_with_lock(&guard, "boost", epoch());
            match outcome {
                ExecutorOutcome::Applied(diff) => {
                    assert_eq!(diff.candidate(), ec_thermal_config(50, 80));
                }
                other => panic!("expected Applied, got {other:?}"),
            }
            assert_eq!(
                fake.configuration(ec_sensor(3)),
                Some(ec_thermal_config(50, 80))
            );
        }

        #[test]
        fn action_executor_core_apply_with_lock_maps_a_no_op_when_already_active() {
            let lock_fixture = LockRuntimeFixture::new();
            let guard =
                crate::lock::acquire_lock(lock_fixture.root()).expect("acquire lock fixture");
            let mut fake = fake_with_apu(50, 80);
            seed_baseline(lock_fixture.root(), &fake);
            let mut core = core_over(&mut fake, lock_fixture.root().to_path_buf());

            let outcome = core.apply_with_lock(&guard, "boost", epoch());
            assert!(matches!(outcome, ExecutorOutcome::NoOpAlreadyMatching(_)));
            assert_eq!(
                fake.journal().len(),
                1,
                "only the live GET read should occur"
            );
        }

        #[test]
        fn action_executor_core_apply_with_lock_refuses_an_unknown_profile_transiently_without_touching_the_ec()
         {
            let lock_fixture = LockRuntimeFixture::new();
            let guard =
                crate::lock::acquire_lock(lock_fixture.root()).expect("acquire lock fixture");
            let mut fake = fake_with_apu(55, 85);
            let mut core = core_over(&mut fake, lock_fixture.root().to_path_buf());

            let outcome = core.apply_with_lock(&guard, "nonexistent", epoch());
            assert_eq!(
                outcome,
                ExecutorOutcome::Refused(RefusalKind {
                    category: RefusalCategory::Transient,
                    detail: "\"nonexistent\" does not name a configured profile".to_owned(),
                })
            );
            assert!(fake.journal().is_empty());
        }

        #[test]
        fn action_executor_core_apply_with_lock_maps_a_readback_failure_to_ambiguous_with_exactly_one_set()
         {
            let lock_fixture = LockRuntimeFixture::new();
            let guard =
                crate::lock::acquire_lock(lock_fixture.root()).expect("acquire lock fixture");
            let mut fake = fake_with_apu(55, 85);
            seed_baseline(lock_fixture.root(), &fake);
            // GET(target) and SET both pass through with their real bytes
            // (steady-state, already-baselined); the verifying readback GET
            // fails -- mirroring `transaction::tests::apply_is_ambiguous_when_the_readback_fails`.
            fake.queue_response(ec_thermal_config(55, 85).encode_get_response());
            fake.queue_response(Vec::new());
            fake.queue_syscall_failure(crate::ec::SyscallFailure {
                operation: crate::ec::SyscallOperation::Command,
                raw_os_error: Some(5),
            });
            let mut core = core_over(&mut fake, lock_fixture.root().to_path_buf());

            let outcome = core.apply_with_lock(&guard, "boost", epoch());
            assert!(
                matches!(outcome, ExecutorOutcome::Ambiguous(_)),
                "expected Ambiguous, got {outcome:?}"
            );
            let set_count = fake
                .journal()
                .iter()
                .filter(|command| command.command_id() == 0x0050)
                .count();
            assert_eq!(set_count, 1, "no blind retry after an ambiguous outcome");
            assert_eq!(fake.journal().len(), 3, "GET, SET, failed readback GET");
        }

        #[test]
        fn action_executor_core_apply_with_lock_maps_an_automatic_control_not_confirmed_outcome() {
            // Mirrors `transaction::tests::apply_reports_automatic_control_not_confirmed_without_retrying_or_losing_the_verified_set`'s
            // own fixture shape: the live GET, the SET acknowledgement, and
            // the verifying readback GET all succeed, but the trailing
            // automatic-fan-control reassertion command fails. Closes a
            // coverage gap distinct from every other test in this
            // submodule: `Self::apply_with_lock`'s own
            // `ApplyCompletion::AppliedAutomaticControlNotConfirmed` mapping
            // arm was previously exercised only indirectly, through
            // `FakeActionExecutor`-queued outcomes in `src/daemon.rs`'s own
            // test suite, which never drives this real EC-mapping logic at
            // all.
            let lock_fixture = LockRuntimeFixture::new();
            let guard =
                crate::lock::acquire_lock(lock_fixture.root()).expect("acquire lock fixture");
            let mut fake = fake_with_apu(55, 85);
            seed_baseline(lock_fixture.root(), &fake);
            fake.queue_response(ec_thermal_config(55, 85).encode_get_response());
            fake.queue_response(Vec::new());
            fake.queue_response(ec_thermal_config(50, 80).encode_get_response());
            fake.queue_syscall_failure(crate::ec::SyscallFailure {
                operation: crate::ec::SyscallOperation::Command,
                raw_os_error: Some(5),
            });
            let mut core = core_over(&mut fake, lock_fixture.root().to_path_buf());

            let outcome = core.apply_with_lock(&guard, "boost", epoch());
            match outcome {
                ExecutorOutcome::AppliedAutomaticControlNotConfirmed(diff) => {
                    assert_eq!(diff.candidate(), ec_thermal_config(50, 80));
                }
                other => panic!("expected AppliedAutomaticControlNotConfirmed, got {other:?}"),
            }
            let set_count = fake
                .journal()
                .iter()
                .filter(|command| command.command_id() == 0x0050)
                .count();
            assert_eq!(set_count, 1, "no retry after this outcome either");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{self, Configuration};
    use crate::platform::direct_apu_profile_policy;
    use crate::policy::{Decision, PolicyState, PreviousPolicyState, Reason, WriteDisposition};
    use crate::replay::{self, NullDecisionConsumer};
    use crate::trace::{
        self, ConfigurationDigest, TraceContext, TracePlatformFingerprint, TraceRecord,
    };

    fn configuration() -> Configuration {
        let source = "version = 1\n\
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
             recovery_valid_samples = 2\n\
             boost_profile = \"boost\"\n";
        let document = config::parse(source).expect("valid syntax");
        config::validate(&document, &direct_apu_profile_policy()).expect("valid semantics")
    }

    fn context() -> TraceContext {
        TraceContext {
            platform: TracePlatformFingerprint {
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
            configuration_digest: ConfigurationDigest::from_configuration(&configuration()),
        }
    }

    fn decision(disposition: WriteDisposition) -> Decision {
        Decision {
            next_state: PolicyState::Responsive,
            disposition,
            reason: Reason::RemainingResponsive,
        }
    }

    fn degraded_decision() -> Decision {
        Decision {
            next_state: PolicyState::Degraded {
                consecutive_valid_samples: 0,
                previous: PreviousPolicyState::Responsive,
            },
            disposition: WriteDisposition::NoWrite,
            reason: Reason::EnteringDegraded {
                issue_count: 1,
                previous: PreviousPolicyState::Responsive,
            },
        }
    }

    fn kelvin_c(value: i32) -> Kelvin {
        Kelvin::from(crate::thermal::Celsius::new(value).expect("fixture value is valid"))
    }

    #[test]
    fn trace_decision_uses_the_empty_string_sentinel_for_no_write() {
        let record = trace_decision(context(), 1, PolicyState::Responsive, &degraded_decision());
        assert_eq!(record.desired_profile, "");
        assert_eq!(record.previous_state, "responsive");
        assert_eq!(record.next_state, "degraded");
    }

    #[test]
    fn trace_action_for_profile_reuses_the_resolved_profile_s_kelvin_endpoints() {
        let action = trace_action_for_profile(
            context(),
            1,
            &configuration(),
            "boost",
            (kelvin_c(55), kelvin_c(85)),
        )
        .expect("boost is a configured profile");
        assert_eq!(action.sensor_index, 3);
        assert_eq!(action.previous_fan_off_kelvin, kelvin_c(55).get());
        assert_eq!(action.previous_fan_max_kelvin, kelvin_c(85).get());
        assert_eq!(action.candidate_fan_off_kelvin, kelvin_c(50).get());
        assert_eq!(action.candidate_fan_max_kelvin, kelvin_c(80).get());
    }

    #[test]
    fn trace_action_for_profile_returns_none_for_an_unknown_name() {
        assert!(
            trace_action_for_profile(
                context(),
                1,
                &configuration(),
                "not-a-real-profile",
                (kelvin_c(55), kelvin_c(85)),
            )
            .is_none()
        );
    }

    /// Round-trip proof (observe mode): a scripted decision sequence run
    /// through [`observe::ObservePlanner`] produces a trace that encodes,
    /// decodes unchanged, and passes [`replay::replay_records`]'s structural
    /// validation -- every `ProposedAction` is preceded by its own fresh
    /// `Decision`, matching design §17's requirement.
    #[test]
    fn observe_mode_scripted_sequence_produces_a_replay_valid_trace() {
        let configuration = configuration();
        let ctx = context();
        let mut planner = observe::ObservePlanner::new(&configuration).unwrap();

        let decisions = [
            decision(WriteDisposition::DesiredProfile("responsive".to_owned())),
            decision(WriteDisposition::DesiredProfile("responsive".to_owned())), // repeat: no records
            decision(WriteDisposition::DesiredProfile("boost".to_owned())),
            degraded_decision(), // no records
            decision(WriteDisposition::DesiredProfile("responsive".to_owned())),
        ];

        let mut records = vec![TraceRecord::Metadata(ctx.clone())];
        let mut previous_state = PolicyState::Responsive;
        let mut monotonic_ns = 1_000_000_000u64;
        let mut proposals = 0;
        for decision in &decisions {
            let taken = planner.plan(decision);
            match taken {
                PlannedAction::NoAction => {}
                PlannedAction::ProposeProfile { profile_name } => {
                    records.push(TraceRecord::Decision(trace_decision(
                        ctx.clone(),
                        monotonic_ns,
                        previous_state,
                        decision,
                    )));
                    let action = trace_action_for_profile(
                        ctx.clone(),
                        monotonic_ns,
                        &configuration,
                        &profile_name,
                        (kelvin_c(55), kelvin_c(85)),
                    )
                    .expect("scripted profile names are configured");
                    records.push(TraceRecord::ProposedAction(action));
                    proposals += 1;
                }
                PlannedAction::ApplyProfile { .. } => {
                    panic!("observe mode must never produce ApplyProfile")
                }
            }
            previous_state = decision.next_state;
            monotonic_ns += 1_000_000_000;
        }
        assert_eq!(
            proposals, 3,
            "responsive, then boost, then responsive again (after an intervening \
             NoWrite degraded decision, which never updates the planner's tracked \
             profile) are each a fresh proposal; the repeated responsive decision \
             in between produces no proposal"
        );

        let text = trace::encode_json_lines(&records).expect("encodes");
        let decoded = trace::decode_json_lines(&text).expect("decodes");
        assert_eq!(
            decoded, records,
            "records survive the encode/decode round trip"
        );

        let mut consumer = NullDecisionConsumer;
        let output = replay::replay_records(&decoded, &mut consumer, false)
            .expect("structurally valid trace");
        assert_eq!(output.records.len(), decoded.len());
    }

    /// Round-trip proof (fake mutating mode): a scripted decision sequence
    /// run through [`mutating::MutatingPlanner`] with a
    /// [`mutating::FakeActionExecutor`] produces `Decision` +
    /// `ProposedAction` + `CompletedAction` records that satisfy
    /// [`replay::replay_records`]'s structural validation, including the
    /// exact-match rule between an outstanding proposal and its completion.
    #[test]
    fn mutating_mode_scripted_sequence_produces_a_replay_valid_trace() {
        use mutating::{ExecutorOutcome, FakeActionExecutor, MutatingPlanner};

        let configuration = configuration();
        let ctx = context();
        let mut executor = FakeActionExecutor::new();
        executor.queue(ExecutorOutcome::Applied(
            crate::thermal::CandidateDiff::for_restore(
                crate::thermal::SensorIndex::new(3).unwrap(),
                {
                    let safety = crate::ec::protocol::ThermalSafetyThresholds::new(
                        [kelvin_c(96), kelvin_c(101), kelvin_c(105)],
                        [kelvin_c(90), kelvin_c(95), kelvin_c(100)],
                    )
                    .unwrap();
                    crate::ec::protocol::ThermalConfig::new(safety, kelvin_c(55), kelvin_c(85))
                        .unwrap()
                },
                {
                    let safety = crate::ec::protocol::ThermalSafetyThresholds::new(
                        [kelvin_c(96), kelvin_c(101), kelvin_c(105)],
                        [kelvin_c(90), kelvin_c(95), kelvin_c(100)],
                    )
                    .unwrap();
                    crate::ec::protocol::ThermalConfig::new(safety, kelvin_c(50), kelvin_c(80))
                        .unwrap()
                },
            ),
        ));
        let mut planner = MutatingPlanner::new(&configuration, executor).unwrap();
        let epoch = crate::hwmon::SampleEpoch::new(1);

        let decisions = [
            decision(WriteDisposition::DesiredProfile("boost".to_owned())),
            decision(WriteDisposition::DesiredProfile("boost".to_owned())), // repeat: no records
            degraded_decision(),                                            // no records
        ];

        let mut records = vec![TraceRecord::Metadata(ctx.clone())];
        let mut previous_state = PolicyState::Responsive;
        let mut monotonic_ns = 1_000_000_000u64;
        for decision in &decisions {
            let (taken, outcome) = planner.plan(decision, epoch, false);
            if let PlannedAction::ApplyProfile { .. } = &taken {
                records.push(TraceRecord::Decision(trace_decision(
                    ctx.clone(),
                    monotonic_ns,
                    previous_state,
                    decision,
                )));
                let outcome = outcome.expect("ApplyProfile always carries an outcome");
                let diff = match &outcome {
                    ExecutorOutcome::Applied(diff)
                    | ExecutorOutcome::NoOpAlreadyMatching(diff)
                    | ExecutorOutcome::AppliedAutomaticControlNotConfirmed(diff) => Some(diff),
                    ExecutorOutcome::Refused(_) | ExecutorOutcome::Ambiguous(_) => None,
                };
                if let Some(diff) = diff {
                    let action = trace_action_from_diff(ctx.clone(), monotonic_ns, diff);
                    records.push(TraceRecord::ProposedAction(action.clone()));
                    records.push(TraceRecord::CompletedAction(action));
                }
            }
            previous_state = decision.next_state;
            monotonic_ns += 1_000_000_000;
        }

        let text = trace::encode_json_lines(&records).expect("encodes");
        let decoded = trace::decode_json_lines(&text).expect("decodes");
        assert_eq!(
            decoded, records,
            "records survive the encode/decode round trip"
        );

        let mut consumer = NullDecisionConsumer;
        let output = replay::replay_records(&decoded, &mut consumer, false)
            .expect("structurally valid trace");
        assert_eq!(output.records.len(), decoded.len());
    }
}
