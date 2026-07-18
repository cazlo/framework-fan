//! Profile representation and aggressiveness ordering.
//!
//! A profile carries only the two desired fan-curve endpoints for one
//! explicitly supported sensor (design §10, §11). It never carries any of the
//! six host/release safety fields; [`Profile`]'s fields are private and its
//! only constructor accepts a sensor and the two endpoints, so there is no
//! API through which a caller could supply or later mutate a safety
//! threshold. See the compile-fail proof on [`Profile`] itself.
//!
//! This module performs no I/O and reads no platform, filesystem, or EC
//! state. [`Profile::new`] enforces only the platform-independent ordering
//! invariant `fan_off < fan_max`. Platform-bound semantic validation --
//! the direct-APU-only sensor restriction, platform policy bounds, and the
//! live `fan_max < temp_host_warn` invariant -- is kept separate in
//! [`Profile::validate_against_policy`], which accepts the platform policy
//! and the live host-warning threshold as explicit parameters rather than
//! reading them itself.

use std::error::Error;
use std::fmt;

use crate::platform::ProfilePolicy;
use crate::thermal::{Celsius, Kelvin, SensorIndex};

/// Desired fan-curve endpoints for one explicitly supported sensor.
///
/// A profile contains only the two desired fan endpoints for one sensor; it
/// never contains any of the six host/release safety fields. There is no
/// field or method through which a caller could supply or alter one:
///
/// ```compile_fail
/// use framework_fan::profile::Profile;
/// use framework_fan::thermal::Celsius;
/// fn forge(profile: &mut Profile) {
///     profile.temp_host_warning = Celsius::new(70).unwrap();
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    sensor: SensorIndex,
    fan_off: Celsius,
    fan_max: Celsius,
}

impl Profile {
    /// Creates a profile from its target sensor and desired fan endpoints.
    ///
    /// This constructor enforces only the platform-independent ordering
    /// invariant `fan_off < fan_max`. It does not know the platform's policy
    /// bounds, the direct-APU-only sensor restriction, or any live
    /// host-warning threshold; those are platform-bound semantic checks
    /// performed separately by [`Profile::validate_against_policy`].
    ///
    /// # Errors
    ///
    /// Returns [`ProfileError::EndpointsNotOrdered`] unless
    /// `fan_off < fan_max`.
    pub fn new(
        sensor: SensorIndex,
        fan_off: Celsius,
        fan_max: Celsius,
    ) -> Result<Self, ProfileError> {
        if fan_off >= fan_max {
            return Err(ProfileError::EndpointsNotOrdered { fan_off, fan_max });
        }

        Ok(Self {
            sensor,
            fan_off,
            fan_max,
        })
    }

    /// Returns the sensor this profile targets.
    #[must_use]
    pub const fn sensor(&self) -> SensorIndex {
        self.sensor
    }

    /// Returns the temperature below which active cooling is unnecessary.
    #[must_use]
    pub const fn fan_off(&self) -> Celsius {
        self.fan_off
    }

    /// Returns the temperature at which maximum active cooling is requested.
    #[must_use]
    pub const fn fan_max(&self) -> Celsius {
        self.fan_max
    }

    /// Returns [`Profile::fan_off`] converted to the EC's Kelvin wire units.
    #[must_use]
    pub fn fan_off_kelvin(&self) -> Kelvin {
        Kelvin::from(self.fan_off)
    }

    /// Returns [`Profile::fan_max`] converted to the EC's Kelvin wire units.
    #[must_use]
    pub fn fan_max_kelvin(&self) -> Kelvin {
        Kelvin::from(self.fan_max)
    }

