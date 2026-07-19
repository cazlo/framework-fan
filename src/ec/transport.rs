use std::error::Error;
use std::fmt;

use super::protocol::{
    AutomaticFanControlRequest, EcFailure, ProtocolError, ThermalConfig, ThermalGetRequest,
    ThermalSetRequest,
};
use crate::thermal::SensorIndex;

/// A stable description of the syscall operation which failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyscallOperation {
    /// Opening the EC device failed.
    Open,
    /// Submitting a command to the EC driver failed.
    Command,
    /// Closing the EC device failed.
    Close,
}

/// Stable category for operating-system failures at the device boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyscallFailureCategory {
    /// The configured EC device does not exist.
    MissingDevice,
    /// The process lacks permission to use the EC device.
    PermissionDenied,
    /// Any other operating-system failure.
    Other,
}

/// A transport syscall failure which preserves an OS error code when present.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyscallFailure {
    /// Operation which failed.
    pub operation: SyscallOperation,
    /// Raw platform error code, if one was supplied.
    pub raw_os_error: Option<i32>,
}

impl SyscallFailure {
    /// Classifies Linux's stable `ENOENT`, `EPERM`, and `EACCES` values without
    /// hiding the original OS error number.
    #[must_use]
    pub const fn category(self) -> SyscallFailureCategory {
        match self.raw_os_error {
            Some(2) => SyscallFailureCategory::MissingDevice,
            Some(1 | 13) => SyscallFailureCategory::PermissionDenied,
            Some(_) | None => SyscallFailureCategory::Other,
        }
    }
}

/// A contradiction detected immediately around the ioctl boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportResponseError {
    /// The request cannot be represented by the ABI's `u32` outsize field.
    RequestLengthTooLarge { length: usize },
    /// The response capacity cannot be represented by the ABI's `u32` insize.
    ResponseCapacityTooLarge { capacity: usize },
    /// Header and shared-buffer sizing overflowed before allocation.
    StorageSizeOverflow,
    /// A syscall seam returned a negative count without an OS error.
    NegativeSyscallReturn { returned: isize },
    /// The driver claimed more response bytes than the advertised capacity.
    ResponseLengthExceedsCapacity { returned: usize, capacity: usize },
}

impl fmt::Display for TransportResponseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl Error for TransportResponseError {}

/// A failure visible through the restricted thermal EC interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EcError {
    /// The operating-system transport failed.
    Syscall(SyscallFailure),
    /// The EC completed the command with a non-success result.
    Controller(EcFailure),
    /// The kernel boundary returned a contradictory response description.
    TransportResponse(TransportResponseError),
    /// The response bytes do not form the exact typed thermal response.
    MalformedResponse(ProtocolError),
}

impl fmt::Display for EcError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl Error for EcError {}

/// Restricted thermal operations available to library services.
pub trait ThermalEc {
    /// Reads one complete thermal configuration.
    ///
    /// # Errors
    ///
    /// Returns a typed syscall, controller-result, or malformed-response error.
    fn get_thermal_config(&mut self, sensor: SensorIndex) -> Result<ThermalConfig, EcError>;

    /// Replaces one complete thermal configuration.
    ///
    /// # Errors
    ///
    /// Returns a typed syscall, controller-result, or malformed-response error.
    fn set_thermal_config(
        &mut self,
        sensor: SensorIndex,
        config: &ThermalConfig,
    ) -> Result<(), EcError>;

    /// Returns all fans to EC-managed automatic control.
    ///
    /// # Errors
    ///
    /// Returns a typed syscall, controller-result, or malformed-response error.
    fn enable_automatic_fan_control(&mut self) -> Result<(), EcError>;
}

/// Read-only thermal capability used by inspection services.
///
/// This trait intentionally contains only GET. Status code receives this
/// capability and therefore cannot name or invoke SET or automatic fan control.
pub trait ThermalReadEc {
    /// Reads one complete thermal configuration.
    ///
    /// # Errors
    ///
    /// Returns a typed syscall, controller-result, or malformed-response error.
    fn get_thermal_config(&mut self, sensor: SensorIndex) -> Result<ThermalConfig, EcError>;
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct EcCommand<'a> {
    pub(super) version: u32,
    pub(super) command_id: u32,
    pub(super) request: &'a [u8],
    pub(super) response_capacity: usize,
}

