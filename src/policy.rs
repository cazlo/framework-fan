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
//! no-I/O shell with no transition threshold logic. Slice 4.3 (this change)
//! implements the first real transition: `Responsive` -> `Boost` entry on
//! measured CPU utilization and/or APU temperature rise (design §14).
//! `Boost` -> `Responsive` dwell/exit (Slice 4.4) and `Degraded` transitions
//! (Slice 4.5) are still unimplemented: `Boost` and `Degraded` samples still
//! return the unchanged "remaining" shell decision Slice 4.2 established,
//! carrying an explicit [`Reason::RemainingBoost`] or
//! [`Reason::RemainingDegraded`] variant -- never a placeholder "not yet
//! implemented" value.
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
//! enters `Boost` regardless of measured values -- for now it remains
//! `Responsive` with the unchanged [`Reason::RemainingResponsive`] shell
//! reason, an honest interim behavior Slice 4.5 will replace by redirecting
//! invalid samples to `Degraded` instead.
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
//! remains reserved for `Degraded` (Slice 4.5); this slice does not touch
//! `Degraded`'s shell, which still always returns `NoWrite`.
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
}

impl fmt::Display for PolicyInputConversionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AggregateCpuUtilization(error) => {
                write!(formatter, "recorded aggregate CPU utilization: {error}")
            }
            Self::ApuTemperature(error) => write!(formatter, "recorded APU temperature: {error}"),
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
        let apu_rise = sample.apu_rise.map(|rise| PolicyApuRise {
            delta_millidegrees: rise.delta_millidegrees,
            elapsed_nanos: rise.elapsed_nanos,
        });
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
}

/// State retained across [`step`] calls before this sample was degraded,
/// preserved so a future [`Reason::RemainingDegraded`]-successor slice can
/// explain degradation without inventing lost context. Deliberately not
/// recursive (it excludes its own `Degraded` variant): design §14 only ever
/// degrades from `Responsive` or `Boost`.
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