    /// Validates this profile against platform policy.
    ///
    /// This checks, independently and without short-circuiting so every
    /// violated reason is reported together:
    ///
    /// - the profile targets `policy`'s single supported sensor
    ///   (direct-APU-only initially);
    /// - `fan_off` lies within `policy`'s `fan_off` bounds;
    /// - `fan_max` lies within `policy`'s `fan_max` bounds;
    /// - `fan_max` is strictly below the live `host_warning` threshold.
    ///
    /// `host_warning` is supplied by the caller (from a live thermal read)
    /// rather than read by this pure function.
    ///
    /// # Errors
    ///
    /// Returns [`ProfileRejection`] naming every violated reason.
    pub fn validate_against_policy(
        &self,
        policy: &ProfilePolicy,
        host_warning: Celsius,
    ) -> Result<(), ProfileRejection> {
        let mut reasons = Vec::new();

        if self.sensor != policy.sensor() {
            reasons.push(RejectionReason::UnsupportedSensor {
                sensor: self.sensor,
                supported: policy.sensor(),
            });
        }
        if !policy.fan_off_bounds().contains(self.fan_off) {
            reasons.push(RejectionReason::FanOffOutsidePolicy {
                value: self.fan_off,
                minimum: policy.fan_off_bounds().minimum(),
                maximum: policy.fan_off_bounds().maximum(),
            });
        }
        if !policy.fan_max_bounds().contains(self.fan_max) {
            reasons.push(RejectionReason::FanMaxOutsidePolicy {
                value: self.fan_max,
                minimum: policy.fan_max_bounds().minimum(),
                maximum: policy.fan_max_bounds().maximum(),
            });
        }
        if self.fan_max >= host_warning {
            reasons.push(RejectionReason::FanMaxNotBelowHostWarning {
                fan_max: self.fan_max,
                host_warning,
            });
        }

        if reasons.is_empty() {
            Ok(())
        } else {
            Err(ProfileRejection { reasons })
        }
    }

    /// Compares this profile's aggressiveness against `other`.
    ///
    /// Lower endpoint values request active cooling sooner and more
    /// strongly, so they are considered more aggressive. See
    /// [`AggressivenessOrder`] for the exact rule.
    #[must_use]
    pub fn aggressiveness_order(&self, other: &Self) -> AggressivenessOrder {
        let at_least_as_aggressive = self.fan_off <= other.fan_off && self.fan_max <= other.fan_max;
        let at_most_as_aggressive = self.fan_off >= other.fan_off && self.fan_max >= other.fan_max;

        match (at_least_as_aggressive, at_most_as_aggressive) {
            (true, true) => AggressivenessOrder::Equal,
            (true, false) => AggressivenessOrder::MoreAggressive,
            (false, true) => AggressivenessOrder::LessAggressive,
            (false, false) => AggressivenessOrder::Incomparable,
        }
    }

    /// Returns whether this profile is at least as aggressive as `baseline`
    /// on both endpoints.
    ///
    /// This is the pure form of design §5's invariant 9 and §19.4's
    /// property: a dynamic profile may only be as aggressive as, or more
    /// aggressive than, the configured baseline. A mixed/incomparable
    /// profile -- more aggressive on one endpoint but less on the other --
    /// does not qualify.
    #[must_use]
    pub fn is_at_least_as_aggressive_as(&self, baseline: &Self) -> bool {
        matches!(
            self.aggressiveness_order(baseline),
            AggressivenessOrder::Equal | AggressivenessOrder::MoreAggressive
        )
    }

    /// Returns a deterministic, stably ordered raw representation suitable
    /// for machine-readable output.
    ///
    /// Unlike [`Profile`]'s [`Display`](fmt::Display) implementation, this
    /// includes both the human Celsius and raw Kelvin wire values.
    #[must_use]
    pub fn serialization_fields(&self) -> Vec<(&'static str, String)> {
        vec![
            ("sensor", self.sensor.get().to_string()),
            ("fan_off_c", self.fan_off.get().to_string()),
            ("fan_max_c", self.fan_max.get().to_string()),
            ("fan_off_kelvin", self.fan_off_kelvin().get().to_string()),
            ("fan_max_kelvin", self.fan_max_kelvin().get().to_string()),
        ]
    }

    /// Computes a deterministic per-endpoint diff from this profile to
    /// `other`.
    #[must_use]
    pub fn diff(&self, other: &Self) -> ProfileDiff {
        ProfileDiff {
            from_sensor: self.sensor,
            to_sensor: other.sensor,
            fan_off: EndpointDiff {
                from: self.fan_off,
                to: other.fan_off,
            },
            fan_max: EndpointDiff {
                from: self.fan_max,
                to: other.fan_max,
            },
        }
    }
}

impl fmt::Display for Profile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "sensor {}: fan_off={}, fan_max={}",
            self.sensor.get(),
            self.fan_off,
            self.fan_max
        )
    }
}

