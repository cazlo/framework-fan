# framework-fan design

Status: initial design  
Target platform: Framework Laptop 13, AMD Ryzen 7040 Series  
Implementation language: Rust

## 1. Summary

`framework-fan` is a userspace policy controller for Framework laptops. It
reads thermal and fan telemetry through Linux `hwmon`, applies validated
thermal profiles through `/dev/cros_ec`, and always leaves the embedded
controller (EC) responsible for automatic fan control.

The project intentionally does not implement continuous manual RPM or PWM
control. Its runtime writes are limited to the official thermal-threshold and
automatic-fan-control EC host commands.

The project has two user-facing programs:

- `framework-fanctl` provides inspection, one-shot profile changes, restoration,
  trace recording, deterministic replay, and configuration validation.
- `framework-fand` runs an optional policy state machine and switches between
  prevalidated EC-managed profiles.

The design prioritizes safe failure modes, deterministic tests, high coverage,
and easy interactive debugging before systemd deployment.

## 2. Context

The Framework Laptop 13 AMD Ryzen 7040 EC exposes four relevant temperature
sensors:

| Index | Linux label | Role | Firmware fan range |
|---:|---|---|---:|
| 0 | `local_f75303@4d` | Local/mainboard temperature | 40–70 °C |
| 1 | `cpu_f75303@4d` | CPU-adjacent board temperature | 46–54 °C |
| 2 | `ddr_f75303@4d` | DDR-area temperature | 128–128 °C (disabled) |
| 3 | `cpu@4c` | Direct AMD APU temperature | 103–105 °C |

The EC evaluates the sensors once per second. For each configured sensor it
computes a linear percentage between `temp_fan_off` and `temp_fan_max`, takes
the maximum percentage requested by any sensor, and maps that percentage to the
fan's 2,100–6,800 RPM range.

On the target laptop, the stock direct-APU curve does not influence ordinary
CPU loads. The slower CPU-adjacent board sensor consequently controls fan
response. A runtime APU range of 55–85 °C produced a substantially faster fan
ramp without changing idle behavior or any throttle/shutdown threshold.

Observed on BIOS 03.20:

| 20-second four-worker OpenSSL load | Stock | APU 55–85 °C |
|---|---:|---:|
| Fan target after approximately 10 seconds | 3,761 RPM | 5,850 RPM |
| Peak fan target | 4,426 RPM | 6,135 RPM |
| Peak APU temperature | 83.9 °C | 80.9 °C |
| Post-load response | Stayed at 4,426 RPM | 6,135→4,426 RPM in about 3 seconds |

These measurements motivate the initial `responsive` profile but are not
treated as universal constants.

The initial platform allowlist is deliberately exact. A host is supported only
when every normalized field below matches; values are compared after removing
only the line ending normally supplied by sysfs:

| Fingerprint field | Required value |
|---|---|
| `sys_vendor` | `Framework` |
| `product_name` | `Laptop 13 (AMD Ryzen 7040Series)` |
| `product_version` | `A7` |
| `board_vendor` | `Framework` |
| `board_name` | `FRANMDCP07` |
| `board_version` | `A7` |
| `bios_vendor` | `INSYDE Corp.` |
| `bios_version` | `03.20` |
| EC build identifier | `e0a4f2` |
| EC board version | `10` |

The EC version report at `/sys/class/chromeos/cros_ec/version` used to establish
this definition contains exact `RO version`, `RW version`, and `Build info`
fields with value `azalea_v3.4.113405-ec:e0a4f2,os`, plus `Board version: 10`.
All three build-bearing fields are required and must agree. Unrelated diagnostic
lines are ignored even if they contain `-ec:`. Hexadecimal build text is parsed
case-sensitively: uppercase is syntactically valid and preserved, but does not
match the lowercase supported fingerprint. The full raw report is retained for
diagnostics but does not affect normalized fingerprint equality.

## 3. Goals

- Use official Framework/Chromium EC host-command interfaces.
- Keep EC automatic fan control enabled at all times.
- Provide safe one-shot inspection, apply, verify, and restore operations.
- Support dynamic switching among prevalidated EC thermal profiles.
- Make every policy decision explainable and replayable.
- Make hardware-independent behavior deterministic and thoroughly tested.
- Support foreground interactive use and eventual systemd operation.
- Require no network access at runtime.
- Avoid depending on an existing third-party fan-control daemon.

## 4. Non-goals

- Rebuilding or flashing custom EC firmware.
- Taking continuous manual ownership of fan RPM or PWM duty.
- Changing throttle, warning, high, halt, or release temperatures.
- Supporting arbitrary EC host commands.
- Supporting unknown Framework models without an explicit platform definition.
- Hiding unsupported hardware behind best-effort guesses.
- Providing a desktop GUI in the initial implementation.

## 5. Trust and safety model

The EC remains the final fan controller. Userspace changes only the two fan
curve endpoints for an explicitly supported temperature sensor.

The executable's EC API is allowlisted to:

| Command | Version | Purpose |
|---:|---:|---|
| `0x0050` | 1 | Set one complete thermal configuration |
| `0x0051` | 1 | Read one complete thermal configuration |
| `0x0052` | 0 or 1 | Enable EC automatic fan control |