/// A structured reason [`step`] reached its [`Decision`], carrying the exact
/// values it was decided on. Every variant carries only already-typed data
/// -- never a re-derived string -- and (Slice 4.3 onward) [`EnteringBoost`]
/// carries exactly which signal(s) triggered, and the exact measured and
/// threshold values compared for each.
///
/// [`EnteringBoost`]: Reason::EnteringBoost
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reason {
    /// `Responsive` remains `Responsive`: on a valid sample, neither entry
    /// criterion was satisfied (each measurement was below its threshold,
    /// or missing); on an invalid sample, entry is refused outright
    /// regardless of measured values (Slice 4.3 -- Slice 4.5 will redirect
    /// invalid samples to `Degraded` instead of this variant).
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
    /// Slice 4.2's shell: `Boost` has no dwell/exit criteria implemented
    /// yet (Slice 4.4).
    RemainingBoost {
        boost_started_at: MonotonicTime,
        low_load_dwell_samples: u32,
    },
    /// Slice 4.2's shell: `Degraded` has no recovery criteria implemented
    /// yet (Slice 4.5).
    RemainingDegraded { consecutive_valid_samples: u32 },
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
                low_load_dwell_samples,
            } => write!(
                formatter,
                "remaining boost (started at {}ns, low-load dwell {low_load_dwell_samples} samples): no exit criteria implemented until slice 4.4",
                boost_started_at.get().as_nanos()
            ),
            Self::RemainingDegraded {
                consecutive_valid_samples,
            } => write!(
                formatter,
                "remaining degraded ({consecutive_valid_samples} consecutive valid samples): no recovery criteria implemented until slice 4.5"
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

/// The pure policy reducer (design §14).
///
/// `Responsive` -> `Boost` entry is implemented (Phase 4 Slice 4.3, see this
/// module's top-of-file doc comment for the decided entry-criteria and
/// disposition rules). `Boost`'s dwell/exit criteria (Slice 4.4) and
/// `Degraded`'s recovery criteria (Slice 4.5) remain unimplemented: those
/// two states still return their Slice-4.2-era "remaining" shell decision,
/// unchanged except `Boost`'s disposition now also names the boost profile
/// (a declarative fact that required no new dwell logic to add). This
/// function never reads a clock or file, sleeps, logs, or executes an
/// action -- its signature (only shared references in, one owned value out)
/// is the proof.
#[must_use]
pub fn step(config: &PolicyConfig, state: &PolicyState, sample: &PolicyInput) -> Decision {
    match *state {
        PolicyState::Responsive => {
            let (cpu_triggered, rise_triggered) = if sample.validity() == PolicyValidity::Valid {
                evaluate_entry_criteria(config, sample)
            } else {
                (None, None)
            };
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
        PolicyState::Boost {
            boost_started_at,
            low_load_dwell_samples,
        } => Decision {
            next_state: PolicyState::Boost {
                boost_started_at,
                low_load_dwell_samples,
            },
            disposition: WriteDisposition::DesiredProfile(config.boost_profile_name().to_owned()),
            reason: Reason::RemainingBoost {
                boost_started_at,
                low_load_dwell_samples,
            },
        },
        PolicyState::Degraded {
            consecutive_valid_samples,
            previous,
        } => Decision {
            next_state: PolicyState::Degraded {
                consecutive_valid_samples,
                previous,
            },
            disposition: WriteDisposition::NoWrite,
            reason: Reason::RemainingDegraded {
                consecutive_valid_samples,
            },
        },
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
        assert_eq!(
            Reason::RemainingResponsive.to_string(),
            "remaining responsive: no entry criteria satisfied"
        );
        assert_eq!(
            Reason::RemainingBoost {
                boost_started_at: seconds(7),
                low_load_dwell_samples: 2,
            }
            .to_string(),
            "remaining boost (started at 7000000000ns, low-load dwell 2 samples): no exit criteria implemented until slice 4.4"
        );
        assert_eq!(
            Reason::RemainingDegraded {
                consecutive_valid_samples: 3,
            }
            .to_string(),
            "remaining degraded (3 consecutive valid samples): no recovery criteria implemented until slice 4.5"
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
        let a = Reason::RemainingBoost {
            boost_started_at: seconds(1),
            low_load_dwell_samples: 0,
        };
        let b = Reason::RemainingBoost {
            boost_started_at: seconds(1),
            low_load_dwell_samples: 1,
        };
        assert_ne!(a, b);
        assert_ne!(Reason::RemainingResponsive, a);
        assert_ne!(
            Reason::RemainingDegraded {
                consecutive_valid_samples: 1
            },
            Reason::RemainingDegraded {
                consecutive_valid_samples: 2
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

    // ---- step shell behavior (Boost/Degraded, unchanged by Slice 4.3) ----

    fn arbitrary_input() -> PolicyInput {
        let (_, second) = valid_telemetry_pair();
        PolicyInput::from_telemetry_sample(&second)
    }

    #[test]
    fn step_from_boost_stays_boost_and_preserves_dwell_data() {
        // Slice 4.4 still owns Boost's dwell/exit criteria: the state and
        // reason are unchanged from Slice 4.2's shell. Only the
        // disposition changes in this slice, from `NoWrite` to the
        // declarative `DesiredProfile(boost)` (this slice's adjudicated
        // disposition decision) -- reading `config.boost_profile_name()`
        // required no new dwell logic.
        let state = PolicyState::Boost {
            boost_started_at: seconds(5),
            low_load_dwell_samples: 2,
        };
        let decision = step(&policy_config(), &state, &arbitrary_input());
        assert_eq!(decision.next_state, state);
        assert_eq!(
            decision.disposition,
            WriteDisposition::DesiredProfile("boost".to_owned())
        );
        assert_eq!(
            decision.reason,
            Reason::RemainingBoost {
                boost_started_at: seconds(5),
                low_load_dwell_samples: 2,
            }
        );
    }

    #[test]
    fn step_from_degraded_stays_degraded_and_preserves_previous_context() {
        // Unchanged by this slice: `NoWrite` remains reserved for
        // `Degraded` until Slice 4.5.
        let state = PolicyState::Degraded {
            consecutive_valid_samples: 1,
            previous: PreviousPolicyState::Boost {
                boost_started_at: seconds(3),
                low_load_dwell_samples: 1,
            },
        };
        let decision = step(&policy_config(), &state, &arbitrary_input());
        assert_eq!(decision.next_state, state);
        assert_eq!(decision.disposition, WriteDisposition::NoWrite);
        assert_eq!(
            decision.reason,
            Reason::RemainingDegraded {
                consecutive_valid_samples: 1,
            }
        );
    }

    #[test]
    fn step_is_pure_identical_inputs_produce_identical_decisions() {
        let config = policy_config();
        let state = PolicyState::Boost {
            boost_started_at: seconds(9),
            low_load_dwell_samples: 4,
        };
        let input = arbitrary_input();
        let first = step(&config, &state, &input);
        let second = step(&config, &state, &input);
        assert_eq!(first, second);
        // `Boost`'s shell still does not read `sample` at all in this
        // slice (dwell/exit criteria are Slice 4.4): a distinct sample,
        // state held fixed, still produces the identical decision.
        let other_input = {
            let (first_sample, _) = valid_telemetry_pair();
            PolicyInput::from_telemetry_sample(&first_sample)
        };
        let third = step(&config, &state, &other_input);
        assert_eq!(first, third);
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

    // -- invalid samples never enter boost --

    #[test]
    fn invalid_sample_does_not_enter_boost_even_when_measurements_exceed_thresholds() {
        // Slice 4.5 will redirect invalid samples to `Degraded` instead;
        // until then this is an honest interim behavior, not a hidden gap:
        // an invalid sample simply cannot enter `Boost`, even when its
        // (untrustworthy) measured values would have triggered entry.
        let input = trace_input(1, false, Some(100.0), Some((50_000, 1_000_000_000)));
        let decision = enter_boost(&policy_config(), &input);
        assert_eq!(decision.next_state, PolicyState::Responsive);
        assert_eq!(decision.reason, Reason::RemainingResponsive);
        assert_eq!(
            decision.disposition,
            WriteDisposition::DesiredProfile("responsive".to_owned())
        );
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
}
