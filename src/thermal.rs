//! Checked thermal units, sensor identifiers, and Slice 2.3's pure thermal
//! safety validator and candidate construction (design §8: "read-modify-write
//! transactions and safety validation").
//!
//! [`validate_candidate`] is the safety heart of Phase 2. It accepts an
//! already-read live configuration, already-sampled telemetry, an
//! already-matched platform fingerprint, a desired [`Profile`], and platform
//! [`ProfilePolicy`], and performs every design §5 invariant this slice owns
//! (1, 3, 4, 5, 6, 8) as pure validation with no I/O, no clock, and no
//! hardware access. On success it returns a [`ValidatedCandidate`] whose
//! fields are private and whose only constructor is this function, so later
//! transaction code (Slice 2.6) can accept one and trust it rather than
//! re-deriving the checks from weaker inputs.

use std::error::Error;
use std::fmt;

use crate::ec::protocol::{ThermalConfig, ThermalField, ThermalSafetyThresholds};
use crate::hwmon::{HwmonError, HwmonSample, SampleEpoch};
use crate::platform::{PlatformFingerprint, PlatformMismatch, ProfilePolicy};
use crate::profile::{Profile, RejectionReason as ProfileRejectionReason};

const KELVIN_OFFSET: i64 = 273;
const MILLIDEGREES_PER_DEGREE: i64 = 1_000;
const ABSOLUTE_ZERO_MILLIDEGREES: i64 = -273_000;

/// A thermal sensor index supported by the target platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SensorIndex(u32);

impl SensorIndex {
    /// Highest sensor index exposed by the supported Framework platform.
    pub const MAX_SUPPORTED: u32 = 3;

    /// Creates a supported sensor index.
    ///
    /// # Errors
    ///
    /// Returns [`SensorIndexError`] when `value` is outside the supported
    /// platform's sensor range.
    pub fn new(value: u32) -> Result<Self, SensorIndexError> {
        Self::try_from(u64::from(value))
    }

    /// Returns the unsigned value used by the EC protocol.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl TryFrom<u64> for SensorIndex {
    type Error = SensorIndexError;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        if value > u64::from(Self::MAX_SUPPORTED) {
            return Err(SensorIndexError {
                value,
                maximum: Self::MAX_SUPPORTED,
            });
        }

        Ok(Self(
            u32::try_from(value).expect("supported sensor indexes fit in u32"),
        ))
    }
}

/// A value that cannot identify a sensor on the supported platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensorIndexError {
    /// Rejected raw value.
    pub value: u64,
    /// Highest supported sensor index.
    pub maximum: u32,
}

impl fmt::Display for SensorIndexError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "sensor index {} is outside the supported range 0..={}",
            self.value, self.maximum
        )
    }
}

impl Error for SensorIndexError {}

/// A whole number of degrees Celsius at or above the integer EC model's
/// absolute zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Celsius(i32);

impl Celsius {
    /// Integer absolute zero used by the EC's Celsius↔Kelvin conversion.
    pub const ABSOLUTE_ZERO: i32 = -273;

    /// Creates a checked whole-degree Celsius value.
    ///
    /// # Errors
    ///
    /// Returns [`TemperatureError::BelowAbsoluteZero`] below -273 °C.
    pub const fn new(value: i32) -> Result<Self, TemperatureError> {
        if value < Self::ABSOLUTE_ZERO {
            return Err(TemperatureError::BelowAbsoluteZero);
        }

        Ok(Self(value))
    }

    /// Returns the raw whole-degree Celsius value.
    #[must_use]
    pub const fn get(self) -> i32 {
        self.0
    }

    /// Adds whole degrees without overflow or crossing absolute zero.
    ///
    /// # Errors
    ///
    /// Returns [`TemperatureError::ArithmeticOverflow`] on integer overflow or
    /// [`TemperatureError::BelowAbsoluteZero`] when the result is too cold.
    pub const fn checked_add_degrees(self, degrees: i32) -> Result<Self, TemperatureError> {
        let Some(value) = self.0.checked_add(degrees) else {
            return Err(TemperatureError::ArithmeticOverflow);
        };

        Self::new(value)
    }

    /// Subtracts whole degrees without overflow or crossing absolute zero.
    ///
    /// # Errors
    ///
    /// Returns [`TemperatureError::ArithmeticOverflow`] on integer overflow or
    /// [`TemperatureError::BelowAbsoluteZero`] when the result is too cold.
    pub const fn checked_sub_degrees(self, degrees: i32) -> Result<Self, TemperatureError> {
        let Some(value) = self.0.checked_sub(degrees) else {
            return Err(TemperatureError::ArithmeticOverflow);
        };

        Self::new(value)
    }
}

impl fmt::Display for Celsius {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} °C", self.0)
    }
}

/// A temperature represented in the EC protocol's unsigned whole Kelvin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Kelvin(u32);

impl Kelvin {
    /// Creates a Kelvin value from its EC wire representation.
    #[must_use]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// Returns the raw whole-Kelvin value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Adds whole Kelvin without overflowing the wire representation.
    ///
    /// # Errors
    ///
    /// Returns [`TemperatureError::ArithmeticOverflow`] on overflow.
    pub const fn checked_add(self, amount: u32) -> Result<Self, TemperatureError> {
        let Some(value) = self.0.checked_add(amount) else {
            return Err(TemperatureError::ArithmeticOverflow);
        };

        Ok(Self(value))
    }

    /// Subtracts whole Kelvin without underflowing the wire representation.
    ///
    /// # Errors
    ///
    /// Returns [`TemperatureError::ArithmeticOverflow`] on underflow.
    pub const fn checked_sub(self, amount: u32) -> Result<Self, TemperatureError> {
        let Some(value) = self.0.checked_sub(amount) else {
            return Err(TemperatureError::ArithmeticOverflow);
        };

        Ok(Self(value))
    }
}

impl fmt::Display for Kelvin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} K", self.0)
    }
}

impl From<Celsius> for Kelvin {
    fn from(value: Celsius) -> Self {
        let kelvin = i64::from(value.0) + KELVIN_OFFSET;
        Self(u32::try_from(kelvin).expect("validated Celsius converts to u32 Kelvin"))
    }
}

impl TryFrom<Kelvin> for Celsius {
    type Error = TemperatureError;

    fn try_from(value: Kelvin) -> Result<Self, Self::Error> {
        let celsius = i64::from(value.0) - KELVIN_OFFSET;
        let celsius = i32::try_from(celsius).map_err(|_| TemperatureError::OutOfRange)?;
        Ok(Self(celsius))
    }
}

/// A temperature represented in Linux hwmon's millidegrees Celsius.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MilliCelsius(i64);

impl MilliCelsius {
    /// Creates a checked millidegree Celsius value.
    ///
    /// # Errors
    ///
    /// Returns [`TemperatureError::BelowAbsoluteZero`] below -273,000 m°C.
    pub const fn new(value: i64) -> Result<Self, TemperatureError> {
        if value < ABSOLUTE_ZERO_MILLIDEGREES {
            return Err(TemperatureError::BelowAbsoluteZero);
        }

        Ok(Self(value))
    }

    /// Returns the raw millidegree Celsius value.
    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for MilliCelsius {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let magnitude = self.0.unsigned_abs();
        let sign = if self.0 < 0 { "-" } else { "" };
        write!(
            formatter,
            "{sign}{}.{:03} °C",
            magnitude / 1_000,
            magnitude % 1_000
        )
    }
}

