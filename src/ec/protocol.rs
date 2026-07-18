//! Pure codecs for the allowlisted thermal EC commands.

use std::error::Error;
use std::fmt;

use crate::thermal::{Celsius, Kelvin, SensorIndex};

const THERMAL_SET_COMMAND: u32 = 0x0050;
const THERMAL_GET_COMMAND: u32 = 0x0051;
const AUTOMATIC_FAN_CONTROL_COMMAND: u32 = 0x0052;
const THERMAL_COMMAND_VERSION: u32 = 1;
const AUTOMATIC_FAN_CONTROL_VERSION: u32 = 0;
const GET_REQUEST_SIZE: usize = 4;
const CONFIG_SIZE: usize = 32;
const SET_REQUEST_SIZE: usize = GET_REQUEST_SIZE + CONFIG_SIZE;

/// The six host-notification and release thresholds which profile changes
/// must preserve exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThermalSafetyThresholds {
    host: [Kelvin; 3],
    host_release: [Kelvin; 3],
}

impl ThermalSafetyThresholds {
    /// Creates a checked immutable safety-threshold group.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::InvalidTemperature`] when a wire value cannot
    /// be represented by the checked Celsius domain.
    pub fn new(host: [Kelvin; 3], host_release: [Kelvin; 3]) -> Result<Self, ProtocolError> {
        for (value, field) in host.into_iter().zip([
            ThermalField::HostWarning,
            ThermalField::HostHigh,
            ThermalField::HostHalt,
        ]) {
            validate_temperature(value, field)?;
        }
        for (value, field) in host_release.into_iter().zip([
            ThermalField::HostReleaseWarning,
            ThermalField::HostReleaseHigh,
            ThermalField::HostReleaseHalt,
        ]) {
            validate_temperature(value, field)?;
        }

        Ok(Self { host, host_release })
    }

    /// Returns the warning, high, and halt host thresholds.
    #[must_use]
    pub const fn host(&self) -> &[Kelvin; 3] {
        &self.host
    }

    /// Returns the warning, high, and halt release thresholds.
    #[must_use]
    pub const fn host_release(&self) -> &[Kelvin; 3] {
        &self.host_release
    }
}

/// One complete version-1 EC thermal configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThermalConfig {
    safety_thresholds: ThermalSafetyThresholds,
    fan_off: Kelvin,
    fan_max: Kelvin,
}

impl ThermalConfig {
    /// Creates a checked complete configuration.
    ///
    /// This codec-level constructor checks representability only. Fan endpoint
    /// ordering and platform policy bounds belong to the transaction layer.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::InvalidTemperature`] when a wire value cannot
    /// be represented by the checked Celsius domain.
    pub fn new(
        safety_thresholds: ThermalSafetyThresholds,
        fan_off: Kelvin,
        fan_max: Kelvin,
    ) -> Result<Self, ProtocolError> {
        validate_temperature(fan_off, ThermalField::FanOff)?;
        validate_temperature(fan_max, ThermalField::FanMax)?;
        Ok(Self {
            safety_thresholds,
            fan_off,
            fan_max,
        })
    }

    /// Returns the thresholds which profile application must not modify.
    #[must_use]
    pub const fn safety_thresholds(&self) -> &ThermalSafetyThresholds {
        &self.safety_thresholds
    }

    /// Returns the temperature below which active cooling is unnecessary.
    #[must_use]
    pub const fn fan_off(&self) -> Kelvin {
        self.fan_off
    }

    /// Returns the temperature at which maximum active cooling is requested.
    #[must_use]
    pub const fn fan_max(&self) -> Kelvin {
        self.fan_max
    }

    /// Serializes the exact version-1 GET response payload.
    #[must_use]
    pub fn encode_get_response(self) -> [u8; CONFIG_SIZE] {
        let values = [
            self.safety_thresholds.host[0],
            self.safety_thresholds.host[1],
            self.safety_thresholds.host[2],
            self.safety_thresholds.host_release[0],
            self.safety_thresholds.host_release[1],
            self.safety_thresholds.host_release[2],
            self.fan_off,
            self.fan_max,
        ];
        let mut bytes = [0; CONFIG_SIZE];
        for (chunk, value) in bytes.chunks_exact_mut(size_of::<u32>()).zip(values) {
            chunk.copy_from_slice(&value.get().to_le_bytes());
        }
        bytes
    }