Manual target-RPM (`0x0021`) and manual duty (`0x0024`) commands are not part
of the runtime API. Flash, GPIO, reboot, and generic raw-command operations are
also absent.

The following invariants apply to every write:

1. The system manufacturer, product, board, EC identity, and sensor layout must
   match a supported platform definition.
2. The current configuration is read immediately before modification.
3. All three host thresholds and all three release thresholds are preserved
   byte-for-byte.
4. Only `temp_fan_off` and `temp_fan_max` may change.
5. `temp_fan_off < temp_fan_max < temp_host_warn` must hold.
6. Configured values must remain inside platform-specific policy bounds.
7. A write is followed by immediate readback and exact verification.
8. Any missing, stale, malformed, or contradictory telemetry prevents a write.
9. Dynamic profiles may initially be only as aggressive as, or more aggressive
   than, the configured baseline profile.
10. Automatic fan control is asserted when the program starts and after any
    recovery operation. This applies only to a mutating daemon or CLI
    invocation -- one capable of reaching `apply`/`restore`'s write-capable
    transaction path. Observe-mode operation (`framework-fand --observe`, any
    dry-run, `status`, `watch`, `record`, `replay`, or `explain`) never
    asserts automatic fan control, or any other EC write, at all; it has no
    way to construct or call the write-capable transport (Phase 4 Slice
    4.6's `crate::action::observe` module is the concrete example of this
    structural guarantee at the action-planning layer). This clause was
    added during Phase 4 Slice 4.6's implementation, recorded in
    `docs/impl-log/phase-4-policy-daemon.md`'s Slice 4.6 completion
    evidence, to remove the ambiguity in "the program" between observe and
    mutating invocations.

If the daemon exits, the EC continues automatic control using the last applied
profile. If it exits while in a more aggressive profile, the result is safe but
potentially noisier. An EC reset or reboot restores firmware defaults.

## 6. Official interface provenance

The ABI is defined by Framework's official sources:

- `FrameworkComputer/framework-system`, tag `v0.6.5`, implements the Linux
  `/dev/cros_ec` ioctl transport in Rust.
- `FrameworkComputer/EmbeddedController` defines
  `EC_CMD_THERMAL_SET_THRESHOLD`, `EC_CMD_THERMAL_GET_THRESHOLD`,
  `EC_CMD_THERMAL_AUTO_FAN_CTRL`, and their payload structures.
- The public Azalea branch at commit
  `7661088e6cdb36567cb6a6b75e5656e551bde37f` documents the stock Ryzen 7040
  thresholds and fan range.

The BIOS 03.20 laptop used during design reports EC build `e0a4f2`. That commit
was not resolvable in Framework's public EC repository at design time. The
version-1 thermal ABI and live values were therefore verified directly against
the running EC instead of assuming that the older source snapshot exactly
matches the shipped build.

Relevant official references:

- <https://github.com/FrameworkComputer/framework-system/tree/v0.6.5>
- <https://github.com/FrameworkComputer/framework-system/blob/v0.6.5/framework_lib/src/chromium_ec/cros_ec.rs>
- <https://github.com/FrameworkComputer/EmbeddedController/blob/7661088e6cdb36567cb6a6b75e5656e551bde37f/include/ec_commands.h#L3555-L3636>
- <https://github.com/FrameworkComputer/EmbeddedController/blob/7661088e6cdb36567cb6a6b75e5656e551bde37f/common/thermal.c#L51-L260>
- <https://github.com/FrameworkComputer/EmbeddedController/blob/7661088e6cdb36567cb6a6b75e5656e551bde37f/common/fan.c#L430-L508>

The project is MIT licensed. Any copied or adapted transport code must retain
the official source's attribution and compatible licensing notice; the exact
source and required notices must be recorded before that code is imported.

## 7. Architecture

```text
 /proc/stat        power_supply        cros_ec hwmon
     │                  │                    │
     └──────────── telemetry sampling ──────┘
                            │
                            ▼
                    pure policy reducer
                            │
                       typed decision
                            │
                            ▼
                profile transaction service
                  GET → validate → SET → GET
                            │
                            ▼
                       EcTransport
                 fake in tests / ioctl on Linux
                            │
                            ▼
                       /dev/cros_ec
                            │
                            ▼
                  EC automatic fan control
```

The core policy and protocol layers have no dependency on wall-clock time,
sleeping, systemd, filesystem layout, or real hardware.

## 8. Package and module layout

The crate exposes a library used by two thin binaries.

```text
src/
├── lib.rs
├── ec/
│   ├── mod.rs
│   ├── protocol.rs
│   ├── transport.rs
│   ├── linux.rs
│   └── fake.rs
├── platform.rs
├── thermal.rs
├── hwmon.rs
├── cpu.rs
├── telemetry.rs
├── profile.rs
├── policy.rs
├── record.rs
├── config.rs
├── runtime.rs
└── bin/
    ├── framework-fanctl.rs
    └── framework-fand.rs
```

Responsibilities:

