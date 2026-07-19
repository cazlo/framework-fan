# framework-fan

`framework-fan` is a conservative userspace fan-policy controller for the
Framework Laptop 13 AMD Ryzen 7040 Series. It can react to CPU load and APU
temperature by switching between validated thermal profiles while leaving fan
speed control with the Framework embedded controller (EC).

> [!CAUTION]
> **Beta — active real-hardware soak testing.** The read-only and mutating paths
> have been exercised on the supported laptop, and the system service is now
> undergoing a multi-day soak that includes routine suspend/resume cycles.
> There is no packaged release yet. Mutating commands change EC thermal fan-curve
> endpoints; review the [supported platform](#supported-platform),
> [safety model](#safety-model), and [operations guide](docs/operations.md)
> before enabling them.

## Why it exists

On the supported laptop, the stock direct-APU fan curve has little influence
during ordinary CPU loads. A more responsive APU curve can ramp the fan sooner,
but directly taking over fan RPM or PWM would replace firmware safety behavior
with a userspace process.

`framework-fan` takes a narrower approach: userspace chooses between bounded
profiles, and the EC continues evaluating its sensors and controlling the fan.
The included policy uses `Responsive`, `Boost`, and fail-closed `Degraded`
states. Every decision can be observed, recorded, explained, and replayed before
the daemon is allowed to make the corresponding change.

## Architecture

```mermaid
flowchart TD
    Cpu["CPU load<br/><code>/proc/stat</code>"] --> Sampler
    Power["AC / battery state<br/><code>power_supply</code>"] --> Sampler
    Hwmon["Temperatures + fan RPM<br/><code>cros_ec hwmon</code>"] --> Sampler

    subgraph App["framework-fan userspace"]
        Cli["framework-fanctl<br/>inspect · validate · record · replay · recover"]
        Daemon["framework-fand<br/>observe or mutating service"]
        Sampler["Typed telemetry sampler"]
        Policy["Pure policy reducer<br/>Responsive · Boost · Degraded"]
        Transaction["Verified profile transaction<br/>GET → validate → SET → GET"]

        Cli -->|"status / watch / record"| Sampler
        Cli -->|"replay / explain"| Policy
        Cli -->|"apply / restore"| Transaction
        Daemon --> Sampler
        Sampler --> Policy
        Policy -->|"mutating mode only"| Transaction
    end

    Config["Validated TOML policy"] --> Cli
    Config --> Daemon
    Transaction --> Device["Allowlisted EC host commands<br/><code>/dev/cros_ec</code>"]
    Device --> EC["Framework embedded controller<br/>automatic fan control"]
    EC --> Fan["Fan target / RPM"]
```

The policy reducer, protocol codecs, validators, and replay path are isolated
from the real clock, filesystem, and hardware. Production I/O is kept at narrow
Linux adapter boundaries; tests use deterministic fakes and fixtures.

## Safety model

The EC remains the final fan controller. `framework-fan` does not expose manual
RPM, manual PWM/duty, firmware flashing, GPIO, reboot, or generic raw EC
commands.

Before any thermal profile write, the mutating path:

1. Matches the complete supported platform fingerprint and sensor layout.
2. Reads the live configuration and preserves every throttle, warning, high,
   halt, and release threshold byte-for-byte.
3. Allows only the direct-APU `fan_off` and `fan_max` endpoints to change, within
   conservative platform-specific bounds.
4. Writes one complete thermal configuration, reads it back, and requires an
   exact match.
5. Reasserts EC automatic fan control after a verified change.

Missing, stale, malformed, or contradictory telemetry prevents a write.
Observe mode is structurally write-free: it cannot construct the transport used
by `apply`, `restore`, or the mutating daemon.

See [the full design](docs/design.md) for the command allowlist, transaction
ordering, recovery behavior, concurrency model, and test strategy.

## Supported platform

The current allowlist supports exactly one platform and firmware combination:

| Component | Required value |
|---|---|
| Laptop | Framework Laptop 13, AMD Ryzen 7040 Series |
| Mainboard revision | `FRANMDCP07`, revision `A7` |
| BIOS | Insyde `03.20` |
| EC | build `e0a4f2`, board version `10` |
| OS interface | Linux `cros_ec` hwmon plus `/dev/cros_ec` |

Other Framework models, board revisions, BIOS versions, EC builds, and sensor
layouts are rejected rather than guessed. Supporting another combination
requires an explicit platform definition and hardware validation.

## Build and inspect

Requirements are Linux, Rust 1.85 or newer, and GNU Make. The runtime crate has
no external Cargo dependencies.

```text
git clone https://github.com/cazlo/framework-fan.git
cd framework-fan
make build

# Hardware-independent configuration check
make run-fanctl ARGS="validate --config config/framework-fan.toml"

# Read-only platform, sensor, fan, and EC inspection
make run-fanctl ARGS="status"
```

`status` never issues an EC write, but the calling user still needs permission
to open `/dev/cros_ec`. A mismatch exits as unsupported and reports the exact
fingerprint or sensor-layout difference.

## Observe the policy

Start with the write-free daemon and inspect what it would do:

```text
make run-fand-observe ARGS="--config config/framework-fan.toml"
```

For a time-bounded trace that can be explained or replayed later:

```text
make run-fand-observe \
  ARGS="--config config/framework-fan.toml --record framework-fan.jsonl"

make run-fanctl \
  ARGS="explain framework-fan.jsonl --config config/framework-fan.toml"
```

Trace output is intentionally lossless and is not size-bounded or rotated, so
do not leave `--record` enabled indefinitely.

## Mutating operation and system service

`framework-fanctl apply`, `framework-fanctl restore`, and `framework-fand`
without `--observe` can write the EC. During the beta, do not treat the example
configuration as universal tuning or enable mutation without first reviewing
an observe-mode trace and the recovery procedure.

The repository includes a hardened systemd service, a dedicated service-user
definition, a scoped udev rule, and a suspend/resume hook. The manual installer
stages those assets but deliberately does **not** enable or start the mutating
service:

```text
make install-systemd
```

Read [the operations guide](docs/operations.md) before installation or
activation. It documents the exact write cadence, service permissions,
suspend/resume coordination, safe stop behavior, recovery order, and removal
considerations.

## Development

The canonical hardware-independent quality gate is:

```text
make check
```

It runs formatting, strict Clippy, all-target tests, the Rust 1.85 compatibility
check, and pinned-nightly line/branch coverage. Real read-only and write-capable
hardware tests are separate, ignored by default, and cannot be selected by
ordinary test commands.

Implementation evidence and the active beta/release checklist live in the
[implementation log](docs/impl-log/README.md). The project is licensed under
the [MIT License](LICENSE); adapted upstream code and attribution are listed in
[third-party notices](THIRD_PARTY_NOTICES.md).
