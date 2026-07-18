//! Deterministic in-memory transport used by hardware-independent tests.

use std::collections::{BTreeMap, VecDeque};
use std::error::Error;
use std::fmt;

use super::protocol::{EcFailure, EcResult, ThermalConfig, ThermalGetRequest, ThermalSetRequest};
use super::transport::{CommandRecord, EcCommand, EcTransport, SyscallFailure, TransportError};
use crate::thermal::SensorIndex;

/// Invalid deterministic fake initialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FakeBuildError {
    /// A sensor was initialized more than once.
    DuplicateSensor(SensorIndex),
    /// A success result cannot be queued as a failure.
    SuccessIsNotFailure,
}

impl fmt::Display for FakeBuildError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl Error for FakeBuildError {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum QueuedOutcome {
    Syscall(SyscallFailure),
    Controller(EcFailure),
    Response(Vec<u8>),
}

/// An in-memory EC which journals exact commands and consumes injected
/// outcomes once, in FIFO order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FakeEcTransport {
    configurations: BTreeMap<SensorIndex, ThermalConfig>,
    outcomes: VecDeque<QueuedOutcome>,
    journal: Vec<CommandRecord>,
}

impl FakeEcTransport {
    /// Initializes a fake with unique, already checked thermal configurations.
    pub(crate) fn try_new(
        configurations: impl IntoIterator<Item = (SensorIndex, ThermalConfig)>,
    ) -> Result<Self, FakeBuildError> {
        let mut sensors = BTreeMap::new();
        for (sensor, configuration) in configurations {
            if sensors.insert(sensor, configuration).is_some() {
                return Err(FakeBuildError::DuplicateSensor(sensor));
            }
        }
        Ok(Self {
            configurations: sensors,
            outcomes: VecDeque::new(),
            journal: Vec::new(),
        })
    }

    /// Queues a one-shot syscall failure.
    pub(crate) fn queue_syscall_failure(&mut self, failure: SyscallFailure) {
        self.outcomes.push_back(QueuedOutcome::Syscall(failure));
    }

    /// Queues a one-shot non-success EC result, including unknown values.
    pub(crate) fn queue_ec_failure(&mut self, result: EcResult) -> Result<(), FakeBuildError> {
        if matches!(result, EcResult::Success) {
            return Err(FakeBuildError::SuccessIsNotFailure);
        }
        self.outcomes
            .push_back(QueuedOutcome::Controller(EcFailure { result }));
        Ok(())
    }

    /// Queues exact one-shot post-command response bytes. This can model
    /// malformed bytes or a valid but drifting GET readback. Normal validated
    /// command behavior occurs first, so a SET still mutates stored state.
    pub(crate) fn queue_response(&mut self, response: impl Into<Vec<u8>>) {
        self.outcomes
            .push_back(QueuedOutcome::Response(response.into()));
    }

    /// Returns one stored configuration for deterministic state assertions.
    pub(crate) fn configuration(&self, sensor: SensorIndex) -> Option<ThermalConfig> {
        self.configurations.get(&sensor).copied()
    }

    /// Returns the exact ordered command journal.
    pub(crate) fn journal(&self) -> &[CommandRecord] {
        &self.journal
    }

    fn default_execute(&mut self, command: EcCommand<'_>) -> Result<Vec<u8>, TransportError> {
        match (command.command_id, command.version) {
            (0x0051, 1) => self.get(command),
            (0x0050, 1) => self.set(command),
            (0x0052, 0) => Self::automatic(command),
            (0x0050..=0x0052, _) => Err(controller_failure(EcResult::InvalidVersion)),
            (_, _) => Err(controller_failure(EcResult::InvalidCommand)),
        }
    }

    fn get(&self, command: EcCommand<'_>) -> Result<Vec<u8>, TransportError> {
        if command.response_capacity != 32 {
            return Err(controller_failure(EcResult::ResponseTooBig));
        }
        ThermalGetRequest::decode(command.request)
            .map_err(|_| controller_failure(EcResult::InvalidParameter))?;
        let sensor = decoded_sensor(command.request);
        self.configurations
            .get(&sensor)
            .copied()
            .map(ThermalConfig::encode_get_response)
            .map(|response| response.to_vec())
            .ok_or_else(|| controller_failure(EcResult::InvalidParameter))
    }

