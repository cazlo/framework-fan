//! Pure policy reducer state model (design §14, Phase 4 Slice 4.2).
//!
//! [`step`] is the pure reducer design §14 specifies: it reads no clock or
//! file, sleeps nothing, logs nothing, and executes no EC action. Its type
//! signature is the proof of purity beyond documentation -- it takes only
//! `&PolicyConfig`, `&PolicyState`, and `&PolicyInput` by shared reference
//! and returns an owned [`Decision`]; there is no mutable, global, or
//! injected-capability parameter anywhere it could reach a clock, a file, or
//! `crate::ec`/`crate::transaction`. This module imports neither.
//!
//! Slice 4.2 defined the reducer's state/decision/reason *shapes* and a
//! no-I/O shell with no transition threshold logic. Slice 4.3 implemented
//! the first real transition: `Responsive` -> `Boost` entry on measured CPU
//! utilization and/or APU temperature rise (design §14). Slice 4.4
//! implemented `Boost` -> `Responsive` dwell/exit. Slice 4.5 (this change)
//! implements every remaining `Degraded` transition: entry from either
//! `Responsive` or `Boost` on an invalid sample, remain-degraded
//! progress/reset while degraded, and `Degraded` -> `Responsive` recovery --
//! see this module's "Degraded transitions" doc section below for the
//! decided rules. Every state now has a fully implemented transition set;
//! no shell/placeholder behavior remains anywhere in [`step`].
//!
//! # Boost dwell/exit (Slice 4.4, design §14)
//!
//! While in `Boost`, every sample is evaluated by
//! `evaluate_boost_dwell_sample` and folded into the dwell counter
//! (`PolicyState::Boost::low_load_dwell_samples`) via [`DwellOutcome`]:
//!
//! - **Low-load rule (decided, INCLUSIVE, mirroring entry):** a sample is
//!   low-load when [`PolicyInput::aggregate_cpu_percent`] is present and
//!   `measured <= exit_cpu_percent`. Boundary-tested strictly-below/
//!   exactly-at/strictly-above (`low_load_strictly_below_exit_threshold_increments_dwell`/
//!   `low_load_exactly_at_exit_threshold_increments_dwell_inclusive`/
//!   `high_load_strictly_above_exit_threshold_resets_dwell`).
//! - **Temperature rule (decided):** exit requires the sample's
//!   [`PolicyInput::apu_temperature`] present and strictly below
//!   `exit_apu_below_c * 1000` millidegrees, compared in exact `i64`
//!   arithmetic (`measured_millidegrees < ceiling_millidegrees`), never a
//!   float ratio. "Below" is literal: exactly at the ceiling does not
//!   qualify. Boundary-tested at 64999/65000/65001 against a 65 °C ceiling
//!   (`temperature_strictly_below_ceiling_increments_dwell`/
//!   `temperature_exactly_at_ceiling_resets_dwell`/
//!   `temperature_strictly_above_ceiling_resets_dwell`).
//! - **Minimum duration rule (decided, INCLUSIVE):** `elapsed =
//!   sample.timestamp() - boost_started_at`, computed with
//!   [`Duration::saturating_sub`] (never [`crate::telemetry::MonotonicTime::elapsed_since`],
//!   which errors on a backwards timestamp instead of saturating) --
//!   defensive only: a live sampler's monotonic clock never goes backwards
//!   past a state's own recorded entry time, but a hand-edited/corrupt
//!   trace could replay one, and this reducer must never panic on it.
//!   Satisfied when `elapsed >= minimum_boost`. Boundary-tested at
//!   4.999s/5.000s/5.001s against a 5s minimum
//!   (`duration_strictly_before_minimum_does_not_exit`/
//!   `duration_exactly_at_minimum_exits_inclusive`/
//!   `duration_strictly_after_minimum_exits`).
//! - **Dwell evolution:** a valid, low-load, strictly-below-ceiling sample
//!   increments the dwell counter with [`u32::saturating_add`] (tested at
//!   `u32::MAX`, `dwell_counter_saturates_at_u32_max_without_panicking`);
//!   every other case (high load, at/above-ceiling temperature, missing
//!   CPU, or missing temperature -- [`BoostDwellResetReason`]'s four
//!   variants) resets it to zero. The missing-CPU/missing-temperature
//!   resets are defensive: a *valid* sample with either field absent should
//!   not normally occur -- `crate::sampler::convert_observation` marks a
//!   sample invalid whenever any component read fails or its epoch is stale
//!   (`sampler.rs::tests::classifies_invalid_components_and_never_combines_epochs`/
//!   `conversion_classifies_interval_cpu_and_power_failure_paths`) -- but
//!   [`PolicyInput`] itself carries no such guarantee, so both are handled
//!   explicitly rather than assumed impossible. **`BoostDwellResetReason`
//!   has no `InvalidSample` variant (Slice 4.5 change):** an invalid sample
//!   no longer resets dwell and stays in `Boost` -- [`step`] now intercepts
//!   it before `step_boost`/`evaluate_boost_dwell_sample` are ever called
//!   and transitions straight to `Degraded` instead (see "Degraded
//!   transitions" below), abandoning the dwell/duration progress entirely
//!   rather than merely resetting one counter. This *replaces* Slice
//!   4.3/4.4's interim behavior
//!   (`boost_invalid_sample_enters_degraded_preserving_started_at_and_dwell`).
//! - **Discontinuity decision (adjudicated):** no separate
//!   configured-discontinuity rule is added at this reducer level. Stale
//!   telemetry already surfaces as sample invalidity upstream (the same
//!   `convert_observation` classification cited above), which now (Slice
//!   4.5) transitions `Boost` straight to `Degraded` -- an even stronger
//!   discontinuity mechanism than Slice 4.4's dwell reset, since duration
//!   progress is abandoned too, not just dwell. A large forward time jump
//!   only affects the elapsed-duration check (it can satisfy minimum
//!   duration early); this is acceptable since exit still separately
//!   requires `exit_valid_samples` *consecutive* qualifying samples, which a
//!   single jumped sample can never satisfy alone
//!   (`large_forward_time_jump_satisfies_duration_early_but_exit_still_requires_dwell`).
//!   Repeated timestamps leave `elapsed` unchanged (zero, relative to the
//!   still-current `boost_started_at`) but do not block dwell from
//!   incrementing on a qualifying sample
//!   (`repeated_timestamps_leave_elapsed_unchanged_and_still_count_dwell`).
//! - **Exit:** only when all three conditions hold on the *current* sample
//!   -- minimum duration, post-evolution dwell `>= exit_valid_samples`, and
//!   this sample's own temperature strictly below the ceiling. The third
//!   condition is proven true **by construction, not a redundant
//!   re-check**: `exit_valid_samples` is validated strictly positive
//!   (`config.rs`'s `exit_valid_samples_zero_is_rejected`), and the dwell
//!   counter only becomes nonzero via `DwellOutcome::Incremented` on the
//!   *current* sample (every `Reset` zeroes it), so satisfying the dwell
//!   requirement necessarily means the current sample's own outcome was
//!   `Incremented`, which itself only happens when temperature is
//!   `BelowCeiling`. `step`'s own comment at the `Boost` exit branch
//!   documents this argument inline via a `.expect(..)` rather than a
//!   second temperature comparison. Exit produces `next_state:
//!   Responsive`, `disposition: DesiredProfile(baseline)`, and
//!   [`Reason::ExitingBoost`] carrying the exact evaluated values.
//! - **No-exit reason:** [`Reason::RemainingBoost`] identifies every
//!   currently-failing condition with its exact evaluated values --
//!   [`DurationRequirement`] (elapsed/required/satisfied),
//!   [`DwellProgress`] (samples/required/satisfied),
//!   [`ExitTemperatureStatus`] (measured-vs-ceiling or missing), and
//!   [`DwellOutcome`] (whether *this* sample's own evolution incremented or
//!   reset the counter, and why) -- structured data throughout, never a
//!   re-derived string.
//! - **No-oscillation guarantee:** `exit_cpu_percent` is validated strictly
//!   below `enter_cpu_percent`
//!   (`exit_cpu_percent_must_be_strictly_below_enter_cpu_percent` in
//!   `config.rs`), so a single sample can never simultaneously satisfy
//!   `Boost`'s exit low-load rule and `Responsive`'s entry CPU rule
//!   (`single_sample_cannot_both_exit_boost_and_trigger_reentry_by_construction`).
//!   A rise-triggered re-entry on the very *next* sample after an exit is
//!   still possible and is correct, expected behavior -- design §14 has no
//!   cooldown/anti-oscillation period, and this is documented rather than
//!   prevented (`boost_exit_followed_by_rise_triggered_reentry_on_the_next_sample_is_correct`).
//!
//! # Carry-in fix: zero-interval recorded APU rise (Slice 4.4)
//!
//! [`PolicyInput::from_trace_sample`] now rejects a recorded APU rise whose
//! `elapsed_nanos` is zero
//! ([`PolicyInputConversionError::ApuRiseZeroInterval`]). Live sampling can
//! never produce this: `crate::sampler::apu_rise` returns
//! `IntervalError::Zero` before an `ApuTemperatureRise` with a zero interval
//! can ever be constructed. But a recorded trace's raw `elapsed_nanos` field
//! has no such protection, and a zero interval made
//! [`PolicyApuRise::is_at_least_millidegrees_per_second`]'s comparison
//! trivially true for any non-negative threshold (`delta * 1_000_000_000 >=
//! threshold * 0`) -- a crafted or corrupt trace could otherwise spuriously
//! trigger `Responsive` -> `Boost` entry logic on replay.
//!
//! # Entry criteria (Slice 4.3, design §14)
//!
//! `Responsive` enters `Boost` when a *valid* sample's measured aggregate
//! CPU utilization is at or above [`crate::config::PolicyConfig::enter_cpu_percent`],
//! or its measured APU-rise ratio is at or above
//! [`crate::config::PolicyConfig::enter_apu_rise_millidegrees_per_second`],
//! or both (an OR of either signal alone or both together). **Decided rule:
//! both comparisons are INCLUSIVE at the boundary** -- a measured value
//! exactly equal to its threshold triggers entry, matching design §14's
//! "at or above" wording; test names spell out `_inclusive` at exactly-at
//! boundary cases. A missing measurement (`aggregate_cpu_percent`/`apu_rise`
//! is `None` -- e.g. the sample's own upstream prerequisites were not met,
//! such as no prior APU temperature to pair or a zero/backwards sampling
//! interval, which `crate::sampler::apu_rise`/`elapsed_interval` already
//! refuse) simply does not satisfy that criterion; it is not an error and
//! never panics. An *invalid* sample ([`PolicyValidity::Invalid`]) never
//! enters `Boost` regardless of measured values -- **Slice 4.5 change:**
//! [`step`] now intercepts an invalid sample before entry criteria are ever
//! evaluated and transitions straight to `Degraded` instead (see "Degraded
//! transitions" below); this replaces the Slice 4.3/4.4 interim behavior of
//! remaining `Responsive` with [`Reason::RemainingResponsive`].
//!
//! The APU-rise comparison is exact integer arithmetic
//! ([`PolicyApuRise::is_at_least_millidegrees_per_second`], mirroring
//! [`crate::sampler::ApuTemperatureRise::is_at_least_millidegrees_per_second`]'s
//! widening-multiplication cross comparison byte-for-byte in terms of this
//! module's own fields), never a float-rounded degrees-per-second ratio.
//! This is only possible because [`crate::config::PolicyConfig`] now also
//! validates and exposes `enter_apu_rise_c_per_second`'s exact millidegree-
//! per-second integer derivation (Slice 4.3's extension to Slice 4.1's
//! validation, `crate::config::SemanticViolation::PolicyRiseThresholdNotWholeMillidegrees`).
//!
//! # Disposition (Slice 4.3, adjudicated design decision)
//!
//! Every valid-state decision is now declarative rather than
//! change-triggered: remaining (or newly entering) `Responsive` names
//! [`crate::config::PolicyConfig::baseline_profile_name`] as the desired
//! profile, and remaining (or newly entering) `Boost` names
//! [`crate::config::PolicyConfig::boost_profile_name`]. This is a
//! reducer-level "what profile should be active" fact, independent of the
//! separate, later, runtime-level idempotency concern of not re-issuing an
//! identical EC write every tick (design §14). [`WriteDisposition::NoWrite`]
//! is used unconditionally for every `Degraded` decision (Slice 4.5's
//! write-suppression property test,
//! `property_every_degraded_decision_suppresses_writes`, pins this across a
//! bounded grid of every state and every invalid-sample shape).
//!
//! # Degraded transitions and write suppression (Slice 4.5, design §14)
//!
//! **Enter degraded:** from *either* `Responsive` or `Boost`, any sample
//! with [`PolicyValidity::Invalid`] transitions immediately to `Degraded`
//! with `consecutive_valid_samples: 0` and `previous` set to the exact
//! prior state (including `Boost`'s own `boost_started_at`/
//! `low_load_dwell_samples`, so a later slice or presentation layer can
//! explain degradation without having lost that context). The disposition
//! is [`WriteDisposition::NoWrite`] and the reason is
//! [`Reason::EnteringDegraded`], carrying the sample's `issue_count` and the
//! preserved previous-state data
//! (`responsive_invalid_sample_enters_degraded`/
//! `boost_invalid_sample_enters_degraded_preserving_started_at_and_dwell`).
//! This *replaces* the Slice 4.3/4.4 interim behavior of remaining in place
//! on an invalid sample.
//!
//! **Remain degraded:** while `Degraded`, a fully valid sample increments
//! `consecutive_valid_samples` with [`u32::saturating_add`] (tested at
//! `u32::MAX`); an invalid sample resets it to zero. Below
//! [`crate::config::PolicyConfig::recovery_valid_samples`], the decision is
//! [`Reason::RemainingDegraded`], carrying a [`RecoveryProgress`] (the
//! post-evolution count/required/satisfied, mirroring [`DwellProgress`]'s
//! Slice 4.4 precedent) and a [`DegradedRecoveryOutcome`] that distinguishes
//! *why* -- `Progressed` (this sample was valid, counter incremented) or
//! `Reset { issue_count }` (this sample was invalid, counter reset) --
//! rather than collapsing both into one opaque count. The disposition is
//! always [`WriteDisposition::NoWrite`].
//!
//! **Recover:** when the incremented count reaches
//! `recovery_valid_samples` (**decided rule: INCLUSIVE**, `count >=
//! required`, mirroring every other threshold comparison in this module),
//! the next state is unconditionally `Responsive` -- **never `Boost`, even
//! when the recovering sample's own measured values would have triggered
//! `Boost` entry** (`recovery_lands_in_responsive_even_on_a_hot_high_load_sample`
//! proves this directly; design §14 already specifies recovery goes to
//! `Responsive`, so no amendment was needed there). A later, separate
//! sample can then legitimately enter `Boost` from `Responsive` through the
//! ordinary Slice 4.3 entry path on the very next `step` call
//! (`recovery_followed_by_boost_entry_on_the_next_sample_is_a_correct_two_step_sequence`).
//! The disposition is
//! [`WriteDisposition::DesiredProfile`]`(`[`crate::config::PolicyConfig::baseline_profile_name`]`)`
//! and the reason is [`Reason::RecoveringFromDegraded`].
//!
//! **Config field decision (adjudicated):** recovery uses a new, dedicated
//! `[policy]` field, [`crate::config::PolicyConfig::recovery_valid_samples`]
//! (design §15 amendment, `docs/impl-log/phase-4-policy-daemon.md`'s Slice
//! 4.5 completion evidence) -- it deliberately does **not** reuse
//! `exit_valid_samples` (`Boost`'s low-load dwell requirement). The two
//! numbers govern unrelated transitions with unrelated evaluation criteria
//! (dwell counts low-load-and-cool samples while boosting; recovery counts
//! *any* fully valid sample while degraded, regardless of load or
//! temperature), so collapsing them onto one config number would make
//! either untunable without also retuning the other.
//!
//! # Input-type decision (design §14 amendment)
//!
//! Design §14 writes `step`'s sample parameter as `&TelemetrySample`
//! ([`crate::sampler::TelemetrySample`]). But Phase 4's reducer must also
//! consume samples recorded in a trace and replayed through
//! [`crate::replay::DecisionConsumer::observe`], which is called with a
//! `&`[`crate::trace::TraceSample`], not a `&TelemetrySample`. Turning a
//! `TraceSample` back into a real `TelemetrySample` is not possible: every
//! `TelemetrySample` field is private with no public constructor (it is
//! built only inside `crate::sampler::convert_observation`), and the same is
//! true of `crate::sampler::ApuTemperatureRise` (getters only, no `pub fn
//! new`). Rather than widen either type's constructor surface purely to
//! satisfy replay, this module defines its own narrow [`PolicyInput`] --
//! exactly the fields the reducer needs (monotonic timestamp, a validity
//! summary, aggregate CPU utilization, the raw APU temperature, and the
//! exact APU-rise ratio) -- with tested, independent conversion constructors
//! from both source types: [`PolicyInput::from_telemetry_sample`] (infallible:
//! a live `TelemetrySample`'s fields are already checked domain types) and
//! [`PolicyInput::from_trace_sample`] (fallible: a recorded trace's raw
//! `f64`/`i64` fields have only been checked for finiteness, not full domain
//! validity, by `crate::trace::TraceSample::from_telemetry`).
//!
//! `PolicyInput` deliberately excludes power/AC-battery state: design §14's
//! policy model has no power-source-conditioned threshold, so carrying it
//! here would be speculative. A later slice that needs it can extend
//! `PolicyInput` and its two conversion constructors together.
//!
//! `PolicyInput::apu_temperature` is kept as [`crate::thermal::MilliCelsius`]
//! (the sampler's own raw representation), not converted to
//! [`crate::thermal::Celsius`] (`PolicyConfig::exit_apu_below_c`'s type):
//! deciding that comparison's exact representation is explicitly left to
//! whichever slice first performs it, mirroring
//! [`crate::config::PolicyConfig`]'s own documented deferral for
//! `enter_apu_rise_c_per_second`.

