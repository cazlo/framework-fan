//! Strongly typed telemetry values independent of their I/O sources.

use std::error::Error;
use std::fmt;
use std::time::Duration;

/// Fan speed in revolutions per minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rpm(u32);

impl Rpm {
    /// Creates a value from the unsigned telemetry representation.
    #[must_use]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// Returns the raw revolutions-per-minute value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl TryFrom<i64> for Rpm {
    type Error = RpmError;

    fn try_from(value: i64) -> Result<Self, Self::Error> {
        u32::try_from(value)
            .map(Self)
            .map_err(|_| RpmError::OutOfRange { value })
    }
}

impl fmt::Display for Rpm {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} RPM", self.0)
    }
}

/// Failure to convert a signed telemetry value into RPM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpmError {
    /// The input cannot fit in the unsigned 32-bit telemetry representation.
    OutOfRange {
        /// Rejected raw value.
        value: i64,
    },
}

impl fmt::Display for RpmError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfRange { value } => write!(
                formatter,
                "RPM value {value} is outside the unsigned 32-bit range"
            ),
        }
    }
}

impl Error for RpmError {}

/// A monotonic timestamp represented as elapsed time from an injected origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MonotonicTime(Duration);

impl MonotonicTime {
    /// Creates a timestamp from an origin-relative duration.
    #[must_use]
    pub const fn new(value: Duration) -> Self {
        Self(value)
    }

    /// Returns the origin-relative duration.
    #[must_use]
    pub const fn get(self) -> Duration {
        self.0
    }

    /// Calculates elapsed time since an earlier timestamp.
    ///
    /// # Errors
    ///
    /// Returns [`TimeError::WentBackwards`] if `earlier` is after `self`.
    pub fn elapsed_since(self, earlier: Self) -> Result<SampleAge, TimeError> {
        self.0
            .checked_sub(earlier.0)
            .map(SampleAge)
            .ok_or(TimeError::WentBackwards)
    }

    /// Adds a sample age without overflowing [`Duration`].
    ///
    /// # Errors
    ///
    /// Returns [`TimeError::ArithmeticOverflow`] when the result is too large.
    pub fn checked_add(self, age: SampleAge) -> Result<Self, TimeError> {
        self.0
            .checked_add(age.0)
            .map(Self)
            .ok_or(TimeError::ArithmeticOverflow)
    }
}

impl fmt::Display for MonotonicTime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        format_duration(self.0, formatter, "")
    }
}

/// Elapsed time between telemetry sampling and observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SampleAge(Duration);

impl SampleAge {
    /// Creates a sample age.
    #[must_use]
    pub const fn new(value: Duration) -> Self {
        Self(value)
    }

    /// Returns the exact elapsed duration.
    #[must_use]
    pub const fn get(self) -> Duration {
        self.0
    }
}

impl fmt::Display for SampleAge {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        format_duration(self.0, formatter, " old")
    }
}

fn format_duration(
    duration: Duration,
    formatter: &mut fmt::Formatter<'_>,
    suffix: &str,
) -> fmt::Result {
    write!(
        formatter,
        "{}.{:09} s{suffix}",
        duration.as_secs(),
        duration.subsec_nanos()
    )
}

/// Failure to calculate with monotonic timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeError {
    /// A supposedly later timestamp occurred before the earlier timestamp.
    WentBackwards,
    /// Duration arithmetic exceeded the representable range.
    ArithmeticOverflow,
}

impl fmt::Display for TimeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WentBackwards => formatter.write_str("monotonic time moved backwards"),
            Self::ArithmeticOverflow => formatter.write_str("monotonic time arithmetic overflowed"),
        }
    }
}

impl Error for TimeError {}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn rpm_accepts_the_unsigned_wire_range() {
        assert_eq!(Rpm::new(0).get(), 0);
        assert_eq!(Rpm::new(6_800).get(), 6_800);
        assert_eq!(Rpm::new(u32::MAX).get(), u32::MAX);
    }

    #[test]
    fn rpm_checked_conversion_rejects_negative_and_oversized_values() {
        assert_eq!(Rpm::try_from(2_100_i64).map(Rpm::get), Ok(2_100));
        assert_eq!(
            Rpm::try_from(-1_i64),
            Err(RpmError::OutOfRange { value: -1 })
        );

        let oversized = i64::from(u32::MAX) + 1;
        assert_eq!(
            Rpm::try_from(oversized),
            Err(RpmError::OutOfRange { value: oversized })
        );
    }

    #[test]
    fn rpm_values_order_and_display_in_raw_units() {
        assert!(Rpm::new(2_100) < Rpm::new(6_800));
        assert_eq!(Rpm::new(6_800).to_string(), "6800 RPM");
        assert_eq!(
            RpmError::OutOfRange { value: -1 }.to_string(),
            "RPM value -1 is outside the unsigned 32-bit range"
        );
    }

    #[test]
    fn monotonic_time_calculates_sample_age() {
        let sampled_at = MonotonicTime::new(Duration::from_secs(10));
        let observed_at = MonotonicTime::new(Duration::from_millis(11_250));

        let age = observed_at
            .elapsed_since(sampled_at)
            .expect("time moves forward");

        assert_eq!(sampled_at.get(), Duration::from_secs(10));
        assert_eq!(age.get(), Duration::from_millis(1_250));
        assert_eq!(age, SampleAge::new(Duration::from_millis(1_250)));
    }

    #[test]
    fn monotonic_time_rejects_backwards_elapsed_time() {
        let earlier = MonotonicTime::new(Duration::from_secs(10));
        let later = MonotonicTime::new(Duration::from_secs(11));

        assert_eq!(earlier.elapsed_since(later), Err(TimeError::WentBackwards));
    }

    #[test]
    fn monotonic_time_adds_sample_age_without_overflow() {
        let time = MonotonicTime::new(Duration::from_secs(10));
        let age = SampleAge::new(Duration::from_millis(250));

        assert_eq!(
            time.checked_add(age).map(MonotonicTime::get),
            Ok(Duration::from_millis(10_250))
        );
        assert_eq!(
            MonotonicTime::new(Duration::MAX).checked_add(SampleAge::new(Duration::from_nanos(1))),
            Err(TimeError::ArithmeticOverflow)
        );
    }

    #[test]
    fn time_values_order_and_display_without_losing_precision() {
        let earlier = MonotonicTime::new(Duration::from_nanos(10_000_000_001));
        let later = MonotonicTime::new(Duration::from_nanos(10_000_000_002));
        let age = SampleAge::new(Duration::from_nanos(1_250_000_001));

        assert!(earlier < later);
        assert!(SampleAge::new(Duration::ZERO) < age);
        assert_eq!(earlier.to_string(), "10.000000001 s");
        assert_eq!(age.to_string(), "1.250000001 s old");
    }

    #[test]
    fn time_errors_have_stable_messages() {
        assert_eq!(
            TimeError::WentBackwards.to_string(),
            "monotonic time moved backwards"
        );
        assert_eq!(
            TimeError::ArithmeticOverflow.to_string(),
            "monotonic time arithmetic overflowed"
        );
    }
}