/// Failure to construct a structurally valid profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileError {
    /// `fan_off` was not strictly less than `fan_max`.
    EndpointsNotOrdered {
        /// Rejected fan-off endpoint.
        fan_off: Celsius,
        /// Rejected fan-max endpoint.
        fan_max: Celsius,
    },
}

impl fmt::Display for ProfileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EndpointsNotOrdered { fan_off, fan_max } => write!(
                formatter,
                "fan_off {fan_off} must be strictly less than fan_max {fan_max}"
            ),
        }
    }
}

impl Error for ProfileError {}

/// One reason a profile violated platform-bound semantic validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectionReason {
    /// The profile targets a sensor other than the policy's single
    /// supported sensor.
    UnsupportedSensor {
        /// Rejected sensor.
        sensor: SensorIndex,
        /// The only sensor the policy supports.
        supported: SensorIndex,
    },
    /// `fan_off` lies outside the platform policy bounds.
    FanOffOutsidePolicy {
        /// Rejected value.
        value: Celsius,
        /// Inclusive lower bound.
        minimum: Celsius,
        /// Inclusive upper bound.
        maximum: Celsius,
    },
    /// `fan_max` lies outside the platform policy bounds.
    FanMaxOutsidePolicy {
        /// Rejected value.
        value: Celsius,
        /// Inclusive lower bound.
        minimum: Celsius,
        /// Inclusive upper bound.
        maximum: Celsius,
    },
    /// `fan_max` is not strictly below the live host-warning threshold.
    FanMaxNotBelowHostWarning {
        /// Rejected `fan_max` value.
        fan_max: Celsius,
        /// Live host-warning threshold it must remain below.
        host_warning: Celsius,
    },
}

impl fmt::Display for RejectionReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedSensor { sensor, supported } => write!(
                formatter,
                "sensor {} is not the supported sensor {}",
                sensor.get(),
                supported.get()
            ),
            Self::FanOffOutsidePolicy {
                value,
                minimum,
                maximum,
            } => write!(
                formatter,
                "fan_off {value} is outside the platform policy range {minimum}..={maximum}"
            ),
            Self::FanMaxOutsidePolicy {
                value,
                minimum,
                maximum,
            } => write!(
                formatter,
                "fan_max {value} is outside the platform policy range {minimum}..={maximum}"
            ),
            Self::FanMaxNotBelowHostWarning {
                fan_max,
                host_warning,
            } => write!(
                formatter,
                "fan_max {fan_max} is not below the live host warning threshold {host_warning}"
            ),
        }
    }
}

impl Error for RejectionReason {}

/// The complete, stable set of reasons a profile failed platform-bound
/// semantic validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileRejection {
    reasons: Vec<RejectionReason>,
}

impl ProfileRejection {
    /// Returns every violated reason in evaluation order.
    #[must_use]
    pub fn reasons(&self) -> &[RejectionReason] {
        &self.reasons
    }
}

impl fmt::Display for ProfileRejection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("profile rejected: ")?;
        for (position, reason) in self.reasons.iter().enumerate() {
            if position != 0 {
                formatter.write_str("; ")?;
            }
            write!(formatter, "{reason}")?;
        }
        Ok(())
    }
}

impl Error for ProfileRejection {}

/// The explicit result of comparing two profiles' aggressiveness.
///
/// A profile is more aggressive than another when it requests active
/// cooling at a lower temperature on both endpoints (and strictly lower on
/// at least one); design §14/§19.4 requires that dynamic profiles never be
/// chosen less aggressive than the configured baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggressivenessOrder {
    /// Both endpoints are identical.
    Equal,
    /// Neither endpoint is higher, and at least one is lower.
    MoreAggressive,
    /// Neither endpoint is lower, and at least one is higher.
    LessAggressive,
    /// One endpoint is lower and the other is higher: the two profiles
    /// cannot be ordered by aggressiveness.
    Incomparable,
}

/// One endpoint's deterministic before/after values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointDiff {
    from: Celsius,
    to: Celsius,
}

impl EndpointDiff {
    /// Returns the original value.
    #[must_use]
    pub const fn from(&self) -> Celsius {
        self.from
    }

    /// Returns the candidate value.
    #[must_use]
    pub const fn to(&self) -> Celsius {
        self.to
    }