use std::error::Error;
use std::fmt;
use std::time::Duration;

use crate::config::PolicyConfig;
use crate::cpu::{CpuUtilization, CpuUtilizationDeltas, CpuUtilizationError};
use crate::sampler::{ApuTemperatureRise, TelemetrySample, TelemetryValidity};
use crate::telemetry::MonotonicTime;
use crate::thermal::{MilliCelsius, TemperatureError};
use crate::trace::TraceSample;

/// Exact millidegree/nanosecond APU-rise ratio the reducer needs, kept
/// independent from [`crate::sampler::ApuTemperatureRise`] because that type
/// has no public constructor (see this module's top-level input-type
/// decision) -- a recorded [`crate::trace::TraceApuTemperatureRise`] cannot
/// be turned back into one, only into this policy-owned equivalent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyApuRise {
    delta_millidegrees: i64,
    elapsed_nanos: u64,
}

impl PolicyApuRise {
    /// Returns the exact millidegree Celsius change.
    #[must_use]
    pub const fn delta_millidegrees(self) -> i64 {
        self.delta_millidegrees
    }

    /// Returns the exact elapsed nanoseconds the change occurred over.
    #[must_use]
    pub const fn elapsed_nanos(self) -> u64 {
        self.elapsed_nanos
    }

    /// Compares this measured rise against `threshold` millidegrees per
    /// second (Phase 4 Slice 4.3) using the same exact, widening-arithmetic
    /// cross multiplication as
    /// [`crate::sampler::ApuTemperatureRise::is_at_least_millidegrees_per_second`]
    /// -- never display rounding or a floating-point ratio -- so a rise
    /// exactly at a threshold boundary compares identically no matter how
    /// large `delta_millidegrees`/`elapsed_nanos` are (`u128` widening
    /// arithmetic never overflows for any valid `i64`/`u64` pair, unlike a
    /// naive `i64` multiplication). Duplicated here in terms of this type's
    /// own fields, rather than delegating to that method, because this
    /// policy-owned type has no way back to a real `ApuTemperatureRise`
    /// (see this module's top-level input-type decision).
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

impl From<ApuTemperatureRise> for PolicyApuRise {
    fn from(value: ApuTemperatureRise) -> Self {
        Self {
            delta_millidegrees: value.delta_millidegrees(),
            elapsed_nanos: value.elapsed_nanos(),
        }
    }
}

/// A narrow validity summary: whether a sample was trustworthy, and how many
/// source issues were found when it was not. The reducer does not need each
/// issue's full detail (that lives in `crate::trace::TraceIssue`/
/// `crate::explain::ValidityFailure` for presentation); it only needs to
/// know a sample is untrustworthy and how persistent that has been.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyValidity {
    Valid,
    Invalid { issue_count: u32 },
}

/// Narrow, policy-owned telemetry input (see this module's top-level
/// input-type decision). Every field is exactly what [`step`] needs; nothing
/// is carried "just in case".
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PolicyInput {
    timestamp: MonotonicTime,
    validity: PolicyValidity,
    aggregate_cpu_percent: Option<CpuUtilization>,
    apu_temperature: Option<MilliCelsius>,
    apu_rise: Option<PolicyApuRise>,
}

/// Why a [`PolicyInput`] could not be built from a recorded
/// [`crate::trace::TraceSample`]. A live [`TelemetrySample`] never produces
/// this error: its fields are already checked domain types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyInputConversionError {
    /// The recorded aggregate CPU percentage is not a valid
    /// [`CpuUtilization`] (non-finite or outside 0-100%).
    AggregateCpuUtilization(CpuUtilizationError),
    /// The recorded APU temperature is not a valid [`MilliCelsius`] (below
    /// absolute zero).
    ApuTemperature(TemperatureError),
    /// The recorded APU rise's `elapsed_nanos` is zero (Phase 4 Slice 4.4
    /// carry-in fix). Live sampling can never produce this:
    /// [`crate::sampler::apu_rise`] returns `IntervalError::Zero` before an
    /// [`crate::sampler::ApuTemperatureRise`] with a zero interval can ever
    /// be constructed. But a recorded trace's raw `elapsed_nanos` field has
    /// no such protection, and
    /// [`PolicyApuRise::is_at_least_millidegrees_per_second`]'s zero-divisor
    /// comparison (`delta * 1_000_000_000 >= threshold * 0`) is trivially
    /// satisfied by any non-negative threshold -- a crafted or corrupt trace
    /// could otherwise spuriously trigger `Responsive` -> `Boost` entry
    /// logic on replay.
    ApuRiseZeroInterval,
}

impl fmt::Display for PolicyInputConversionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AggregateCpuUtilization(error) => {
                write!(formatter, "recorded aggregate CPU utilization: {error}")
            }
            Self::ApuTemperature(error) => write!(formatter, "recorded APU temperature: {error}"),
            Self::ApuRiseZeroInterval => formatter.write_str(
                "recorded APU rise: elapsed interval was zero (crate::sampler::apu_rise never produces this from live sampling)",
            ),
        }
    }
}

impl Error for PolicyInputConversionError {}

impl PolicyInput {
    /// Returns the sample's monotonic timestamp.
    #[must_use]
    pub const fn timestamp(self) -> MonotonicTime {
        self.timestamp
    }

    /// Returns the sample's validity summary.
    #[must_use]
    pub const fn validity(self) -> PolicyValidity {
        self.validity
    }

    /// Returns aggregate CPU utilization, if the sample had one.
    #[must_use]
    pub const fn aggregate_cpu_percent(self) -> Option<CpuUtilization> {
        self.aggregate_cpu_percent
    }

    /// Returns the raw APU temperature, if the sample had one.
    #[must_use]
    pub const fn apu_temperature(self) -> Option<MilliCelsius> {
        self.apu_temperature
    }

    /// Returns the exact APU-rise ratio, if two temperatures could be paired.
    #[must_use]
    pub const fn apu_rise(self) -> Option<PolicyApuRise> {
        self.apu_rise
    }

    /// Builds a [`PolicyInput`] from a live [`TelemetrySample`]. Infallible:
    /// every source field is already a checked domain type.
    #[must_use]
    pub fn from_telemetry_sample(sample: &TelemetrySample) -> Self {
        let validity = match sample.validity() {
            TelemetryValidity::Valid => PolicyValidity::Valid,
            TelemetryValidity::Invalid(issues) => PolicyValidity::Invalid {
                issue_count: u32::try_from(issues.len()).unwrap_or(u32::MAX),
            },
        };
        Self {
            timestamp: sample.timestamp(),
            validity,
            aggregate_cpu_percent: sample
                .cpu_utilization()
                .and_then(CpuUtilizationDeltas::aggregate),
            apu_temperature: sample.temperatures().map(|temperatures| temperatures[3]),
            apu_rise: sample.apu_rise().map(PolicyApuRise::from),
        }
    }

    /// Builds a [`PolicyInput`] from a recorded [`TraceSample`].
    ///
    /// # Errors
    ///
    /// Returns [`PolicyInputConversionError`] when a recorded raw value is
    /// not a valid domain value (see the variant docs).
    pub fn from_trace_sample(sample: &TraceSample) -> Result<Self, PolicyInputConversionError> {
        let aggregate_cpu_percent = sample
            .cpu_utilization
            .as_ref()
            .and_then(|utilization| utilization.aggregate_percent)
            .map(CpuUtilization::new)
            .transpose()
            .map_err(PolicyInputConversionError::AggregateCpuUtilization)?;
        let apu_temperature = sample
            .temperatures_millicelsius
            .map(|temperatures| MilliCelsius::new(temperatures[3]))
            .transpose()
            .map_err(PolicyInputConversionError::ApuTemperature)?;
        let apu_rise = sample
            .apu_rise
            .map(|rise| {
                if rise.elapsed_nanos == 0 {
                    Err(PolicyInputConversionError::ApuRiseZeroInterval)
                } else {
                    Ok(PolicyApuRise {
                        delta_millidegrees: rise.delta_millidegrees,
                        elapsed_nanos: rise.elapsed_nanos,
                    })
                }
            })
            .transpose()?;
        let validity = if sample.validity.valid {
            PolicyValidity::Valid
        } else {
            PolicyValidity::Invalid {
                issue_count: u32::try_from(sample.validity.issues.len()).unwrap_or(u32::MAX),
            }
        };
        Ok(Self {
            timestamp: MonotonicTime::new(Duration::from_nanos(sample.monotonic_ns)),
            validity,
            aggregate_cpu_percent,
            apu_temperature,
            apu_rise,
        })
    }

    /// Builds an invalid [`PolicyInput`] directly from a timestamp and issue
    /// count, with every measurement absent (Phase 4 Slice 4.8).
    ///
    /// [`crate::replay::PolicyDecisionConsumer`] uses this when
    /// [`Self::from_trace_sample`] itself fails (a recorded raw value is not
    /// a valid domain value -- see [`PolicyInputConversionError`]):
    /// adjudicated rule, a conversion failure is treated as an invalid
    /// sample fed to the reducer, not skipped or panicked on. This
    /// constructor exists because that adjudicated rule needs a
    /// [`PolicyInput`] built from strictly less information than either
    /// fallible conversion constructor requires (no `TraceSample`/
    /// `TelemetrySample` to read measurements from, only the timestamp a
    /// failed conversion still has -- `monotonic_ns` is always available on
    /// a `TraceSample` even when its other fields do not convert) --
    /// [`Self::from_trace_sample`] cannot be reused for this because it
    /// requires an already-valid source sample as input, which is exactly
    /// what does not exist in this situation.
    #[must_use]
    pub const fn invalid(timestamp: MonotonicTime, issue_count: u32) -> Self {
        Self {
            timestamp,
            validity: PolicyValidity::Invalid { issue_count },
            aggregate_cpu_percent: None,
            apu_temperature: None,
            apu_rise: None,
        }
    }
}

/// State retained across [`step`] calls before this sample was degraded,
/// preserved so [`Reason::EnteringDegraded`]/[`Reason::RemainingDegraded`]/
/// [`Reason::RecoveringFromDegraded`] (Phase 4 Slice 4.5) can explain
/// degradation without inventing lost context. Deliberately not recursive
/// (it excludes its own `Degraded` variant): design §14 only ever degrades
/// from `Responsive` or `Boost`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviousPolicyState {
    Responsive,
    Boost {
        boost_started_at: MonotonicTime,
        low_load_dwell_samples: u32,
    },
}

impl PreviousPolicyState {
    /// Returns the stable label shared with [`PolicyState::label`], so a
    /// "previously boost" fact renders with the exact same word as an actual
    /// `Boost` state.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Responsive => "responsive",
            Self::Boost { .. } => "boost",
        }
    }
}

impl fmt::Display for PreviousPolicyState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// The reducer's state (design §14). Every dwell counter/timestamp a later
/// slice needs is explicit data on the variant that needs it -- there is no
/// hidden clock or global mutable state anywhere in this module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyState {
    /// Normal configured profile.
    Responsive,
    /// Temporarily more aggressive profile.
    Boost {
        /// The exact monotonic time boost was entered, from the sample's own
        /// timestamp at entry (never a wall-clock read).
        boost_started_at: MonotonicTime,
        /// Consecutive low-load samples observed so far while boosting.
        low_load_dwell_samples: u32,
    },
    /// Telemetry is incomplete or stale; no writes are permitted.
    Degraded {
        /// Consecutive fully valid samples observed so far while degraded.
        consecutive_valid_samples: u32,
        /// The state degradation interrupted, so recovery/explanation never
        /// has to guess what was lost.
        previous: PreviousPolicyState,
    },
}

impl PolicyState {
    /// The reducer's state before any sample has been observed (design §14).
    #[must_use]
    pub const fn initial() -> Self {
        Self::Responsive
    }

    /// Returns the stable label used for [`crate::trace::TraceDecision`]'s
    /// `previous_state`/`next_state` string fields (see
    /// `tests/fixtures/trace-v1/decision.jsonl`, which already uses
    /// `"responsive"`/`"boost"`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Responsive => "responsive",
            Self::Boost { .. } => "boost",
            Self::Degraded { .. } => "degraded",
        }
    }
}

impl fmt::Display for PolicyState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// Whether [`step`] may propose an EC write this tick, made a first-class
/// enum rather than an `Option<String>` so "no write may be requested" (used
/// hard, unconditionally, for every `Degraded` decision from Slice 4.5
/// onward) can never be silently confused with "no profile change this
/// tick" -- the latter is a separate, later, runtime-level idempotency
/// concern (design §14: "does not rewrite the same profile every second"),
/// not something this reducer decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteDisposition {
    /// No write may be requested for this decision.
    NoWrite,
    /// The named profile is this decision's desired profile.
    DesiredProfile(String),
}

impl fmt::Display for WriteDisposition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoWrite => formatter.write_str("no-write"),
            Self::DesiredProfile(name) => write!(formatter, "desired profile \"{name}\""),
        }
    }
}

/// The exact CPU-utilization comparison that triggered `Responsive` ->
/// `Boost` entry (design §14, Phase 4 Slice 4.3): measured aggregate CPU
/// utilization at or above the configured entry threshold. **Inclusive at
/// the boundary** -- `measured == threshold` triggers (this slice's decided
/// rule) -- carried here as the exact typed values compared, never a
/// re-derived string.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CpuEntryTrigger {
    pub measured: CpuUtilization,
    pub threshold: CpuUtilization,
}

impl fmt::Display for CpuEntryTrigger {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "cpu {} >= threshold {}",
            self.measured, self.threshold
        )
    }
}

/// The exact APU-rise comparison that triggered `Responsive` -> `Boost`
/// entry (design §14, Phase 4 Slice 4.3): the measured
/// millidegree/nanosecond ratio at or above the configured integer
/// millidegrees-per-second threshold
/// ([`crate::config::PolicyConfig::enter_apu_rise_millidegrees_per_second`]),
/// compared with [`PolicyApuRise::is_at_least_millidegrees_per_second`]'s
/// exact widening arithmetic -- never a float-rounded ratio. **Inclusive at
/// the boundary**, mirroring [`CpuEntryTrigger`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiseEntryTrigger {
    pub measured_delta_millidegrees: i64,
    pub measured_elapsed_nanos: u64,
    pub threshold_millidegrees_per_second: i64,
}

impl fmt::Display for RiseEntryTrigger {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "rise {}m\u{b0}C over {}ns >= threshold {}m\u{b0}C/s",
            self.measured_delta_millidegrees,
            self.measured_elapsed_nanos,
            self.threshold_millidegrees_per_second
        )
    }
}

/// Whether `Boost`'s minimum-duration exit criterion is satisfied (design
/// §14, Phase 4 Slice 4.4). `elapsed` is `sample.timestamp() -
/// boost_started_at`, computed with [`Duration::saturating_sub`] rather than
/// [`MonotonicTime::elapsed_since`] (which would instead *error* on a
/// backwards timestamp): a sample timestamp before `boost_started_at`
/// (defensive only -- a live sampler's monotonic clock never goes backwards,
/// but a hand-edited/corrupt trace could still replay one) yields exactly
/// zero elapsed time rather than a reducer panic or an unrepresentable
/// negative duration. **Decided rule: INCLUSIVE at the boundary** --
/// `elapsed == required` satisfies the criterion, mirroring Slice 4.3's
/// entry-comparison precedent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurationRequirement {
    pub elapsed: Duration,
    pub required: Duration,
    pub satisfied: bool,
}

impl fmt::Display for DurationRequirement {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "elapsed {}ns >= minimum {}ns: {}",
            self.elapsed.as_nanos(),
            self.required.as_nanos(),
            self.satisfied
        )
    }
}

/// Whether `Boost`'s consecutive-low-load-dwell exit criterion is satisfied
/// (design §14, Phase 4 Slice 4.4). `samples` is the dwell counter's value
/// *after* this sample's evolution (see [`DwellOutcome`]) has already been
/// applied. **Decided rule: INCLUSIVE** -- `samples >= required` satisfies
/// the criterion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DwellProgress {
    pub samples: u32,
    pub required: u32,
    pub satisfied: bool,
}

impl fmt::Display for DwellProgress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "dwell {}/{} samples: {}",
            self.samples, self.required, self.satisfied
        )
    }
}

/// This sample's APU temperature compared against `Boost`'s exit ceiling
/// (design §14, Phase 4 Slice 4.4): `exit_apu_below_c * 1000` compared to
/// [`PolicyInput::apu_temperature`]'s raw millidegrees in exact `i64`
/// arithmetic -- never a float-rounded comparison. **Decided rule: "below"
/// is literal** -- a measurement exactly at the ceiling is `AtOrAboveCeiling`,
/// not `BelowCeiling`; only a *missing* measurement is distinguished from a
/// measurement that failed the comparison, since [`Reason::RemainingBoost`]
/// must be able to say which happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitTemperatureStatus {
    BelowCeiling {
        measured_millidegrees: i64,
        ceiling_millidegrees: i64,
    },
    AtOrAboveCeiling {
        measured_millidegrees: i64,
        ceiling_millidegrees: i64,
    },
    Missing {
        ceiling_millidegrees: i64,
    },
}

