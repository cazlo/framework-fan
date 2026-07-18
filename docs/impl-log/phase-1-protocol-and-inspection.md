# Phase 1: protocol and inspection

Status: In progress

Hardware authority: hardware-independent by default; narrowly invoked read-only
tests only

Design source: `docs/design.md` sections 5–10, 13, 16, 19, and 23

## Outcome

Deliver an auditable, dependency-minimal read path from typed EC requests and
fixture-backed host discovery through `framework-fanctl status`, without any
hardware mutation. At the end of the phase the ordinary suite is deterministic,
the local Linux ioctl adapter is isolated, and an ignored read-only test can be
run explicitly on the supported laptop.

## Entry decisions and scaffolding

- [x] Select the MIT license and add `LICENSE` for Drew Paettie.
- [ ] Add an attribution/third-party notice before copying or adapting any
  Framework source; identify the exact source tag/commit and files used.
- [ ] Confirm the crate's `rust-version = "1.85"` remains the intended MSRV and
  add an MSRV check that does not silently follow the newest installed compiler.
- [x] Keep the initial runtime dependency set empty.
- [ ] For every proposed dependency, first add a decision row to
  `docs/impl-log/README.md` and test whether a focused local/std implementation
  is smaller and auditable.
- [ ] Add test-only compile guards or path injection so default tests cannot
  resolve `/dev/cros_ec` or real `/sys`/`/proc` paths accidentally.
- [x] Install/configure `cargo-llvm-cov` 0.8.7 as development tooling, document
  its version, and verify nightly branch reporting on the first branched domain
  code.
- [x] Add a reproducible local `Makefile` for format, clippy, all-target unit
  tests, line/branch coverage, builds, and safe run modes. Keep the complete
  coverage report visible rather than publishing only a percentage.
- [ ] Establish naming for test targets so `hardware_readonly` cannot select or
  be confused with future `hardware_write` tests.

Checkpoint: `chore: establish test and coverage gates`

## Slice 1.1: checked units and domain values

Status: Complete

Red tests:

- [x] Test valid and invalid `SensorIndex` construction, including the supported
  sensor range and values that do not fit the wire representation.
- [x] Test exact Celsius↔Kelvin conversions at zero Celsius and the planned
  50/55/80/85 °C profile values.
- [x] Test invalid below-absolute-zero input and every implemented
  addition/subtraction overflow path.
- [x] Test millidegree Celsius conversion without implicit truncation; make the
  rounding/rejection rule explicit for non-integral EC degrees.
- [x] Test `Rpm`, `CpuUtilization`, `MonotonicTime`, and `SampleAge` bounds and
  formatting independently of calculation values.
- [x] Add table-driven boundary tests for implemented conversions, errors,
  checked arithmetic, and comparisons.

Green/refactor:

- [x] Implement small checked newtypes in the narrowest appropriate modules.
- [x] Keep raw integer conversion at input/output boundaries for the implemented
  sensor and temperature types.
- [x] Ensure temperature display formatting cannot be parsed back implicitly
  into policy
  calculations.
- [x] Run coverage and close every meaningful implemented
  constructor/conversion branch.

Progress evidence (2026-07-18):

- The initial focused test run failed because the new types did not exist,
  establishing the red step.
- `SensorIndex`, `Celsius`, `Kelvin`, and `MilliCelsius` are implemented without
  external crate dependencies.
- `make check` passes with 13 hardware-independent unit tests.
- Coverage for implemented library code is 100% of 210 lines, 35 functions, 316
  regions, and 18 measured branches.
- No hardware path or command was accessed.

Intermediate checkpoint: `feat: add checked thermal domain types`

Completion evidence (2026-07-18):

- The remaining focused test run failed because the RPM, CPU utilization,
  monotonic time, and sample-age types did not exist, establishing a second red
  step.
- CPU utilization rejects non-finite/out-of-range values and canonicalizes
  negative zero; telemetry values use checked integer/`Duration` boundaries.
- `make check` passes with 27 hardware-independent unit tests.
- Coverage for implemented library code is 100% of 391 lines, 69 functions, 627
  regions, and 24 measured branches.
- Runtime Cargo dependencies remain empty and no hardware path was accessed.