- `ec::protocol`: constants, byte layouts, request construction, response
  parsing, and EC result decoding. This module is pure.
- `ec::transport`: the narrow `EcTransport` trait.
- `ec::linux`: file opening and ioctl invocation. Unsafe code, if required, is
  confined here.
- `ec::fake`: a deterministic in-memory EC with configurable responses and a
  command journal.
- `platform`: exact DMI/board/sensor expectations and policy bounds.
- `thermal`: read-modify-write transactions and safety validation.
- `hwmon`: discovery by `name` and sensor `label`, never fixed `hwmonN` paths.
- `cpu`: deterministic parsing and delta calculation for `/proc/stat` samples.
- `telemetry`: strongly typed aggregate input to the policy.
- `profile`: profile representation and aggressiveness ordering.
- `policy`: a pure state reducer with no I/O.
- `record`: versioned JSON Lines trace schema and replay.
- `config`: configuration parsing and semantic validation.
- `runtime`: clocks, sampling loop, signal handling, and action execution.
- binaries: argument handling, presentation, and exit-code mapping only.

## 9. EC protocol model

### 9.1 Linux ioctl transport

The Linux driver accepts a command header followed by a shared request/response
buffer. The header contains five 32-bit values:

```text
version, command, outsize, insize, result
```

The production transport opens `/dev/cros_ec` read-write with close-on-exec,
constructs the exact kernel ABI buffer, invokes the ioctl, validates both the
syscall result and EC result field, and returns only the response bytes.

The unsafe or FFI boundary must not know about fan policy or thermal fields. It
only transports a typed command envelope.

### 9.2 Thermal configuration

All temperature values in the EC thermal commands are unsigned 32-bit degrees
Kelvin.

Version-1 GET request:

```text
u32 sensor_num
```

Version-1 GET response:

```text
u32 temp_host[3]
u32 temp_host_release[3]
u32 temp_fan_off
u32 temp_fan_max
```

Version-1 SET request:

```text
u32 sensor_num
ec_thermal_config config
```

The Rust representation must serialize explicitly in native little-endian
order for the supported x86-64 Linux target. It must not transmute arbitrary
Rust structs or depend on compiler padding.

### 9.3 Typed transport API

The general transport trait is internal. Higher layers receive a restricted
interface resembling:

```rust,ignore
trait ThermalEc {
    fn get_thermal_config(&mut self, sensor: SensorIndex)
        -> Result<ThermalConfig, EcError>;

    fn set_thermal_config(
        &mut self,
        sensor: SensorIndex,
        config: &ThermalConfig,
    ) -> Result<(), EcError>;

    fn enable_automatic_fan_control(&mut self)
        -> Result<(), EcError>;
}
```

There is intentionally no public `raw_command`, `set_rpm`, or `set_duty` API.

## 10. Domain types and units

Raw integers are converted at boundaries into checked newtypes:

- `SensorIndex`
- `Celsius`
- `Kelvin`
- `MilliCelsius`
- `Rpm`
- `CpuUtilization`
- `MonotonicTime`
- `SampleAge`

Conversions must handle the EC's Kelvin representation and Linux hwmon's
millidegrees Celsius without implicit truncation. Display formatting must not
feed back into calculations.

The thermal configuration retains the six safety fields as an immutable group
from the perspective of profile application. A profile contains only desired
fan endpoints, not a complete EC configuration.

## 11. Profile transaction

Applying a profile is a transaction:

1. Acquire the process-local EC mutation lock.
2. Read the live thermal configuration.
3. Verify the platform and safety invariants.
4. Construct a candidate by replacing only fan endpoints.
5. Produce a dry-run diff suitable for display and recording.
6. If writes are enabled, send the complete candidate.
7. Read the configuration again.
8. Require an exact match with the candidate.
9. Require the six safety fields to match the original read.
10. Record success or return a structured error.

No automatic rollback is attempted after an ambiguous transport failure,
because a second blind write could make the situation less clear. Instead the
program reads current state, reports both expected and observed values, and
offers an explicit restore using the captured original configuration.

## 12. Original configuration and restoration

On the first mutating operation in a boot, the program stores all sensor
configurations and the platform fingerprint under:

```text
$XDG_RUNTIME_DIR/framework-fan/original-v1.json
```

The file is created atomically with owner-only permissions. It includes:

- Schema version.
- BIOS version.
- EC build identifier.
- Board and product identifiers.
- All live thermal configurations.
- Capture timestamp.

The runtime directory is cleared at reboot. This is desirable: firmware updates
must establish a new baseline and must never restore a previous BIOS's values.

`restore` refuses a snapshot whose fingerprint differs from the current
platform. Restoration is itself verified through readback.

## 13. Telemetry

The sampler discovers the EC hwmon directory by reading each `name` file and
matching `cros_ec`. It maps sensors by their label files and rejects duplicate,
missing, or unexpected mappings.