    /// Returns the original value in the EC's Kelvin wire units.
    #[must_use]
    pub fn from_kelvin(&self) -> Kelvin {
        Kelvin::from(self.from)
    }

    /// Returns the candidate value in the EC's Kelvin wire units.
    #[must_use]
    pub fn to_kelvin(&self) -> Kelvin {
        Kelvin::from(self.to)
    }

    /// Returns whether the candidate value differs from the original.
    #[must_use]
    pub const fn changed(&self) -> bool {
        self.from.get() != self.to.get()
    }
}

impl fmt::Display for EndpointDiff {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.changed() {
            write!(formatter, "{} -> {}", self.from, self.to)
        } else {
            write!(formatter, "{} (unchanged)", self.from)
        }
    }
}

/// A deterministic per-endpoint diff between two profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileDiff {
    from_sensor: SensorIndex,
    to_sensor: SensorIndex,
    fan_off: EndpointDiff,
    fan_max: EndpointDiff,
}

impl ProfileDiff {
    /// Returns the original profile's sensor.
    #[must_use]
    pub const fn from_sensor(&self) -> SensorIndex {
        self.from_sensor
    }

    /// Returns the candidate profile's sensor.
    #[must_use]
    pub const fn to_sensor(&self) -> SensorIndex {
        self.to_sensor
    }

    /// Returns whether the sensor differs between the two profiles.
    #[must_use]
    pub const fn sensor_changed(&self) -> bool {
        self.from_sensor.get() != self.to_sensor.get()
    }

    /// Returns the `fan_off` endpoint diff.
    #[must_use]
    pub const fn fan_off(&self) -> EndpointDiff {
        self.fan_off
    }

    /// Returns the `fan_max` endpoint diff.
    #[must_use]
    pub const fn fan_max(&self) -> EndpointDiff {
        self.fan_max
    }
}

impl fmt::Display for ProfileDiff {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "sensor {} -> {}: fan_off {}, fan_max {}",
            self.from_sensor.get(),
            self.to_sensor.get(),
            self.fan_off,
            self.fan_max
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{EndpointBounds, ProfilePolicy, direct_apu_profile_policy};

    fn celsius(value: i32) -> Celsius {
        Celsius::new(value).expect("fixture values are valid")
    }

    fn sensor(value: u32) -> SensorIndex {
        SensorIndex::new(value).expect("fixture sensors are supported")
    }

    fn apu_profile(fan_off: i32, fan_max: i32) -> Profile {
        Profile::new(sensor(3), celsius(fan_off), celsius(fan_max))
            .expect("fixture endpoints are ordered")
    }

    #[test]
    fn profile_new_accepts_only_the_two_fan_endpoints_and_a_sensor() {
        let profile = Profile::new(sensor(3), celsius(55), celsius(85)).unwrap();

        assert_eq!(profile.sensor(), sensor(3));
        assert_eq!(profile.fan_off(), celsius(55));
        assert_eq!(profile.fan_max(), celsius(85));
        assert_eq!(profile.fan_off_kelvin(), Kelvin::new(328));
        assert_eq!(profile.fan_max_kelvin(), Kelvin::new(358));
    }

    #[test]
    fn profile_new_rejects_equal_endpoints() {
        assert_eq!(
            Profile::new(sensor(3), celsius(70), celsius(70)),
            Err(ProfileError::EndpointsNotOrdered {
                fan_off: celsius(70),
                fan_max: celsius(70),
            })
        );
    }

    #[test]
    fn profile_new_rejects_inverted_endpoints() {
        assert_eq!(
            Profile::new(sensor(3), celsius(86), celsius(85)),
            Err(ProfileError::EndpointsNotOrdered {
                fan_off: celsius(86),
                fan_max: celsius(85),
            })
        );
    }

    #[test]
    fn profile_new_accepts_a_single_degree_separation() {
        let profile = Profile::new(sensor(3), celsius(84), celsius(85)).unwrap();
        assert_eq!(profile.fan_off(), celsius(84));
        assert_eq!(profile.fan_max(), celsius(85));
    }