    /// Parses the exact version-1 GET response payload.
    ///
    /// # Errors
    ///
    /// Returns a structured error for any non-exact length or temperature that
    /// cannot enter the checked domain.
    pub fn decode_get_response(bytes: &[u8]) -> Result<Self, ProtocolError> {
        require_length(bytes, CONFIG_SIZE)?;
        let values: [Kelvin; 8] =
            std::array::from_fn(|index| Kelvin::new(read_u32(bytes, index * 4)));
        let safety = ThermalSafetyThresholds::new(
            [values[0], values[1], values[2]],
            [values[3], values[4], values[5]],
        )?;
        Self::new(safety, values[6], values[7])
    }
}

/// A typed version-1 thermal GET envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThermalGetRequest {
    payload: [u8; GET_REQUEST_SIZE],
}

impl ThermalGetRequest {
    /// Creates a GET request for a validated supported sensor.
    #[must_use]
    pub fn new(sensor: SensorIndex) -> Self {
        Self {
            payload: sensor.get().to_le_bytes(),
        }
    }

    /// Parses a GET request for deterministic transport fakes.
    ///
    /// # Errors
    ///
    /// Returns a structured error for a non-exact length or unsupported sensor.
    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        require_length(bytes, GET_REQUEST_SIZE)?;
        let sensor = decode_sensor(read_u32(bytes, 0))?;
        Ok(Self::new(sensor))
    }

    /// Official EC command identifier.
    #[must_use]
    pub const fn command_id(&self) -> u32 {
        THERMAL_GET_COMMAND
    }

    /// Official EC command version.
    #[must_use]
    pub const fn command_version(&self) -> u32 {
        THERMAL_COMMAND_VERSION
    }

    /// Exact request payload.
    #[must_use]
    pub const fn payload(&self) -> &[u8; GET_REQUEST_SIZE] {
        &self.payload
    }

    /// Exact expected response capacity.
    #[must_use]
    pub const fn response_capacity(&self) -> usize {
        CONFIG_SIZE
    }
}

/// A typed version-1 thermal SET envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThermalSetRequest {
    payload: [u8; SET_REQUEST_SIZE],
}

impl ThermalSetRequest {
    /// Creates a SET request carrying one complete checked configuration.
    #[must_use]
    pub fn new(sensor: SensorIndex, config: &ThermalConfig) -> Self {
        let mut payload = [0; SET_REQUEST_SIZE];
        payload[..GET_REQUEST_SIZE].copy_from_slice(&sensor.get().to_le_bytes());
        payload[GET_REQUEST_SIZE..].copy_from_slice(&config.encode_get_response());
        Self { payload }
    }

    /// Parses a SET request for deterministic transport fakes.
    ///
    /// # Errors
    ///
    /// Returns a structured error for a non-exact length, unsupported sensor,
    /// or malformed configuration.
    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        require_length(bytes, SET_REQUEST_SIZE)?;
        let sensor = decode_sensor(read_u32(bytes, 0))?;
        let config = ThermalConfig::decode_get_response(&bytes[GET_REQUEST_SIZE..])?;
        Ok(Self::new(sensor, &config))
    }

    /// Official EC command identifier.
    #[must_use]
    pub const fn command_id(&self) -> u32 {
        THERMAL_SET_COMMAND
    }

    /// Official EC command version.
    #[must_use]
    pub const fn command_version(&self) -> u32 {
        THERMAL_COMMAND_VERSION
    }

    /// Exact request payload.
    #[must_use]
    pub const fn payload(&self) -> &[u8; SET_REQUEST_SIZE] {
        &self.payload
    }

    /// Exact expected response capacity.
    #[must_use]
    pub const fn response_capacity(&self) -> usize {
        0
    }
}

/// A typed version-0 request enabling automatic control for all fans.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AutomaticFanControlRequest;

impl AutomaticFanControlRequest {
    /// Creates the empty version-0 automatic-control request.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Official EC command identifier.
    #[must_use]
    pub const fn command_id(&self) -> u32 {
        AUTOMATIC_FAN_CONTROL_COMMAND
    }

    /// Official all-fan command version.
    #[must_use]
    pub const fn command_version(&self) -> u32 {
        AUTOMATIC_FAN_CONTROL_VERSION
    }

    /// Exact empty request payload.
    #[must_use]
    pub const fn payload(&self) -> &[u8; 0] {
        &[]
    }