impl fmt::Display for ExitTemperatureStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BelowCeiling {
                measured_millidegrees,
                ceiling_millidegrees,
            } => write!(
                formatter,
                "temperature {measured_millidegrees}m\u{b0}C < ceiling {ceiling_millidegrees}m\u{b0}C"
            ),
            Self::AtOrAboveCeiling {
                measured_millidegrees,
                ceiling_millidegrees,
            } => write!(
                formatter,
                "temperature {measured_millidegrees}m\u{b0}C >= ceiling {ceiling_millidegrees}m\u{b0}C"
            ),
            Self::Missing {
                ceiling_millidegrees,
            } => write!(
                formatter,
                "temperature missing (ceiling {ceiling_millidegrees}m\u{b0}C)"
            ),
        }
    }
}

/// Exactly why a `Boost` sample's dwell counter was reset to zero rather
/// than incremented (design §14, Phase 4 Slice 4.4). Evaluated in this
/// declared precedence order when more than one condition holds at once
/// (`evaluate_boost_dwell_sample`'s own doc comment repeats this order):
/// [`MissingCpu`], then [`HighLoad`], then [`MissingTemperature`], then
/// [`TemperatureAtOrAboveCeiling`]. **No `InvalidSample` variant (Slice 4.5
/// change):** [`step`] now intercepts an invalid sample before this type is
/// ever constructed and transitions straight to `Degraded` instead (see
/// this module's "Degraded transitions" doc section) -- every remaining
/// variant here is reachable only from a *valid* sample.
///
/// [`MissingCpu`]: Self::MissingCpu
/// [`HighLoad`]: Self::HighLoad
/// [`MissingTemperature`]: Self::MissingTemperature
/// [`TemperatureAtOrAboveCeiling`]: Self::TemperatureAtOrAboveCeiling
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BoostDwellResetReason {
    /// The sample had no aggregate CPU utilization measurement. Defensive:
    /// `crate::sampler::convert_observation` normally marks a sample with a
    /// missing source invalid anyway (see this module's completion log for
    /// the citation), so this is reachable only through a trace/fixture
    /// that reports `valid: true` without an aggregate CPU measurement.
    MissingCpu,
    /// Measured CPU utilization was strictly above `exit_cpu_percent` (the
    /// low-load rule's inclusive boundary, mirrored here: `measured <=
    /// threshold` is low-load, so only strictly-above resets).
    HighLoad {
        measured: CpuUtilization,
        threshold: CpuUtilization,
    },
    /// The sample had no APU temperature measurement. Defensive, for the
    /// same reason as [`MissingCpu`](Self::MissingCpu).
    MissingTemperature,
    /// Measured APU temperature was at or above the exit ceiling (the
    /// temperature rule's literal "below" boundary).
    TemperatureAtOrAboveCeiling {
        measured_millidegrees: i64,
        ceiling_millidegrees: i64,
    },
}

impl fmt::Display for BoostDwellResetReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingCpu => formatter.write_str("cpu measurement missing"),
            Self::HighLoad {
                measured,
                threshold,
            } => write!(formatter, "cpu {measured} > threshold {threshold}"),
            Self::MissingTemperature => formatter.write_str("temperature measurement missing"),
            Self::TemperatureAtOrAboveCeiling {
                measured_millidegrees,
                ceiling_millidegrees,
            } => write!(
                formatter,
                "temperature {measured_millidegrees}m\u{b0}C >= ceiling {ceiling_millidegrees}m\u{b0}C"
            ),
        }
    }
}

/// What happened to `Boost`'s dwell counter on this sample (design §14,
/// Phase 4 Slice 4.4): either it was incremented (this sample qualified --
/// valid, low-load, and strictly below the exit temperature ceiling), or it
/// was reset to zero for exactly one of [`BoostDwellResetReason`]'s causes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DwellOutcome {
    Incremented,
    Reset(BoostDwellResetReason),
}

impl fmt::Display for DwellOutcome {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Incremented => formatter.write_str("dwell incremented"),
            Self::Reset(reason) => write!(formatter, "dwell reset ({reason})"),
        }
    }
}

/// Whether `Degraded`'s consecutive-valid-sample recovery criterion is
/// satisfied (design §14, Phase 4 Slice 4.5). `consecutive_valid_samples`
/// is the counter's value *after* this sample's evolution (see
/// [`DegradedRecoveryOutcome`]) has already been applied, mirroring
/// [`DwellProgress`]'s Slice 4.4 precedent. **Decided rule: INCLUSIVE** --
/// `consecutive_valid_samples >= required` satisfies the criterion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryProgress {
    pub consecutive_valid_samples: u32,
    pub required: u32,
    pub satisfied: bool,
}

impl fmt::Display for RecoveryProgress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}/{} consecutive valid samples: {}",
            self.consecutive_valid_samples, self.required, self.satisfied
        )
    }
}

/// What happened to `Degraded`'s consecutive-valid-sample counter on this
/// sample (design §14, Phase 4 Slice 4.5), mirroring [`DwellOutcome`]'s
/// Slice 4.4 precedent: either it was incremented (this sample was fully
/// valid) or reset to zero (this sample was invalid, carrying that sample's
/// own issue count).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DegradedRecoveryOutcome {
    Progressed,
    Reset { issue_count: u32 },
}

impl fmt::Display for DegradedRecoveryOutcome {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Progressed => formatter.write_str("counter incremented"),
            Self::Reset { issue_count } => {
                write!(formatter, "counter reset ({issue_count} issues)")
            }
        }
    }
}

/// A structured reason [`step`] reached its [`Decision`], carrying the exact
/// values it was decided on. Every variant carries only already-typed data
/// -- never a re-derived string -- and (Slice 4.3 onward) [`EnteringBoost`]
/// carries exactly which signal(s) triggered, and the exact measured and
/// threshold values compared for each.
///
/// [`EnteringBoost`]: Reason::EnteringBoost
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reason {
    /// `Responsive` remains `Responsive`: the sample was valid but neither
    /// entry criterion was satisfied (each measurement was below its
    /// threshold, or missing). An invalid sample never produces this
    /// variant (Slice 4.5 change): [`Reason::EnteringDegraded`] is used
    /// instead.
    RemainingResponsive,
    /// `Responsive` -> `Boost`: at least one entry criterion was satisfied
    /// on a valid sample (design §14's OR of either signal alone or both
    /// together). `cpu_triggered`/`rise_triggered` is `Some` for exactly
    /// the signal(s) that were actually at or above their threshold --
    /// `None` when that signal's measurement was missing or below
    /// threshold. At least one is always `Some` (`step` only constructs
    /// this variant when true).
    EnteringBoost {
        cpu_triggered: Option<CpuEntryTrigger>,
        rise_triggered: Option<RiseEntryTrigger>,
    },
    /// `Boost` remains `Boost` (Phase 4 Slice 4.4): at least one of the
    /// three exit conditions did not hold on this sample. Every condition
    /// currently preventing exit is carried with its exact evaluated
    /// values -- `duration`/`dwell` each say whether *that* condition alone
    /// is satisfied, `temperature` says this sample's own measured-vs-
    /// ceiling status, and `dwell_outcome` says whether this sample's own
    /// dwell counter was incremented or reset (and why).
    RemainingBoost {
        boost_started_at: MonotonicTime,
        duration: DurationRequirement,
        dwell: DwellProgress,
        temperature: ExitTemperatureStatus,
        dwell_outcome: DwellOutcome,
    },
    /// `Boost` -> `Responsive` (Phase 4 Slice 4.4): all three exit
    /// conditions held on this sample -- minimum duration, (post-evolution)
    /// dwell, and this sample's own temperature strictly below the exit
    /// ceiling. `duration`/`dwell` are both necessarily `satisfied: true`;
    /// `measured_temperature_millidegrees`/`ceiling_millidegrees` are
    /// carried directly (not `ExitTemperatureStatus`) because this variant
    /// is only ever constructed when the status is `BelowCeiling` -- by
    /// construction, dwell can only satisfy `exit_valid_samples` (validated
    /// strictly positive) when *this* sample's own outcome was
    /// `DwellOutcome::Incremented`, which itself requires a present
    /// temperature strictly below the ceiling. See `step`'s own comment at
    /// the `Boost` exit branch for the full argument.
    ExitingBoost {
        duration: DurationRequirement,
        dwell: DwellProgress,
        measured_temperature_millidegrees: i64,
        ceiling_millidegrees: i64,
    },
    /// `Responsive` -> `Degraded` or `Boost` -> `Degraded` (Phase 4 Slice
    /// 4.5): the sample was [`PolicyValidity::Invalid`]. `issue_count` is
    /// the sample's own issue count and `previous` is the exact prior state
    /// (preserved on [`PolicyState::Degraded::previous`] too), so this
    /// reason alone explains degradation without needing the prior
    /// `Decision`.
    EnteringDegraded {
        issue_count: u32,
        previous: PreviousPolicyState,
    },
    /// `Degraded` remains `Degraded` (Phase 4 Slice 4.5): recovery was not
    /// yet reached on this sample. `progress` carries the post-evolution
    /// count/required/satisfied (always `satisfied: false` here -- once
    /// satisfied, [`Reason::RecoveringFromDegraded`] is used instead), and
    /// `outcome` distinguishes *why* the counter has this value: this
    /// sample was fully valid and progressed it
    /// ([`DegradedRecoveryOutcome::Progressed`]), or this sample was
    /// invalid and reset it to zero
    /// ([`DegradedRecoveryOutcome::Reset`], carrying that sample's own
    /// `issue_count`).
    RemainingDegraded {
        previous: PreviousPolicyState,
        progress: RecoveryProgress,
        outcome: DegradedRecoveryOutcome,
    },
    /// `Degraded` -> `Responsive` (Phase 4 Slice 4.5): the incremented
    /// consecutive-valid-sample count reached
    /// [`crate::config::PolicyConfig::recovery_valid_samples`] (**decided
    /// rule: INCLUSIVE**, `consecutive_valid_samples >= required`).
    /// Recovery always lands in `Responsive`, never `Boost`, even when this
    /// sample's own measured values would have triggered `Boost` entry --
    /// design §14 already specifies recovery goes to `Responsive`.
    RecoveringFromDegraded {
        consecutive_valid_samples: u32,
        required: u32,
        previous: PreviousPolicyState,
    },
}

impl fmt::Display for Reason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RemainingResponsive => {
                formatter.write_str("remaining responsive: no entry criteria satisfied")
            }
            Self::EnteringBoost {
                cpu_triggered,
                rise_triggered,
            } => {
                formatter.write_str("entering boost (")?;
                match cpu_triggered {
                    Some(cpu) => write!(formatter, "{cpu}")?,
                    None => formatter.write_str("cpu not triggered")?,
                }
                formatter.write_str("; ")?;
                match rise_triggered {
                    Some(rise) => write!(formatter, "{rise}")?,
                    None => formatter.write_str("rise not triggered")?,
                }
                formatter.write_str(")")
            }
            Self::RemainingBoost {
                boost_started_at,
                duration,
                dwell,
                temperature,
                dwell_outcome,
            } => write!(
                formatter,
                "remaining boost (started at {}ns, {duration}, {dwell}, {temperature}, {dwell_outcome})",
                boost_started_at.get().as_nanos()
            ),
            Self::ExitingBoost {
                duration,
                dwell,
                measured_temperature_millidegrees,
                ceiling_millidegrees,
            } => write!(
                formatter,
                "exiting boost ({duration}, {dwell}, temperature {measured_temperature_millidegrees}m\u{b0}C < ceiling {ceiling_millidegrees}m\u{b0}C)"
            ),
            Self::EnteringDegraded {
                issue_count,
                previous,
            } => write!(
                formatter,
                "entering degraded (from {previous}, {issue_count} issues)"
            ),
            Self::RemainingDegraded {
                previous,
                progress,
                outcome,
            } => write!(
                formatter,
                "remaining degraded (previously {previous}, {progress}, {outcome})"
            ),
            Self::RecoveringFromDegraded {
                consecutive_valid_samples,
                required,
                previous,
            } => write!(
                formatter,
                "recovering from degraded (previously {previous}, {consecutive_valid_samples}/{required} consecutive valid samples)"
            ),
        }
    }
}

/// [`step`]'s complete output: the next state, whether a write may be
/// requested, and a structured reason.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub next_state: PolicyState,
    pub disposition: WriteDisposition,
    pub reason: Reason,
}

/// Evaluates `Responsive`'s two entry criteria against a valid sample
/// (design §14, Phase 4 Slice 4.3): aggregate CPU utilization and APU-rise,
/// each compared INCLUSIVE of its configured threshold (this slice's
/// decided rule). A missing measurement (`None`) simply does not satisfy
/// that criterion -- never an error. Returns `(cpu_triggered,
/// rise_triggered)`; the caller enters `Boost` when at least one is `Some`.
fn evaluate_entry_criteria(
    config: &PolicyConfig,
    sample: &PolicyInput,
) -> (Option<CpuEntryTrigger>, Option<RiseEntryTrigger>) {
    let threshold = config.enter_cpu_percent();
    let cpu_triggered = sample
        .aggregate_cpu_percent()
        .filter(|measured| *measured >= threshold)
        .map(|measured| CpuEntryTrigger {
            measured,
            threshold,
        });

    let threshold_millidegrees_per_second = config.enter_apu_rise_millidegrees_per_second();
    let rise_triggered = sample
        .apu_rise()
        .filter(|rise| rise.is_at_least_millidegrees_per_second(threshold_millidegrees_per_second))
        .map(|rise| RiseEntryTrigger {
            measured_delta_millidegrees: rise.delta_millidegrees(),
            measured_elapsed_nanos: rise.elapsed_nanos(),
            threshold_millidegrees_per_second,
        });

    (cpu_triggered, rise_triggered)
}

/// Evaluates one `Boost` sample's dwell/temperature qualification (design
/// §14, Phase 4 Slice 4.4). Returns the exact [`DwellOutcome`] (whether the
/// dwell counter should be incremented or reset, and why) and this sample's
/// own [`ExitTemperatureStatus`].
///
/// **Precondition (Slice 4.5 change):** `sample.validity()` is always
/// [`PolicyValidity::Valid`] -- [`step`] intercepts an invalid sample before
/// ever calling `step_boost`/this function and transitions straight to
/// `Degraded` instead (see this module's "Degraded transitions" doc
/// section), so this function no longer branches on validity at all and
/// [`BoostDwellResetReason`] has no `InvalidSample` variant to report.
///
/// **Precedence order when disqualifying** (matches
/// [`BoostDwellResetReason`]'s own doc comment): a missing CPU measurement,
/// then high load, then a missing temperature, then an at/above-ceiling
/// temperature are checked in that order. **Defensive note:** a *valid*
/// sample with a missing CPU or temperature measurement should not normally
/// occur -- `crate::sampler::convert_observation` marks a sample invalid
/// whenever any of its component reads fails or its epoch is stale (see
/// this module's completion log for the exact citation) -- but
/// `PolicyInput` itself makes no such guarantee (a recorded/crafted trace
/// can report `valid: true` with an absent field), so both are handled
/// explicitly rather than assumed impossible.
///
/// **Low-load rule (inclusive):** a sample is low-load when
/// `aggregate_cpu_percent` is present and `measured <= exit_cpu_percent`;
/// only strictly-above resets.
///
/// **Temperature rule:** the exit ceiling is `exit_apu_below_c * 1000`
/// millidegrees, compared against the sample's raw millidegree
/// `apu_temperature` in exact `i64` arithmetic (never a float ratio).
/// "Below" is literal: `measured < ceiling`, so a measurement exactly at the
/// ceiling does not qualify.
fn evaluate_boost_dwell_sample(
    config: &PolicyConfig,
    sample: &PolicyInput,
) -> (DwellOutcome, ExitTemperatureStatus) {
    let ceiling_millidegrees = i64::from(config.exit_apu_below_c().get()) * 1_000;
    let temperature = match sample.apu_temperature() {
        None => ExitTemperatureStatus::Missing {
            ceiling_millidegrees,
        },
        Some(measured) => {
            let measured_millidegrees = measured.get();
            if measured_millidegrees < ceiling_millidegrees {
                ExitTemperatureStatus::BelowCeiling {
                    measured_millidegrees,
                    ceiling_millidegrees,
                }
            } else {
                ExitTemperatureStatus::AtOrAboveCeiling {
                    measured_millidegrees,
                    ceiling_millidegrees,
                }
            }
        }
    };

    let outcome = match sample.aggregate_cpu_percent() {
        None => DwellOutcome::Reset(BoostDwellResetReason::MissingCpu),
        Some(measured) => {
            let threshold = config.exit_cpu_percent();
            if measured > threshold {
                DwellOutcome::Reset(BoostDwellResetReason::HighLoad {
                    measured,
                    threshold,
                })
            } else {
                match temperature {
                    ExitTemperatureStatus::Missing { .. } => {
                        DwellOutcome::Reset(BoostDwellResetReason::MissingTemperature)
                    }
                    ExitTemperatureStatus::AtOrAboveCeiling {
                        measured_millidegrees,
                        ceiling_millidegrees,
                    } => DwellOutcome::Reset(BoostDwellResetReason::TemperatureAtOrAboveCeiling {
                        measured_millidegrees,
                        ceiling_millidegrees,
                    }),
                    ExitTemperatureStatus::BelowCeiling { .. } => DwellOutcome::Incremented,
                }
            }
        }
    };

    (outcome, temperature)
}