    #[test]
    fn profile_error_has_a_stable_message() {
        let error = ProfileError::EndpointsNotOrdered {
            fan_off: celsius(70),
            fan_max: celsius(70),
        };
        assert_eq!(
            error.to_string(),
            "fan_off 70 °C must be strictly less than fan_max 70 °C"
        );
    }

    #[test]
    fn validate_against_policy_accepts_a_profile_within_every_bound() {
        let policy = direct_apu_profile_policy();
        let profile = apu_profile(55, 85);

        assert_eq!(
            profile.validate_against_policy(&policy, celsius(90)),
            Ok(())
        );
    }

    #[test]
    fn validate_against_policy_accepts_fan_max_one_degree_below_host_warning() {
        let policy = direct_apu_profile_policy();
        let profile = apu_profile(55, 69);

        assert_eq!(
            profile.validate_against_policy(&policy, celsius(70)),
            Ok(())
        );
    }

    #[test]
    fn validate_against_policy_rejects_fan_max_equal_to_host_warning() {
        let policy = direct_apu_profile_policy();
        let profile = apu_profile(55, 70);

        assert_eq!(
            profile.validate_against_policy(&policy, celsius(70)),
            Err(ProfileRejection {
                reasons: vec![RejectionReason::FanMaxNotBelowHostWarning {
                    fan_max: celsius(70),
                    host_warning: celsius(70),
                }],
            })
        );
    }

    #[test]
    fn validate_against_policy_rejects_fan_max_above_host_warning() {
        let policy = direct_apu_profile_policy();
        let profile = apu_profile(55, 71);

        assert_eq!(
            profile.validate_against_policy(&policy, celsius(70)),
            Err(ProfileRejection {
                reasons: vec![RejectionReason::FanMaxNotBelowHostWarning {
                    fan_max: celsius(71),
                    host_warning: celsius(70),
                }],
            })
        );
    }

    #[test]
    fn validate_against_policy_rejects_fan_off_below_the_policy_minimum() {
        let policy = direct_apu_profile_policy();
        let profile = apu_profile(39, 85);

        assert_eq!(
            profile.validate_against_policy(&policy, celsius(95)),
            Err(ProfileRejection {
                reasons: vec![RejectionReason::FanOffOutsidePolicy {
                    value: celsius(39),
                    minimum: celsius(40),
                    maximum: celsius(75),
                }],
            })
        );
    }

    #[test]
    fn validate_against_policy_rejects_fan_off_above_the_policy_maximum() {
        let policy = direct_apu_profile_policy();
        let profile = apu_profile(76, 85);

        assert_eq!(
            profile.validate_against_policy(&policy, celsius(95)),
            Err(ProfileRejection {
                reasons: vec![RejectionReason::FanOffOutsidePolicy {
                    value: celsius(76),
                    minimum: celsius(40),
                    maximum: celsius(75),
                }],
            })
        );
    }

    #[test]
    fn validate_against_policy_rejects_fan_max_below_the_policy_minimum() {
        let policy = direct_apu_profile_policy();
        let profile = apu_profile(40, 59);

        assert_eq!(
            profile.validate_against_policy(&policy, celsius(95)),
            Err(ProfileRejection {
                reasons: vec![RejectionReason::FanMaxOutsidePolicy {
                    value: celsius(59),
                    minimum: celsius(60),
                    maximum: celsius(95),
                }],
            })
        );
    }

    #[test]
    fn validate_against_policy_rejects_fan_max_above_the_policy_maximum() {
        let policy = direct_apu_profile_policy();
        let profile = apu_profile(40, 96);

        assert_eq!(
            profile.validate_against_policy(&policy, celsius(97)),
            Err(ProfileRejection {
                reasons: vec![RejectionReason::FanMaxOutsidePolicy {
                    value: celsius(96),
                    minimum: celsius(60),
                    maximum: celsius(95),
                }],
            })
        );
    }

    #[test]
    fn validate_against_policy_rejects_the_initial_direct_apu_only_restriction() {
        let policy = direct_apu_profile_policy();
        let profile = Profile::new(sensor(0), celsius(55), celsius(85)).unwrap();

        assert_eq!(
            profile.validate_against_policy(&policy, celsius(95)),
            Err(ProfileRejection {
                reasons: vec![RejectionReason::UnsupportedSensor {
                    sensor: sensor(0),
                    supported: sensor(3),
                }],
            })
        );
    }