    fn set(&mut self, command: EcCommand<'_>) -> Result<Vec<u8>, TransportError> {
        if command.response_capacity != 0 {
            return Err(controller_failure(EcResult::ResponseTooBig));
        }
        ThermalSetRequest::decode(command.request)
            .map_err(|_| controller_failure(EcResult::InvalidParameter))?;
        let sensor = decoded_sensor(command.request);
        if !self.configurations.contains_key(&sensor) {
            return Err(controller_failure(EcResult::InvalidParameter));
        }
        let configuration = ThermalConfig::decode_get_response(&command.request[4..])
            .expect("production SET parsing established a valid thermal configuration");
        self.configurations.insert(sensor, configuration);
        Ok(Vec::new())
    }

    fn automatic(command: EcCommand<'_>) -> Result<Vec<u8>, TransportError> {
        if command.request.is_empty() && command.response_capacity == 0 {
            Ok(Vec::new())
        } else {
            Err(controller_failure(EcResult::InvalidParameter))
        }
    }
}

impl EcTransport for FakeEcTransport {
    fn execute(&mut self, command: EcCommand<'_>) -> Result<Vec<u8>, TransportError> {
        self.journal.push(CommandRecord::from(command));
        match self.outcomes.pop_front() {
            Some(QueuedOutcome::Syscall(failure)) => Err(TransportError::Syscall(failure)),
            Some(QueuedOutcome::Controller(failure)) => Err(TransportError::Controller(failure)),
            Some(QueuedOutcome::Response(response)) => {
                self.default_execute(command)?;
                Ok(response)
            }
            None => self.default_execute(command),
        }
    }
}

fn decoded_sensor(request: &[u8]) -> SensorIndex {
    let bytes: [u8; 4] = request[..4]
        .try_into()
        .expect("production request parsing established the exact length");
    SensorIndex::new(u32::from_le_bytes(bytes))
        .expect("production request parsing established a supported sensor")
}