The mapping is positional as well as label-based: Linux `temp1` through
`temp4` must be sensor indexes 0 through 3 with the labels in the table in
section 2. Only canonical filenames `temp1_label` through `temp4_label` are
accepted; alternate numeric spellings such as `temp01_label` and
`temp+1_label` are malformed. A known label in another slot is rejected as
swapped. Actual fan RPM comes only from `fan1_input`; the EC target comes only
from `fan1_target`. Temperatures are parsed as checked millidegrees Celsius and
fan values as checked RPM. Input integers must use canonical sysfs syntax with
no whitespace or leading plus sign.

Filesystem readers receive explicit roots. Test roots are canonicalized and
cannot be escaped through relative components or symlinks; deterministic read
failures are injected through the reader seam. The production hwmon reader
allows the kernel's `/sys/class/hwmon` links only when their canonical targets
remain below `/sys/devices`. Production `/sys` roots are absent from unit-test
builds.

Each `TelemetrySample` contains:

- Monotonic timestamp and elapsed interval.
- All supported sensor temperatures.
- Actual fan RPM.
- EC target fan RPM.
- Aggregate and per-core CPU utilization deltas.
- AC/battery state when available.
- Telemetry validity and age.

Hwmon sampling itself does not infer freshness from filesystem timestamps.
Callers assign a sampling epoch, and consumers must explicitly require the
expected epoch; a mismatched epoch is stale. The hwmon name and exact label
layout are revalidated before values are accepted, so a changed device or
layout is contradictory rather than silently reinterpreted.

Sampling faster than once per second does not provide additional EC thermal
updates on the target platform. The default loop interval is therefore one
second.

## 14. Policy model

The policy is a pure reducer:

```rust,ignore
fn step(
    config: &PolicyConfig,
    state: &PolicyState,
    sample: &PolicyInput,
) -> Decision;
```

It does not read clocks or files and does not apply profiles. The returned
decision includes the next state, desired profile, and a structured reason.

`sample`'s type is `PolicyInput` (an amendment made during Slice 4.2's
implementation, recorded in `docs/impl-log/phase-4-policy-daemon.md`'s Slice
4.2 completion evidence), not `TelemetrySample` directly. The reducer must
also consume samples recorded in a trace and replayed through
`DecisionConsumer::observe`, which supplies a `&TraceSample`, not a
`&TelemetrySample`; `TelemetrySample` cannot be reconstructed from a
`TraceSample` (its fields are private with no public constructor). `src/
policy.rs`'s `PolicyInput` is a narrow, policy-owned type -- monotonic
timestamp, a validity summary, aggregate CPU utilization, raw APU
temperature, and the exact APU-rise ratio -- with tested conversion
constructors from both a live `TelemetrySample` (infallible) and a recorded
`TraceSample` (fallible: recorded raw fields are only checked for
finiteness, not full domain validity).

Initial states:

- `Responsive`: normal configured profile.
- `Boost`: temporarily more aggressive profile.
- `Degraded`: telemetry is incomplete or stale; no writes are permitted.

Possible initial transitions:

- `Responsive → Boost` when configured CPU utilization or temperature-rise
  criteria are met.
- `Boost → Responsive` only after minimum boost duration, low-load dwell time,
  and a configured maximum exit temperature are all satisfied.
- Any state → `Degraded` when required telemetry is stale or invalid.
- `Degraded → Responsive` only after sufficient consecutive valid samples.

Exact thresholds are configuration, not compiled policy. Candidate defaults
for initial observation are:

- Responsive APU profile: 55–85 °C.
- Boost APU profile: 50–80 °C.
- Enter boost near 20% package-wide CPU utilization or a 4 °C/s APU rise.
- Minimum boost duration: 5 seconds.
- Exit only after 2–3 low-load samples and APU temperature below 65 °C.

These are starting hypotheses. Observe-mode traces must validate them before
the daemon is permitted to switch profiles automatically.

The daemon writes only when the desired profile changes or when readback shows
configuration drift. It does not rewrite the same profile every second.

## 15. Configuration

The expected configuration format is TOML:

```toml
version = 1
baseline_profile = "responsive"
stop_behavior = "baseline"

[profiles.responsive.apu]
fan_off_c = 55
fan_max_c = 85

[profiles.boost.apu]
fan_off_c = 50
fan_max_c = 80

[policy]
sample_interval_ms = 1000
enter_cpu_percent = 20.0
enter_apu_rise_c_per_second = 4.0
minimum_boost_seconds = 5
exit_cpu_percent = 10.0
exit_apu_below_c = 65
exit_valid_samples = 3
recovery_valid_samples = 2
boost_profile = "boost"
```

Configuration parsing and semantic validation are separate. Semantic checks
include profile ordering, thermal invariants, finite percentages, nonzero
durations, and supported schema versions.

`stop_behavior` and `[policy]` are each optional at whole-item granularity: a
configuration omitting either remains valid, and the reducer/runtime simply
treat it as not configured (Phase 4 Slice 4.1). When `stop_behavior` is
present, `"baseline"` is the only supported value. When `[policy]` is
present, every one of its fields above is required -- the numbers shown are
documented starting hypotheses for observe-mode tuning (§14), never a
compiled-in fallback. `policy.exit_cpu_percent` must be strictly below
`policy.enter_cpu_percent`, and `policy.exit_apu_below_c` must be strictly
below `policy.boost_profile`'s resolved `fan_max_c`.

