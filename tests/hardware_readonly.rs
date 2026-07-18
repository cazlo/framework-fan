//! Explicitly selected, read-only verification against supported hardware.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use framework_fan::ec::protocol::{ThermalConfig, ThermalGetRequest};
use framework_fan::ec::{EcError, ThermalReadEc};
use framework_fan::host::read_default_platform_identity;
use framework_fan::hwmon::{SampleEpoch, discover_default_cros_ec, read_sample};
use framework_fan::platform::{SUPPORTED_PLATFORM, SUPPORTED_SENSORS};
use framework_fan::thermal::SensorIndex;

const THERMAL_GET: u32 = 0x0051;
const THERMAL_SET: u32 = 0x0050;
const AUTO_FAN_CTRL: u32 = 0x0052;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReadRecord {
    version: u32,
    command_id: u32,
    sensor: SensorIndex,
}

struct AuditedReader<R> {
    inner: R,
    journal: Vec<ReadRecord>,
}

impl<R: ThermalReadEc> AuditedReader<R> {
    fn get(&mut self, sensor: SensorIndex) -> Result<ThermalConfig, EcError> {
        let request = ThermalGetRequest::new(sensor);
        self.journal.push(ReadRecord {
            version: request.command_version(),
            command_id: request.command_id(),
            sensor,
        });
        self.inner.get_thermal_config(sensor)
    }
}

#[test]
#[ignore = "requires the exact supported Framework laptop and performs read-only EC GET ioctls"]
fn verifies_supported_platform_hwmon_and_all_thermal_gets() {
    let identity = read_default_platform_identity().expect("read exact DMI and EC identity");
    SUPPORTED_PLATFORM
        .match_identity(&identity)
        .expect("host must match the exact supported fingerprint");

    let (root, device) = discover_default_cros_ec().expect("discover exact cros_ec hwmon layout");
    let sample = read_sample(&root, &device, SampleEpoch::new(1))
        .expect("read every exact temperature and fan field");
    sample
        .require_epoch(SampleEpoch::new(1))
        .expect("sample belongs to this explicit read epoch");

    let reader = framework_fan::ec::open_default_thermal_reader()
        .expect("open the production GET-only EC capability");
    let mut audited = AuditedReader {
        inner: reader,
        journal: Vec::new(),
    };
    let mut configs = Vec::new();
    for definition in SUPPORTED_SENSORS {
        let sensor = SensorIndex::new(u32::from(definition.index)).expect("supported sensor index");
        configs.push(audited.get(sensor).expect("decode exact live GET response"));
    }

    assert_eq!(configs.len(), SUPPORTED_SENSORS.len());
    assert_eq!(audited.journal.len(), SUPPORTED_SENSORS.len());
    for (record, definition) in audited.journal.iter().zip(SUPPORTED_SENSORS) {
        assert_eq!(record.version, 1);
        assert_eq!(record.command_id, THERMAL_GET);
        assert_ne!(record.command_id, THERMAL_SET);
        assert_ne!(record.command_id, AUTO_FAN_CTRL);
        assert_eq!(record.sensor.get(), u32::from(definition.index));
    }
}