impl From<Celsius> for MilliCelsius {
    fn from(value: Celsius) -> Self {
        Self(i64::from(value.0) * MILLIDEGREES_PER_DEGREE)
    }
}

impl TryFrom<MilliCelsius> for Celsius {
    type Error = TemperatureError;

    fn try_from(value: MilliCelsius) -> Result<Self, Self::Error> {
        if value.0 % MILLIDEGREES_PER_DEGREE != 0 {
            return Err(TemperatureError::NotWholeCelsius);
        }

        let whole = value.0 / MILLIDEGREES_PER_DEGREE;
        let whole = i32::try_from(whole).map_err(|_| TemperatureError::OutOfRange)?;
        Self::new(whole)
    }
}

/// Failure to construct, convert, or calculate a checked temperature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemperatureError {
    /// A value is below the integer EC model's -273 °C absolute zero.
    BelowAbsoluteZero,
    /// A millidegree value cannot convert to whole Celsius without truncation.
    NotWholeCelsius,
    /// The destination integer representation cannot hold the converted value.
    OutOfRange,
    /// Checked integer arithmetic overflowed or underflowed.
    ArithmeticOverflow,
}

impl fmt::Display for TemperatureError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::BelowAbsoluteZero => "temperature is below absolute zero",
            Self::NotWholeCelsius => "temperature is not a whole degree Celsius",
            Self::OutOfRange => "temperature is outside the destination range",
            Self::ArithmeticOverflow => "temperature arithmetic overflowed",
        };
        formatter.write_str(message)
    }
}

impl Error for TemperatureError {}

/// One reason a live configuration or candidate failed Slice 2.3's pure
/// safety validation.
///
/// This is the complete refusal taxonomy: design §5's invariant 1
/// (platform), invariant 5 (live ordering, live disabled/contradictory
/// fields), invariant 6 (policy bounds, reused from
/// [`Profile::validate_against_policy`]), and invariant 8 (telemetry) all
/// surface here. Invariants 3 and 4 (the preserved safety group and the
/// fan-endpoints-only replacement) are enforced structurally by
/// [`validate_candidate`] never reading or writing any other field, rather
/// than by a rejection reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThermalRejectionReason {
    /// The current platform identity does not match the supported
    /// allowlist (design §5 invariant 1).
    UnsupportedPlatform(PlatformMismatch),
    /// Telemetry cannot be trusted: a read failure, a malformed value, a
    /// contradictory sensor layout, or a stale sampling epoch (design §5
    /// invariant 8, §13's epoch model).
    UntrustedTelemetry(HwmonError),
    /// The live configuration was read for a different sensor than the one
    /// the profile targets.
    LiveSensorMismatch {
        /// Sensor the live configuration was actually read for.
        live_sensor: SensorIndex,
        /// Sensor the profile targets.
        profile_sensor: SensorIndex,
    },
    /// The live configuration's own `fan_off` is not below its own
    /// `fan_max` (design §5 invariant 5), and the two differ.
    LiveEndpointsInverted {
        /// Rejected live `fan_off`.
        fan_off: Celsius,
        /// Rejected live `fan_max`.
        fan_max: Celsius,
    },
    /// The live configuration's `fan_off` equals its `fan_max`, matching
    /// the stock firmware's disabled-sensor signature (design §2's DDR
    /// sensor, fixed at 128-128 °C).
    LiveSensorDisabled {
        /// Shared live endpoint value.
        fan_off: Celsius,
        /// Shared live endpoint value.
        fan_max: Celsius,
    },
    /// The live configuration's `fan_max` is not below its own host
    /// warning threshold (design §5 invariant 5).
    LiveFanMaxNotBelowHostWarning {
        /// Rejected live `fan_max`.
        fan_max: Celsius,
        /// Live host warning threshold it must remain below.
        host_warning: Celsius,
    },
    /// The live safety-threshold group is internally inconsistent.
    ContradictorySafetyThresholds(SafetyContradiction),
    /// The profile itself violates platform policy: an unsupported sensor,
    /// an out-of-bounds endpoint, or a `fan_max` not below the live host
    /// warning threshold (design §5 invariant 6, reused verbatim from
    /// [`Profile::validate_against_policy`]).
    ProfilePolicy(ProfileRejectionReason),
}

impl fmt::Display for ThermalRejectionReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform(mismatch) => write!(formatter, "{mismatch}"),
            Self::UntrustedTelemetry(error) => {
                write!(formatter, "telemetry cannot be trusted: {error}")
            }
            Self::LiveSensorMismatch {
                live_sensor,
                profile_sensor,
            } => write!(
                formatter,
                "live configuration was read for sensor {} but the profile targets sensor {}",
                live_sensor.get(),
                profile_sensor.get()
            ),
            Self::LiveEndpointsInverted { fan_off, fan_max } => write!(
                formatter,
                "live fan_off {fan_off} is not below live fan_max {fan_max}"
            ),
            Self::LiveSensorDisabled { fan_off, fan_max } => write!(
                formatter,
                "live fan_off {fan_off} equals live fan_max {fan_max}, matching the disabled-sensor signature"
            ),
            Self::LiveFanMaxNotBelowHostWarning {
                fan_max,
                host_warning,
            } => write!(
                formatter,
                "live fan_max {fan_max} is not below the live host warning threshold {host_warning}"
            ),
            Self::ContradictorySafetyThresholds(detail) => write!(formatter, "{detail}"),
            Self::ProfilePolicy(reason) => write!(formatter, "{reason}"),
        }
    }
}

impl Error for ThermalRejectionReason {}

/// One way the live safety-threshold group fails internal consistency.
///
/// This is a judgment-call definition of "contradictory" (recorded in
/// `docs/impl-log/phase-2-safe-profile-transactions.md`): the three host
/// thresholds must be strictly increasing (warning < high < halt), and each
/// release threshold must not exceed its corresponding host threshold.
/// Design.md does not specify this in numeric or structural detail; this is
/// a conservative sanity check on values that invariant 3 otherwise trusts
/// and preserves byte-for-byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafetyContradiction {
    /// Two adjacent host thresholds are not strictly increasing.
    HostNotStrictlyIncreasing {
        /// The lower-severity field.
        lower_field: ThermalField,
        /// The lower-severity field's value.
        lower_value: Kelvin,
        /// The higher-severity field.
        higher_field: ThermalField,
        /// The higher-severity field's value.
        higher_value: Kelvin,
    },
    /// A release threshold is above its corresponding host threshold.
    ReleaseAboveHost {
        /// The release field.
        release_field: ThermalField,
        /// The release field's value.
        release_value: Kelvin,
        /// The corresponding host field.
        host_field: ThermalField,
        /// The corresponding host field's value.
        host_value: Kelvin,
    },
}

impl fmt::Display for SafetyContradiction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HostNotStrictlyIncreasing {
                lower_field,
                lower_value,
                higher_field,
                higher_value,
            } => write!(
                formatter,
                "{lower_field:?} {lower_value} is not strictly below {higher_field:?} {higher_value}"
            ),
            Self::ReleaseAboveHost {
                release_field,
                release_value,
                host_field,
                host_value,
            } => write!(
                formatter,
                "{release_field:?} {release_value} is above {host_field:?} {host_value}"
            ),
        }
    }
}

impl Error for SafetyContradiction {}

/// The complete, stable set of reasons [`validate_candidate`] refused a
/// candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThermalRefusal {
    reasons: Vec<ThermalRejectionReason>,
}