impl<'a> EcCommand<'a> {
    const fn new(
        version: u32,
        command_id: u32,
        request: &'a [u8],
        response_capacity: usize,
    ) -> Self {
        Self {
            version,
            command_id,
            request,
            response_capacity,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransportError {
    Syscall(SyscallFailure),
    Controller(EcFailure),
    TransportResponse(TransportResponseError),
}

pub(crate) trait EcTransport {
    fn execute(&mut self, command: EcCommand<'_>) -> Result<Vec<u8>, TransportError>;
}

impl<T: EcTransport + ?Sized> EcTransport for &mut T {
    fn execute(&mut self, command: EcCommand<'_>) -> Result<Vec<u8>, TransportError> {
        (**self).execute(command)
    }
}

/// An owned, exact command envelope used by deterministic journals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommandRecord {
    pub(super) version: u32,
    pub(super) command_id: u32,
    pub(super) request: Vec<u8>,
    pub(super) response_capacity: usize,
}

impl CommandRecord {
    pub(crate) fn new(
        version: u32,
        command_id: u32,
        request: Vec<u8>,
        response_capacity: usize,
    ) -> Self {
        Self {
            version,
            command_id,
            request,
            response_capacity,
        }
    }

    #[cfg(test)]
    pub(crate) const fn command_id(&self) -> u32 {
        self.command_id
    }
}

impl From<EcCommand<'_>> for CommandRecord {
    fn from(command: EcCommand<'_>) -> Self {
        Self::new(
            command.version,
            command.command_id,
            command.request.to_vec(),
            command.response_capacity,
        )
    }
}

pub(crate) struct TransportThermalEc<'a, T> {
    transport: &'a mut T,
}

impl<'a, T> TransportThermalEc<'a, T> {
    pub(crate) const fn new(transport: &'a mut T) -> Self {
        Self { transport }
    }
}

impl<T: EcTransport> ThermalEc for TransportThermalEc<'_, T> {
    fn get_thermal_config(&mut self, sensor: SensorIndex) -> Result<ThermalConfig, EcError> {
        get_thermal_config(self.transport, sensor)
    }

    fn set_thermal_config(
        &mut self,
        sensor: SensorIndex,
        config: &ThermalConfig,
    ) -> Result<(), EcError> {
        set_thermal_config(self.transport, sensor, config)
    }

    fn enable_automatic_fan_control(&mut self) -> Result<(), EcError> {
        enable_automatic_fan_control(self.transport)
    }
}

/// Adapter which owns only a GET-capable view of an underlying transport.
pub(crate) struct TransportThermalReadEc<T> {
    transport: T,
}

impl<T> TransportThermalReadEc<T> {
    pub(crate) const fn new(transport: T) -> Self {
        Self { transport }
    }
}

impl<T: EcTransport> ThermalReadEc for TransportThermalReadEc<T> {
    fn get_thermal_config(&mut self, sensor: SensorIndex) -> Result<ThermalConfig, EcError> {
        get_thermal_config(&mut self.transport, sensor)
    }
}

/// Adapter which owns a complete write-capable view of an underlying
/// transport, unlike [`TransportThermalEc`] which only ever borrows one.
///
/// Slice 2.8's production mutating-command wiring
/// ([`crate::ec::open_default_thermal_writer`]) needs a function that
/// constructs a transport locally and returns `impl ThermalEc` to its
/// caller; a borrowing adapter cannot outlive that local variable, so this
/// type exists for exactly the same reason [`TransportThermalReadEc`] is
/// already owned rather than borrowing. Every fake-backed test in this crate
/// continues to use the borrowing [`TransportThermalEc`], which this type
/// does not replace.
///
/// `#[cfg(not(test))]`: this type has exactly one caller
/// ([`crate::ec::linux::open_default_thermal_writer`]), itself absent from
/// unit-test builds like every other production device-opening constructor
/// in this crate (`LinuxStatusHost`, `open_default_thermal_reader`,
/// `LinuxTransactionHost`); gating the adapter the same way keeps it from
/// being reported as genuinely dead code under the ordinary test
/// configuration, where nothing else has any reason to construct it.
#[cfg(not(test))]
pub(crate) struct OwnedThermalEc<T> {
    transport: T,
}