Checkpoint: `feat: add checked thermal and telemetry units`

## Slice 1.2: pure EC protocol codecs

Red tests:

- [ ] Golden-test command IDs and versions for thermal GET (`0x0051`, v1), SET
  (`0x0050`, v1), and automatic fan control (`0x0052`, supported version).
- [ ] Golden-test GET sensor 3 as exactly four little-endian bytes.
- [ ] Golden-test a GET response as exactly eight little-endian `u32` values.
- [ ] Golden-test SET sensor 3 as exactly nine little-endian `u32` values.
- [ ] Assert 55 °C encodes as 328 K (`48 01 00 00`) and 85 °C as 358 K
  (`66 01 00 00`).
- [ ] Reject every response length smaller or larger than the exact ABI size.
- [ ] Reject truncated fields, impossible conversions, invalid sensor indexes,
  and caller-provided size overflow.
- [ ] Table-test every documented EC result value and preservation of unknown
  result codes as structured errors.
- [ ] Property-test serialize/parse round trips over generated valid thermal
  configurations without adding a runtime dependency.
- [ ] Prove codecs do not depend on Rust struct layout, host padding, or
  transmute.

Green/refactor:

- [ ] Implement explicit little-endian readers/writers in `ec::protocol`.
- [ ] Separate command-envelope construction, result decoding, and thermal
  payload parsing so each is independently testable.
- [ ] Expose no public generic raw-command API.
- [ ] Retain the six host/release thresholds as a clearly named safety group.
- [ ] Add exact source attribution for any constants or ABI logic adapted from
  Framework sources.
- [ ] Run mutation testing on length checks, command versions, endianness, and
  EC-result comparisons once the codec stabilizes.

Checkpoint: `feat: implement typed EC protocol codecs`

## Slice 1.3: transport contracts and deterministic fake

Red tests:

- [ ] Specify the internal `EcTransport` contract for command version, command
  ID, request bytes, response capacity, syscall failure, EC failure, and exact
  response bytes.
- [ ] Test the restricted `ThermalEc` adapter emits the exact typed envelopes for
  GET, SET, and automatic-fan-control operations.
- [ ] Test fake initialization with multiple sensor configurations.
- [ ] Test deterministic GET/SET behavior, injected syscall errors, every EC
  result, malformed responses, readback drift, and queued one-shot failures.
- [ ] Test the command journal records exact order and payloads after success and
  failure.
- [ ] Test fake state is unchanged when a command fails before mutation.
- [ ] Compile-fail or API-review that higher layers cannot issue arbitrary EC
  commands, RPM commands, or PWM commands.

Green/refactor:

- [ ] Implement the narrow transport trait and restricted thermal wrapper.
- [ ] Implement `FakeEcTransport` with no filesystem, clock, or global state.
- [ ] Provide focused fake builders/helpers without letting tests bypass
  production validation.
- [ ] Reach 100% line/meaningful branch coverage for protocol and fake modules.

Checkpoint: `feat: add restricted EC transport and fake`

## Slice 1.4: local Linux ioctl adapter

Red tests around the safe boundary:

- [ ] Test exact header fields: version, command, outsize, insize, and initial
  result.
- [ ] Test contiguous header/shared-buffer sizing and reject arithmetic overflow
  before allocation or FFI.
- [ ] Test short/negative syscall results, OS errors, non-success EC results,
  response-length contradictions, and successful response extraction.
- [ ] Test read/write plus close-on-exec open options through an injected opener
  or boundary seam without opening the real device.
- [ ] Assert the local ioctl request constant/layout against the official
  x86-64 Linux ABI value and add compile-time size/alignment checks.
- [ ] Test no uninitialized response bytes can escape the adapter.

Green/refactor:

- [ ] Implement a small local adapter using std/core FFI and local ABI
  definitions where practical; do not add a Cargo dependency merely to call one
  ioctl.
- [ ] Confine unsafe code to `ec::linux`; add a specific `SAFETY` explanation to
  every unsafe block.
- [ ] Ensure the FFI boundary knows nothing about sensors, profiles, fan policy,
  or thermal field meaning.
- [ ] Map permission, missing-device, syscall, and EC-result failures into stable
  structured categories.