impl ThermalRefusal {
    /// Returns every violated reason in evaluation order.
    #[must_use]
    pub fn reasons(&self) -> &[ThermalRejectionReason] {
        &self.reasons
    }
}

impl fmt::Display for ThermalRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("candidate rejected: ")?;
        for (position, reason) in self.reasons.iter().enumerate() {
            if position != 0 {
                formatter.write_str("; ")?;
            }
            write!(formatter, "{reason}")?;
        }
        Ok(())
    }
}

impl Error for ThermalRefusal {}

/// A profile-endpoint candidate proven safe to write, or already active.
///
/// The only way to construct this type is [`validate_candidate`], which
/// performs every check design §5 assigns to this slice. Fields are private
/// so later transaction code (Slice 2.6) cannot be handed a candidate that
/// skipped validation:
///
/// ```compile_fail
/// use framework_fan::thermal::ValidatedCandidate;
/// fn forge(candidate: &mut ValidatedCandidate) {
///     candidate.sensor = todo!();
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedCandidate {
    sensor: SensorIndex,
    original: ThermalConfig,
    candidate: ThermalConfig,
}

impl ValidatedCandidate {
    /// Returns the sensor this candidate targets.
    #[must_use]
    pub const fn sensor(&self) -> SensorIndex {
        self.sensor
    }

    /// Returns the exact live configuration this candidate was validated
    /// against.
    #[must_use]
    pub const fn original(&self) -> ThermalConfig {
        self.original
    }

    /// Returns the exact complete configuration later transaction code may
    /// write, with every safety field preserved byte-for-byte from
    /// [`ValidatedCandidate::original`].
    #[must_use]
    pub const fn candidate(&self) -> ThermalConfig {
        self.candidate
    }

    /// Computes a deterministic dry-run diff suitable for display and
    /// recording without ever writing to the EC.
    #[must_use]
    pub const fn diff(&self) -> CandidateDiff {
        CandidateDiff {
            sensor: self.sensor,
            original: self.original,
            candidate: self.candidate,
        }
    }
}

/// The result of [`validate_candidate`]'s complete safety check: either a
/// candidate ready to write, or proof the live configuration already
/// matches the profile.
///
/// The idempotent case is explicit and distinct from both acceptance and
/// refusal: it is not an error, but later transaction code must not issue a
/// SET for it either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateOutcome {
    /// The candidate differs from the live configuration and may be
    /// written.
    Apply(ValidatedCandidate),
    /// The live configuration's fan endpoints already equal the profile's;
    /// no write is necessary.
    NoOpAlreadyActive(ValidatedCandidate),
}

impl CandidateOutcome {
    /// Returns the validated candidate regardless of which case this is.
    #[must_use]
    pub const fn candidate(&self) -> &ValidatedCandidate {
        match self {
            Self::Apply(candidate) | Self::NoOpAlreadyActive(candidate) => candidate,
        }
    }

    /// Returns whether this outcome is the idempotent no-op case.
    #[must_use]
    pub const fn is_no_op(&self) -> bool {
        matches!(self, Self::NoOpAlreadyActive(_))
    }
}

const NO_WRITE_MARKER: &str = "dry-run: no EC write performed";

/// A deterministic dry-run diff of a [`ValidatedCandidate`].
///
/// Contains the original configuration, the candidate configuration (both
/// with their raw Kelvin wire values), human Celsius fan-endpoint values,
/// sensor identity, and an explicit no-write marker. Constructing this type
/// performs no I/O and never issues an EC command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CandidateDiff {
    sensor: SensorIndex,
    original: ThermalConfig,
    candidate: ThermalConfig,
}

impl CandidateDiff {
    /// Constructs a diff directly from an already-observed live
    /// configuration and an already-trusted target configuration.
    ///
    /// `pub(crate)` (not private) so [`crate::transaction`]'s restore
    /// dry-run (Slice 2.7) can reuse this type's fields, `Display`, and
    /// no-write marker rather than duplicating a second, near-identical
    /// diff type. Restore's target is a fingerprint-matched captured
    /// snapshot's own recorded value, not a profile-shaped candidate
    /// [`validate_candidate`] produces, so this constructor deliberately
    /// bypasses that function rather than weakening it to accept a wider
    /// input shape.
    #[must_use]
    pub(crate) const fn for_restore(
        sensor: SensorIndex,
        original: ThermalConfig,
        candidate: ThermalConfig,
    ) -> Self {
        Self {
            sensor,
            original,
            candidate,
        }
    }

    /// Returns the sensor this diff describes.
    #[must_use]
    pub const fn sensor(&self) -> SensorIndex {
        self.sensor
    }

    /// Returns the complete original configuration, in raw Kelvin.
    #[must_use]
    pub const fn original(&self) -> ThermalConfig {
        self.original
    }

    /// Returns the complete candidate configuration, in raw Kelvin.
    #[must_use]
    pub const fn candidate(&self) -> ThermalConfig {
        self.candidate
    }

    /// Returns the original `fan_off` in human Celsius.
    #[must_use]
    pub fn fan_off_before(&self) -> Celsius {
        to_celsius(self.original.fan_off())
    }

    /// Returns the candidate `fan_off` in human Celsius.
    #[must_use]
    pub fn fan_off_after(&self) -> Celsius {
        to_celsius(self.candidate.fan_off())
    }

    /// Returns the original `fan_max` in human Celsius.
    #[must_use]
    pub fn fan_max_before(&self) -> Celsius {
        to_celsius(self.original.fan_max())
    }

    /// Returns the candidate `fan_max` in human Celsius.
    #[must_use]
    pub fn fan_max_after(&self) -> Celsius {
        to_celsius(self.candidate.fan_max())
    }

    /// Returns the explicit marker proving this diff never wrote to the EC.
    #[must_use]
    pub const fn no_write_marker(&self) -> &'static str {
        NO_WRITE_MARKER
    }
}

impl fmt::Display for CandidateDiff {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "sensor {}: fan_off {} ({}) -> {} ({}), fan_max {} ({}) -> {} ({}); \
             host preserved [{}, {}, {}]; release preserved [{}, {}, {}]; {}",
            self.sensor.get(),
            self.fan_off_before(),
            self.original.fan_off(),
            self.fan_off_after(),
            self.candidate.fan_off(),
            self.fan_max_before(),
            self.original.fan_max(),
            self.fan_max_after(),
            self.candidate.fan_max(),
            self.original.safety_thresholds().host()[0],
            self.original.safety_thresholds().host()[1],
            self.original.safety_thresholds().host()[2],
            self.original.safety_thresholds().host_release()[0],
            self.original.safety_thresholds().host_release()[1],
            self.original.safety_thresholds().host_release()[2],
            NO_WRITE_MARKER,
        )
    }
}