`policy.boost_profile` (an amendment made during Slice 4.1's implementation,
recorded in `docs/impl-log/phase-4-policy-daemon.md`'s Slice 4.1 completion
evidence) names the profile the reducer applies while boosting. Without it,
"the boost profile" had no config-level referent other than a profile
happening to be named `boost` by convention. It resolves against `profiles`
exactly like `baseline_profile` does, and is subject to the same §5
invariant 9 aggressiveness rule every non-baseline profile already satisfies:
it must never be less aggressive than the baseline.

`policy.enter_apu_rise_c_per_second` (an amendment made during Slice 4.3's
implementation, recorded in `docs/impl-log/phase-4-policy-daemon.md`'s
Slice 4.3 completion evidence) must also convert exactly to a whole number
of millidegrees per second (`value * 1000`, with no floating-point
rounding): the reducer (§14) compares this threshold against
`crate::sampler::ApuTemperatureRise`'s raw integer millidegree/nanosecond
fields using the same exact widening-arithmetic cross multiplication that
type already uses, never a float-rounded degrees-per-second ratio, so the
configured threshold itself must already be an exact integer number of
millidegrees per second (e.g. `4.0` is accepted; `0.0001` and `4.001` are
rejected).

`policy.recovery_valid_samples` (an amendment made during Slice 4.5's
implementation, recorded in `docs/impl-log/phase-4-policy-daemon.md`'s
Slice 4.5 completion evidence) is the number of consecutive fully valid
samples the reducer (§14) requires before `Degraded` recovers to
`Responsive`. It is a field distinct from `policy.exit_valid_samples`
(`Boost`'s low-load dwell requirement): the two counters govern different
transitions under different criteria -- dwell counts low-load-and-cool
samples while boosting, recovery counts any fully valid sample while
degraded, regardless of load or temperature -- so reusing one number for
both would make either untunable without also retuning the other.

The initial implementation supports only the direct APU sensor. Other sensor
curves require an explicit design amendment and dedicated measurements.

## 16. Command-line interface

Planned `framework-fanctl` commands:

```text
framework-fanctl status [--json]
framework-fanctl profiles
framework-fanctl apply PROFILE [--dry-run]
framework-fanctl restore [--dry-run]
framework-fanctl watch [--json]
framework-fanctl record OUTPUT.jsonl --config FILE
framework-fanctl replay INPUT.jsonl [--config FILE [--allow-alternate-config]]
framework-fanctl explain INPUT.jsonl [--config FILE] [--json]
framework-fanctl validate [--config FILE]
```

Planned daemon options:

```text
framework-fand --config FILE --observe --foreground [--record OUTPUT.jsonl] [--log-level info|debug]
framework-fand --config FILE --foreground [--log-level info|debug]
```

`--record OUTPUT.jsonl` (an amendment made during Phase 4 Slice 4.8's
implementation, recorded in `docs/impl-log/phase-4-policy-daemon.md`'s
Slice 4.8 completion evidence, mirroring Slice 4.1's `boost_profile`
amendment precedent) is optional for `framework-fand --observe`: for
threshold review the trace matters most, so recording is recommended but
never required. When given, it reuses `framework-fanctl record`'s own
`OUTPUT.jsonl` owner-only, refuse-to-overwrite opener; when absent, no trace
sink is written at all, but structured logs (design §18) still flow to
stderr regardless. `framework-fand`'s mutating (non-`--observe`) mode is
Slice 4.9's own job and is not implemented by Slice 4.8; the binary refuses
to run without `--observe` with a structured, distinct exit code rather
than silently falling through to a not-yet-implemented write path.

`--log-level info` is the default and is intended for long-running service
operation: it suppresses steady-state reducer decisions while retaining actual
policy-state changes and every startup, lifecycle, degradation/recovery,
configuration, action, readback, lock-loss, and shutdown event. `--log-level
debug` restores the decision explanation for every sampling tick. Trace
recording is deliberately separate: `--record` still persists every tick for
short diagnostic captures, is not rotated or size-bounded, and therefore must
never appear in a long-running checked-in service unit.

**Diagnostic probe binary (added during Phase 4.5 Slice 4.5.2's
implementation, recorded in
`docs/impl-log/phase-4.5-suspend-resume-viability.md`):** a third, operator-only
binary supports the suspend/resume investigation without enlarging the two
production CLIs:

```text
framework-fan-probe --mode idle|proc-stat|power|hwmon-no-fan-target|fan-target \
  [--samples N] [--record OUTPUT.jsonl]
```

Each mode exercises exactly one of the host readers the daemon's telemetry
touches (or, for `idle`, none), on the same fixed one-second cadence, with
trace recording orthogonal so writer activity and telemetry reads vary
independently; `--record` reuses `framework-fanctl record`'s owner-only,
refuse-to-overwrite opener. The mode set is closed -- there is deliberately
no generic path-reader mode -- and the module is structurally read-only (no
`crate::ec`/`crate::transaction` import; the hwmon split readers
`read_sample_without_fan_target`/`read_fan_target` carry recording-reader
tests pinning the exact file set each mode can touch). See the probe
module's doc comment for why it ships as a checked-in binary rather than a
feature-gated test target.

Machine-readable output uses versioned schemas. Human-readable output shows
temperatures in Celsius but includes raw Kelvin values in verbose/debug mode.

Exit codes distinguish invalid configuration, unsupported platform, permission
failure, transport failure, verification failure, and ordinary policy refusal.

## 17. Record and replay

Debuggability depends on replaying real workloads without hardware writes.

The trace format is versioned JSON Lines. Each line is one of:

- Metadata: platform fingerprint, configuration digest, and schema version.
- Sample: complete telemetry input.
- Decision: old/new state, desired profile, and reason.
- Action: proposed or completed EC transaction.
- Error: structured error category and context.

Replay feeds recorded samples into the pure policy reducer using recorded
monotonic timestamps. It never reads live telemetry or opens `/dev/cros_ec`.
Replay's recorded facts (samples, and any decision/action/error a recording
already contains) are always preserved unchanged; only newly computed
policy-derived output can differ between runs, and it is always distinguished
from recorded facts in replay's output. An alternate `--config` whose
configuration digest differs from the trace's own recorded digest is accepted
only as an explicitly requested, clearly labeled what-if path (gated by
`--allow-alternate-config`); otherwise a digest mismatch is a structured
error.