#[cfg(not(test))]
impl<T> OwnedThermalEc<T> {
    pub(crate) const fn new(transport: T) -> Self {
        Self { transport }
    }
}

#[cfg(not(test))]
impl<T: EcTransport> ThermalEc for OwnedThermalEc<T> {
    fn get_thermal_config(&mut self, sensor: SensorIndex) -> Result<ThermalConfig, EcError> {
        get_thermal_config(&mut self.transport, sensor)
    }

    fn set_thermal_config(
        &mut self,
        sensor: SensorIndex,
        config: &ThermalConfig,
    ) -> Result<(), EcError> {
        set_thermal_config(&mut self.transport, sensor, config)
    }

    fn enable_automatic_fan_control(&mut self) -> Result<(), EcError> {
        enable_automatic_fan_control(&mut self.transport)
    }
}

fn get_thermal_config(
    transport: &mut impl EcTransport,
    sensor: SensorIndex,
) -> Result<ThermalConfig, EcError> {
    let request = ThermalGetRequest::new(sensor);
    let response = transport
        .execute(EcCommand::new(
            request.command_version(),
            request.command_id(),
            request.payload(),
            request.response_capacity(),
        ))
        .map_err(map_transport_error)?;
    ThermalConfig::decode_get_response(&response).map_err(EcError::MalformedResponse)
}

fn set_thermal_config(
    transport: &mut impl EcTransport,
    sensor: SensorIndex,
    config: &ThermalConfig,
) -> Result<(), EcError> {
    let request = ThermalSetRequest::new(sensor, config);
    let response = transport
        .execute(EcCommand::new(
            request.command_version(),
            request.command_id(),
            request.payload(),
            request.response_capacity(),
        ))
        .map_err(map_transport_error)?;
    require_empty_response(&response)
}

fn enable_automatic_fan_control(transport: &mut impl EcTransport) -> Result<(), EcError> {
    let request = AutomaticFanControlRequest::new();
    let response = transport
        .execute(EcCommand::new(
            request.command_version(),
            request.command_id(),
            request.payload(),
            request.response_capacity(),
        ))
        .map_err(map_transport_error)?;
    require_empty_response(&response)
}

const fn map_transport_error(error: TransportError) -> EcError {
    match error {
        TransportError::Syscall(error) => EcError::Syscall(error),
        TransportError::Controller(error) => EcError::Controller(error),
        TransportError::TransportResponse(error) => EcError::TransportResponse(error),
    }
}