- [ ] Record any truly untestable syscall line/branch as a narrow coverage
  exception; test everything immediately before and after it.
- [ ] Confirm ordinary tests never open `/dev/cros_ec`.

Checkpoint: `feat: add minimal Linux EC ioctl transport`

## Slice 1.5: platform identity and host discovery

Red tests using temporary fixture trees:

- [ ] Match the exact manufacturer, product, board, BIOS, and EC identity fields
  required by the supported platform definition.
- [ ] Reject missing, empty, malformed, permission-denied, conflicting, and
  unsupported identity fields with field-specific errors.
- [ ] Discover `cros_ec` by hwmon `name`, independent of `hwmonN` ordering.
- [ ] Map all expected sensors by label and reject missing, duplicate,
  unexpected, swapped, or malformed labels.
- [ ] Parse temperature, actual RPM, and target RPM values with checked units.
- [ ] Reject missing, nonnumeric, negative, overflowed, contradictory, or stale
  readings as designed.
- [ ] Test fixture roots are explicit parameters and symlink/path behavior cannot
  escape the intended test root unexpectedly.
- [ ] Test platform fingerprint equality, stable serialization fields, and
  useful mismatch diagnostics.

Green/refactor:

- [ ] Implement `platform` definitions separately from filesystem readers.
- [ ] Implement `hwmon` discovery against an injected root.
- [ ] Preserve raw identity/telemetry values needed for diagnostics without
  permitting best-effort hardware guesses.
- [ ] Reach full coverage for fixture-backed discovery and matching.

Checkpoint: `feat: verify platform and discover EC telemetry`

## Slice 1.6: read-only status service and CLI

Red tests:

- [ ] Test a status service composes platform identity, sensor mapping, hwmon
  values, and thermal GET results without issuing SET or AUTO_FAN_CTRL.
- [ ] Test command-journal assertions prove status is read-only on every success
  and failure path.
- [ ] Snapshot human output for supported, unsupported, partial, and failed
  status results.
- [ ] Golden-test versioned JSON output, escaping, deterministic field order if
  emitted locally, raw Kelvin fields, and schema version.
- [ ] Test broken-pipe and output errors without panicking.
- [ ] Table-test exit codes for unsupported platform, permission, transport,
  malformed response, and presentation failures.
- [ ] Test CLI argument validation without touching device or host paths.

Green/refactor:

- [ ] Keep argument parsing/presentation thin; put behavior in library services.
- [ ] Prefer a compact local parser/encoder if it remains safer and more
  auditable than an external dependency; record the decision either way.
- [ ] Implement `framework-fanctl status [--json]` with no write-capable path.
- [ ] Ensure diagnostics explain which platform/sensor expectation failed.

Checkpoint: `feat: add read-only status command`

## Slice 1.7: ignored read-only hardware verification

- [ ] Create only `tests/hardware_readonly.rs`; do not create a write test in
  this phase.
- [ ] Mark every real-hardware test ignored with a reason.
- [ ] Verify exact platform identity and hwmon mapping.
- [ ] Verify supported GET command/version and parse every live sensor response.
- [ ] Assert the command journal/adapter path contains no SET or AUTO_FAN_CTRL.
- [ ] Document the narrow invocation:
  `cargo test --test hardware_readonly -- --ignored`.
- [ ] Do not run a broad `cargo test -- --ignored` command.
- [ ] Capture sanitized validation results in this log without committing
  unnecessary machine identifiers.

Checkpoint after an explicitly invoked, successful read-only check:
`test: verify read-only EC inspection on supported hardware`

## Phase exit gate

- [ ] Default tests pass with network disconnected and hardware inaccessible.
- [ ] Protocol, units, fake transport, platform, hwmon, and status library code
  meet the line/branch target.
- [ ] Any Linux syscall exception is exact, justified, and paired with an
  ignored real-hardware read test.
- [ ] `status` cannot reach a write-capable API by construction.
- [ ] No external runtime dependency was added without a recorded decision.
- [ ] Format, clippy, all-target default tests, and coverage are green.
- [ ] Every checkpoint commit is signed and reviewable.
- [ ] Update this status and the phase index to `Complete`.