/// `Boost`'s dwell/exit evaluation for one **valid** sample (design §14,
/// Phase 4 Slice 4.4; the validity precondition is Slice 4.5's change --
/// see [`step`]'s own `PolicyState::Boost` match arm, which now intercepts
/// an invalid sample before ever calling this function), factored out of
/// [`step`] only to keep that function short; see this module's top-of-file
/// "Boost dwell/exit" doc section for the decided rules this implements
/// (minimum duration, low-load/temperature dwell evolution, the
/// discontinuity decision, and the exit/no-exit conditions).
///
/// # Panics
///
/// Never in practice: the single `.expect` below is guarded by an argument
/// documented inline at its call site (`dwell.satisfied` can only be true
/// when this sample's own [`DwellOutcome`] was `Incremented`, which itself
/// requires a present APU temperature).
fn step_boost(
    config: &PolicyConfig,
    boost_started_at: MonotonicTime,
    low_load_dwell_samples: u32,
    sample: &PolicyInput,
) -> Decision {
    // Discontinuity decision (Phase 4 Slice 4.4, adjudicated; strengthened
    // by Slice 4.5): no separate configured-discontinuity rule is added at
    // this reducer level. Stale telemetry already surfaces as sample
    // invalidity upstream (`crate::sampler::convert_observation`'s
    // epoch-mismatch/interval classification, proven by `sampler.rs`'s own
    // staleness tests `classifies_invalid_components_and_never_combines_epochs`/
    // `conversion_classifies_interval_cpu_and_power_failure_paths`), which
    // (Slice 4.5) now transitions `Boost` straight to `Degraded` before this
    // function is ever called -- an even stronger discontinuity mechanism
    // than Slice 4.4's dwell-only reset, since duration progress is
    // abandoned too. A large forward time jump only affects `duration` (it
    // can satisfy the minimum-duration check early); this is acceptable
    // because exit still separately requires `exit_valid_samples`
    // consecutive qualifying samples, which a single jumped sample can
    // never satisfy alone. Repeated timestamps leave `duration.elapsed` at
    // zero but do not block dwell from still incrementing on a qualifying
    // sample -- both are exercised directly in this module's test suite.
    let elapsed = sample
        .timestamp()
        .get()
        .saturating_sub(boost_started_at.get());
    let minimum_boost = config.minimum_boost();
    let duration = DurationRequirement {
        elapsed,
        required: minimum_boost,
        satisfied: elapsed >= minimum_boost,
    };

    let (outcome, temperature) = evaluate_boost_dwell_sample(config, sample);
    let low_load_dwell_samples = match outcome {
        DwellOutcome::Incremented => low_load_dwell_samples.saturating_add(1),
        DwellOutcome::Reset(_) => 0,
    };
    let required_dwell_samples = config.exit_valid_samples();
    let dwell = DwellProgress {
        samples: low_load_dwell_samples,
        required: required_dwell_samples,
        satisfied: low_load_dwell_samples >= required_dwell_samples,
    };

    if duration.satisfied && dwell.satisfied {
        // By construction, not a redundant re-check: `dwell.satisfied`
        // means `low_load_dwell_samples >= required_dwell_samples`.
        // `exit_valid_samples` is validated strictly positive (`config.rs`'s
        // `exit_valid_samples_zero_is_rejected`), so `required_dwell_samples
        // >= 1`. `low_load_dwell_samples` only became nonzero above via
        // `DwellOutcome::Incremented` on *this* sample (every `Reset` sets
        // it to exactly zero, and it started this call at some prior value
        // that this function's own logic either incremented by one or
        // zeroed) -- so satisfying the dwell requirement here necessarily
        // means this sample's own outcome was `Incremented`, which itself
        // only happens when `temperature` is `BelowCeiling`. The `.expect`
        // below documents this invariant directly instead of re-deriving it
        // with a second temperature comparison.
        let measured_temperature_millidegrees = sample
            .apu_temperature()
            .expect(
                "dwell.satisfied implies this sample's own DwellOutcome was Incremented, \
                 which requires a present APU temperature strictly below the exit ceiling",
            )
            .get();
        Decision {
            next_state: PolicyState::Responsive,
            disposition: WriteDisposition::DesiredProfile(
                config.baseline_profile_name().to_owned(),
            ),
            reason: Reason::ExitingBoost {
                duration,
                dwell,
                measured_temperature_millidegrees,
                ceiling_millidegrees: i64::from(config.exit_apu_below_c().get()) * 1_000,
            },
        }
    } else {
        Decision {
            next_state: PolicyState::Boost {
                boost_started_at,
                low_load_dwell_samples,
            },
            disposition: WriteDisposition::DesiredProfile(config.boost_profile_name().to_owned()),
            reason: Reason::RemainingBoost {
                boost_started_at,
                duration,
                dwell,
                temperature,
                dwell_outcome: outcome,
            },
        }
    }
}

/// Builds the shared `Degraded`-entry [`Decision`] (Phase 4 Slice 4.5): any
/// invalid sample from `Responsive` or `Boost` produces this same shape --
/// `consecutive_valid_samples: 0`, [`WriteDisposition::NoWrite`], and
/// [`Reason::EnteringDegraded`] carrying the sample's `issue_count` and the
/// exact `previous` state being interrupted. Factored out so `step`'s two
/// call sites (`Responsive`, `Boost`) cannot drift apart.
fn enter_degraded(previous: PreviousPolicyState, issue_count: u32) -> Decision {
    Decision {
        next_state: PolicyState::Degraded {
            consecutive_valid_samples: 0,
            previous,
        },
        disposition: WriteDisposition::NoWrite,
        reason: Reason::EnteringDegraded {
            issue_count,
            previous,
        },
    }
}

/// `Degraded`'s remain/recover evaluation for one sample (design §14, Phase
/// 4 Slice 4.5), factored out of [`step`] only to keep that function short;
/// see this module's top-of-file "Degraded transitions" doc section for the
/// decided rules this implements.
///
/// An invalid sample resets `consecutive_valid_samples` to zero
/// ([`DegradedRecoveryOutcome::Reset`]) and always remains `Degraded`
/// (recovery can never happen on an invalid sample by construction -- a
/// reset count of zero can only satisfy `recovery_valid_samples` if that
/// configured threshold were zero, which
/// [`crate::config::SemanticViolation::PolicyNonPositiveValue`] already
/// rejects at parse time, so `Degraded` never recovers and produces a write
/// on the very sample that proved it untrustworthy). A fully valid sample
/// increments the counter with [`u32::saturating_add`] and either remains
/// `Degraded` ([`Reason::RemainingDegraded`], `outcome:`
/// [`DegradedRecoveryOutcome::Progressed`]) or recovers to `Responsive`
/// ([`Reason::RecoveringFromDegraded`]) once the incremented count reaches
/// `recovery_valid_samples` (**decided rule: INCLUSIVE**). Recovery always
/// lands in `Responsive`, never `Boost` -- this function never calls
/// [`evaluate_entry_criteria`], so a hot/high-load recovering sample cannot
/// influence the next state; a later, separate `step` call from
/// `Responsive` can legitimately enter `Boost` on its own merits.
fn step_degraded(
    config: &PolicyConfig,
    consecutive_valid_samples: u32,
    previous: PreviousPolicyState,
    sample: &PolicyInput,
) -> Decision {
    let required = config.recovery_valid_samples();
    match sample.validity() {
        PolicyValidity::Invalid { issue_count } => Decision {
            next_state: PolicyState::Degraded {
                consecutive_valid_samples: 0,
                previous,
            },
            disposition: WriteDisposition::NoWrite,
            reason: Reason::RemainingDegraded {
                previous,
                progress: RecoveryProgress {
                    consecutive_valid_samples: 0,
                    required,
                    satisfied: false,
                },
                outcome: DegradedRecoveryOutcome::Reset { issue_count },
            },
        },
        PolicyValidity::Valid => {
            let incremented = consecutive_valid_samples.saturating_add(1);
            let satisfied = incremented >= required;
            if satisfied {
                Decision {
                    next_state: PolicyState::Responsive,
                    disposition: WriteDisposition::DesiredProfile(
                        config.baseline_profile_name().to_owned(),
                    ),
                    reason: Reason::RecoveringFromDegraded {
                        consecutive_valid_samples: incremented,
                        required,
                        previous,
                    },
                }
            } else {
                Decision {
                    next_state: PolicyState::Degraded {
                        consecutive_valid_samples: incremented,
                        previous,
                    },
                    disposition: WriteDisposition::NoWrite,
                    reason: Reason::RemainingDegraded {
                        previous,
                        progress: RecoveryProgress {
                            consecutive_valid_samples: incremented,
                            required,
                            satisfied,
                        },
                        outcome: DegradedRecoveryOutcome::Progressed,
                    },
                }
            }
        }
    }
}