fn require_empty_response(response: &[u8]) -> Result<(), EcError> {
    if response.is_empty() {
        Ok(())
    } else {
        Err(EcError::MalformedResponse(ProtocolError::InvalidLength {
            expected: 0,
            actual: response.len(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ec::protocol::{ThermalConfig, ThermalSafetyThresholds};
    use crate::thermal::{Kelvin, SensorIndex};

    #[derive(Debug, Default)]
    struct RecordingTransport {
        commands: Vec<CommandRecord>,
        responses: std::collections::VecDeque<Result<Vec<u8>, TransportError>>,
    }

    impl EcTransport for RecordingTransport {
        fn execute(&mut self, command: EcCommand<'_>) -> Result<Vec<u8>, TransportError> {
            self.commands.push(CommandRecord::from(command));
            self.responses
                .pop_front()
                .expect("one response per command")
        }
    }

    fn config(fan_off: u32, fan_max: u32) -> ThermalConfig {
        let safety = ThermalSafetyThresholds::new(
            [Kelvin::new(343), Kelvin::new(353), Kelvin::new(363)],
            [Kelvin::new(338), Kelvin::new(348), Kelvin::new(358)],
        )
        .unwrap();
        ThermalConfig::new(safety, Kelvin::new(fan_off), Kelvin::new(fan_max)).unwrap()
    }

    #[test]
    fn restricted_adapter_emits_exact_get_set_and_automatic_envelopes() {
        let initial = config(328, 358);
        let replacement = config(323, 353);
        let mut transport = RecordingTransport {
            responses: [
                Ok(initial.encode_get_response().to_vec()),
                Ok(vec![]),
                Ok(vec![]),
            ]
            .into(),
            ..RecordingTransport::default()
        };
        let sensor = SensorIndex::new(3).unwrap();

        {
            let mut ec = TransportThermalEc::new(&mut transport);
            assert_eq!(ec.get_thermal_config(sensor), Ok(initial));
            assert_eq!(ec.set_thermal_config(sensor, &replacement), Ok(()));
            assert_eq!(ec.enable_automatic_fan_control(), Ok(()));
        }

        assert_eq!(
            transport.commands,
            [
                CommandRecord::new(1, 0x0051, vec![3, 0, 0, 0], 32),
                CommandRecord::new(
                    1,
                    0x0050,
                    [
                        sensor.get().to_le_bytes().as_slice(),
                        replacement.encode_get_response().as_slice()
                    ]
                    .concat(),
                    0,
                ),
                CommandRecord::new(0, 0x0052, vec![], 0),
            ]
        );
    }

    #[test]
    fn restricted_adapter_preserves_typed_transport_failures() {
        let syscall = SyscallFailure {
            operation: SyscallOperation::Command,
            raw_os_error: Some(5),
        };
        let controller = EcFailure {
            result: super::super::protocol::EcResult::Busy,
        };
        let mut transport = RecordingTransport {
            responses: [
                Err(TransportError::Syscall(syscall)),
                Err(TransportError::Controller(controller)),
            ]
            .into(),
            ..RecordingTransport::default()
        };
        let mut ec = TransportThermalEc::new(&mut transport);

        assert_eq!(
            ec.get_thermal_config(SensorIndex::new(3).unwrap()),
            Err(EcError::Syscall(syscall))
        );
        assert_eq!(
            ec.enable_automatic_fan_control(),
            Err(EcError::Controller(controller))
        );
        assert_eq!(transport.commands.len(), 2);
    }

    #[test]
    fn restricted_adapter_rejects_malformed_exact_response_bytes() {
        let mut transport = RecordingTransport {
            responses: [Ok(vec![0; 31]), Ok(vec![1]), Ok(vec![1])].into(),
            ..RecordingTransport::default()
        };
        let mut ec = TransportThermalEc::new(&mut transport);

        assert_eq!(
            ec.get_thermal_config(SensorIndex::new(3).unwrap()),
            Err(EcError::MalformedResponse(ProtocolError::InvalidLength {
                expected: 32,
                actual: 31,
            }))
        );
        assert_eq!(
            ec.set_thermal_config(SensorIndex::new(3).unwrap(), &config(328, 358)),
            Err(EcError::MalformedResponse(ProtocolError::InvalidLength {
                expected: 0,
                actual: 1,
            }))
        );
        assert_eq!(
            ec.enable_automatic_fan_control(),
            Err(EcError::MalformedResponse(ProtocolError::InvalidLength {
                expected: 0,
                actual: 1,
            }))
        );
    }

    #[test]
    fn public_errors_have_stable_diagnostic_content() {
        let error = EcError::Syscall(SyscallFailure {
            operation: SyscallOperation::Open,
            raw_os_error: None,
        });
        assert_eq!(
            error.to_string(),
            "Syscall(SyscallFailure { operation: Open, raw_os_error: None })"
        );
        let contradiction = TransportResponseError::ResponseLengthExceedsCapacity {
            returned: 5,
            capacity: 4,
        };
        assert_eq!(
            contradiction.to_string(),
            "ResponseLengthExceedsCapacity { returned: 5, capacity: 4 }"
        );
        assert_eq!(
            map_transport_error(TransportError::TransportResponse(contradiction)),
            EcError::TransportResponse(contradiction)
        );
    }
}