    /// Exact expected response capacity.
    #[must_use]
    pub const fn response_capacity(&self) -> usize {
        0
    }
}

/// A named thermal field used in malformed-response diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThermalField {
    /// Host warning threshold.
    HostWarning,
    /// Host high threshold.
    HostHigh,
    /// Host halt threshold.
    HostHalt,
    /// Host warning release threshold.
    HostReleaseWarning,
    /// Host high release threshold.
    HostReleaseHigh,
    /// Host halt release threshold.
    HostReleaseHalt,
    /// Fan-off endpoint.
    FanOff,
    /// Fan-maximum endpoint.
    FanMax,
}

/// Failure to parse or size a thermal protocol payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolError {
    /// A request or response did not have its exact ABI length.
    InvalidLength {
        /// Required byte count.
        expected: usize,
        /// Supplied byte count.
        actual: usize,
    },
    /// A decoded sensor is outside the explicitly supported platform range.
    InvalidSensorIndex {
        /// Rejected wire value.
        value: u32,
        /// Highest supported sensor value.
        maximum: u32,
    },
    /// A decoded Kelvin value cannot enter the checked Celsius domain.
    InvalidTemperature {
        /// Field containing the invalid value.
        field: ThermalField,
        /// Rejected wire value.
        kelvin: u32,
    },
    /// A caller-provided byte count cannot fit in an EC header's `u32` size.
    SizeOverflow {
        /// Rejected native byte count.
        size: usize,
    },
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl Error for ProtocolError {}

/// Every result code documented by the pinned Framework EC source, plus an
/// unknown form which preserves the complete transport value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EcResult {
    /// Command succeeded.
    Success,
    /// Command is not implemented.
    InvalidCommand,
    /// Unspecified EC error.
    Error,
    /// A parameter is invalid.
    InvalidParameter,
    /// Operation was denied.
    AccessDenied,
    /// EC response is invalid.
    InvalidResponse,
    /// Command version is invalid.
    InvalidVersion,
    /// Checksum is invalid.
    InvalidChecksum,
    /// Command was accepted and remains in progress.
    InProgress,
    /// No response is available.
    Unavailable,
    /// Operation timed out.
    Timeout,
    /// EC table or data overflowed.
    Overflow,
    /// Header contains invalid data.
    InvalidHeader,
    /// Request was truncated.
    RequestTruncated,
    /// Response exceeds available space.
    ResponseTooBig,
    /// Communications bus failed.
    BusError,
    /// EC is currently too busy.
    Busy,
    /// Header version is invalid.
    InvalidHeaderVersion,
    /// Header CRC is invalid.
    InvalidHeaderCrc,
    /// Data CRC is invalid.
    InvalidDataCrc,
    /// EC cannot resend the response.
    DuplicateUnavailable,
    /// A result not documented by the pinned source.
    Unknown(u32),
}

impl EcResult {
    /// Decodes a raw EC result without losing unknown values.
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        match raw {
            0 => Self::Success,
            1 => Self::InvalidCommand,
            2 => Self::Error,
            3 => Self::InvalidParameter,
            4 => Self::AccessDenied,
            5 => Self::InvalidResponse,
            6 => Self::InvalidVersion,
            7 => Self::InvalidChecksum,
            8 => Self::InProgress,
            9 => Self::Unavailable,
            10 => Self::Timeout,
            11 => Self::Overflow,
            12 => Self::InvalidHeader,
            13 => Self::RequestTruncated,
            14 => Self::ResponseTooBig,
            15 => Self::BusError,
            16 => Self::Busy,
            17 => Self::InvalidHeaderVersion,
            18 => Self::InvalidHeaderCrc,
            19 => Self::InvalidDataCrc,
            20 => Self::DuplicateUnavailable,
            _ => Self::Unknown(raw),
        }
    }

    /// Returns the exact raw value.
    #[must_use]
    pub const fn raw(self) -> u32 {
        match self {
            Self::Success => 0,
            Self::InvalidCommand => 1,
            Self::Error => 2,
            Self::InvalidParameter => 3,
            Self::AccessDenied => 4,
            Self::InvalidResponse => 5,
            Self::InvalidVersion => 6,
            Self::InvalidChecksum => 7,
            Self::InProgress => 8,
            Self::Unavailable => 9,
            Self::Timeout => 10,
            Self::Overflow => 11,
            Self::InvalidHeader => 12,
            Self::RequestTruncated => 13,
            Self::ResponseTooBig => 14,
            Self::BusError => 15,
            Self::Busy => 16,
            Self::InvalidHeaderVersion => 17,
            Self::InvalidHeaderCrc => 18,
            Self::InvalidDataCrc => 19,
            Self::DuplicateUnavailable => 20,
            Self::Unknown(raw) => raw,
        }
    }
}