/// The pure policy reducer (design §14).
///
/// `Responsive` -> `Boost` entry (Phase 4 Slice 4.3), `Boost` dwell/exit
/// (Phase 4 Slice 4.4), and every `Degraded` transition (Phase 4 Slice 4.5:
/// entry from `Responsive`/`Boost`, remain/reset while degraded, and
/// recovery to `Responsive`) are implemented -- see this module's
/// top-of-file doc comment for the decided rules. This function never reads
/// a clock or file, sleeps, logs, or executes an action -- its signature
/// (only shared references in, one owned value out) is the proof.
#[must_use]
pub fn step(config: &PolicyConfig, state: &PolicyState, sample: &PolicyInput) -> Decision {
    match *state {
        PolicyState::Responsive => match sample.validity() {
            PolicyValidity::Invalid { issue_count } => {
                enter_degraded(PreviousPolicyState::Responsive, issue_count)
            }
            PolicyValidity::Valid => {
                let (cpu_triggered, rise_triggered) = evaluate_entry_criteria(config, sample);
                if cpu_triggered.is_some() || rise_triggered.is_some() {
                    Decision {
                        next_state: PolicyState::Boost {
                            boost_started_at: sample.timestamp(),
                            low_load_dwell_samples: 0,
                        },
                        disposition: WriteDisposition::DesiredProfile(
                            config.boost_profile_name().to_owned(),
                        ),
                        reason: Reason::EnteringBoost {
                            cpu_triggered,
                            rise_triggered,
                        },
                    }
                } else {
                    Decision {
                        next_state: PolicyState::Responsive,
                        disposition: WriteDisposition::DesiredProfile(
                            config.baseline_profile_name().to_owned(),
                        ),
                        reason: Reason::RemainingResponsive,
                    }
                }
            }
        },
        PolicyState::Boost {
            boost_started_at,
            low_load_dwell_samples,
        } => match sample.validity() {
            PolicyValidity::Invalid { issue_count } => enter_degraded(
                PreviousPolicyState::Boost {
                    boost_started_at,
                    low_load_dwell_samples,
                },
                issue_count,
            ),
            PolicyValidity::Valid => {
                step_boost(config, boost_started_at, low_load_dwell_samples, sample)
            }
        },
        PolicyState::Degraded {
            consecutive_valid_samples,
            previous,
        } => step_degraded(config, consecutive_valid_samples, previous, sample),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{self, Configuration};
    use crate::cpu::parse_proc_stat;
    use crate::host::{ReadFailure, ReadFailureKind, RootedFileReader};
    use crate::hwmon::{HwmonSample, SampleEpoch, discover_cros_ec, read_sample};
    use crate::platform::direct_apu_profile_policy;
    use crate::sampler::{EpochValue, PowerState, RawObservation, convert_observation};
    use crate::trace::{
        TraceApuTemperatureRise, TraceCpuUtilization, TraceIssue, TraceSample, TraceValidity,
    };
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    // ---- shared fixtures ---------------------------------------------

    fn seconds(value: u64) -> MonotonicTime {
        MonotonicTime::new(Duration::from_secs(value))
    }

    fn policy_config() -> PolicyConfig {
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
        let configuration: Configuration =
            config::validate(&document, &direct_apu_profile_policy()).expect("valid semantics");
        configuration.policy().expect("policy present").clone()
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
    /// `user`/`idle` are raw `/proc/stat` field values (with `nice`/`system`
    /// fixed at zero), not an already-summed total: `CpuCounters::total` is
    /// `user + nice + system + idle` (`crate::cpu::parse_counters`), so the
    /// resulting delta-derived aggregate percentage is
    /// `(user_delta) / (user_delta + idle_delta) * 100`.
    fn cpu_snapshot(user: u64, idle: u64) -> crate::cpu::CpuSnapshot {
        parse_proc_stat(format!("cpu {user} 0 0 {idle}\ncpu0 {user} 0 0 {idle}\n").as_bytes())
            .expect("valid /proc/stat text")
    }
    fn raw_observation(
        epoch: u64,
        sampled_at: MonotonicTime,
        apu_millicelsius: &str,
        cpu: crate::cpu::CpuSnapshot,
    ) -> RawObservation {
        let epoch = SampleEpoch::new(epoch);
        RawObservation {
            epoch,
            sampled_at,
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

    /// Second-sample aggregate CPU utilization is exactly 40%: `user` rises
    /// by 400 and `idle` by 600 between the two snapshots, so
    /// `400 / (400 + 600) * 100 = 40.0` (see [`cpu_snapshot`]'s doc comment).
    fn valid_telemetry_pair() -> (TelemetrySample, TelemetrySample) {
        let first = convert_observation(
            raw_observation(0, seconds(0), "80000\n", cpu_snapshot(1_000, 500)),
            None,
        )
        .sample;
        let second = convert_observation(
            raw_observation(1, seconds(1), "84000\n", cpu_snapshot(1_400, 1_100)),
            Some(&first),
        )
        .sample;
        (first, second)
    }

    fn invalid_telemetry_sample() -> TelemetrySample {
        // A stale epoch on every source produces a fully invalid sample
        // with three distinct issues, with no real /proc/sys access.
        let mut raw = raw_observation(0, seconds(0), "80000\n", cpu_snapshot(1_000, 500));
        raw.hwmon.epoch = SampleEpoch::new(9);
        raw.cpu.epoch = SampleEpoch::new(9);
        raw.power.epoch = SampleEpoch::new(9);
        convert_observation(raw, None).sample
    }

    // ---- PolicyState -----------------------------------------------------

    #[test]
    fn initial_state_is_responsive() {
        assert_eq!(PolicyState::initial(), PolicyState::Responsive);
    }

    #[test]
    fn policy_state_label_golden_encoding() {
        assert_eq!(PolicyState::Responsive.label(), "responsive");
        assert_eq!(PolicyState::Responsive.to_string(), "responsive");
        let boost = PolicyState::Boost {
            boost_started_at: seconds(1),
            low_load_dwell_samples: 0,
        };
        assert_eq!(boost.label(), "boost");
        assert_eq!(boost.to_string(), "boost");
        let degraded = PolicyState::Degraded {
            consecutive_valid_samples: 0,
            previous: PreviousPolicyState::Responsive,
        };
        assert_eq!(degraded.label(), "degraded");
        assert_eq!(degraded.to_string(), "degraded");
    }

    #[test]
    fn previous_policy_state_label_golden_encoding_matches_policy_state() {
        assert_eq!(PreviousPolicyState::Responsive.label(), "responsive");
        assert_eq!(PreviousPolicyState::Responsive.to_string(), "responsive");
        let boost = PreviousPolicyState::Boost {
            boost_started_at: seconds(2),
            low_load_dwell_samples: 1,
        };
        assert_eq!(boost.label(), "boost");
        assert_eq!(boost.to_string(), "boost");
    }

    #[test]
    fn policy_state_equality_is_field_sensitive() {
        let a = PolicyState::Boost {
            boost_started_at: seconds(1),
            low_load_dwell_samples: 0,
        };
        let b = PolicyState::Boost {
            boost_started_at: seconds(1),
            low_load_dwell_samples: 1,
        };
        assert_ne!(a, b);
        let c = PolicyState::Boost {
            boost_started_at: seconds(2),
            low_load_dwell_samples: 0,
        };
        assert_ne!(a, c);
        assert_eq!(a, a);
    }

    #[test]
    fn distinct_state_variants_are_never_equal() {
        let responsive = PolicyState::Responsive;
        let boost = PolicyState::Boost {
            boost_started_at: seconds(0),
            low_load_dwell_samples: 0,
        };
        let degraded = PolicyState::Degraded {
            consecutive_valid_samples: 0,
            previous: PreviousPolicyState::Responsive,
        };
        assert_ne!(responsive, boost);
        assert_ne!(responsive, degraded);
        assert_ne!(boost, degraded);
    }

    // ---- WriteDisposition --------------------------------------------

    #[test]
    fn write_disposition_golden_encoding() {
        assert_eq!(WriteDisposition::NoWrite.to_string(), "no-write");
        assert_eq!(
            WriteDisposition::DesiredProfile("boost".to_owned()).to_string(),
            "desired profile \"boost\""
        );
    }

    #[test]
    fn write_disposition_equality_distinguishes_no_write_from_named_profile() {
        assert_ne!(
            WriteDisposition::NoWrite,
            WriteDisposition::DesiredProfile("boost".to_owned())
        );
        assert_eq!(
            WriteDisposition::DesiredProfile("boost".to_owned()),
            WriteDisposition::DesiredProfile("boost".to_owned())
        );
        assert_ne!(
            WriteDisposition::DesiredProfile("boost".to_owned()),
            WriteDisposition::DesiredProfile("responsive".to_owned())
        );
    }

    // ---- Reason --------------------------------------------------------

    #[test]
    fn reason_golden_encoding_for_every_variant() {
        // `RemainingBoost`/`ExitingBoost`'s (Slice 4.4) and
        // `EnteringDegraded`/`RemainingDegraded`/`RecoveringFromDegraded`'s
        // (Slice 4.5) golden encodings live in their own dedicated tests
        // below, alongside the sub-structures they carry
        // (`DurationRequirement`/`DwellProgress`/`ExitTemperatureStatus`/
        // `DwellOutcome`/`RecoveryProgress`/`DegradedRecoveryOutcome`).
        assert_eq!(
            Reason::RemainingResponsive.to_string(),
            "remaining responsive: no entry criteria satisfied"
        );
    }

    #[test]
    fn cpu_entry_trigger_golden_encoding() {
        let trigger = CpuEntryTrigger {
            measured: CpuUtilization::new(25.0).expect("valid"),
            threshold: CpuUtilization::new(20.0).expect("valid"),
        };
        assert_eq!(trigger.to_string(), "cpu 25% >= threshold 20%");
    }

    #[test]
    fn rise_entry_trigger_golden_encoding() {
        let trigger = RiseEntryTrigger {
            measured_delta_millidegrees: 4_000,
            measured_elapsed_nanos: 1_000_000_000,
            threshold_millidegrees_per_second: 4_000,
        };
        assert_eq!(
            trigger.to_string(),
            "rise 4000m\u{b0}C over 1000000000ns >= threshold 4000m\u{b0}C/s"
        );
    }

    #[test]
    fn entering_boost_reason_golden_encoding_for_every_trigger_combination() {
        let cpu = CpuEntryTrigger {
            measured: CpuUtilization::new(25.0).expect("valid"),
            threshold: CpuUtilization::new(20.0).expect("valid"),
        };
        let rise = RiseEntryTrigger {
            measured_delta_millidegrees: 4_000,
            measured_elapsed_nanos: 1_000_000_000,
            threshold_millidegrees_per_second: 4_000,
        };
        assert_eq!(
            Reason::EnteringBoost {
                cpu_triggered: Some(cpu),
                rise_triggered: None,
            }
            .to_string(),
            "entering boost (cpu 25% >= threshold 20%; rise not triggered)"
        );
        assert_eq!(
            Reason::EnteringBoost {
                cpu_triggered: None,
                rise_triggered: Some(rise),
            }
            .to_string(),
            "entering boost (cpu not triggered; rise 4000m\u{b0}C over 1000000000ns >= threshold 4000m\u{b0}C/s)"
        );
        assert_eq!(
            Reason::EnteringBoost {
                cpu_triggered: Some(cpu),
                rise_triggered: Some(rise),
            }
            .to_string(),
            "entering boost (cpu 25% >= threshold 20%; rise 4000m\u{b0}C over 1000000000ns >= threshold 4000m\u{b0}C/s)"
        );
    }

    #[test]
    fn reason_equality_is_field_sensitive() {
        let base_duration = DurationRequirement {
            elapsed: Duration::from_secs(1),
            required: Duration::from_secs(5),
            satisfied: false,
        };
        let base_dwell = DwellProgress {
            samples: 0,
            required: 3,
            satisfied: false,
        };
        let base_temperature = ExitTemperatureStatus::BelowCeiling {
            measured_millidegrees: 50_000,
            ceiling_millidegrees: 65_000,
        };
        let a = Reason::RemainingBoost {
            boost_started_at: seconds(1),
            duration: base_duration,
            dwell: base_dwell,
            temperature: base_temperature,
            dwell_outcome: DwellOutcome::Incremented,
        };
        let b = Reason::RemainingBoost {
            boost_started_at: seconds(1),
            duration: base_duration,
            dwell: DwellProgress {
                samples: 1,
                required: 3,
                satisfied: false,
            },
            temperature: base_temperature,
            dwell_outcome: DwellOutcome::Incremented,
        };
        assert_ne!(a, b);
        assert_ne!(Reason::RemainingResponsive, a);

        let base_progress = RecoveryProgress {
            consecutive_valid_samples: 1,
            required: 2,
            satisfied: false,
        };
        assert_ne!(
            Reason::RemainingDegraded {
                previous: PreviousPolicyState::Responsive,
                progress: base_progress,
                outcome: DegradedRecoveryOutcome::Progressed,
            },
            Reason::RemainingDegraded {
                previous: PreviousPolicyState::Responsive,
                progress: RecoveryProgress {
                    consecutive_valid_samples: 2,
                    required: 2,
                    satisfied: true,
                },
                outcome: DegradedRecoveryOutcome::Progressed,
            }
        );
        assert_ne!(
            Reason::RemainingDegraded {
                previous: PreviousPolicyState::Responsive,
                progress: base_progress,
                outcome: DegradedRecoveryOutcome::Progressed,
            },
            Reason::RemainingDegraded {
                previous: PreviousPolicyState::Responsive,
                progress: base_progress,
                outcome: DegradedRecoveryOutcome::Reset { issue_count: 1 },
            }
        );
        assert_ne!(
            Reason::EnteringDegraded {
                issue_count: 1,
                previous: PreviousPolicyState::Responsive,
            },
            Reason::EnteringDegraded {
                issue_count: 2,
                previous: PreviousPolicyState::Responsive,
            }
        );
        assert_ne!(
            Reason::RecoveringFromDegraded {
                consecutive_valid_samples: 2,
                required: 2,
                previous: PreviousPolicyState::Responsive,
            },
            Reason::RecoveringFromDegraded {
                consecutive_valid_samples: 3,
                required: 2,
                previous: PreviousPolicyState::Responsive,
            }
        );
    }

    // ---- PolicyInput conversion ------------------------------------------

    #[test]
    fn policy_input_from_telemetry_sample_carries_valid_fields() {
        let (_, second) = valid_telemetry_pair();
        let input = PolicyInput::from_telemetry_sample(&second);
        assert_eq!(input.timestamp(), seconds(1));
        assert_eq!(input.validity(), PolicyValidity::Valid);
        assert_eq!(
            input.aggregate_cpu_percent().map(CpuUtilization::get),
            Some(40.0)
        );
        assert_eq!(
            input.apu_temperature(),
            Some(MilliCelsius::new(84_000).unwrap())
        );
        let rise = input.apu_rise().expect("paired APU rise");
        assert_eq!(rise.delta_millidegrees(), 4_000);
        assert_eq!(rise.elapsed_nanos(), 1_000_000_000);
    }

    #[test]
    fn policy_input_from_telemetry_sample_first_sample_has_no_aggregate_or_rise() {
        let (first, _) = valid_telemetry_pair();
        let input = PolicyInput::from_telemetry_sample(&first);
        assert_eq!(input.aggregate_cpu_percent(), None);
        assert_eq!(input.apu_rise(), None);
        assert_eq!(
            input.apu_temperature(),
            Some(MilliCelsius::new(80_000).unwrap())
        );
    }

    #[test]
    fn policy_input_from_telemetry_sample_carries_invalid_issue_count() {
        let sample = invalid_telemetry_sample();
        let TelemetryValidity::Invalid(issues) = sample.validity() else {
            panic!("fixture is expected to be invalid");
        };
        let expected_count = u32::try_from(issues.len()).unwrap();
        assert!(
            expected_count >= 3,
            "expected at least 3 stale-epoch issues"
        );
        let input = PolicyInput::from_telemetry_sample(&sample);
        assert_eq!(
            input.validity(),
            PolicyValidity::Invalid {
                issue_count: expected_count
            }
        );
    }

    fn trace_context() -> crate::trace::TraceContext {
        crate::trace::TraceContext {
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
                "fnv1a64:0000000000000000",
            )
            .expect("well-formed digest literal"),
        }
    }

    fn valid_trace_sample() -> TraceSample {
        TraceSample {
            context: trace_context(),
            monotonic_ns: 2_000_000_000,
            elapsed_ns: Some(1_000_000_000),
            age_ns: 0,
            temperatures_millicelsius: Some([40_000, 50_000, 51_000, 84_000]),
            fan_actual_rpm: Some(2100),
            fan_target_rpm: Some(3000),
            cpu_utilization: Some(TraceCpuUtilization {
                aggregate_percent: Some(40.0),
                cores: Vec::new(),
            }),
            power: None,
            apu_rise: Some(TraceApuTemperatureRise {
                delta_millidegrees: 4_000,
                elapsed_nanos: 1_000_000_000,
            }),
            validity: TraceValidity {
                valid: true,
                issues: Vec::new(),
            },
        }
    }

    #[test]
    fn policy_input_from_trace_sample_carries_valid_fields() {
        let sample = valid_trace_sample();
        let input = PolicyInput::from_trace_sample(&sample).expect("valid recorded sample");
        assert_eq!(input.timestamp(), seconds(2));
        assert_eq!(input.validity(), PolicyValidity::Valid);
        assert_eq!(
            input.aggregate_cpu_percent().map(CpuUtilization::get),
            Some(40.0)
        );
        assert_eq!(
            input.apu_temperature(),
            Some(MilliCelsius::new(84_000).unwrap())
        );
        let rise = input.apu_rise().expect("recorded APU rise");
        assert_eq!(rise.delta_millidegrees(), 4_000);
        assert_eq!(rise.elapsed_nanos(), 1_000_000_000);
    }

    #[test]
    fn policy_input_from_trace_sample_carries_invalid_issue_count() {
        let mut sample = valid_trace_sample();
        sample.validity = TraceValidity {
            valid: false,
            issues: vec![
                TraceIssue {
                    category: "hwmon".into(),
                    detail: "stale epoch".into(),
                    context: "temp4_input".into(),
                },
                TraceIssue {
                    category: "cpu".into(),
                    detail: "stale epoch".into(),
                    context: "/proc/stat".into(),
                },
            ],
        };
        let input = PolicyInput::from_trace_sample(&sample).expect("still convertible");
        assert_eq!(input.validity(), PolicyValidity::Invalid { issue_count: 2 });
    }

    #[test]
    fn policy_input_from_trace_sample_rejects_out_of_range_cpu_percent() {
        let mut sample = valid_trace_sample();
        sample.cpu_utilization = Some(TraceCpuUtilization {
            aggregate_percent: Some(150.0),
            cores: Vec::new(),
        });
        let error =
            PolicyInput::from_trace_sample(&sample).expect_err("150% is not a valid percentage");
        assert!(matches!(
            error,
            PolicyInputConversionError::AggregateCpuUtilization(CpuUtilizationError::OutOfRange)
        ));
        assert_eq!(
            error.to_string(),
            "recorded aggregate CPU utilization: CPU utilization must be between 0% and 100%"
        );
    }

    #[test]
    fn policy_input_from_trace_sample_rejects_below_absolute_zero_temperature() {
        let mut sample = valid_trace_sample();
        sample.temperatures_millicelsius = Some([40_000, 50_000, 51_000, -300_000]);
        let error = PolicyInput::from_trace_sample(&sample)
            .expect_err("below absolute zero is not a valid temperature");
        assert!(matches!(
            error,
            PolicyInputConversionError::ApuTemperature(TemperatureError::BelowAbsoluteZero)
        ));
        assert_eq!(
            error.to_string(),
            "recorded APU temperature: temperature is below absolute zero"
        );
    }

    #[test]
    fn policy_input_from_trace_sample_rejects_a_zero_elapsed_apu_rise_interval() {
        // Carry-in fix (Phase 4 Slice 4.4): `crate::sampler::apu_rise` can
        // never produce a zero elapsed interval from live sampling (it
        // returns `IntervalError::Zero` first), but a recorded/crafted
        // trace's raw `elapsed_nanos` field carries no such protection.
        // Before this fix, `is_at_least_millidegrees_per_second`'s zero
        // interval would trivially satisfy any non-negative threshold
        // (`delta * 1e9 >= threshold * 0` is always true), spuriously
        // triggering entry logic on replay.
        let mut sample = valid_trace_sample();
        sample.apu_rise = Some(TraceApuTemperatureRise {
            delta_millidegrees: 4_000,
            elapsed_nanos: 0,
        });
        let error = PolicyInput::from_trace_sample(&sample)
            .expect_err("zero elapsed interval must be rejected");
        assert!(matches!(
            error,
            PolicyInputConversionError::ApuRiseZeroInterval
        ));
        assert_eq!(
            error.to_string(),
            "recorded APU rise: elapsed interval was zero (crate::sampler::apu_rise never produces this from live sampling)"
        );
    }

    #[test]
    fn policy_input_from_trace_sample_absent_optional_fields_convert_to_none() {
        let mut sample = valid_trace_sample();
        sample.cpu_utilization = None;
        sample.temperatures_millicelsius = None;
        sample.apu_rise = None;
        let input = PolicyInput::from_trace_sample(&sample).expect("still convertible");
        assert_eq!(input.aggregate_cpu_percent(), None);
        assert_eq!(input.apu_temperature(), None);
        assert_eq!(input.apu_rise(), None);
    }

    // ---- PolicyInput::invalid (Phase 4 Slice 4.8: replay's conversion-failure rule) ----

    #[test]
    fn invalid_constructs_a_policy_input_with_no_measurements() {
        let input = PolicyInput::invalid(seconds(5), 3);
        assert_eq!(input.timestamp(), seconds(5));
        assert_eq!(input.validity(), PolicyValidity::Invalid { issue_count: 3 });
        assert_eq!(input.aggregate_cpu_percent(), None);
        assert_eq!(input.apu_temperature(), None);
        assert_eq!(input.apu_rise(), None);
    }

    // ---- step shell behavior (Boost/Degraded, unchanged by Slice 4.3) ----

    fn arbitrary_input() -> PolicyInput {
        let (_, second) = valid_telemetry_pair();
        PolicyInput::from_telemetry_sample(&second)
    }

    #[test]
    fn step_from_boost_evaluates_dwell_and_stays_boost_when_conditions_not_met() {
        // `arbitrary_input()`'s sample (40% CPU, APU 84C) is both high-load
        // (above `policy_config()`'s 10% `exit_cpu_percent`) and hot (above
        // its 65C `exit_apu_below_c` ceiling), and its own timestamp (1s) is
        // *before* `boost_started_at` (5s) -- the defensive "a sample
        // timestamp before boost_started_at yields zero elapsed" rule,
        // exercised directly. None of the three exit conditions hold, so the
        // decision stays in `Boost` with the dwell counter reset to zero (a
        // high-load valid sample never increments dwell) and the
        // declarative `boost` disposition (unchanged from Slice 4.3).
        let state = PolicyState::Boost {
            boost_started_at: seconds(5),
            low_load_dwell_samples: 2,
        };
        let input = arbitrary_input();
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(
            decision.next_state,
            PolicyState::Boost {
                boost_started_at: seconds(5),
                low_load_dwell_samples: 0,
            }
        );
        assert_eq!(
            decision.disposition,
            WriteDisposition::DesiredProfile("boost".to_owned())
        );
        let Reason::RemainingBoost {
            boost_started_at,
            duration,
            dwell,
            temperature,
            dwell_outcome,
        } = decision.reason
        else {
            panic!("expected RemainingBoost, got {:?}", decision.reason);
        };
        assert_eq!(boost_started_at, seconds(5));
        assert_eq!(
            duration,
            DurationRequirement {
                elapsed: Duration::ZERO,
                required: Duration::from_secs(5),
                satisfied: false,
            }
        );
        assert_eq!(
            dwell,
            DwellProgress {
                samples: 0,
                required: 3,
                satisfied: false,
            }
        );
        assert_eq!(
            temperature,
            ExitTemperatureStatus::AtOrAboveCeiling {
                measured_millidegrees: 84_000,
                ceiling_millidegrees: 65_000,
            }
        );
        assert_eq!(
            dwell_outcome,
            DwellOutcome::Reset(BoostDwellResetReason::HighLoad {
                measured: CpuUtilization::new(40.0).unwrap(),
                threshold: CpuUtilization::new(10.0).unwrap(),
            })
        );
    }

    /// Builds a `PolicyInput` with full, independent control over validity
    /// (including its issue count), aggregate CPU percent, and raw APU
    /// millidegree temperature -- used by Slice 4.5's `Degraded`-transition
    /// tests and property tests, which (unlike `trace_input`/`boost_input`)
    /// need to vary the invalid-sample issue count.
    fn custom_input(
        monotonic_ns: u64,
        valid: bool,
        issue_count: usize,
        cpu_percent: Option<f64>,
        temperature_millidegrees: Option<i64>,
    ) -> PolicyInput {
        let mut sample = valid_trace_sample();
        sample.monotonic_ns = monotonic_ns;
        sample.validity = if valid {
            TraceValidity {
                valid: true,
                issues: Vec::new(),
            }
        } else {
            TraceValidity {
                valid: false,
                issues: (0..issue_count.max(1))
                    .map(|index| TraceIssue {
                        category: "hwmon".into(),
                        detail: format!("issue {index}"),
                        context: "test".into(),
                    })
                    .collect(),
            }
        };
        sample.cpu_utilization = cpu_percent.map(|percent| TraceCpuUtilization {
            aggregate_percent: Some(percent),
            cores: Vec::new(),
        });
        sample.temperatures_millicelsius =
            temperature_millidegrees.map(|apu| [40_000, 50_000, 51_000, apu]);
        sample.apu_rise = None;
        PolicyInput::from_trace_sample(&sample).expect("test fixture is a valid recorded sample")
    }

    // ---- step: Degraded transitions (Slice 4.5) --------------------------

    // -- enter degraded: any invalid sample, from Responsive or Boost --

    #[test]
    fn responsive_invalid_sample_enters_degraded() {
        // Replaces the Slice 4.3/4.4 interim behavior of remaining
        // Responsive on an invalid sample.
        let input = custom_input(1_000_000_000, false, 2, Some(100.0), Some(90_000));
        let decision = step(&policy_config(), &PolicyState::Responsive, &input);
        assert_eq!(
            decision.next_state,
            PolicyState::Degraded {
                consecutive_valid_samples: 0,
                previous: PreviousPolicyState::Responsive,
            }
        );
        assert_eq!(decision.disposition, WriteDisposition::NoWrite);
        assert_eq!(
            decision.reason,
            Reason::EnteringDegraded {
                issue_count: 2,
                previous: PreviousPolicyState::Responsive,
            }
        );
    }

    #[test]
    fn boost_invalid_sample_enters_degraded_preserving_started_at_and_dwell() {
        // Replaces the Slice 4.4 interim behavior
        // (`dwell_resets_on_invalid_sample_but_stays_in_boost`): the exact
        // prior `boost_started_at`/`low_load_dwell_samples` are preserved on
        // `PreviousPolicyState::Boost`, not lost.
        let state = boost_state(5, 2);
        let input = custom_input(1_000_000_000, false, 3, Some(0.0), Some(0));
        let decision = step(&policy_config(), &state, &input);
        let expected_previous = PreviousPolicyState::Boost {
            boost_started_at: seconds(5),
            low_load_dwell_samples: 2,
        };
        assert_eq!(
            decision.next_state,
            PolicyState::Degraded {
                consecutive_valid_samples: 0,
                previous: expected_previous,
            }
        );
        assert_eq!(decision.disposition, WriteDisposition::NoWrite);
        assert_eq!(
            decision.reason,
            Reason::EnteringDegraded {
                issue_count: 3,
                previous: expected_previous,
            }
        );
    }

    // -- remain degraded: progress below threshold, reset on invalid --

    #[test]
    fn degraded_valid_sample_below_threshold_increments_and_remains_degraded() {
        // `policy_config()`'s `recovery_valid_samples` is 2; incrementing
        // from 0 reaches 1, still strictly below.
        let state = PolicyState::Degraded {
            consecutive_valid_samples: 0,
            previous: PreviousPolicyState::Responsive,
        };
        let input = custom_input(1_000_000_000, true, 0, Some(40.0), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(
            decision.next_state,
            PolicyState::Degraded {
                consecutive_valid_samples: 1,
                previous: PreviousPolicyState::Responsive,
            }
        );
        assert_eq!(decision.disposition, WriteDisposition::NoWrite);
        assert_eq!(
            decision.reason,
            Reason::RemainingDegraded {
                previous: PreviousPolicyState::Responsive,
                progress: RecoveryProgress {
                    consecutive_valid_samples: 1,
                    required: 2,
                    satisfied: false,
                },
                outcome: DegradedRecoveryOutcome::Progressed,
            }
        );
    }

    #[test]
    fn degraded_invalid_sample_resets_counter_to_zero_and_remains_degraded() {
        let state = PolicyState::Degraded {
            consecutive_valid_samples: 1,
            previous: PreviousPolicyState::Responsive,
        };
        let input = custom_input(1_000_000_000, false, 4, None, None);
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(
            decision.next_state,
            PolicyState::Degraded {
                consecutive_valid_samples: 0,
                previous: PreviousPolicyState::Responsive,
            }
        );
        assert_eq!(decision.disposition, WriteDisposition::NoWrite);
        assert_eq!(
            decision.reason,
            Reason::RemainingDegraded {
                previous: PreviousPolicyState::Responsive,
                progress: RecoveryProgress {
                    consecutive_valid_samples: 0,
                    required: 2,
                    satisfied: false,
                },
                outcome: DegradedRecoveryOutcome::Reset { issue_count: 4 },
            }
        );
    }

    #[test]
    fn degraded_recovery_counter_saturates_at_u32_max_without_panicking() {
        // Mirrors `dwell_counter_saturates_at_u32_max_without_panicking`'s
        // Slice 4.4 precedent: a state already at `u32::MAX` receiving
        // another valid sample must not panic on overflow. Unlike Boost's
        // dwell counter (which has no ceiling), any `recovery_valid_samples`
        // value is a `u32` and therefore always `<= u32::MAX`, so this
        // necessarily also recovers -- there is no way to be "at u32::MAX"
        // and "still below threshold" simultaneously.
        let state = PolicyState::Degraded {
            consecutive_valid_samples: u32::MAX,
            previous: PreviousPolicyState::Responsive,
        };
        let input = custom_input(1_000_000_000, true, 0, Some(5.0), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, PolicyState::Responsive);
        assert_eq!(
            decision.reason,
            Reason::RecoveringFromDegraded {
                consecutive_valid_samples: u32::MAX,
                required: 2,
                previous: PreviousPolicyState::Responsive,
            }
        );
    }

    // -- recover: inclusive threshold, always lands in Responsive --

    #[test]
    fn degraded_valid_sample_reaching_required_exactly_recovers_inclusive() {
        // Decided rule: recovery is INCLUSIVE -- incremented ==
        // recovery_valid_samples (2) satisfies it, mirroring every other
        // threshold comparison in this module.
        let state = PolicyState::Degraded {
            consecutive_valid_samples: 1,
            previous: PreviousPolicyState::Responsive,
        };
        let input = custom_input(1_000_000_000, true, 0, Some(5.0), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, PolicyState::Responsive);
        assert_eq!(
            decision.disposition,
            WriteDisposition::DesiredProfile("responsive".to_owned())
        );
        assert_eq!(
            decision.reason,
            Reason::RecoveringFromDegraded {
                consecutive_valid_samples: 2,
                required: 2,
                previous: PreviousPolicyState::Responsive,
            }
        );
    }

    #[test]
    fn recovery_lands_in_responsive_even_on_a_hot_high_load_sample() {
        // Decided rule: recovery ALWAYS lands in `Responsive`, never
        // `Boost`, even when the recovering sample's own measured values
        // (25% CPU >= policy_config()'s 20% enter threshold, 84C APU --
        // valid_trace_sample()'s default, well above the 65C exit ceiling)
        // would have triggered Boost entry had this been evaluated from
        // Responsive. `step_degraded` never calls
        // `evaluate_entry_criteria`, so this is true by construction, not
        // by coincidence.
        let state = PolicyState::Degraded {
            consecutive_valid_samples: 1,
            previous: PreviousPolicyState::Responsive,
        };
        let hot_high_load_input = trace_input(
            1_000_000_000,
            true,
            Some(25.0),
            Some((4_001, 1_000_000_000)),
        );
        let decision = step(&policy_config(), &state, &hot_high_load_input);
        assert_eq!(decision.next_state, PolicyState::Responsive);
        assert_eq!(
            decision.disposition,
            WriteDisposition::DesiredProfile("responsive".to_owned())
        );
        assert!(matches!(
            decision.reason,
            Reason::RecoveringFromDegraded { .. }
        ));
    }

    #[test]
    fn recovery_followed_by_boost_entry_on_the_next_sample_is_a_correct_two_step_sequence() {
        // A DIFFERENT, later sample legitimately enters Boost from
        // Responsive on its own merits through the ordinary Slice 4.3 entry
        // path -- this is correct, expected behavior, not oscillation
        // prevention working around a bug.
        let config = policy_config();
        let state = PolicyState::Degraded {
            consecutive_valid_samples: 1,
            previous: PreviousPolicyState::Responsive,
        };
        let recovering_input = trace_input(
            1_000_000_000,
            true,
            Some(25.0),
            Some((4_001, 1_000_000_000)),
        );
        let recovered = step(&config, &state, &recovering_input);
        assert_eq!(recovered.next_state, PolicyState::Responsive);

        let next_input = trace_input(
            2_000_000_000,
            true,
            Some(25.0),
            Some((4_001, 1_000_000_000)),
        );
        let entered = step(&config, &recovered.next_state, &next_input);
        assert!(matches!(entered.next_state, PolicyState::Boost { .. }));
        assert!(matches!(
            entered.reason,
            Reason::EnteringBoost {
                cpu_triggered: Some(_),
                rise_triggered: Some(_),
            }
        ));
    }

    #[test]
    fn step_is_pure_identical_inputs_produce_identical_decisions() {
        // Slice 4.4 makes `Boost` genuinely consult `sample` (dwell/exit
        // evaluation), unlike Slice 4.2/4.3's shell -- so purity is now
        // proven the same way `Responsive`'s is: identical inputs called
        // twice produce identical decisions, not "any sample produces the
        // same decision" (which is no longer true, by design).
        let config = policy_config();
        let state = PolicyState::Boost {
            boost_started_at: seconds(9),
            low_load_dwell_samples: 4,
        };
        let input = arbitrary_input();
        let first = step(&config, &state, &input);
        let second = step(&config, &state, &input);
        assert_eq!(first, second);
    }

    fn other_policy_config() -> PolicyConfig {
        let source = "version = 1\n\
             baseline_profile = \"responsive\"\n\
             \n\
             [profiles.responsive.apu]\n\
             fan_off_c = 55\n\
             fan_max_c = 85\n\
             \n\
             [profiles.boost.apu]\n\
             fan_off_c = 45\n\
             fan_max_c = 75\n\
             \n\
             [policy]\n\
             sample_interval_ms = 2000\n\
             enter_cpu_percent = 50.0\n\
             enter_apu_rise_c_per_second = 10.0\n\
             minimum_boost_seconds = 10\n\
             exit_cpu_percent = 5.0\n\
             exit_apu_below_c = 60\n\
             exit_valid_samples = 5\n\
             recovery_valid_samples = 4\n\
             boost_profile = \"boost\"\n";
        let document = config::parse(source).expect("valid syntax");
        let configuration: Configuration =
            config::validate(&document, &direct_apu_profile_policy()).expect("valid semantics");
        configuration.policy().expect("policy present").clone()
    }

    #[test]
    fn responsive_entry_decisions_now_read_configured_thresholds() {
        // Slice 4.2's shell-era invariant "step never touches config" no
        // longer holds for `Responsive`: entry criteria (this slice) *are*
        // config thresholds. `arbitrary_input()`'s 40% CPU utilization is
        // at or above `policy_config()`'s 20% enter threshold (enters
        // boost) but strictly below `other_policy_config()`'s 50% enter
        // threshold; its 4000 m°C/s rise is at or above `policy_config()`'s
        // 4000 m°C/s threshold but strictly below `other_policy_config()`'s
        // 10000 m°C/s threshold. The identical input therefore now produces
        // genuinely different decisions under the two configs.
        let input = arbitrary_input();
        let entered = step(&policy_config(), &PolicyState::Responsive, &input);
        assert_eq!(
            entered.next_state,
            PolicyState::Boost {
                boost_started_at: input.timestamp(),
                low_load_dwell_samples: 0,
            }
        );

        let remained = step(&other_policy_config(), &PolicyState::Responsive, &input);
        assert_eq!(remained.next_state, PolicyState::Responsive);
        assert_eq!(remained.reason, Reason::RemainingResponsive);
        assert_ne!(entered, remained);
    }

    // ---- step: Responsive -> Boost entry criteria (Slice 4.3) -----------

    /// Builds a [`PolicyInput`] with exact, independently controlled
    /// aggregate CPU percent and APU-rise fields via [`TraceSample`] (whose
    /// raw fields carry no domain-bounds checking beyond finiteness --
    /// unlike a real [`TelemetrySample`], which would require running the
    /// full hwmon/`/proc/stat` pipeline for every boundary value tested
    /// here). `context`/`temperatures_millicelsius` reuse
    /// [`valid_trace_sample`]'s fixture defaults, which this slice's entry
    /// criteria never inspect.
    fn trace_input(
        monotonic_ns: u64,
        valid: bool,
        aggregate_cpu_percent: Option<f64>,
        apu_rise: Option<(i64, u64)>,
    ) -> PolicyInput {
        let mut sample = valid_trace_sample();
        sample.monotonic_ns = monotonic_ns;
        sample.validity = if valid {
            TraceValidity {
                valid: true,
                issues: Vec::new(),
            }
        } else {
            TraceValidity {
                valid: false,
                issues: vec![TraceIssue {
                    category: "hwmon".into(),
                    detail: "stale epoch".into(),
                    context: "temp4_input".into(),
                }],
            }
        };
        sample.cpu_utilization = aggregate_cpu_percent.map(|percent| TraceCpuUtilization {
            aggregate_percent: Some(percent),
            cores: Vec::new(),
        });
        sample.apu_rise =
            apu_rise.map(
                |(delta_millidegrees, elapsed_nanos)| TraceApuTemperatureRise {
                    delta_millidegrees,
                    elapsed_nanos,
                },
            );
        PolicyInput::from_trace_sample(&sample).expect("test fixture is a valid recorded sample")
    }

    fn enter_boost(config: &PolicyConfig, input: &PolicyInput) -> Decision {
        step(config, &PolicyState::Responsive, input)
    }

    // -- CPU utilization boundary (enter_cpu_percent = 20.0%) --

    #[test]
    fn cpu_strictly_below_entry_threshold_remains_responsive() {
        let input = trace_input(1, true, Some(19.999), None);
        let decision = enter_boost(&policy_config(), &input);
        assert_eq!(decision.next_state, PolicyState::Responsive);
        assert_eq!(decision.reason, Reason::RemainingResponsive);
        assert_eq!(
            decision.disposition,
            WriteDisposition::DesiredProfile("responsive".to_owned())
        );
    }

    #[test]
    fn cpu_exactly_at_entry_threshold_enters_boost_inclusive() {
        // Decided rule: entry comparisons are INCLUSIVE -- measured ==
        // threshold enters.
        let input = trace_input(1, true, Some(20.0), None);
        let config = policy_config();
        let decision = enter_boost(&config, &input);
        assert_eq!(
            decision.next_state,
            PolicyState::Boost {
                boost_started_at: input.timestamp(),
                low_load_dwell_samples: 0,
            }
        );
        assert_eq!(
            decision.disposition,
            WriteDisposition::DesiredProfile("boost".to_owned())
        );
        assert_eq!(
            decision.reason,
            Reason::EnteringBoost {
                cpu_triggered: Some(CpuEntryTrigger {
                    measured: CpuUtilization::new(20.0).unwrap(),
                    threshold: config.enter_cpu_percent(),
                }),
                rise_triggered: None,
            }
        );
    }

    #[test]
    fn cpu_strictly_above_entry_threshold_enters_boost() {
        let input = trace_input(1, true, Some(25.0), None);
        let decision = enter_boost(&policy_config(), &input);
        assert!(matches!(decision.next_state, PolicyState::Boost { .. }));
        assert!(matches!(
            decision.reason,
            Reason::EnteringBoost {
                cpu_triggered: Some(_),
                rise_triggered: None,
            }
        ));
    }

    // -- APU rise boundary (enter_apu_rise_c_per_second = 4.0 ->
    // 4000 m°C/s) --

    #[test]
    fn apu_rise_strictly_below_entry_threshold_remains_responsive() {
        let input = trace_input(1, true, None, Some((3_999, 1_000_000_000)));
        let decision = enter_boost(&policy_config(), &input);
        assert_eq!(decision.next_state, PolicyState::Responsive);
        assert_eq!(decision.reason, Reason::RemainingResponsive);
    }

    #[test]
    fn apu_rise_exactly_at_entry_threshold_enters_boost_inclusive() {
        // Decided rule: entry comparisons are INCLUSIVE -- measured ==
        // threshold enters.
        let input = trace_input(1, true, None, Some((4_000, 1_000_000_000)));
        let decision = enter_boost(&policy_config(), &input);
        assert!(matches!(
            decision.reason,
            Reason::EnteringBoost {
                cpu_triggered: None,
                rise_triggered: Some(RiseEntryTrigger {
                    measured_delta_millidegrees: 4_000,
                    measured_elapsed_nanos: 1_000_000_000,
                    threshold_millidegrees_per_second: 4_000,
                }),
            }
        ));
    }

    #[test]
    fn apu_rise_strictly_above_entry_threshold_enters_boost() {
        let input = trace_input(1, true, None, Some((4_001, 1_000_000_000)));
        let decision = enter_boost(&policy_config(), &input);
        assert!(matches!(decision.next_state, PolicyState::Boost { .. }));
    }

    #[test]
    fn apu_rise_exact_ratio_over_a_non_one_second_interval_enters_boost_inclusive() {
        // 8000 m°C over 2s = exactly 4000 m°C/s: the same INCLUSIVE
        // boundary as the 1-second case, reached through cross
        // multiplication rather than a coincidentally round interval.
        let input = trace_input(1, true, None, Some((8_000, 2_000_000_000)));
        let decision = enter_boost(&policy_config(), &input);
        assert!(matches!(decision.next_state, PolicyState::Boost { .. }));
    }

    #[test]
    fn apu_rise_exact_ratio_over_a_non_one_second_interval_remains_responsive_when_below() {
        // 7999 m°C over 2s = 3999.5 m°C/s, strictly below 4000 m°C/s.
        let input = trace_input(1, true, None, Some((7_999, 2_000_000_000)));
        let decision = enter_boost(&policy_config(), &input);
        assert_eq!(decision.next_state, PolicyState::Responsive);
    }

    // -- OR behavior: neither/cpu-only/rise-only/both (design §14) --

    #[test]
    fn step_remains_responsive_when_both_signals_are_missing_on_a_valid_sample() {
        let input = trace_input(1, true, None, None);
        let decision = enter_boost(&policy_config(), &input);
        assert_eq!(decision.next_state, PolicyState::Responsive);
        assert_eq!(decision.reason, Reason::RemainingResponsive);
        assert_eq!(
            decision.disposition,
            WriteDisposition::DesiredProfile("responsive".to_owned())
        );
    }

    #[test]
    fn step_remains_responsive_when_both_signals_are_present_but_below_threshold() {
        let input = trace_input(1, true, Some(10.0), Some((1_000, 1_000_000_000)));
        let decision = enter_boost(&policy_config(), &input);
        assert_eq!(decision.next_state, PolicyState::Responsive);
        assert_eq!(decision.reason, Reason::RemainingResponsive);
    }

    #[test]
    fn step_remains_responsive_when_rise_delta_is_negative_a_falling_temperature() {
        // A falling temperature (negative delta_millidegrees) must never
        // trigger rise entry end-to-end through step(), even paired with a
        // long elapsed interval that would otherwise make a positive rise
        // trivially exceed the threshold.
        let input = trace_input(1, true, None, Some((-50_000, 1_000_000_000)));
        let decision = enter_boost(&policy_config(), &input);
        assert_eq!(decision.next_state, PolicyState::Responsive);
        assert_eq!(decision.reason, Reason::RemainingResponsive);
    }

    #[test]
    fn step_enters_boost_when_only_cpu_triggers_and_rise_is_missing() {
        let input = trace_input(1, true, Some(25.0), None);
        let decision = enter_boost(&policy_config(), &input);
        assert!(matches!(
            decision.reason,
            Reason::EnteringBoost {
                cpu_triggered: Some(_),
                rise_triggered: None,
            }
        ));
    }

    #[test]
    fn step_enters_boost_when_only_rise_triggers_and_cpu_is_missing() {
        let input = trace_input(1, true, None, Some((4_001, 1_000_000_000)));
        let decision = enter_boost(&policy_config(), &input);
        assert!(matches!(
            decision.reason,
            Reason::EnteringBoost {
                cpu_triggered: None,
                rise_triggered: Some(_),
            }
        ));
    }

    #[test]
    fn step_enters_boost_when_both_cpu_and_rise_trigger_together() {
        let input = trace_input(1, true, Some(25.0), Some((4_001, 1_000_000_000)));
        let decision = enter_boost(&policy_config(), &input);
        assert!(matches!(
            decision.reason,
            Reason::EnteringBoost {
                cpu_triggered: Some(_),
                rise_triggered: Some(_),
            }
        ));
    }

    // -- invalid samples never enter boost: Slice 4.5 redirects them to
    // Degraded instead (see `responsive_invalid_sample_enters_degraded`
    // above for the dedicated Degraded-shape test) --

    #[test]
    fn invalid_sample_does_not_enter_boost_even_when_measurements_exceed_thresholds() {
        // An invalid sample simply cannot enter `Boost`, even when its
        // (untrustworthy) measured values would have triggered entry -- it
        // is redirected to `Degraded` instead (Slice 4.5 change; this test
        // previously proved it stayed `Responsive`).
        let input = trace_input(1, false, Some(100.0), Some((50_000, 1_000_000_000)));
        let decision = enter_boost(&policy_config(), &input);
        assert_eq!(
            decision.next_state,
            PolicyState::Degraded {
                consecutive_valid_samples: 0,
                previous: PreviousPolicyState::Responsive,
            }
        );
        assert_eq!(decision.disposition, WriteDisposition::NoWrite);
        assert!(matches!(
            decision.reason,
            Reason::EnteringDegraded {
                previous: PreviousPolicyState::Responsive,
                ..
            }
        ));
    }

    // -- entry sets exact boost_started_at/dwell --

    #[test]
    fn entering_boost_sets_boost_started_at_to_the_triggering_samples_own_timestamp_exactly() {
        let input = trace_input(42_000_000_000, true, Some(25.0), None);
        let decision = enter_boost(&policy_config(), &input);
        assert_eq!(
            decision.next_state,
            PolicyState::Boost {
                boost_started_at: seconds(42),
                low_load_dwell_samples: 0,
            }
        );
    }

    // -- idempotency --

    #[test]
    fn step_from_responsive_below_both_thresholds_is_idempotent_across_repeated_calls() {
        let config = policy_config();
        let input = trace_input(1, true, Some(10.0), Some((1_000, 1_000_000_000)));
        let first = enter_boost(&config, &input);
        let second = enter_boost(&config, &input);
        assert_eq!(first, second);
    }

    #[test]
    fn step_from_responsive_entering_boost_is_idempotent_across_repeated_calls() {
        let config = policy_config();
        let input = trace_input(1, true, Some(25.0), Some((4_001, 1_000_000_000)));
        let first = enter_boost(&config, &input);
        let second = enter_boost(&config, &input);
        assert_eq!(first, second);
    }

    // -- aggressiveness invariant --

    #[test]
    fn boost_profile_named_by_policy_config_is_never_less_aggressive_than_baseline_by_construction()
    {
        // `crate::config::validate`'s `validate_baseline_relationships`
        // already rejects any profile (including `policy.boost_profile`)
        // that is not at least as aggressive as `baseline_profile` -- this
        // test pins that a config `validate` accepted truly carries that
        // guarantee end to end for the exact profiles this slice's
        // `EnteringBoost`/`RemainingBoost` dispositions name.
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
        let configuration: Configuration =
            config::validate(&document, &direct_apu_profile_policy()).expect("valid semantics");
        let policy = configuration.policy().expect("policy present");
        let baseline = configuration.baseline_profile();
        let (_, boost) = configuration
            .profiles()
            .iter()
            .find(|(name, _)| name == policy.boost_profile_name())
            .expect("policy.boost_profile always resolves once validate() succeeds");
        assert!(boost.is_at_least_as_aggressive_as(baseline));
    }

    // ---- step: Boost -> dwell/exit transitions (Slice 4.4) --------------

    /// Builds a `Boost` state with the given `boost_started_at`/dwell.
    fn boost_state(started_at_seconds: u64, low_load_dwell_samples: u32) -> PolicyState {
        PolicyState::Boost {
            boost_started_at: seconds(started_at_seconds),
            low_load_dwell_samples,
        }
    }

    /// Builds a `PolicyInput` with independently controlled validity,
    /// aggregate CPU percent, and raw APU millidegree temperature -- exactly
    /// the three fields `Boost`'s dwell/exit evaluation reads.
    /// `apu_rise` is always absent (`Boost` never consults it).
    fn boost_input(
        monotonic_ns: u64,
        valid: bool,
        cpu_percent: Option<f64>,
        temperature_millidegrees: Option<i64>,
    ) -> PolicyInput {
        let mut sample = valid_trace_sample();
        sample.monotonic_ns = monotonic_ns;
        sample.validity = if valid {
            TraceValidity {
                valid: true,
                issues: Vec::new(),
            }
        } else {
            TraceValidity {
                valid: false,
                issues: vec![TraceIssue {
                    category: "hwmon".into(),
                    detail: "stale epoch".into(),
                    context: "temp4_input".into(),
                }],
            }
        };
        sample.cpu_utilization = cpu_percent.map(|percent| TraceCpuUtilization {
            aggregate_percent: Some(percent),
            cores: Vec::new(),
        });
        sample.temperatures_millicelsius =
            temperature_millidegrees.map(|apu| [40_000, 50_000, 51_000, apu]);
        sample.apu_rise = None;
        PolicyInput::from_trace_sample(&sample).expect("test fixture is a valid recorded sample")
    }

    // -- low-load rule boundary (exit_cpu_percent = 10.0%, inclusive) --

    #[test]
    fn low_load_strictly_below_exit_threshold_increments_dwell() {
        let state = boost_state(0, 0);
        let input = boost_input(1_000_000_000, true, Some(9.999), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, boost_state(0, 1));
    }

    #[test]
    fn low_load_exactly_at_exit_threshold_increments_dwell_inclusive() {
        // Decided rule: low-load is INCLUSIVE -- measured == threshold
        // qualifies, mirroring Slice 4.3's entry-comparison precedent.
        let state = boost_state(0, 0);
        let input = boost_input(1_000_000_000, true, Some(10.0), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, boost_state(0, 1));
    }

    #[test]
    fn high_load_strictly_above_exit_threshold_resets_dwell() {
        let state = boost_state(0, 2);
        let input = boost_input(1_000_000_000, true, Some(10.001), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, boost_state(0, 0));
        let Reason::RemainingBoost { dwell_outcome, .. } = decision.reason else {
            panic!("expected RemainingBoost, got {:?}", decision.reason);
        };
        assert_eq!(
            dwell_outcome,
            DwellOutcome::Reset(BoostDwellResetReason::HighLoad {
                measured: CpuUtilization::new(10.001).unwrap(),
                threshold: CpuUtilization::new(10.0).unwrap(),
            })
        );
    }

    // -- temperature rule boundary (exit_apu_below_c = 65 -> 65000 m°C,
    // "below" is literal) --

    #[test]
    fn temperature_strictly_below_ceiling_increments_dwell() {
        let state = boost_state(0, 0);
        let input = boost_input(1_000_000_000, true, Some(5.0), Some(64_999));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, boost_state(0, 1));
    }

    #[test]
    fn temperature_exactly_at_ceiling_resets_dwell() {
        // Decided rule: "below_c" is literal -- measured == ceiling does NOT
        // satisfy "strictly below", so this resets dwell rather than merely
        // failing to increment it.
        let state = boost_state(0, 2);
        let input = boost_input(1_000_000_000, true, Some(5.0), Some(65_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, boost_state(0, 0));
        let Reason::RemainingBoost {
            temperature,
            dwell_outcome,
            ..
        } = decision.reason
        else {
            panic!("expected RemainingBoost, got {:?}", decision.reason);
        };
        assert_eq!(
            temperature,
            ExitTemperatureStatus::AtOrAboveCeiling {
                measured_millidegrees: 65_000,
                ceiling_millidegrees: 65_000,
            }
        );
        assert_eq!(
            dwell_outcome,
            DwellOutcome::Reset(BoostDwellResetReason::TemperatureAtOrAboveCeiling {
                measured_millidegrees: 65_000,
                ceiling_millidegrees: 65_000,
            })
        );
    }

    #[test]
    fn temperature_strictly_above_ceiling_resets_dwell() {
        let state = boost_state(0, 2);
        let input = boost_input(1_000_000_000, true, Some(5.0), Some(65_001));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, boost_state(0, 0));
    }

    // -- minimum duration rule boundary (minimum_boost_seconds = 5,
    // inclusive; also doubles as the full exit-condition test at the
    // boundary, since dwell/temperature are held qualifying throughout) --

    #[test]
    fn duration_strictly_before_minimum_does_not_exit() {
        let state = boost_state(0, 2);
        let input = boost_input(4_999_000_000, true, Some(5.0), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        // Dwell reaches the required 3 on this sample, but duration alone
        // is not yet satisfied -- exit requires all three conditions.
        assert_eq!(decision.next_state, boost_state(0, 3));
        let Reason::RemainingBoost {
            duration, dwell, ..
        } = decision.reason
        else {
            panic!("expected RemainingBoost, got {:?}", decision.reason);
        };
        assert!(!duration.satisfied);
        assert!(dwell.satisfied);
    }

    #[test]
    fn duration_exactly_at_minimum_exits_inclusive() {
        // Decided rule: minimum duration is INCLUSIVE -- elapsed ==
        // required satisfies it.
        let state = boost_state(0, 2);
        let input = boost_input(5_000_000_000, true, Some(5.0), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, PolicyState::Responsive);
    }

    #[test]
    fn duration_strictly_after_minimum_exits() {
        let state = boost_state(0, 2);
        let input = boost_input(5_001_000_000, true, Some(5.0), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, PolicyState::Responsive);
    }

    // -- dwell reset causes --

    #[test]
    fn dwell_resets_on_missing_cpu() {
        let state = boost_state(0, 2);
        let input = boost_input(1_000_000_000, true, None, Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, boost_state(0, 0));
        let Reason::RemainingBoost { dwell_outcome, .. } = decision.reason else {
            panic!("expected RemainingBoost, got {:?}", decision.reason);
        };
        assert_eq!(
            dwell_outcome,
            DwellOutcome::Reset(BoostDwellResetReason::MissingCpu)
        );
    }

    #[test]
    fn dwell_resets_on_missing_temperature() {
        let state = boost_state(0, 2);
        let input = boost_input(1_000_000_000, true, Some(5.0), None);
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, boost_state(0, 0));
        let Reason::RemainingBoost {
            dwell_outcome,
            temperature,
            ..
        } = decision.reason
        else {
            panic!("expected RemainingBoost, got {:?}", decision.reason);
        };
        assert_eq!(
            dwell_outcome,
            DwellOutcome::Reset(BoostDwellResetReason::MissingTemperature)
        );
        assert_eq!(
            temperature,
            ExitTemperatureStatus::Missing {
                ceiling_millidegrees: 65_000
            }
        );
    }

    // Slice 4.4's `dwell_resets_on_invalid_sample_but_stays_in_boost` is
    // superseded by
    // `boost_invalid_sample_enters_degraded_preserving_started_at_and_dwell`
    // above (Slice 4.5): an invalid sample no longer resets dwell and stays
    // in `Boost` -- it now transitions straight to `Degraded`.

    #[test]
    fn dwell_counter_saturates_at_u32_max_without_panicking() {
        // boost_started_at is far in the sample's future, so duration is
        // trivially unsatisfied (via the defensive saturating-zero rule)
        // and this isolates only the counter arithmetic.
        let state = boost_state(1_000, u32::MAX);
        let input = boost_input(1_000_000_000, true, Some(5.0), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, boost_state(1_000, u32::MAX));
    }

    // -- discontinuity: large forward jumps and repeated timestamps --

    #[test]
    fn large_forward_time_jump_satisfies_duration_early_but_exit_still_requires_dwell() {
        // A huge forward jump only affects the elapsed-duration check; it
        // does not let a single sample skip the exit_valid_samples
        // consecutive-dwell requirement, so this stays in Boost even though
        // duration is (trivially) satisfied.
        let state = boost_state(0, 0);
        let input = boost_input(1_000_000_000_000, true, Some(5.0), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, boost_state(0, 1));
        let Reason::RemainingBoost {
            duration, dwell, ..
        } = decision.reason
        else {
            panic!("expected RemainingBoost, got {:?}", decision.reason);
        };
        assert!(duration.satisfied);
        assert!(!dwell.satisfied);
    }

    #[test]
    fn repeated_timestamps_leave_elapsed_unchanged_and_still_count_dwell() {
        let state = boost_state(5, 0);
        let input = boost_input(5_000_000_000, true, Some(5.0), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, boost_state(5, 1));
        let Reason::RemainingBoost {
            duration, dwell, ..
        } = decision.reason
        else {
            panic!("expected RemainingBoost, got {:?}", decision.reason);
        };
        assert_eq!(duration.elapsed, Duration::ZERO);
        assert_eq!(dwell.samples, 1);
    }

    // -- exit: all three conditions must hold --

    #[test]
    fn step_exits_boost_when_all_three_conditions_hold() {
        let state = boost_state(0, 2);
        let input = boost_input(5_000_000_000, true, Some(5.0), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        assert_eq!(decision.next_state, PolicyState::Responsive);
        assert_eq!(
            decision.disposition,
            WriteDisposition::DesiredProfile("responsive".to_owned())
        );
        assert_eq!(
            decision.reason,
            Reason::ExitingBoost {
                duration: DurationRequirement {
                    elapsed: Duration::from_secs(5),
                    required: Duration::from_secs(5),
                    satisfied: true,
                },
                dwell: DwellProgress {
                    samples: 3,
                    required: 3,
                    satisfied: true,
                },
                measured_temperature_millidegrees: 50_000,
                ceiling_millidegrees: 65_000,
            }
        );
    }

    #[test]
    fn remaining_boost_reason_identifies_every_currently_failing_condition() {
        let state = boost_state(0, 0);
        let input = boost_input(1_000_000_000, true, Some(5.0), Some(50_000));
        let decision = step(&policy_config(), &state, &input);
        let Reason::RemainingBoost {
            duration,
            dwell,
            temperature,
            dwell_outcome,
            ..
        } = decision.reason
        else {
            panic!("expected RemainingBoost, got {:?}", decision.reason);
        };
        assert!(!duration.satisfied);
        assert_eq!(duration.elapsed, Duration::from_secs(1));
        assert_eq!(duration.required, Duration::from_secs(5));
        assert!(!dwell.satisfied);
        assert_eq!(dwell.samples, 1);
        assert_eq!(dwell.required, 3);
        assert_eq!(
            temperature,
            ExitTemperatureStatus::BelowCeiling {
                measured_millidegrees: 50_000,
                ceiling_millidegrees: 65_000,
            }
        );
        assert_eq!(dwell_outcome, DwellOutcome::Incremented);
    }

    // -- no-oscillation: config-validated exit < enter guarantee --

    #[test]
    fn single_sample_cannot_both_exit_boost_and_trigger_reentry_by_construction() {
        // `exit_cpu_percent` (10%) is validated strictly below
        // `enter_cpu_percent` (20%, `exit_cpu_percent_must_be_strictly_below_enter_cpu_percent`
        // in config.rs), so any sample whose CPU is low enough to qualify
        // for boost's low-load dwell can never simultaneously be at or
        // above the entry threshold. This test proves the exact exiting
        // sample, hypothetically fed to `Responsive`'s entry evaluation,
        // does not re-trigger entry: its CPU is far below the entry
        // threshold and it carries no rise signal.
        let config = policy_config();
        let state = boost_state(0, 2);
        let input = boost_input(5_000_000_000, true, Some(5.0), Some(50_000));
        let decision = step(&config, &state, &input);
        assert_eq!(decision.next_state, PolicyState::Responsive);

        let would_be_reentry = step(&config, &PolicyState::Responsive, &input);
        assert_eq!(would_be_reentry.next_state, PolicyState::Responsive);
        assert_eq!(would_be_reentry.reason, Reason::RemainingResponsive);
    }

    #[test]
    fn boost_exit_followed_by_rise_triggered_reentry_on_the_next_sample_is_correct() {
        // A cooling-down low-CPU sample exits boost; a DIFFERENT, later
        // sample with a rise-triggered signal re-enters boost immediately.
        // This is correct, expected behavior -- design §14 has no
        // cooldown/anti-oscillation period, and this test documents that
        // deliberately rather than attempting to prevent it.
        let config = policy_config();
        let exit_state = boost_state(0, 2);
        let exit_input = boost_input(5_000_000_000, true, Some(5.0), Some(50_000));
        let exit_decision = step(&config, &exit_state, &exit_input);
        assert_eq!(exit_decision.next_state, PolicyState::Responsive);

        let reentry_input = trace_input(5_000_000_001, true, None, Some((5_000, 1_000_000_000)));
        let reentry_decision = step(&config, &exit_decision.next_state, &reentry_input);
        assert!(matches!(
            reentry_decision.next_state,
            PolicyState::Boost { .. }
        ));
        assert!(matches!(
            reentry_decision.reason,
            Reason::EnteringBoost {
                rise_triggered: Some(_),
                ..
            }
        ));
    }

    // -- golden encodings: DurationRequirement/DwellProgress/
    // ExitTemperatureStatus/BoostDwellResetReason/DwellOutcome and the
    // composed RemainingBoost/ExitingBoost Reason variants --

    #[test]
    fn duration_requirement_golden_encoding() {
        let requirement = DurationRequirement {
            elapsed: Duration::from_millis(4_999),
            required: Duration::from_secs(5),
            satisfied: false,
        };
        assert_eq!(
            requirement.to_string(),
            "elapsed 4999000000ns >= minimum 5000000000ns: false"
        );
    }

    #[test]
    fn dwell_progress_golden_encoding() {
        let progress = DwellProgress {
            samples: 2,
            required: 3,
            satisfied: false,
        };
        assert_eq!(progress.to_string(), "dwell 2/3 samples: false");
    }

    #[test]
    fn exit_temperature_status_golden_encoding_for_every_variant() {
        assert_eq!(
            ExitTemperatureStatus::BelowCeiling {
                measured_millidegrees: 50_000,
                ceiling_millidegrees: 65_000,
            }
            .to_string(),
            "temperature 50000m\u{b0}C < ceiling 65000m\u{b0}C"
        );
        assert_eq!(
            ExitTemperatureStatus::AtOrAboveCeiling {
                measured_millidegrees: 65_000,
                ceiling_millidegrees: 65_000,
            }
            .to_string(),
            "temperature 65000m\u{b0}C >= ceiling 65000m\u{b0}C"
        );
        assert_eq!(
            ExitTemperatureStatus::Missing {
                ceiling_millidegrees: 65_000,
            }
            .to_string(),
            "temperature missing (ceiling 65000m\u{b0}C)"
        );
    }

    #[test]
    fn boost_dwell_reset_reason_golden_encoding_for_every_variant() {
        // No `InvalidSample` variant (Slice 4.5 change): see this module's
        // "Degraded transitions" doc section.
        assert_eq!(
            BoostDwellResetReason::MissingCpu.to_string(),
            "cpu measurement missing"
        );
        assert_eq!(
            BoostDwellResetReason::HighLoad {
                measured: CpuUtilization::new(15.0).unwrap(),
                threshold: CpuUtilization::new(10.0).unwrap(),
            }
            .to_string(),
            "cpu 15% > threshold 10%"
        );
        assert_eq!(
            BoostDwellResetReason::MissingTemperature.to_string(),
            "temperature measurement missing"
        );
        assert_eq!(
            BoostDwellResetReason::TemperatureAtOrAboveCeiling {
                measured_millidegrees: 65_000,
                ceiling_millidegrees: 65_000,
            }
            .to_string(),
            "temperature 65000m\u{b0}C >= ceiling 65000m\u{b0}C"
        );
    }

    #[test]
    fn dwell_outcome_golden_encoding() {
        assert_eq!(DwellOutcome::Incremented.to_string(), "dwell incremented");
        assert_eq!(
            DwellOutcome::Reset(BoostDwellResetReason::MissingCpu).to_string(),
            "dwell reset (cpu measurement missing)"
        );
    }

    #[test]
    fn remaining_boost_reason_golden_encoding() {
        let reason = Reason::RemainingBoost {
            boost_started_at: seconds(0),
            duration: DurationRequirement {
                elapsed: Duration::from_secs(1),
                required: Duration::from_secs(5),
                satisfied: false,
            },
            dwell: DwellProgress {
                samples: 1,
                required: 3,
                satisfied: false,
            },
            temperature: ExitTemperatureStatus::BelowCeiling {
                measured_millidegrees: 50_000,
                ceiling_millidegrees: 65_000,
            },
            dwell_outcome: DwellOutcome::Incremented,
        };
        assert_eq!(
            reason.to_string(),
            "remaining boost (started at 0ns, elapsed 1000000000ns >= minimum 5000000000ns: false, dwell 1/3 samples: false, temperature 50000m\u{b0}C < ceiling 65000m\u{b0}C, dwell incremented)"
        );
    }

    #[test]
    fn exiting_boost_reason_golden_encoding() {
        let reason = Reason::ExitingBoost {
            duration: DurationRequirement {
                elapsed: Duration::from_secs(5),
                required: Duration::from_secs(5),
                satisfied: true,
            },
            dwell: DwellProgress {
                samples: 3,
                required: 3,
                satisfied: true,
            },
            measured_temperature_millidegrees: 50_000,
            ceiling_millidegrees: 65_000,
        };
        assert_eq!(
            reason.to_string(),
            "exiting boost (elapsed 5000000000ns >= minimum 5000000000ns: true, dwell 3/3 samples: true, temperature 50000m\u{b0}C < ceiling 65000m\u{b0}C)"
        );
    }

    // ---- PolicyApuRise::is_at_least_millidegrees_per_second -------------
    // (mirrors crate::sampler::ApuTemperatureRise's identical precedent,
    // in terms of this policy-owned type's own fields.)

    fn policy_apu_rise(delta_millidegrees: i64, elapsed_nanos: u64) -> PolicyApuRise {
        trace_input(0, true, None, Some((delta_millidegrees, elapsed_nanos)))
            .apu_rise()
            .expect("apu_rise was populated by construction")
    }

    #[test]
    fn policy_apu_rise_comparison_is_exact_at_the_millidegree_boundary() {
        assert!(!policy_apu_rise(3_999, 1_000_000_000).is_at_least_millidegrees_per_second(4_000));
        assert!(policy_apu_rise(4_000, 1_000_000_000).is_at_least_millidegrees_per_second(4_000));
        assert!(policy_apu_rise(4_001, 1_000_000_000).is_at_least_millidegrees_per_second(4_000));
    }

    #[test]
    fn policy_apu_rise_comparison_cross_multiplies_over_non_one_second_intervals() {
        assert!(policy_apu_rise(8_000, 2_000_000_000).is_at_least_millidegrees_per_second(4_000));
        assert!(!policy_apu_rise(7_999, 2_000_000_000).is_at_least_millidegrees_per_second(4_000));
    }

    #[test]
    fn policy_apu_rise_comparison_uses_widening_arithmetic_for_values_that_would_overflow_naive_i64_multiplication()
     {
        // `i64::MAX * 1_000_000_000` overflows `i64` (and even `i64`
        // multiplication in release mode would silently wrap); the
        // production comparison must widen to `u128` before multiplying,
        // exactly like `crate::sampler::ApuTemperatureRise`'s own
        // precedent, so this neither panics nor gives a wrong answer.
        let rise = policy_apu_rise(i64::MAX, 2_000_000_000);
        assert!(rise.is_at_least_millidegrees_per_second(1_000));
    }

    #[test]
    fn policy_apu_rise_comparison_treats_a_negative_threshold_as_always_satisfied() {
        // Defensive only: policy.enter_apu_rise_c_per_second is validated to
        // be strictly positive (SemanticViolation::PolicyRiseThresholdNotPositive
        // in config.rs), so a negative threshold cannot reach here through
        // validated config -- but if it somehow did, this must never falsely
        // withhold entry, so any measured rise compares as "at least" a
        // negative threshold.
        assert!(policy_apu_rise(1, 1_000_000_000).is_at_least_millidegrees_per_second(-1));
    }

    #[test]
    fn policy_apu_rise_comparison_rejects_a_falling_temperature_delta() {
        // A negative delta_millidegrees means the APU cooled between the two
        // samples, not rose; this must never compare as "at least" any
        // non-negative threshold, however small.
        assert!(!policy_apu_rise(-1, 1_000_000_000).is_at_least_millidegrees_per_second(0));
    }

    // ---- golden encodings: RecoveryProgress/DegradedRecoveryOutcome and
    // the composed EnteringDegraded/RemainingDegraded/RecoveringFromDegraded
    // Reason variants (Slice 4.5) --------------------------------------

    #[test]
    fn recovery_progress_golden_encoding() {
        assert_eq!(
            RecoveryProgress {
                consecutive_valid_samples: 1,
                required: 2,
                satisfied: false,
            }
            .to_string(),
            "1/2 consecutive valid samples: false"
        );
        assert_eq!(
            RecoveryProgress {
                consecutive_valid_samples: 2,
                required: 2,
                satisfied: true,
            }
            .to_string(),
            "2/2 consecutive valid samples: true"
        );
    }

    #[test]
    fn degraded_recovery_outcome_golden_encoding_for_every_variant() {
        assert_eq!(
            DegradedRecoveryOutcome::Progressed.to_string(),
            "counter incremented"
        );
        assert_eq!(
            DegradedRecoveryOutcome::Reset { issue_count: 3 }.to_string(),
            "counter reset (3 issues)"
        );
    }

    #[test]
    fn entering_degraded_reason_golden_encoding() {
        assert_eq!(
            Reason::EnteringDegraded {
                issue_count: 2,
                previous: PreviousPolicyState::Responsive,
            }
            .to_string(),
            "entering degraded (from responsive, 2 issues)"
        );
        assert_eq!(
            Reason::EnteringDegraded {
                issue_count: 1,
                previous: PreviousPolicyState::Boost {
                    boost_started_at: seconds(3),
                    low_load_dwell_samples: 2,
                },
            }
            .to_string(),
            "entering degraded (from boost, 1 issues)"
        );
    }

    #[test]
    fn remaining_degraded_reason_golden_encoding_for_every_outcome() {
        assert_eq!(
            Reason::RemainingDegraded {
                previous: PreviousPolicyState::Responsive,
                progress: RecoveryProgress {
                    consecutive_valid_samples: 1,
                    required: 2,
                    satisfied: false,
                },
                outcome: DegradedRecoveryOutcome::Progressed,
            }
            .to_string(),
            "remaining degraded (previously responsive, 1/2 consecutive valid samples: false, counter incremented)"
        );
        assert_eq!(
            Reason::RemainingDegraded {
                previous: PreviousPolicyState::Responsive,
                progress: RecoveryProgress {
                    consecutive_valid_samples: 0,
                    required: 2,
                    satisfied: false,
                },
                outcome: DegradedRecoveryOutcome::Reset { issue_count: 4 },
            }
            .to_string(),
            "remaining degraded (previously responsive, 0/2 consecutive valid samples: false, counter reset (4 issues))"
        );
    }

    #[test]
    fn recovering_from_degraded_reason_golden_encoding() {
        assert_eq!(
            Reason::RecoveringFromDegraded {
                consecutive_valid_samples: 2,
                required: 2,
                previous: PreviousPolicyState::Boost {
                    boost_started_at: seconds(3),
                    low_load_dwell_samples: 2,
                },
            }
            .to_string(),
            "recovering from degraded (previously boost, 2/2 consecutive valid samples)"
        );
    }

    // ---- property tests (Slice 4.5): bounded, deterministic exhaustion
    // over every state, mirroring cpu.rs's
    // `property_every_accepted_monotonic_counter_pair_is_finite_and_in_range`
    // bounded-nested-loop precedent -------------------------------------

    /// Every `PolicyState` this module's property tests exercise: plain
    /// `Responsive`, a small bounded set of `Boost` shapes, and a small
    /// bounded set of `Degraded` shapes (covering both `previous` variants).
    /// Kept as a `Vec` (not an iterator chain) so both property tests below
    /// share the exact same bounded grid.
    fn property_test_states() -> Vec<PolicyState> {
        let mut states = vec![PolicyState::Responsive];
        for boost_started_at_seconds in [0_u64, 5, 100] {
            for low_load_dwell_samples in [0_u32, 2, 5] {
                states.push(boost_state(
                    boost_started_at_seconds,
                    low_load_dwell_samples,
                ));
            }
        }
        for consecutive_valid_samples in [0_u32, 1, 5] {
            for previous in [
                PreviousPolicyState::Responsive,
                PreviousPolicyState::Boost {
                    boost_started_at: seconds(2),
                    low_load_dwell_samples: 1,
                },
            ] {
                states.push(PolicyState::Degraded {
                    consecutive_valid_samples,
                    previous,
                });
            }
        }
        states
    }

    #[test]
    fn property_every_degraded_decision_suppresses_writes() {
        // For a bounded grid of every state x every invalid-sample shape
        // (varying issue count, timestamp, and which measurements are
        // present/missing), `step` always yields `WriteDisposition::NoWrite`
        // and a `Degraded` next_state -- pinning design §14's "no writes are
        // permitted" invariant against future regressions, not just the
        // specific cases the other tests above happen to cover.
        let config = policy_config();
        let states = property_test_states();
        let mut cases = 0;
        for state in &states {
            for monotonic_ns in [0_u64, 1_000_000_000, 5_000_000_000] {
                for issue_count in [1_usize, 2, 3] {
                    for cpu_percent in [None, Some(50.0)] {
                        for temperature_millidegrees in [None, Some(90_000)] {
                            let input = custom_input(
                                monotonic_ns,
                                false,
                                issue_count,
                                cpu_percent,
                                temperature_millidegrees,
                            );
                            let decision = step(&config, state, &input);
                            assert_eq!(
                                decision.disposition,
                                WriteDisposition::NoWrite,
                                "state {state:?} sample {input:?} unexpectedly requested a write"
                            );
                            assert!(
                                matches!(decision.next_state, PolicyState::Degraded { .. }),
                                "state {state:?} sample {input:?} unexpectedly did not degrade: {:?}",
                                decision.next_state
                            );
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(cases, states.len() * 3 * 3 * 2 * 2);
    }

    #[test]
    fn property_every_desired_profile_is_at_least_as_aggressive_as_baseline() {
        // For a bounded grid of every state x every sample (valid, spanning
        // the entry/exit threshold boundaries, and invalid), whenever the
        // decision's disposition names a desired profile, resolving that
        // name against the validated test `Configuration` yields a profile
        // at least as aggressive as the baseline. Trivially true today
        // (only baseline/boost names are ever emitted, and `config::validate`
        // already proves `boost_profile` satisfies this), but this pins the
        // invariant against a future regression that emits a
        // less-aggressive name.
        let config = policy_config();
        let document = config::parse(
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
             recovery_valid_samples = 2\n\
             boost_profile = \"boost\"\n",
        )
        .expect("valid syntax");
        let configuration: Configuration =
            config::validate(&document, &direct_apu_profile_policy()).expect("valid semantics");
        let baseline = configuration.baseline_profile();

        let states = property_test_states();
        let mut desired_profile_cases = 0;
        for state in &states {
            for cpu_percent in [
                None,
                Some(9.999),
                Some(10.0),
                Some(19.999),
                Some(20.0),
                Some(25.0),
            ] {
                for temperature_millidegrees in [None, Some(64_999), Some(65_000), Some(90_000)] {
                    for valid in [true, false] {
                        let input = custom_input(
                            1_000_000_000,
                            valid,
                            1,
                            cpu_percent,
                            temperature_millidegrees,
                        );
                        let decision = step(&config, state, &input);
                        if let WriteDisposition::DesiredProfile(name) = &decision.disposition {
                            let (_, profile) = configuration
                                .profiles()
                                .iter()
                                .find(|(profile_name, _)| profile_name == name)
                                .unwrap_or_else(|| {
                                    panic!("desired profile `{name}` does not resolve against the validated configuration")
                                });
                            assert!(
                                profile.is_at_least_as_aggressive_as(baseline),
                                "state {state:?} sample {input:?} desired profile `{name}` is not at least as aggressive as the baseline"
                            );
                            desired_profile_cases += 1;
                        }
                    }
                }
            }
        }
        // At least one case per state actually exercised a desired-profile
        // disposition (every state does, since Responsive/Boost are always
        // declarative and Degraded recovers on some of the valid samples
        // above) -- guards against the grid vacuously passing because no
        // branch of the `if let` was ever taken.
        assert!(desired_profile_cases > 0);
    }
}
