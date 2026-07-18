//! Checked thermal units and sensor identifiers.

use std::error::Error;
use std::fmt;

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