/// A non-success EC command result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EcFailure {
    /// Decoded result, including an unknown value when applicable.
    pub result: EcResult,
}

impl fmt::Display for EcFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "EC command failed with result {:?}", self.result)
    }
}

impl Error for EcFailure {}

/// Separates successful command completion from every structured EC failure.
///
/// # Errors
///
/// Returns [`EcFailure`] for every value other than `EC_RES_SUCCESS`.
pub const fn decode_ec_result(raw: u32) -> Result<(), EcFailure> {
    let result = EcResult::from_raw(raw);
    if matches!(result, EcResult::Success) {
        Ok(())
    } else {
        Err(EcFailure { result })
    }
}

fn validate_temperature(value: Kelvin, field: ThermalField) -> Result<(), ProtocolError> {
    Celsius::try_from(value)
        .map(|_| ())
        .map_err(|_| ProtocolError::InvalidTemperature {
            field,
            kelvin: value.get(),
        })
}

fn decode_sensor(value: u32) -> Result<SensorIndex, ProtocolError> {
    SensorIndex::new(value).map_err(|_| ProtocolError::InvalidSensorIndex {
        value,
        maximum: SensorIndex::MAX_SUPPORTED,
    })
}

fn require_length(bytes: &[u8], expected: usize) -> Result<(), ProtocolError> {
    if bytes.len() == expected {
        Ok(())
    } else {
        Err(ProtocolError::InvalidLength {
            expected,
            actual: bytes.len(),
        })
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    let mut field = [0; size_of::<u32>()];
    field.copy_from_slice(&bytes[offset..offset + size_of::<u32>()]);
    u32::from_le_bytes(field)
}

/// Converts a caller-provided payload size into the EC header representation.
///
/// This is sizing validation only; it does not construct or expose a raw
/// command operation.
///
/// # Errors
///
/// Returns [`ProtocolError::SizeOverflow`] if the native size exceeds `u32`.
pub fn checked_wire_size(size: usize) -> Result<u32, ProtocolError> {
    u32::try_from(size).map_err(|_| ProtocolError::SizeOverflow { size })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thermal::{Celsius, Kelvin, SensorIndex};

    const HOST: [u32; 3] = [343, 353, 363];
    const RELEASE: [u32; 3] = [338, 348, 358];

    fn kelvin(values: [u32; 3]) -> [Kelvin; 3] {
        values.map(Kelvin::new)
    }

    fn config(fan_off: u32, fan_max: u32) -> ThermalConfig {
        let safety = ThermalSafetyThresholds::new(kelvin(HOST), kelvin(RELEASE))
            .expect("fixture safety thresholds are valid");
        ThermalConfig::new(safety, Kelvin::new(fan_off), Kelvin::new(fan_max))
            .expect("fixture fan thresholds are valid")
    }

    #[test]
    fn typed_envelopes_have_the_official_ids_versions_and_sizes() {
        let sensor = SensorIndex::new(3).unwrap();
        let thermal = config(328, 358);

        let get = ThermalGetRequest::new(sensor);
        assert_eq!(get.command_id(), 0x0051);
        assert_eq!(get.command_version(), 1);
        assert_eq!(get.response_capacity(), 32);

        let set = ThermalSetRequest::new(sensor, &thermal);
        assert_eq!(set.command_id(), 0x0050);
        assert_eq!(set.command_version(), 1);
        assert_eq!(set.response_capacity(), 0);

        let automatic = AutomaticFanControlRequest::new();
        assert_eq!(automatic.command_id(), 0x0052);
        assert_eq!(automatic.command_version(), 0);
        assert_eq!(automatic.response_capacity(), 0);
        assert!(automatic.payload().is_empty());
    }

    #[test]
    fn get_sensor_three_is_exactly_one_little_endian_u32() {
        let request = ThermalGetRequest::new(SensorIndex::new(3).unwrap());

        assert_eq!(request.payload(), &[0x03, 0x00, 0x00, 0x00]);
        assert_eq!(request.payload().len(), 4);
        assert_eq!(ThermalGetRequest::decode(request.payload()), Ok(request));
    }

    #[test]
    fn get_response_is_exactly_eight_little_endian_u32_values() {
        let expected = config(328, 358);
        let bytes = [
            0x57, 0x01, 0x00, 0x00, // host warning: 343 K
            0x61, 0x01, 0x00, 0x00, // host high: 353 K
            0x6b, 0x01, 0x00, 0x00, // host halt: 363 K
            0x52, 0x01, 0x00, 0x00, // warning release: 338 K
            0x5c, 0x01, 0x00, 0x00, // high release: 348 K
            0x66, 0x01, 0x00, 0x00, // halt release: 358 K
            0x48, 0x01, 0x00, 0x00, // fan off: 328 K / 55 C
            0x66, 0x01, 0x00, 0x00, // fan max: 358 K / 85 C
        ];

        assert_eq!(ThermalConfig::decode_get_response(&bytes), Ok(expected));
        assert_eq!(expected.encode_get_response(), bytes);
        assert_eq!(bytes.len(), 32);
        assert_eq!(&bytes[24..28], &[0x48, 0x01, 0x00, 0x00]);
        assert_eq!(&bytes[28..32], &[0x66, 0x01, 0x00, 0x00]);
    }

    #[test]
    fn set_sensor_three_is_exactly_nine_little_endian_u32_values() {
        let thermal = config(328, 358);
        let request = ThermalSetRequest::new(SensorIndex::new(3).unwrap(), &thermal);
        let expected = [
            0x03, 0x00, 0x00, 0x00, // sensor 3
            0x57, 0x01, 0x00, 0x00, 0x61, 0x01, 0x00, 0x00, 0x6b, 0x01, 0x00, 0x00, 0x52, 0x01,
            0x00, 0x00, 0x5c, 0x01, 0x00, 0x00, 0x66, 0x01, 0x00, 0x00, 0x48, 0x01, 0x00, 0x00,
            0x66, 0x01, 0x00, 0x00,
        ];

        assert_eq!(request.payload(), &expected);
        assert_eq!(request.payload().len(), 36);
        assert_eq!(ThermalSetRequest::decode(request.payload()), Ok(request));
    }

    #[test]
    fn get_response_rejects_every_truncated_length_and_oversized_lengths() {
        let bytes = config(328, 358).encode_get_response();

        for length in 0..bytes.len() {
            assert_eq!(
                ThermalConfig::decode_get_response(&bytes[..length]),
                Err(ProtocolError::InvalidLength {
                    expected: 32,
                    actual: length,
                })
            );
        }

        for extra in [1, 4, 32] {
            let oversized = [bytes.as_slice(), &vec![0; extra]].concat();
            assert_eq!(
                ThermalConfig::decode_get_response(&oversized),
                Err(ProtocolError::InvalidLength {
                    expected: 32,
                    actual: 32 + extra,
                })
            );
        }
    }

    #[test]
    fn request_decoders_reject_wrong_lengths_and_invalid_sensor_indexes() {
        for bytes in [&[][..], &[3, 0, 0][..], &[3, 0, 0, 0, 0][..]] {
            assert!(matches!(
                ThermalGetRequest::decode(bytes),
                Err(ProtocolError::InvalidLength { expected: 4, .. })
            ));
        }

        assert_eq!(
            ThermalGetRequest::decode(&4_u32.to_le_bytes()),
            Err(ProtocolError::InvalidSensorIndex {
                value: 4,
                maximum: 3,
            })
        );

        let mut invalid_set =
            ThermalSetRequest::new(SensorIndex::new(3).unwrap(), &config(328, 358))
                .payload()
                .to_vec();
        invalid_set[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            ThermalSetRequest::decode(&invalid_set),
            Err(ProtocolError::InvalidSensorIndex {
                value: u32::MAX,
                maximum: 3,
            })
        );
        assert!(matches!(
            ThermalSetRequest::decode(&invalid_set[..35]),
            Err(ProtocolError::InvalidLength {
                expected: 36,
                actual: 35
            })
        ));
    }

    #[test]
    fn response_rejects_kelvin_that_cannot_convert_to_celsius() {
        let mut bytes = config(328, 358).encode_get_response();
        bytes[8..12].copy_from_slice(&u32::MAX.to_le_bytes());

        assert_eq!(
            ThermalConfig::decode_get_response(&bytes),
            Err(ProtocolError::InvalidTemperature {
                field: ThermalField::HostHalt,
                kelvin: u32::MAX,
            })
        );
    }

    #[test]
    fn checked_wire_size_rejects_caller_size_overflow() {
        assert_eq!(checked_wire_size(32), Ok(32));
        assert_eq!(
            checked_wire_size(usize::MAX),
            Err(ProtocolError::SizeOverflow { size: usize::MAX })
        );
    }

    #[test]
    fn structured_errors_have_diagnostic_messages() {
        assert_eq!(
            ProtocolError::InvalidLength {
                expected: 32,
                actual: 31,
            }
            .to_string(),
            "InvalidLength { expected: 32, actual: 31 }"
        );
        assert_eq!(
            EcFailure {
                result: EcResult::AccessDenied,
            }
            .to_string(),
            "EC command failed with result AccessDenied"
        );
    }

    #[test]
    fn documented_ec_results_decode_and_unknown_values_are_preserved() {
        let documented = [
            (0, EcResult::Success),
            (1, EcResult::InvalidCommand),
            (2, EcResult::Error),
            (3, EcResult::InvalidParameter),
            (4, EcResult::AccessDenied),
            (5, EcResult::InvalidResponse),
            (6, EcResult::InvalidVersion),
            (7, EcResult::InvalidChecksum),
            (8, EcResult::InProgress),
            (9, EcResult::Unavailable),
            (10, EcResult::Timeout),
            (11, EcResult::Overflow),
            (12, EcResult::InvalidHeader),
            (13, EcResult::RequestTruncated),
            (14, EcResult::ResponseTooBig),
            (15, EcResult::BusError),
            (16, EcResult::Busy),
            (17, EcResult::InvalidHeaderVersion),
            (18, EcResult::InvalidHeaderCrc),
            (19, EcResult::InvalidDataCrc),
            (20, EcResult::DuplicateUnavailable),
        ];

        for (raw, expected) in documented {
            let decoded = EcResult::from_raw(raw);
            assert_eq!(decoded, expected);
            assert_eq!(decoded.raw(), raw);
            if raw == 0 {
                assert_eq!(decode_ec_result(raw), Ok(()));
            } else {
                assert_eq!(decode_ec_result(raw), Err(EcFailure { result: expected }));
            }
        }

        for raw in [21, u32::from(u16::MAX), u32::MAX] {
            assert_eq!(EcResult::from_raw(raw), EcResult::Unknown(raw));
            assert_eq!(EcResult::from_raw(raw).raw(), raw);
            assert_eq!(
                decode_ec_result(raw),
                Err(EcFailure {
                    result: EcResult::Unknown(raw),
                })
            );
        }
    }

    #[test]
    fn safety_thresholds_are_a_distinct_immutable_named_group() {
        let safety = ThermalSafetyThresholds::new(kelvin(HOST), kelvin(RELEASE)).unwrap();
        let thermal = ThermalConfig::new(safety, Kelvin::new(328), Kelvin::new(358)).unwrap();

        assert_eq!(thermal.safety_thresholds(), &safety);
        assert_eq!(safety.host(), &kelvin(HOST));
        assert_eq!(safety.host_release(), &kelvin(RELEASE));
        assert_eq!(thermal.fan_off(), Kelvin::new(328));
        assert_eq!(thermal.fan_max(), Kelvin::new(358));
    }

    #[test]
    fn generated_valid_configurations_round_trip_deterministically() {
        let mut state = 0x4d59_5df4_d0f3_3173_u64;

        for _ in 0..2_048 {
            let mut next_kelvin = || {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let celsius = i32::try_from(state % 1_001).unwrap() - 273;
                Kelvin::from(Celsius::new(celsius).unwrap())
            };
            let host = [next_kelvin(), next_kelvin(), next_kelvin()];
            let release = [next_kelvin(), next_kelvin(), next_kelvin()];
            let fan_off = next_kelvin();
            let fan_max = next_kelvin();
            let safety = ThermalSafetyThresholds::new(host, release).unwrap();
            let expected = ThermalConfig::new(safety, fan_off, fan_max).unwrap();

            let response = expected.encode_get_response();
            assert_eq!(ThermalConfig::decode_get_response(&response), Ok(expected));

            let sensor = SensorIndex::new((state % 4) as u32).unwrap();
            let set = ThermalSetRequest::new(sensor, &expected);
            assert_eq!(ThermalSetRequest::decode(set.payload()), Ok(set));
        }
    }
}