    #[test]
    fn validate_against_policy_reports_every_violated_reason_together() {
        let policy = ProfilePolicy::new(
            sensor(3),
            EndpointBounds::new(celsius(40), celsius(75)).unwrap(),
            EndpointBounds::new(celsius(60), celsius(95)).unwrap(),
        );
        let profile = Profile::new(sensor(1), celsius(30), celsius(96)).unwrap();

        let rejection = profile
            .validate_against_policy(&policy, celsius(50))
            .unwrap_err();

        assert_eq!(
            rejection.reasons(),
            [
                RejectionReason::UnsupportedSensor {
                    sensor: sensor(1),
                    supported: sensor(3),
                },
                RejectionReason::FanOffOutsidePolicy {
                    value: celsius(30),
                    minimum: celsius(40),
                    maximum: celsius(75),
                },
                RejectionReason::FanMaxOutsidePolicy {
                    value: celsius(96),
                    minimum: celsius(60),
                    maximum: celsius(95),
                },
                RejectionReason::FanMaxNotBelowHostWarning {
                    fan_max: celsius(96),
                    host_warning: celsius(50),
                },
            ]
        );
        assert_eq!(
            rejection.to_string(),
            "profile rejected: sensor 1 is not the supported sensor 3; \
             fan_off 30 °C is outside the platform policy range 40 °C..=75 °C; \
             fan_max 96 °C is outside the platform policy range 60 °C..=95 °C; \
             fan_max 96 °C is not below the live host warning threshold 50 °C"
        );
    }

    #[test]
    fn rejection_reasons_have_stable_messages() {
        let cases = [
            (
                RejectionReason::UnsupportedSensor {
                    sensor: sensor(0),
                    supported: sensor(3),
                },
                "sensor 0 is not the supported sensor 3",
            ),
            (
                RejectionReason::FanOffOutsidePolicy {
                    value: celsius(30),
                    minimum: celsius(40),
                    maximum: celsius(75),
                },
                "fan_off 30 °C is outside the platform policy range 40 °C..=75 °C",
            ),
            (
                RejectionReason::FanMaxOutsidePolicy {
                    value: celsius(96),
                    minimum: celsius(60),
                    maximum: celsius(95),
                },
                "fan_max 96 °C is outside the platform policy range 60 °C..=95 °C",
            ),
            (
                RejectionReason::FanMaxNotBelowHostWarning {
                    fan_max: celsius(96),
                    host_warning: celsius(50),
                },
                "fan_max 96 °C is not below the live host warning threshold 50 °C",
            ),
        ];

        for (reason, expected) in cases {
            assert_eq!(reason.to_string(), expected);
        }
    }

    #[test]
    fn aggressiveness_order_covers_every_boundary_combination() {
        let baseline = apu_profile(55, 85);

        let cases = [
            // Identical endpoints.
            (apu_profile(55, 85), AggressivenessOrder::Equal),
            // Strictly more aggressive on both endpoints.
            (apu_profile(50, 80), AggressivenessOrder::MoreAggressive),
            // More aggressive on fan_off only, fan_max unchanged.
            (apu_profile(50, 85), AggressivenessOrder::MoreAggressive),
            // More aggressive on fan_max only, fan_off unchanged.
            (apu_profile(55, 80), AggressivenessOrder::MoreAggressive),
            // One degree more aggressive on fan_off only.
            (apu_profile(54, 85), AggressivenessOrder::MoreAggressive),
            // Strictly less aggressive on both endpoints.
            (apu_profile(60, 90), AggressivenessOrder::LessAggressive),
            // Less aggressive on fan_off only, fan_max unchanged.
            (apu_profile(60, 85), AggressivenessOrder::LessAggressive),
            // Less aggressive on fan_max only, fan_off unchanged.
            (apu_profile(55, 90), AggressivenessOrder::LessAggressive),
            // One degree less aggressive on fan_max only.
            (apu_profile(55, 86), AggressivenessOrder::LessAggressive),
            // Mixed: more aggressive fan_off, less aggressive fan_max.
            (apu_profile(50, 90), AggressivenessOrder::Incomparable),
            // Mixed: less aggressive fan_off, more aggressive fan_max.
            (apu_profile(60, 80), AggressivenessOrder::Incomparable),
        ];

        for (candidate, expected) in cases {
            assert_eq!(
                candidate.aggressiveness_order(&baseline),
                expected,
                "candidate {candidate} vs baseline {baseline}"
            );
        }
    }