const fn controller_failure(result: EcResult) -> TransportError {
    TransportError::Controller(EcFailure { result })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ec::protocol::ThermalSafetyThresholds;
    use crate::ec::{EcError, SyscallOperation, ThermalEc};
    use crate::thermal::Kelvin;

    fn sensor(value: u32) -> SensorIndex {
        SensorIndex::new(value).unwrap()
    }

    fn config(fan_off: u32, fan_max: u32) -> ThermalConfig {
        let safety = ThermalSafetyThresholds::new(
            [Kelvin::new(343), Kelvin::new(353), Kelvin::new(363)],
            [Kelvin::new(338), Kelvin::new(348), Kelvin::new(358)],
        )
        .unwrap();
        ThermalConfig::new(safety, Kelvin::new(fan_off), Kelvin::new(fan_max)).unwrap()
    }

    fn thermal<T: EcTransport>(
        transport: &mut T,
    ) -> super::super::transport::TransportThermalEc<'_, T> {
        super::super::transport::TransportThermalEc::new(transport)
    }

    #[test]
    fn initializes_and_reads_multiple_sensors_deterministically() {
        let first = config(313, 343);
        let apu = config(328, 358);
        let mut fake = FakeEcTransport::try_new([(sensor(0), first), (sensor(3), apu)]).unwrap();

        let mut ec = thermal(&mut fake);
        assert_eq!(ec.get_thermal_config(sensor(3)), Ok(apu));
        assert_eq!(ec.get_thermal_config(sensor(0)), Ok(first));

        assert_eq!(
            fake.journal(),
            [
                CommandRecord::new(1, 0x0051, vec![3, 0, 0, 0], 32),
                CommandRecord::new(1, 0x0051, vec![0, 0, 0, 0], 32),
            ]
        );
    }

    #[test]
    fn set_mutates_only_the_selected_sensor_and_auto_is_journaled() {
        let first = config(313, 343);
        let original = config(328, 358);
        let replacement = config(323, 353);
        let mut fake =
            FakeEcTransport::try_new([(sensor(0), first), (sensor(3), original)]).unwrap();

        {
            let mut ec = thermal(&mut fake);
            assert_eq!(ec.set_thermal_config(sensor(3), &replacement), Ok(()));
            assert_eq!(ec.enable_automatic_fan_control(), Ok(()));
        }

        assert_eq!(fake.configuration(sensor(0)), Some(first));
        assert_eq!(fake.configuration(sensor(3)), Some(replacement));
        assert_eq!(fake.journal().len(), 2);
        assert_eq!(fake.journal()[0].command_id, 0x0050);
        assert_eq!(fake.journal()[1], CommandRecord::new(0, 0x0052, vec![], 0));
    }

    #[test]
    fn queued_syscall_failure_is_one_shot_and_preserves_set_state() {
        let original = config(328, 358);
        let replacement = config(323, 353);
        let failure = SyscallFailure {
            operation: SyscallOperation::Command,
            raw_os_error: Some(5),
        };
        let mut fake = FakeEcTransport::try_new([(sensor(3), original)]).unwrap();
        fake.queue_syscall_failure(failure);

        {
            let mut ec = thermal(&mut fake);
            assert_eq!(
                ec.set_thermal_config(sensor(3), &replacement),
                Err(EcError::Syscall(failure))
            );
        }
        assert_eq!(fake.configuration(sensor(3)), Some(original));

        let mut ec = thermal(&mut fake);
        assert_eq!(ec.set_thermal_config(sensor(3), &replacement), Ok(()));
        assert_eq!(fake.configuration(sensor(3)), Some(replacement));
        assert_eq!(fake.journal().len(), 2);
        assert_eq!(fake.journal()[0], fake.journal()[1]);
    }

    #[test]
    fn every_non_success_ec_result_is_a_one_shot_failure_without_mutation() {
        let original = config(328, 358);
        let replacement = config(323, 353);
        let results = (1..=20)
            .map(EcResult::from_raw)
            .chain([EcResult::Unknown(u32::MAX)]);

        for result in results {
            let mut fake = FakeEcTransport::try_new([(sensor(3), original)]).unwrap();
            fake.queue_ec_failure(result).unwrap();
            let mut ec = thermal(&mut fake);
            assert_eq!(
                ec.set_thermal_config(sensor(3), &replacement),
                Err(EcError::Controller(EcFailure { result }))
            );
            assert_eq!(ec.get_thermal_config(sensor(3)), Ok(original));
            assert_eq!(fake.configuration(sensor(3)), Some(original));
            assert_eq!(fake.journal().len(), 2);
        }
    }

    #[test]
    fn queued_malformed_response_and_readback_drift_are_exact_and_one_shot() {
        let stored = config(328, 358);
        let drift = config(323, 353);
        let mut fake = FakeEcTransport::try_new([(sensor(3), stored)]).unwrap();
        fake.queue_response([0xaa]);
        fake.queue_response(drift.encode_get_response());

        let mut ec = thermal(&mut fake);
        assert_eq!(
            ec.get_thermal_config(sensor(3)),
            Err(EcError::MalformedResponse(
                super::super::protocol::ProtocolError::InvalidLength {
                    expected: 32,
                    actual: 1,
                }
            ))
        );
        assert_eq!(ec.get_thermal_config(sensor(3)), Ok(drift));
        assert_eq!(ec.get_thermal_config(sensor(3)), Ok(stored));
        assert_eq!(fake.configuration(sensor(3)), Some(stored));
        assert_eq!(fake.journal().len(), 3);
    }

    #[test]
    fn queued_set_response_is_post_mutation_and_never_silently_skips_the_set() {
        let original = config(328, 358);
        let first = config(323, 353);
        let second = config(318, 348);
        let mut fake = FakeEcTransport::try_new([(sensor(3), original)]).unwrap();
        fake.queue_response([]);
        fake.queue_response([0xaa]);

        {
            let mut ec = thermal(&mut fake);
            assert_eq!(ec.set_thermal_config(sensor(3), &first), Ok(()));
            assert_eq!(
                ec.set_thermal_config(sensor(3), &second),
                Err(EcError::MalformedResponse(
                    super::super::protocol::ProtocolError::InvalidLength {
                        expected: 0,
                        actual: 1,
                    }
                ))
            );
        }

        assert_eq!(fake.configuration(sensor(3)), Some(second));
        assert_eq!(fake.journal().len(), 2);
    }

    #[test]
    fn builder_rejects_duplicate_sensors() {
        let value = config(328, 358);
        assert_eq!(
            FakeEcTransport::try_new([(sensor(3), value), (sensor(3), value)]),
            Err(FakeBuildError::DuplicateSensor(sensor(3)))
        );
        assert_eq!(
            FakeBuildError::DuplicateSensor(sensor(3)).to_string(),
            "DuplicateSensor(SensorIndex(3))"
        );
    }

    #[test]
    fn cannot_queue_success_as_a_failure() {
        let mut fake = FakeEcTransport::try_new([]).unwrap();
        assert_eq!(
            fake.queue_ec_failure(EcResult::Success),
            Err(FakeBuildError::SuccessIsNotFailure)
        );
        assert!(fake.outcomes.is_empty());
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "the raw-contract rejection matrix is clearest in one table"
    )]
    fn internal_fake_rejects_malformed_or_unavailable_raw_commands() {
        let value = config(328, 358);
        let mut fake = FakeEcTransport::try_new([(sensor(3), value)]).unwrap();
        let valid_get = [3, 0, 0, 0];
        let missing_get = [2, 0, 0, 0];
        let set_missing = ThermalSetRequest::new(sensor(2), &value);

        let cases = [
            (
                EcCommand {
                    version: 1,
                    command_id: 0xffff,
                    request: &[],
                    response_capacity: 0,
                },
                EcResult::InvalidCommand,
            ),
            (
                EcCommand {
                    version: 2,
                    command_id: 0x0051,
                    request: &valid_get,
                    response_capacity: 32,
                },
                EcResult::InvalidVersion,
            ),
            (
                EcCommand {
                    version: 1,
                    command_id: 0x0051,
                    request: &valid_get,
                    response_capacity: 31,
                },
                EcResult::ResponseTooBig,
            ),
            (
                EcCommand {
                    version: 1,
                    command_id: 0x0051,
                    request: &[],
                    response_capacity: 32,
                },
                EcResult::InvalidParameter,
            ),
            (
                EcCommand {
                    version: 1,
                    command_id: 0x0051,
                    request: &missing_get,
                    response_capacity: 32,
                },
                EcResult::InvalidParameter,
            ),
            (
                EcCommand {
                    version: 1,
                    command_id: 0x0050,
                    request: set_missing.payload(),
                    response_capacity: 1,
                },
                EcResult::ResponseTooBig,
            ),
            (
                EcCommand {
                    version: 1,
                    command_id: 0x0050,
                    request: &[],
                    response_capacity: 0,
                },
                EcResult::InvalidParameter,
            ),
            (
                EcCommand {
                    version: 1,
                    command_id: 0x0050,
                    request: set_missing.payload(),
                    response_capacity: 0,
                },
                EcResult::InvalidParameter,
            ),
            (
                EcCommand {
                    version: 0,
                    command_id: 0x0052,
                    request: &[1],
                    response_capacity: 0,
                },
                EcResult::InvalidParameter,
            ),
            (
                EcCommand {
                    version: 0,
                    command_id: 0x0052,
                    request: &[],
                    response_capacity: 1,
                },
                EcResult::InvalidParameter,
            ),
        ];

        for (command, result) in cases {
            assert_eq!(fake.execute(command), Err(controller_failure(result)));
        }
        fake.queue_response([0xaa]);
        assert_eq!(
            fake.execute(EcCommand {
                version: 1,
                command_id: 0xffff,
                request: &[],
                response_capacity: 0,
            }),
            Err(controller_failure(EcResult::InvalidCommand))
        );
        assert_eq!(fake.configuration(sensor(3)), Some(value));
        assert_eq!(fake.journal().len(), cases.len() + 1);
    }
}
