//! Checked CPU utilization values and, later, `/proc/stat` parsing.

use std::error::Error;
use std::fmt;

/// A finite package or per-core CPU utilization percentage in `[0, 100]`.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct CpuUtilization(f64);

impl CpuUtilization {
    /// Creates a checked utilization percentage.
    ///
    /// Negative zero is canonicalized to positive zero so display and hashing
    /// layers do not preserve a meaningless sign.
    ///
    /// # Errors
    ///
    /// Returns [`CpuUtilizationError::NonFinite`] for NaN or infinity and
    /// [`CpuUtilizationError::OutOfRange`] outside 0–100% inclusive.
    pub fn new(value: f64) -> Result<Self, CpuUtilizationError> {
        if !value.is_finite() {
            return Err(CpuUtilizationError::NonFinite);
        }
        if !(0.0..=100.0).contains(&value) {
            return Err(CpuUtilizationError::OutOfRange);
        }

        let canonical = if value == 0.0 { 0.0 } else { value };
        Ok(Self(canonical))
    }

    /// Returns the calculation value without display rounding.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl fmt::Display for CpuUtilization {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}%", self.0)
    }
}

/// Failure to construct a CPU utilization percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuUtilizationError {
    /// The input was NaN or positive/negative infinity.
    NonFinite,
    /// The finite input was below 0% or above 100%.
    OutOfRange,
}

impl fmt::Display for CpuUtilizationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFinite => formatter.write_str("CPU utilization must be finite"),
            Self::OutOfRange => formatter.write_str("CPU utilization must be between 0% and 100%"),
        }
    }
}

impl Error for CpuUtilizationError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utilization_accepts_and_orders_finite_percentages() {
        let idle = CpuUtilization::new(0.0).expect("zero is valid");
        let busy = CpuUtilization::new(20.25).expect("fractional values are valid");
        let saturated = CpuUtilization::new(100.0).expect("100 percent is valid");

        assert_eq!(idle.get().to_bits(), 0.0_f64.to_bits());
        assert_eq!(busy.get().to_bits(), 20.25_f64.to_bits());
        assert_eq!(saturated.get().to_bits(), 100.0_f64.to_bits());
        assert!(idle < busy);
        assert!(busy < saturated);
    }

    #[test]
    fn utilization_canonicalizes_negative_zero() {
        let utilization = CpuUtilization::new(-0.0).expect("negative zero is zero");

        assert!(utilization.get().is_sign_positive());
    }

    #[test]
    fn utilization_rejects_non_finite_values() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                CpuUtilization::new(value),
                Err(CpuUtilizationError::NonFinite)
            );
        }
    }

    #[test]
    fn utilization_rejects_values_outside_percent_bounds() {
        let immediately_above_100 = f64::from_bits(100.0_f64.to_bits() + 1);

        for value in [-f64::EPSILON, immediately_above_100] {
            assert_eq!(
                CpuUtilization::new(value),
                Err(CpuUtilizationError::OutOfRange)
            );
        }
    }

    #[test]
    fn utilization_display_is_separate_from_its_calculation_value() {
        let utilization = CpuUtilization::new(20.25).unwrap();

        assert_eq!(utilization.to_string(), "20.25%");
        assert_eq!(utilization.get().to_bits(), 20.25_f64.to_bits());
    }

    #[test]
    fn utilization_errors_have_stable_messages() {
        assert_eq!(
            CpuUtilizationError::NonFinite.to_string(),
            "CPU utilization must be finite"
        );
        assert_eq!(
            CpuUtilizationError::OutOfRange.to_string(),
            "CPU utilization must be between 0% and 100%"
        );
    }
}