    #[test]
    fn aggressiveness_order_is_reflexive_for_every_case_profile() {
        for profile in [
            apu_profile(55, 85),
            apu_profile(50, 80),
            apu_profile(60, 90),
        ] {
            assert_eq!(
                profile.aggressiveness_order(&profile),
                AggressivenessOrder::Equal
            );
        }
    }

    #[test]
    fn dynamic_profiles_cannot_be_less_aggressive_than_the_baseline() {
        let baseline = apu_profile(55, 85);

        assert!(apu_profile(55, 85).is_at_least_as_aggressive_as(&baseline));
        assert!(apu_profile(50, 80).is_at_least_as_aggressive_as(&baseline));
        assert!(apu_profile(50, 85).is_at_least_as_aggressive_as(&baseline));
        assert!(apu_profile(55, 80).is_at_least_as_aggressive_as(&baseline));

        assert!(!apu_profile(60, 90).is_at_least_as_aggressive_as(&baseline));
        assert!(!apu_profile(60, 85).is_at_least_as_aggressive_as(&baseline));
        assert!(!apu_profile(55, 90).is_at_least_as_aggressive_as(&baseline));
        assert!(!apu_profile(50, 90).is_at_least_as_aggressive_as(&baseline));
        assert!(!apu_profile(60, 80).is_at_least_as_aggressive_as(&baseline));
    }

    #[test]
    fn profile_display_is_deterministic_and_human_readable() {
        let profile = apu_profile(55, 85);
        assert_eq!(
            profile.to_string(),
            "sensor 3: fan_off=55 °C, fan_max=85 °C"
        );
    }

    #[test]
    fn profile_serialization_fields_are_stably_ordered_and_include_raw_kelvin() {
        let profile = apu_profile(55, 85);
        assert_eq!(
            profile.serialization_fields(),
            vec![
                ("sensor", "3".to_owned()),
                ("fan_off_c", "55".to_owned()),
                ("fan_max_c", "85".to_owned()),
                ("fan_off_kelvin", "328".to_owned()),
                ("fan_max_kelvin", "358".to_owned()),
            ]
        );
    }

    #[test]
    fn diff_reports_each_endpoints_before_and_after_values() {
        let original = apu_profile(55, 85);
        let candidate = apu_profile(50, 80);

        let diff = original.diff(&candidate);

        assert_eq!(diff.from_sensor(), sensor(3));
        assert_eq!(diff.to_sensor(), sensor(3));
        assert!(!diff.sensor_changed());
        assert_eq!(diff.fan_off().from(), celsius(55));
        assert_eq!(diff.fan_off().to(), celsius(50));
        assert_eq!(diff.fan_off().from_kelvin(), Kelvin::new(328));
        assert_eq!(diff.fan_off().to_kelvin(), Kelvin::new(323));
        assert!(diff.fan_off().changed());
        assert_eq!(diff.fan_max().from(), celsius(85));
        assert_eq!(diff.fan_max().to(), celsius(80));
        assert!(diff.fan_max().changed());
        assert_eq!(
            diff.to_string(),
            "sensor 3 -> 3: fan_off 55 °C -> 50 °C, fan_max 85 °C -> 80 °C"
        );
    }

    #[test]
    fn diff_reports_unchanged_endpoints_and_a_sensor_change() {
        let original = apu_profile(55, 85);
        let candidate = Profile::new(sensor(2), celsius(55), celsius(85)).unwrap();

        let diff = original.diff(&candidate);

        assert!(diff.sensor_changed());
        assert!(!diff.fan_off().changed());
        assert!(!diff.fan_max().changed());
        assert_eq!(
            diff.to_string(),
            "sensor 3 -> 2: fan_off 55 °C (unchanged), fan_max 85 °C (unchanged)"
        );
    }

    #[test]
    fn diff_against_self_is_the_identity_diff() {
        let profile = apu_profile(55, 85);
        let diff = profile.diff(&profile);

        assert!(!diff.sensor_changed());
        assert!(!diff.fan_off().changed());
        assert!(!diff.fan_max().changed());
    }
}