Useful traces become checked-in test fixtures. Tests assert the exact state and
decision sequence, not only the final state.

## 18. Observability

Foreground and daemon operation emit structured logs to stderr, which systemd
captures in journald. Log levels are runtime configurable: `info` is the
event-only default, while `debug` includes every sampling-tick decision.

Important events include:

- Platform verification.
- Baseline capture.
- Current and proposed thermal configuration.
- Profile transition and structured reason.
- Readback verification.
- Telemetry degradation/recovery.
- Configuration reload.
- Graceful shutdown behavior.

Debug logs may include raw command IDs and payload bytes, but never unrelated
system data. A single `explain` presentation path should format both live and
replayed policy decisions.

## 19. Testing strategy

### 19.1 Coverage target

The target is 100% line and branch coverage for nontrivial hardware-independent
library code:

- EC protocol serialization and parsing.
- EC result mapping.
- Unit conversions and bounds.
- Platform matching.
- Thermal transaction validation.
- Profile ordering.
- Configuration parsing and semantic validation.
- CPU statistic parsing and delta calculation.
- Hwmon discovery against fixture trees.
- Policy transitions and every boundary condition.
- Trace schema, recording, and replay.
- Runtime orchestration using fakes and a controllable clock.

The thin real ioctl invocation and process entrypoints require hardware or
process integration tests. Coverage reporting must identify them explicitly
rather than claiming that a mocked syscall proves the kernel path works.

Coverage is a gate, not the sole quality signal. Mutation testing should be
added after the core policy stabilizes to ensure assertions fail when behavior
is deliberately changed.

### 19.2 Test doubles

- `FakeEcTransport` stores thermal configurations, validates command ordering,
  can inject every EC result, and records calls.
- `FakeClock` advances only when directed.
- Filesystem tests use temporary synthetic `hwmon`, DMI, power-supply, and proc
  trees.
- `FakeActionExecutor` records decisions without applying them.

Production code receives these capabilities through traits or explicit
parameters. Global paths, global clocks, and global mutable state are avoided.

### 19.3 Protocol golden tests

Golden byte tests cover the exact live protocol observed on BIOS 03.20:

- GET sensor 3 request is four little-endian bytes.
- GET response is exactly eight little-endian `u32` values.
- SET request is exactly nine little-endian `u32` values.
- 55 °C serializes as 328 K (`0x00000148`).
- 85 °C serializes as 358 K (`0x00000166`).
- Malformed lengths, invalid EC status, and overflow are rejected.

### 19.4 Property and invariant tests

Properties include:

- Serialize/parse round trips for all valid thermal configurations.
- Profile application never changes a safety field.
- A rejected profile causes no SET command.
- Successful apply always follows GET → SET → GET.
- Reapplying the active profile is idempotent.
- Dynamic transitions never choose a less aggressive profile than allowed.
- Missing/stale telemetry cannot produce a write action.
- Replay is deterministic.

### 19.5 Hardware tests

Hardware tests are ignored by default and split by authority:

```text
cargo test
cargo test --test hardware_readonly -- --ignored
FRAMEWORK_FAN_ALLOW_WRITE_TESTS=yes \
  cargo test --test hardware_write -- --ignored
```

Read-only tests verify platform identity, hwmon mapping, command-version
support, and thermal GET responses.

Write tests capture the current configuration, apply a bounded test profile,
verify it, and restore it through a scope guard. They require an explicit
environment acknowledgement and exact supported-platform match.

No automated test changes throttle/shutdown fields or invokes manual fan
control.

### 19.6 Quality commands

Expected local/CI checks:

```text
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets --all-features
cargo llvm-cov --all-features --workspace --branch --fail-under-lines 100
```

The exact coverage command may change as branch-coverage support evolves, but
the CI report must remain inspectable rather than publishing only a percentage.

## 20. Systemd operation