/// Performs Slice 2.3's complete pure thermal safety validation and, when
/// every invariant holds, constructs the exact candidate later transaction
/// code (Slice 2.6) may write.
///
/// This function performs no I/O, reads no clock, and touches no hardware.
/// Every input is already-gathered data; callers are responsible for
/// performing the live GET, the telemetry sample, and the platform match
/// themselves. Every applicable reason is collected rather than
/// short-circuiting at the first, mirroring
/// [`Profile::validate_against_policy`]'s own collect-everything shape.
///
/// # Errors
///
/// Returns every violated [`ThermalRejectionReason`] together in
/// [`ThermalRefusal`].
///
/// # Panics
///
/// Never panics: once every rejection reason is ruled out, `profile`'s
/// endpoints are already checked Celsius values that always convert
/// losslessly back to the EC's Kelvin wire representation.
pub fn validate_candidate(
    platform: &Result<PlatformFingerprint, PlatformMismatch>,
    telemetry: &Result<HwmonSample, HwmonError>,
    expected_epoch: SampleEpoch,
    live_sensor: SensorIndex,
    live: ThermalConfig,
    profile: &Profile,
    policy: &ProfilePolicy,
) -> Result<CandidateOutcome, ThermalRefusal> {
    let mut reasons = Vec::new();

    if let Err(mismatch) = platform {
        reasons.push(ThermalRejectionReason::UnsupportedPlatform(
            mismatch.clone(),
        ));
    }

    match telemetry {
        Err(error) => reasons.push(ThermalRejectionReason::UntrustedTelemetry(error.clone())),
        Ok(sample) => {
            if let Err(error) = sample.require_epoch(expected_epoch) {
                reasons.push(ThermalRejectionReason::UntrustedTelemetry(error));
            }
        }
    }

    if live_sensor != profile.sensor() {
        reasons.push(ThermalRejectionReason::LiveSensorMismatch {
            live_sensor,
            profile_sensor: profile.sensor(),
        });
    }

    let live_fan_off = to_celsius(live.fan_off());
    let live_fan_max = to_celsius(live.fan_max());
    let live_host_warning = to_celsius(live.safety_thresholds().host()[0]);

    if live_fan_off == live_fan_max {
        reasons.push(ThermalRejectionReason::LiveSensorDisabled {
            fan_off: live_fan_off,
            fan_max: live_fan_max,
        });
    }
    if live_fan_off > live_fan_max {
        reasons.push(ThermalRejectionReason::LiveEndpointsInverted {
            fan_off: live_fan_off,
            fan_max: live_fan_max,
        });
    }

    if live_fan_max >= live_host_warning {
        reasons.push(ThermalRejectionReason::LiveFanMaxNotBelowHostWarning {
            fan_max: live_fan_max,
            host_warning: live_host_warning,
        });
    }

    reasons.extend(
        safety_contradictions(live.safety_thresholds())
            .into_iter()
            .map(ThermalRejectionReason::ContradictorySafetyThresholds),
    );

    if let Err(rejection) = profile.validate_against_policy(policy, live_host_warning) {
        reasons.extend(
            rejection
                .reasons()
                .iter()
                .copied()
                .map(ThermalRejectionReason::ProfilePolicy),
        );
    }

    if !reasons.is_empty() {
        return Err(ThermalRefusal { reasons });
    }

    let candidate = ThermalConfig::new(
        *live.safety_thresholds(),
        profile.fan_off_kelvin(),
        profile.fan_max_kelvin(),
    )
    .expect("a profile's checked Celsius endpoints always convert losslessly to Kelvin");

    let validated = ValidatedCandidate {
        sensor: profile.sensor(),
        original: live,
        candidate,
    };

    if validated.original == validated.candidate {
        Ok(CandidateOutcome::NoOpAlreadyActive(validated))
    } else {
        Ok(CandidateOutcome::Apply(validated))
    }
}

fn to_celsius(value: Kelvin) -> Celsius {
    Celsius::try_from(value)
        .expect("a decoded ThermalConfig field always converts to Celsius by construction")
}