Development begins in the foreground and may use the write-free observe user
service. Phase 5 selects a dedicated unprivileged **system service** for the
long-term mutating daemon so fan policy does not depend on login. The user and
system mutating forms must never run concurrently.

Unix device-node permission and systemd's device-cgroup policy are distinct.
The package supplies a narrow udev rule for `SUBSYSTEM=="misc"`,
`KERNEL=="cros_ec"`, group `framework-fan`, mode `0660`; the unit separately
uses `DevicePolicy=closed` and `DeviceAllow=/dev/cros_ec rw`. The unit uses the
static `framework-fan` account/group, root-owned configuration at
`/etc/framework-fan/config.toml`, and `RuntimeDirectory=framework-fan` with
`XDG_RUNTIME_DIR=/run/framework-fan` for the existing boot-scoped
snapshot/lock resolver.

Initial service behavior:

- `Type=exec` or `Type=simple`; no notify dependency is initially required.
- `Restart=on-failure` with a short bounded delay.
- Standard output/error captured by journald.
- `ExecStartPre` configuration/platform validation may be added.
- Graceful `SIGTERM` returns to the configured baseline profile.
- `SIGHUP` may reload configuration only after complete validation.

Candidate hardening for a system unit:

```ini
[Service]
Type=exec
User=framework-fan
Group=framework-fan
ExecStart=/usr/local/bin/framework-fand --config /etc/framework-fan/config.toml --foreground --log-level info
RuntimeDirectory=framework-fan
RuntimeDirectoryMode=0700
Environment=XDG_RUNTIME_DIR=/run/framework-fan
Restart=on-failure
RestartSec=2
NoNewPrivileges=yes
PrivateTmp=yes
ProtectSystem=strict
ProtectHome=yes
ProtectKernelTunables=yes
DevicePolicy=closed
DeviceAllow=/dev/cros_ec rw
```

The final unit must also retain read access to the required hwmon and DMI sysfs
paths. Normal units use event-only logging, never enable unbounded trace
recording, and apply a per-unit journald burst ceiling; host-wide journal
retention remains the operator's journald policy. Hardening is verified with
`systemd-analyze security` and functional integration tests; directives are
not added merely for appearance.

## 21. Concurrency and ownership

Only one mutating process may operate at a time. `framework-fand` holds an
advisory runtime lock. Mutating `framework-fanctl` commands either communicate
with the daemon through a future control interface or fail clearly while the
daemon owns the lock.

Read-only status and trace operations may run concurrently.

The first implementation does not require async Rust. A blocking one-second
loop, explicit signal handling, and injected clock are simpler to reason about
and test. Async operation should be introduced only for a demonstrated need.

**Daemon-lock/transaction-lock mechanism (added during Phase 4 Slice 4.9's
implementation, recorded in `docs/impl-log/phase-4-policy-daemon.md`'s Slice
4.9 completion evidence):** `crate::transaction::apply_profile` already
acquires the mutation lock itself on every call, so a daemon holding the
lock for its whole runtime would refuse its own applies if it only had that
entry point available. The resolution is purely additive: a second entry
point, `crate::transaction::apply_profile_with_lock`, takes proof of an
already-held `crate::lock::LockGuard` by reference instead of acquiring one,
sharing the same internal verified-apply logic; `apply_profile` itself is
unchanged and still acquires its own lock on every call, so a mutating
`framework-fanctl apply`/`restore` invocation still fails clearly with a
lock-contention exit code while the daemon holds the lock -- this section's
"fail clearly" promise. The lock remains required by the type system either
way, so this strengthens rather than weakens the prerequisite: it becomes a
compile-time guarantee for the daemon's long-lived apply path instead of
only a runtime check repeated on every call.

**Suspend/resume lifecycle contract (added during Phase 4.5 Slice 4.5.1's
implementation, recorded in
`docs/impl-log/phase-4.5-suspend-resume-viability.md`):** the daemon runtime
observes system sleep through two injected signal variants --
`Signal::SleepEntering`/`Signal::SleepLeft`, the seam-level analog of logind's
`PrepareForSleep(true/false)` -- with the production delivery mechanism
deliberately left unchosen until Slice 4.5.3's recorded adapter decision. On
`SleepEntering` the runtime quiesces at a tick boundary: an in-progress tick
always completes its full all-or-nothing log/trace record set first, the trace
sink is flushed, a `SleepQuiesced` log event marks the safe boundary, and no
new sample, policy decision, trace record, non-lifecycle log event, or
executor call begins until resume. A graceful stop while quiesced additionally
suppresses the mutating stop-time baseline apply (post-quiesce EC state is
unproven). On `SleepLeft` the runtime reinitializes before admitting any tick:
telemetry rediscovers its sources from scratch (failing closed if it cannot),
the planner forgets proposals/confirmations and re-arms its one-shot drift
verification, the reducer restarts in `Degraded` so §14's
`recovery_valid_samples` consecutive fresh valid samples are required before
any write-permitting state, and the scheduling origin restarts from the
current clock so an expired pre-suspend deadline can never produce a catch-up
burst. A reload signal received while quiesced is deferred and applied once
after resume; a repeated `SleepEntering` is idempotent; a `SleepLeft` with no
preceding `SleepEntering` is ignored.

**Sleep coordination and production delivery (added during Phase 4.5 Slice
4.5.3's implementation; the full decision record, alternatives, and hook
protocol live in `docs/impl-log/phase-4.5-suspend-resume-viability.md`):**
the runtime holds an injected `SleepInhibitor` -- acquired before any write
of any kind at startup (mirroring the mutation lock's startup precedent),
released exactly once per suspend only *after* the trace sink's quiesce
barrier succeeds, and re-acquired during resume reinitialization -- failing
closed (`DaemonError::SleepCoordination`, exit `Transport`) whenever
acquisition fails, because a daemon that cannot coordinate with system sleep
must stop rather than sample. The trace sink participates through a
`TraceSinkLifecycle` seam: at quiesce the `--record` file sink is a real
durability barrier (`File::sync_all`, not a stream flush -- the R5 hangs
truncated the journal at/before `Filesystems sync`), and at resume a
recorded run **rotates** to a fresh owner-only segment
(`OUTPUT.jsonl.resume-1`, `.resume-2`, ...) opened with §17's
refuse-to-overwrite semantics, each beginning with its own metadata header:
`replay` rejects mid-stream metadata, so rotation is what keeps every
segment independently replayable, and a leftover segment path stops the
daemon rather than being overwritten. Production delivery (Slice 4.5.3B) is
`crate::signal`: real `SIGTERM`/`SIGHUP`/`SIGUSR1`/`SIGUSR2` handlers
(one hand-declared `signal(2)` symbol; handler bodies are atomic stores;
coalesced flags drain in priority order Terminate, SleepEntering,
SleepLeft, ReloadConfig) with sleep notifications sent by a sleep-ordered
systemd hook as `SIGUSR1`/`SIGUSR2`, and the `SleepInhibitor` realized as
the `QuiesceMarker` handshake: the daemon clears
`$XDG_RUNTIME_DIR/framework-fand.quiesced` while running and sets it once
quiesced, so the hook waits -- bounded, never indefinitely -- before
letting the system sleep. `SIGHUP` reloads re-read the daemon's own
`--config` path via a real file reload reader.

## 22. Dependencies

Dependencies should be few and justified:

- CLI parsing.
- TOML/Serde configuration and JSON Lines traces.
- Structured errors.
- Structured logging.
- Linux ioctl support, unless a minimal local wrapper is clearer.

Runtime dependencies must not provide fan policy or conceal EC command
construction. The official ABI remains visible and audited in this repository.

Development-only tools such as coverage and mutation testing do not become
runtime dependencies.

## 23. Implementation phases

### Phase 1: protocol and inspection

- Record the MIT project license and official-source attribution.
- Implement typed protocol codecs and fake transport.
- Implement the minimal Linux ioctl transport.
- Verify exact platform identity and sensor mapping.
- Implement `status` with human and JSON output.
- Add read-only ignored hardware tests.

### Phase 2: safe profile transactions

- Implement runtime baseline snapshot.
- Implement profile validation and GET → SET → GET transactions.
- Implement `apply --dry-run`, `apply`, and `restore`.
- Add opt-in hardware write tests and scope-guard restoration.

### Phase 3: observability and replay

- Implement `watch`, versioned recording, replay, and explain output.
- Capture representative idle, transient, sustained-load, suspend/resume, and
  AC/battery traces.
- Check useful traces in as fixtures with privacy review.

### Phase 4: policy daemon

- Implement the pure reducer and observe-only daemon.
- Tune transition criteria using recorded traces.
- Enable profile writes only after observe-mode review.
- Add user systemd service and restart/reload tests.

### Phase 5: hardened deployment

- Decide whether to promote to a system service.
- Add dedicated service identity/device permissions if needed.
- Validate unit hardening and packaging.
- Document BIOS-update and recovery workflows.

## 24. Recovery and BIOS updates

Recovery paths, in order:

1. `framework-fanctl apply responsive` to leave a known EC-managed profile.
2. `framework-fanctl restore` to restore the captured firmware configuration.
3. `framework-fanctl` reasserts automatic fan control during recovery.
4. Suspend/resume or reboot resets EC fan-control mode; a full EC reset restores
   firmware threshold defaults.

After a BIOS/EC update:

- Runtime snapshots from a previous boot are unavailable by design.
- Platform and command-version checks run again.
- Firmware defaults are captured again before any mutation.
- Dynamic policy remains observe-only until the live layout and bounds pass
  validation.

## 25. Open decisions

- Exact dependency set and minimum supported Rust version.
- Whether Linux ioctl code is adapted locally or first proposed as a reusable
  public API in Framework's `framework_lib`.
- Exact policy entry/exit thresholds after observe-mode traces.
- Whether AC/battery profiles are useful; no less-aggressive battery profile is
  planned until thermal behavior is measured.
- Whether a daemon control socket is warranted or a runtime lock plus signals
  is sufficient.

These decisions do not block Phases 1 and 2. Exact attribution and compatible
notices must still be resolved before copying or adapting official source code.