/// `pub(crate)` (not private) so [`crate::transaction`] can reuse the
/// identical live-safety-threshold sanity check for sibling sensors captured
/// into the boot-scoped baseline (Slice 2.6's "unexpected sensor drift"
/// check), rather than reimplementing a second copy of it.
pub(crate) fn safety_contradictions(safety: &ThermalSafetyThresholds) -> Vec<SafetyContradiction> {
    let mut found = Vec::new();
    let host = safety.host();
    let release = safety.host_release();

    if host[0] >= host[1] {
        found.push(SafetyContradiction::HostNotStrictlyIncreasing {
            lower_field: ThermalField::HostWarning,
            lower_value: host[0],
            higher_field: ThermalField::HostHigh,
            higher_value: host[1],
        });
    }
    if host[1] >= host[2] {
        found.push(SafetyContradiction::HostNotStrictlyIncreasing {
            lower_field: ThermalField::HostHigh,
            lower_value: host[1],
            higher_field: ThermalField::HostHalt,
            higher_value: host[2],
        });
    }

    let release_pairs = [
        (
            ThermalField::HostReleaseWarning,
            ThermalField::HostWarning,
            release[0],
            host[0],
        ),
        (
            ThermalField::HostReleaseHigh,
            ThermalField::HostHigh,
            release[1],
            host[1],
        ),
        (
            ThermalField::HostReleaseHalt,
            ThermalField::HostHalt,
            release[2],
            host[2],
        ),
    ];
    for (release_field, host_field, release_value, host_value) in release_pairs {
        if release_value > host_value {
            found.push(SafetyContradiction::ReleaseAboveHost {
                release_field,
                release_value,
                host_field,
                host_value,
            });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ec::fake::FakeEcTransport;
    use crate::ec::protocol::{ThermalConfig, ThermalSafetyThresholds};
    use crate::ec::{ThermalEc, TransportThermalEc};
    use crate::host::SecureRoot;
    use crate::hwmon::{
        HwmonSample, ReadingField, ReadingValueError, discover_cros_ec, read_sample,
    };
    use crate::platform::{
        EcVersion, PlatformFingerprint, PlatformIdentity, PlatformMismatch, SUPPORTED_PLATFORM,
        direct_apu_profile_policy,
    };
    use crate::profile::RejectionReason as ProfileRejectionReason;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn sensor_index_accepts_the_supported_range() {
        assert_eq!(SensorIndex::new(0).expect("sensor 0 is supported").get(), 0);
        assert_eq!(SensorIndex::new(3).expect("sensor 3 is supported").get(), 3);
    }

    #[test]
    fn sensor_index_rejects_values_outside_the_supported_wire_range() {
        assert_eq!(
            SensorIndex::new(4),
            Err(SensorIndexError {
                value: 4,
                maximum: 3,
            })
        );
        assert_eq!(
            SensorIndex::try_from(u64::from(u32::MAX) + 1),
            Err(SensorIndexError {
                value: u64::from(u32::MAX) + 1,
                maximum: 3,
            })
        );
    }

    #[test]
    fn celsius_and_kelvin_convert_exactly() {
        for (celsius, kelvin) in [(0, 273), (50, 323), (55, 328), (80, 353), (85, 358)] {
            let celsius = Celsius::new(celsius).expect("table values are valid");
            let kelvin_value = Kelvin::from(celsius);

            assert_eq!(kelvin_value.get(), kelvin);
            assert_eq!(Celsius::try_from(kelvin_value), Ok(celsius));
        }
    }

    #[test]
    fn temperature_construction_enforces_absolute_zero() {
        assert_eq!(Celsius::new(-273).map(Celsius::get), Ok(-273));
        assert_eq!(Celsius::new(-274), Err(TemperatureError::BelowAbsoluteZero));
        assert_eq!(
            MilliCelsius::new(-273_001),
            Err(TemperatureError::BelowAbsoluteZero)
        );
    }

    #[test]
    fn oversized_kelvin_value_cannot_be_expressed_as_celsius() {
        assert_eq!(
            Celsius::try_from(Kelvin::new(u32::MAX)),
            Err(TemperatureError::OutOfRange)
        );
    }

    #[test]
    fn millidegrees_are_not_implicitly_truncated() {
        let whole = MilliCelsius::new(55_000).expect("55 C is valid");
        let fractional = MilliCelsius::new(55_500).expect("55.5 C is valid");

        assert_eq!(Celsius::try_from(whole).map(Celsius::get), Ok(55));
        assert_eq!(
            Celsius::try_from(fractional),
            Err(TemperatureError::NotWholeCelsius)
        );
        assert_eq!(MilliCelsius::from(Celsius::new(55).unwrap()).get(), 55_000);
    }

    #[test]
    fn checked_celsius_arithmetic_rejects_invalid_results() {
        let room_temperature = Celsius::new(20).unwrap();

        assert_eq!(
            room_temperature.checked_add_degrees(5).map(Celsius::get),
            Ok(25)
        );
        assert_eq!(
            room_temperature.checked_sub_degrees(5).map(Celsius::get),
            Ok(15)
        );
        assert_eq!(
            Celsius::new(i32::MAX).unwrap().checked_add_degrees(1),
            Err(TemperatureError::ArithmeticOverflow)
        );
        assert_eq!(
            room_temperature.checked_sub_degrees(i32::MIN),
            Err(TemperatureError::ArithmeticOverflow)
        );
        assert_eq!(
            Celsius::new(-273).unwrap().checked_sub_degrees(1),
            Err(TemperatureError::BelowAbsoluteZero)
        );
    }

    #[test]
    fn checked_kelvin_arithmetic_rejects_overflow_and_underflow() {
        assert_eq!(Kelvin::new(328).checked_add(30).map(Kelvin::get), Ok(358));
        assert_eq!(Kelvin::new(358).checked_sub(30).map(Kelvin::get), Ok(328));
        assert_eq!(
            Kelvin::new(u32::MAX).checked_add(1),
            Err(TemperatureError::ArithmeticOverflow)
        );
        assert_eq!(
            Kelvin::new(0).checked_sub(1),
            Err(TemperatureError::ArithmeticOverflow)
        );
    }

    #[test]
    fn domain_values_order_by_their_raw_units() {
        assert!(SensorIndex::new(0).unwrap() < SensorIndex::new(3).unwrap());
        assert!(Celsius::new(50).unwrap() < Celsius::new(85).unwrap());
        assert!(Kelvin::new(323) < Kelvin::new(358));
        assert!(MilliCelsius::new(50_000).unwrap() < MilliCelsius::new(85_000).unwrap());
    }

    #[test]
    fn temperatures_have_unambiguous_display_units() {
        assert_eq!(Celsius::new(55).unwrap().to_string(), "55 °C");
        assert_eq!(Kelvin::new(328).to_string(), "328 K");
        assert_eq!(MilliCelsius::new(55_500).unwrap().to_string(), "55.500 °C");
        assert_eq!(MilliCelsius::new(-500).unwrap().to_string(), "-0.500 °C");
    }

    #[test]
    fn sensor_index_error_identifies_the_supported_range() {
        assert_eq!(
            SensorIndex::new(4).unwrap_err().to_string(),
            "sensor index 4 is outside the supported range 0..=3"
        );
    }

    #[test]
    fn temperature_errors_have_stable_messages() {
        let cases = [
            (
                TemperatureError::BelowAbsoluteZero,
                "temperature is below absolute zero",
            ),
            (
                TemperatureError::NotWholeCelsius,
                "temperature is not a whole degree Celsius",
            ),
            (
                TemperatureError::OutOfRange,
                "temperature is outside the destination range",
            ),
            (
                TemperatureError::ArithmeticOverflow,
                "temperature arithmetic overflowed",
            ),
        ];

        for (error, expected) in cases {
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn oversized_millidegrees_cannot_be_expressed_as_celsius() {
        let value = (i64::from(i32::MAX) + 1) * MILLIDEGREES_PER_DEGREE;
        let value = MilliCelsius::new(value).expect("positive values are physical");

        assert_eq!(Celsius::try_from(value), Err(TemperatureError::OutOfRange));
    }

    // -- Slice 2.3: thermal safety validator and candidate construction --

    fn sensor(value: u32) -> SensorIndex {
        SensorIndex::new(value).expect("fixture sensors are supported")
    }

    fn celsius(value: i32) -> Celsius {
        Celsius::new(value).expect("fixture values are valid")
    }

    fn kelvin_c(value: i32) -> Kelvin {
        Kelvin::from(celsius(value))
    }

    fn safety(host: [i32; 3], release: [i32; 3]) -> ThermalSafetyThresholds {
        ThermalSafetyThresholds::new(host.map(kelvin_c), release.map(kelvin_c))
            .expect("fixture safety thresholds are valid")
    }

    fn default_safety() -> ThermalSafetyThresholds {
        safety([96, 101, 105], [90, 95, 100])
    }

    fn live_config(fan_off: i32, fan_max: i32) -> ThermalConfig {
        ThermalConfig::new(default_safety(), kelvin_c(fan_off), kelvin_c(fan_max))
            .expect("fixture live configuration is valid")
    }

    fn apu_profile(fan_off: i32, fan_max: i32) -> Profile {
        Profile::new(sensor(3), celsius(fan_off), celsius(fan_max))
            .expect("fixture endpoints are ordered")
    }

    fn policy() -> ProfilePolicy {
        direct_apu_profile_policy()
    }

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
            ec_version: EcVersion::new("e0a4f2".into(), 10, "raw report".into()),
        }
    }

    fn supported_platform() -> Result<PlatformFingerprint, PlatformMismatch> {
        SUPPORTED_PLATFORM.match_identity(&identity())
    }

    fn unsupported_platform() -> Result<PlatformFingerprint, PlatformMismatch> {
        let mut mismatched = identity();
        mismatched.bios_version = "03.21".into();
        SUPPORTED_PLATFORM.match_identity(&mismatched)
    }

    static NEXT_THERMAL_TREE: AtomicU64 = AtomicU64::new(0);

    /// A temporary, real fixture tree used only to exercise the genuine
    /// `hwmon::read_sample` path; it never touches host `/sys` paths.
    struct TelemetryFixture(PathBuf);

    impl TelemetryFixture {
        fn new() -> Self {
            let sequence = NEXT_THERMAL_TREE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "framework-fan-thermal-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir(&path).expect("unique temp directory");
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

        fn root(&self) -> &Path {
            &self.0
        }

        fn write(&self, relative: &str, value: &str) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().expect("relative path has a parent"))
                .expect("create fixture parent directories");
            fs::write(path, value).expect("write fixture file");
        }
    }

    impl Drop for TelemetryFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fresh_telemetry(epoch: SampleEpoch) -> HwmonSample {
        let tree = TelemetryFixture::new();
        let root = SecureRoot::open(tree.root()).expect("canonicalize fixture root");
        let device = discover_cros_ec(&root).expect("fixture tree exposes cros_ec");
        read_sample(&root, &device, epoch).expect("fixture tree samples cleanly")
    }

    fn drive_apply(fake: &mut FakeEcTransport, outcome: &Result<CandidateOutcome, ThermalRefusal>) {
        if let Ok(CandidateOutcome::Apply(candidate)) = outcome {
            let mut ec = TransportThermalEc::new(fake);
            ec.set_thermal_config(candidate.sensor(), &candidate.candidate())
                .expect("fixture SET succeeds");
        }
    }

    fn no_set_recorded(fake: &FakeEcTransport) -> bool {
        fake.journal()
            .iter()
            .all(|command| command.command_id() != 0x0050)
    }

    #[test]
    fn no_set_recorded_distinguishes_get_only_journals_from_a_recorded_set() {
        let live = live_config(55, 85);
        let mut fake = FakeEcTransport::try_new([(sensor(3), live)]).unwrap();
        assert!(no_set_recorded(&fake));

        {
            let mut ec = TransportThermalEc::new(&mut fake);
            ec.get_thermal_config(sensor(3))
                .expect("fixture GET succeeds");
        }
        assert!(no_set_recorded(&fake));

        {
            let mut ec = TransportThermalEc::new(&mut fake);
            ec.set_thermal_config(sensor(3), &live_config(50, 80))
                .expect("fixture SET succeeds");
        }
        assert!(!no_set_recorded(&fake));
    }

    #[test]
    fn drive_apply_issues_exactly_one_set_when_accepted() {
        let live = live_config(55, 85);
        let mut fake = FakeEcTransport::try_new([(sensor(3), live)]).unwrap();
        let outcome = validate_candidate(
            &supported_platform(),
            &Ok(fresh_telemetry(SampleEpoch::new(1))),
            SampleEpoch::new(1),
            sensor(3),
            live,
            &apu_profile(50, 80),
            &policy(),
        );
        let expected_candidate = outcome.as_ref().unwrap().candidate().candidate();

        drive_apply(&mut fake, &outcome);

        assert_eq!(
            fake.journal()
                .iter()
                .filter(|command| command.command_id() == 0x0050)
                .count(),
            1
        );
        assert_eq!(fake.configuration(sensor(3)), Some(expected_candidate));
    }

    struct RejectionCase<'a> {
        name: &'a str,
        platform: &'a Result<PlatformFingerprint, PlatformMismatch>,
        telemetry: Result<HwmonSample, HwmonError>,
        expected_epoch: SampleEpoch,
        live_sensor: SensorIndex,
        live: ThermalConfig,
        profile: Profile,
    }

    #[test]
    fn candidate_construction_replaces_only_fan_endpoints() {
        let live = live_config(55, 85);
        let profile = apu_profile(50, 80);
        let telemetry = Ok(fresh_telemetry(SampleEpoch::new(1)));
        let platform = supported_platform();

        let outcome = validate_candidate(
            &platform,
            &telemetry,
            SampleEpoch::new(1),
            sensor(3),
            live,
            &profile,
            &policy(),
        )
        .expect("every invariant holds");

        assert!(!outcome.is_no_op());
        let candidate = outcome.candidate();

        assert_eq!(candidate.sensor(), sensor(3));
        assert_eq!(candidate.original(), live);
        assert_eq!(candidate.candidate().fan_off(), kelvin_c(50));
        assert_eq!(candidate.candidate().fan_max(), kelvin_c(80));
        assert_eq!(
            candidate.candidate().safety_thresholds(),
            live.safety_thresholds()
        );
    }

    #[test]
    fn candidate_construction_preserves_every_safety_threshold_for_generated_valid_inputs() {
        let policy = policy();
        let profile_sensor = policy.sensor();
        let platform = supported_platform();
        let telemetry = Ok(fresh_telemetry(SampleEpoch::new(9)));
        let mut state = 0xa076_1d64_78bd_642f_u64;

        for _ in 0..4_096 {
            let mut next = |min: i32, max: i32| -> i32 {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let span = u64::from(u32::try_from(max - min + 1).expect("positive fixture span"));
                min + i32::try_from(state % span).expect("span fits in i32")
            };

            let host_warn = next(110, 150);
            let host_high = host_warn + 1 + next(0, 10);
            let host_halt = host_high + 1 + next(0, 10);
            let release_warn = host_warn - next(0, 5);
            let release_high = host_high - next(0, 5);
            let release_halt = host_halt - next(0, 5);
            let live_safety = safety(
                [host_warn, host_high, host_halt],
                [release_warn, release_high, release_halt],
            );

            let live_fan_off = next(40, 90);
            let live_fan_max = next(live_fan_off + 1, 100.min(host_warn - 1));
            let live =
                ThermalConfig::new(live_safety, kelvin_c(live_fan_off), kelvin_c(live_fan_max))
                    .expect("generated live configuration is valid");

            let fan_off_c = next(
                policy.fan_off_bounds().minimum().get(),
                policy.fan_off_bounds().maximum().get(),
            );
            let fan_max_c = next(
                (fan_off_c + 1).max(policy.fan_max_bounds().minimum().get()),
                policy.fan_max_bounds().maximum().get(),
            );
            let profile = Profile::new(profile_sensor, celsius(fan_off_c), celsius(fan_max_c))
                .expect("generated profile endpoints are ordered");

            let outcome = validate_candidate(
                &platform,
                &telemetry,
                SampleEpoch::new(9),
                profile_sensor,
                live,
                &profile,
                &policy,
            )
            .expect("generated inputs satisfy every invariant");

            let candidate = outcome.candidate().candidate();
            assert_eq!(
                candidate.safety_thresholds().host(),
                live.safety_thresholds().host()
            );
            assert_eq!(
                candidate.safety_thresholds().host_release(),
                live.safety_thresholds().host_release()
            );
            assert_eq!(candidate.fan_off(), kelvin_c(fan_off_c));
            assert_eq!(candidate.fan_max(), kelvin_c(fan_max_c));
        }
    }

    #[test]
    fn rejects_unsupported_platform() {
        let platform = unsupported_platform();
        let mismatch = platform.clone().unwrap_err();
        let telemetry = Ok(fresh_telemetry(SampleEpoch::new(1)));

        let outcome = validate_candidate(
            &platform,
            &telemetry,
            SampleEpoch::new(1),
            sensor(3),
            live_config(55, 85),
            &apu_profile(50, 80),
            &policy(),
        );

        assert_eq!(
            outcome,
            Err(ThermalRefusal {
                reasons: vec![ThermalRejectionReason::UnsupportedPlatform(mismatch)],
            })
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "the rejection-branch/zero-SET matrix is clearest in one table"
    )]
    fn every_rejection_branch_drives_zero_set_commands() {
        let good_platform = supported_platform();
        let bad_platform = unsupported_platform();
        let fresh = fresh_telemetry(SampleEpoch::new(1));
        let policy = policy();

        let cases = [
            RejectionCase {
                name: "unsupported platform",
                platform: &bad_platform,
                telemetry: Ok(fresh),
                expected_epoch: SampleEpoch::new(1),
                live_sensor: sensor(3),
                live: live_config(55, 85),
                profile: apu_profile(50, 80),
            },
            RejectionCase {
                name: "missing telemetry",
                platform: &good_platform,
                telemetry: Err(HwmonError::CrosEcNotFound),
                expected_epoch: SampleEpoch::new(1),
                live_sensor: sensor(3),
                live: live_config(55, 85),
                profile: apu_profile(50, 80),
            },
            RejectionCase {
                name: "malformed telemetry",
                platform: &good_platform,
                telemetry: Err(HwmonError::InvalidReading {
                    field: ReadingField::FanActual,
                    kind: ReadingValueError::Overflow,
                }),
                expected_epoch: SampleEpoch::new(1),
                live_sensor: sensor(3),
                live: live_config(55, 85),
                profile: apu_profile(50, 80),
            },
            RejectionCase {
                name: "contradictory telemetry layout",
                platform: &good_platform,
                telemetry: Err(HwmonError::ContradictoryLayout),
                expected_epoch: SampleEpoch::new(1),
                live_sensor: sensor(3),
                live: live_config(55, 85),
                profile: apu_profile(50, 80),
            },
            RejectionCase {
                name: "stale telemetry epoch",
                platform: &good_platform,
                telemetry: Ok(fresh),
                expected_epoch: SampleEpoch::new(2),
                live_sensor: sensor(3),
                live: live_config(55, 85),
                profile: apu_profile(50, 80),
            },
            RejectionCase {
                name: "mismatched sensor",
                platform: &good_platform,
                telemetry: Ok(fresh),
                expected_epoch: SampleEpoch::new(1),
                live_sensor: sensor(0),
                live: live_config(55, 85),
                profile: apu_profile(50, 80),
            },
            RejectionCase {
                name: "inverted live endpoints",
                platform: &good_platform,
                telemetry: Ok(fresh),
                expected_epoch: SampleEpoch::new(1),
                live_sensor: sensor(3),
                live: live_config(86, 85),
                profile: apu_profile(50, 80),
            },
            RejectionCase {
                name: "disabled live sensor",
                platform: &good_platform,
                telemetry: Ok(fresh),
                expected_epoch: SampleEpoch::new(1),
                live_sensor: sensor(3),
                live: live_config(85, 85),
                profile: apu_profile(50, 80),
            },
            RejectionCase {
                name: "live fan_max not below host warning",
                platform: &good_platform,
                telemetry: Ok(fresh),
                expected_epoch: SampleEpoch::new(1),
                live_sensor: sensor(3),
                live: live_config(55, 96),
                profile: apu_profile(50, 80),
            },
            RejectionCase {
                name: "contradictory host thresholds",
                platform: &good_platform,
                telemetry: Ok(fresh),
                expected_epoch: SampleEpoch::new(1),
                live_sensor: sensor(3),
                live: ThermalConfig::new(
                    safety([101, 101, 105], [90, 95, 100]),
                    kelvin_c(55),
                    kelvin_c(85),
                )
                .unwrap(),
                profile: apu_profile(50, 80),
            },
            RejectionCase {
                name: "release above host",
                platform: &good_platform,
                telemetry: Ok(fresh),
                expected_epoch: SampleEpoch::new(1),
                live_sensor: sensor(3),
                live: ThermalConfig::new(
                    safety([96, 101, 105], [97, 95, 100]),
                    kelvin_c(55),
                    kelvin_c(85),
                )
                .unwrap(),
                profile: apu_profile(50, 80),
            },
            RejectionCase {
                name: "profile outside policy bounds",
                platform: &good_platform,
                telemetry: Ok(fresh),
                expected_epoch: SampleEpoch::new(1),
                live_sensor: sensor(3),
                live: live_config(55, 85),
                profile: apu_profile(30, 80),
            },
        ];

        for case in cases {
            let mut fake = FakeEcTransport::try_new([(case.live_sensor, case.live)]).unwrap();
            let outcome = validate_candidate(
                case.platform,
                &case.telemetry,
                case.expected_epoch,
                case.live_sensor,
                case.live,
                &case.profile,
                &policy,
            );

            assert!(
                outcome.is_err(),
                "case `{}` unexpectedly accepted",
                case.name
            );
            drive_apply(&mut fake, &outcome);
            assert!(
                no_set_recorded(&fake),
                "case `{}` recorded a SET command",
                case.name
            );
        }
    }

    #[test]
    fn dry_run_diff_contains_every_required_field() {
        let live = live_config(55, 85);
        let expected_candidate =
            ThermalConfig::new(*live.safety_thresholds(), kelvin_c(50), kelvin_c(80)).unwrap();
        let outcome = validate_candidate(
            &supported_platform(),
            &Ok(fresh_telemetry(SampleEpoch::new(1))),
            SampleEpoch::new(1),
            sensor(3),
            live,
            &apu_profile(50, 80),
            &policy(),
        )
        .unwrap();

        let diff = outcome.candidate().diff();

        assert_eq!(diff.sensor(), sensor(3));
        assert_eq!(diff.original(), live);
        assert_eq!(diff.candidate(), expected_candidate);
        assert_eq!(diff.fan_off_before(), celsius(55));
        assert_eq!(diff.fan_off_after(), celsius(50));
        assert_eq!(diff.fan_max_before(), celsius(85));
        assert_eq!(diff.fan_max_after(), celsius(80));
        assert_eq!(diff.no_write_marker(), "dry-run: no EC write performed");
        assert_eq!(
            diff.to_string(),
            "sensor 3: fan_off 55 °C (328 K) -> 50 °C (323 K), \
             fan_max 85 °C (358 K) -> 80 °C (353 K); \
             host preserved [369 K, 374 K, 378 K]; \
             release preserved [363 K, 368 K, 373 K]; \
             dry-run: no EC write performed"
        );
    }

    #[test]
    fn already_active_profile_is_an_explicit_no_op() {
        let live = live_config(50, 80);
        let outcome = validate_candidate(
            &supported_platform(),
            &Ok(fresh_telemetry(SampleEpoch::new(4))),
            SampleEpoch::new(4),
            sensor(3),
            live,
            &apu_profile(50, 80),
            &policy(),
        )
        .unwrap();

        assert!(outcome.is_no_op());
        let candidate = outcome.candidate();
        assert_eq!(candidate.original(), candidate.candidate());
        assert_eq!(candidate.original(), live);
    }

    #[test]
    fn profile_targeting_an_unsupported_sensor_is_rejected_via_profile_policy() {
        let live = live_config(55, 85);
        let profile = Profile::new(sensor(1), celsius(55), celsius(85)).unwrap();

        let outcome = validate_candidate(
            &supported_platform(),
            &Ok(fresh_telemetry(SampleEpoch::new(1))),
            SampleEpoch::new(1),
            sensor(1),
            live,
            &profile,
            &policy(),
        );

        assert_eq!(
            outcome,
            Err(ThermalRefusal {
                reasons: vec![ThermalRejectionReason::ProfilePolicy(
                    ProfileRejectionReason::UnsupportedSensor {
                        sensor: sensor(1),
                        supported: sensor(3),
                    }
                )],
            })
        );
    }

    #[test]
    fn profile_policy_violations_pass_through_unchanged() {
        let policy = policy();
        let live = live_config(55, 85);
        let profile = apu_profile(30, 85);
        let host_warning = celsius(96);
        let expected = profile
            .validate_against_policy(&policy, host_warning)
            .unwrap_err();

        let outcome = validate_candidate(
            &supported_platform(),
            &Ok(fresh_telemetry(SampleEpoch::new(1))),
            SampleEpoch::new(1),
            sensor(3),
            live,
            &profile,
            &policy,
        );

        let refusal = outcome.unwrap_err();
        let expected_wrapped: Vec<_> = expected
            .reasons()
            .iter()
            .copied()
            .map(ThermalRejectionReason::ProfilePolicy)
            .collect();
        assert_eq!(refusal.reasons(), expected_wrapped.as_slice());
    }

    #[test]
    fn thermal_refusal_collects_every_violated_reason_together() {
        let platform = unsupported_platform();
        let mismatch = platform.clone().unwrap_err();
        let live = ThermalConfig::new(default_safety(), kelvin_c(100), kelvin_c(100)).unwrap();
        let profile = apu_profile(30, 96);

        let outcome = validate_candidate(
            &platform,
            &Err(HwmonError::CrosEcNotFound),
            SampleEpoch::new(1),
            sensor(0),
            live,
            &profile,
            &policy(),
        );

        assert_eq!(
            outcome,
            Err(ThermalRefusal {
                reasons: vec![
                    ThermalRejectionReason::UnsupportedPlatform(mismatch),
                    ThermalRejectionReason::UntrustedTelemetry(HwmonError::CrosEcNotFound),
                    ThermalRejectionReason::LiveSensorMismatch {
                        live_sensor: sensor(0),
                        profile_sensor: sensor(3),
                    },
                    ThermalRejectionReason::LiveSensorDisabled {
                        fan_off: celsius(100),
                        fan_max: celsius(100),
                    },
                    ThermalRejectionReason::LiveFanMaxNotBelowHostWarning {
                        fan_max: celsius(100),
                        host_warning: celsius(96),
                    },
                    ThermalRejectionReason::ProfilePolicy(
                        ProfileRejectionReason::FanOffOutsidePolicy {
                            value: celsius(30),
                            minimum: celsius(40),
                            maximum: celsius(75),
                        }
                    ),
                    ThermalRejectionReason::ProfilePolicy(
                        ProfileRejectionReason::FanMaxOutsidePolicy {
                            value: celsius(96),
                            minimum: celsius(60),
                            maximum: celsius(95),
                        }
                    ),
                    ThermalRejectionReason::ProfilePolicy(
                        ProfileRejectionReason::FanMaxNotBelowHostWarning {
                            fan_max: celsius(96),
                            host_warning: celsius(96),
                        }
                    ),
                ],
            })
        );
        assert_eq!(
            outcome.unwrap_err().to_string(),
            "candidate rejected: \
             unsupported platform identity: bios_version expected `03.20`, found `03.21`; \
             telemetry cannot be trusted: cros_ec hwmon device was not found; \
             live configuration was read for sensor 0 but the profile targets sensor 3; \
             live fan_off 100 °C equals live fan_max 100 °C, matching the disabled-sensor signature; \
             live fan_max 100 °C is not below the live host warning threshold 96 °C; \
             fan_off 30 °C is outside the platform policy range 40 °C..=75 °C; \
             fan_max 96 °C is outside the platform policy range 60 °C..=95 °C; \
             fan_max 96 °C is not below the live host warning threshold 96 °C"
        );
    }

    #[test]
    fn thermal_rejection_reasons_have_stable_messages() {
        let cases = [
            (
                ThermalRejectionReason::LiveSensorMismatch {
                    live_sensor: sensor(0),
                    profile_sensor: sensor(3),
                },
                "live configuration was read for sensor 0 but the profile targets sensor 3",
            ),
            (
                ThermalRejectionReason::LiveEndpointsInverted {
                    fan_off: celsius(86),
                    fan_max: celsius(85),
                },
                "live fan_off 86 °C is not below live fan_max 85 °C",
            ),
            (
                ThermalRejectionReason::LiveSensorDisabled {
                    fan_off: celsius(85),
                    fan_max: celsius(85),
                },
                "live fan_off 85 °C equals live fan_max 85 °C, matching the disabled-sensor signature",
            ),
            (
                ThermalRejectionReason::LiveFanMaxNotBelowHostWarning {
                    fan_max: celsius(96),
                    host_warning: celsius(96),
                },
                "live fan_max 96 °C is not below the live host warning threshold 96 °C",
            ),
            (
                ThermalRejectionReason::ContradictorySafetyThresholds(
                    SafetyContradiction::HostNotStrictlyIncreasing {
                        lower_field: ThermalField::HostWarning,
                        lower_value: kelvin_c(101),
                        higher_field: ThermalField::HostHigh,
                        higher_value: kelvin_c(101),
                    },
                ),
                "HostWarning 374 K is not strictly below HostHigh 374 K",
            ),
        ];

        for (reason, expected) in cases {
            assert_eq!(reason.to_string(), expected);
        }
    }

    #[test]
    fn safety_contradiction_messages_are_stable() {
        let cases = [
            (
                SafetyContradiction::HostNotStrictlyIncreasing {
                    lower_field: ThermalField::HostWarning,
                    lower_value: kelvin_c(101),
                    higher_field: ThermalField::HostHigh,
                    higher_value: kelvin_c(101),
                },
                "HostWarning 374 K is not strictly below HostHigh 374 K",
            ),
            (
                SafetyContradiction::ReleaseAboveHost {
                    release_field: ThermalField::HostReleaseWarning,
                    release_value: kelvin_c(97),
                    host_field: ThermalField::HostWarning,
                    host_value: kelvin_c(96),
                },
                "HostReleaseWarning 370 K is above HostWarning 369 K",
            ),
        ];

        for (contradiction, expected) in cases {
            assert_eq!(contradiction.to_string(), expected);
        }
    }

    #[test]
    fn safety_contradictions_accepts_strictly_increasing_and_release_at_or_below_host() {
        let boundary = safety([96, 97, 98], [96, 97, 98]);
        assert_eq!(safety_contradictions(&boundary), vec![]);
    }

    #[test]
    fn safety_contradictions_rejects_equal_adjacent_host_values() {
        let broken = safety([96, 96, 98], [90, 90, 90]);
        assert_eq!(
            safety_contradictions(&broken),
            vec![SafetyContradiction::HostNotStrictlyIncreasing {
                lower_field: ThermalField::HostWarning,
                lower_value: kelvin_c(96),
                higher_field: ThermalField::HostHigh,
                higher_value: kelvin_c(96),
            }]
        );
    }

    #[test]
    fn safety_contradictions_rejects_release_above_host_for_each_pair() {
        let broken = safety([96, 101, 105], [97, 95, 100]);
        assert_eq!(
            safety_contradictions(&broken),
            vec![SafetyContradiction::ReleaseAboveHost {
                release_field: ThermalField::HostReleaseWarning,
                release_value: kelvin_c(97),
                host_field: ThermalField::HostWarning,
                host_value: kelvin_c(96),
            }]
        );
    }

    #[test]
    fn safety_contradictions_collects_every_violation_together() {
        let broken = safety([96, 96, 96], [100, 100, 100]);
        assert_eq!(
            safety_contradictions(&broken),
            vec![
                SafetyContradiction::HostNotStrictlyIncreasing {
                    lower_field: ThermalField::HostWarning,
                    lower_value: kelvin_c(96),
                    higher_field: ThermalField::HostHigh,
                    higher_value: kelvin_c(96),
                },
                SafetyContradiction::HostNotStrictlyIncreasing {
                    lower_field: ThermalField::HostHigh,
                    lower_value: kelvin_c(96),
                    higher_field: ThermalField::HostHalt,
                    higher_value: kelvin_c(96),
                },
                SafetyContradiction::ReleaseAboveHost {
                    release_field: ThermalField::HostReleaseWarning,
                    release_value: kelvin_c(100),
                    host_field: ThermalField::HostWarning,
                    host_value: kelvin_c(96),
                },
                SafetyContradiction::ReleaseAboveHost {
                    release_field: ThermalField::HostReleaseHigh,
                    release_value: kelvin_c(100),
                    host_field: ThermalField::HostHigh,
                    host_value: kelvin_c(96),
                },
                SafetyContradiction::ReleaseAboveHost {
                    release_field: ThermalField::HostReleaseHalt,
                    release_value: kelvin_c(100),
                    host_field: ThermalField::HostHalt,
                    host_value: kelvin_c(96),
                },
            ]
        );
    }
}
