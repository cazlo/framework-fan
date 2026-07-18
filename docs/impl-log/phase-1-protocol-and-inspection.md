# Phase 1: protocol and inspection

Status: Complete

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
- [x] Add an attribution/third-party notice before copying or adapting any
  Framework source; identify the exact source tag/commit and files used.
- [x] Confirm the crate's `rust-version = "1.85"` remains the intended MSRV and
  add an MSRV check that does not silently follow the newest installed compiler.
- [x] Keep the initial runtime dependency set empty.
- [x] For every proposed dependency, first add a decision row to
  `docs/impl-log/README.md` and test whether a focused local/std implementation
  is smaller and auditable.
- [x] Add test-only compile guards or path injection so default tests cannot
  resolve `/dev/cros_ec` or real `/sys`/`/proc` paths accidentally.
- [x] Install/configure `cargo-llvm-cov` 0.8.7 as development tooling, document
  its version, and verify nightly branch reporting on the first branched domain
  code.
- [x] Add a reproducible local `Makefile` for format, clippy, all-target unit
  tests, line/branch coverage, builds, and safe run modes. Keep the complete
  coverage report visible rather than publishing only a percentage.
- [x] Establish naming for test targets so `hardware_readonly` cannot select or
  be confused with future `hardware_write` tests.

Entry-scaffolding evidence (2026-07-18):

- Rust 1.85 remains the intentional minimum supported version; `Cargo.toml`
  continues to declare `rust-version = "1.85"`.
- Before the target existed, `make msrv` exited 2 with
  `make: *** No rule to make target 'msrv'.  Stop.`, establishing the tooling
  red step.
- `MSRV_TOOLCHAIN ?= 1.85.0` now pins `make msrv` to
  `cargo +1.85.0 check --all-targets --all-features`, and `make check` includes
  that target rather than relying only on the default installed compiler.
- The new standalone `make msrv` passed with Rust 1.85.0. The canonical
  `make check` also passed: formatting, strict Clippy, all 52
  hardware-independent tests, the pinned MSRV check, and pinned-nightly
  coverage with 100% of 1,331 lines, 170 functions, and 42 measured branches.
- `make mutation-ec` requires cargo-mutants 27.1.0 and reproducibly targets the
  stable protocol, restricted transport, deterministic fake, and safe local
  Linux boundary logic. An
  empty development-only feature includes the crate-private fake for mutation
  analysis without compiling it in default production builds. The target
  excludes only the three documented literal-equivalent version-accessor
  replacements from Slice 1.2; changes to the actual command versions remain
  mutation-tested. Before Slice 1.4 expanded this target to the Linux adapter,
  the combined target passed with 108 mutants: 82 caught and 26
  compile-time-unviable `Default` substitutions, with no missed or timed-out
  mutant. Slice 1.4 records its focused Linux mutation result below.
- The MSRV and mutation tools remain external development tooling; the runtime
  Cargo dependency set is still empty. Generated `mutants.out*` output is
  ignored.
- Slice 1.4 supplies the first substantive path guard: the production
  `/dev/cros_ec` constructor and libc implementation are absent under
  `cfg(test)`, while ordinary adapter tests require both an explicit injected
  path and injected syscall seam. Current `/sys` and `/proc`-related modules
  remain pure and have no host-path resolver. Separate `hardware_readonly`
  versus `hardware_write` target enforcement remains deferred to Slice 1.7.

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

- [x] Golden-test command IDs and versions for thermal GET (`0x0051`, v1), SET
  (`0x0050`, v1), and automatic fan control (`0x0052`, supported version).
- [x] Golden-test GET sensor 3 as exactly four little-endian bytes.
- [x] Golden-test a GET response as exactly eight little-endian `u32` values.
- [x] Golden-test SET sensor 3 as exactly nine little-endian `u32` values.
- [x] Assert 55 °C encodes as 328 K (`48 01 00 00`) and 85 °C as 358 K
  (`66 01 00 00`).
- [x] Reject every response length smaller or larger than the exact ABI size.
- [x] Reject truncated fields, impossible conversions, invalid sensor indexes,
  and caller-provided size overflow.
- [x] Table-test every documented EC result value and preservation of unknown
  result codes as structured errors.
- [x] Property-test serialize/parse round trips over generated valid thermal
  configurations without adding a runtime dependency.
- [x] Prove codecs do not depend on Rust struct layout, host padding, or
  transmute.

Green/refactor:

- [x] Implement explicit little-endian readers/writers in `ec::protocol`.
- [x] Separate command-envelope construction, result decoding, and thermal
  payload parsing so each is independently testable.
- [x] Expose no public generic raw-command API.
- [x] Retain the six host/release thresholds as a clearly named safety group.
- [x] Add exact source attribution for any constants or ABI logic adapted from
  Framework sources.
- [x] Run mutation testing on length checks, command versions, endianness, and
  EC-result comparisons once the codec stabilizes.

Progress evidence (2026-07-18):

- The focused red run, `cargo test --lib ec::protocol::tests`, failed at
  `src/ec/protocol.rs:15:46` with `error[E0425]: cannot find type
  ThermalConfig in this scope`; the other intentionally absent codec types and
  functions failed in the same compile, before implementation was added.
- The implementation uses explicit `u32::{to,from}_le_bytes` operations and
  fixed byte arrays. It contains no `unsafe`, `transmute`, native-layout cast,
  runtime dependency, filesystem/device access, or generic raw-command API.
- Typed envelopes use thermal GET `0x0051` v1, SET `0x0050` v1, and the empty
  all-fan automatic-control request `0x0052` v0. Version 1's indexed fan
  parameter is not exposed by this platform-scoped API.
- `ThermalSafetyThresholds` groups the three host and three release values
  behind read-only accessors; fan endpoints remain separate fields.
- The deterministic dependency-free generator round-tripped 2,048 checked
  configurations through GET response and SET request codecs.
- Every result from `EC_RES_SUCCESS` (0) through `EC_RES_DUP_UNAVAILABLE` (20)
  is table-tested; values outside that set retain their complete `u32` value in
  `EcResult::Unknown`.
- `THIRD_PARTY_NOTICES.md` records the exact Framework source revisions, files,
  and BSD-3-Clause notices. No third-party code was copied.
- Focused codec tests pass (12 tests), and the all-target suite passes (39
  hardware-independent tests).
- Pinned-nightly coverage passes with 100% of 808 lines, 124 functions, and 28
  measured branches. `ec::protocol` specifically covers 100% of 417 lines, 55
  functions, and 4 measured branches; six compiler regions remain unhit but
  contain no missed line, function, or measured branch.
- `cargo-mutants` 27.1.0 tested 73 protocol mutants: 52 were caught and 18
  were unviable. The only three reported misses are equivalent replacements of
  the version accessors with the literal they already return (GET v1 → `1`, SET
  v1 → `1`, and automatic fan control v0 → `0`); the golden command/version
  assertions cover the meaningful value changes.
- No real hardware path or command was accessed.

Checkpoint: `feat: implement typed EC protocol codecs`

## Slice 1.3: transport contracts and deterministic fake

Red tests:

- [x] Specify the internal `EcTransport` contract for command version, command
  ID, request bytes, response capacity, syscall failure, EC failure, and exact
  response bytes.
- [x] Test the restricted `ThermalEc` adapter emits the exact typed envelopes for
  GET, SET, and automatic-fan-control operations.
- [x] Test fake initialization with multiple sensor configurations.
- [x] Test deterministic GET/SET behavior, injected syscall errors, every EC
  result, malformed responses, readback drift, and queued one-shot failures.
- [x] Test the command journal records exact order and payloads after success and
  failure.
- [x] Test fake state is unchanged when a command fails before mutation.
- [x] Compile-fail or API-review that higher layers cannot issue arbitrary EC
  commands, RPM commands, or PWM commands.

Green/refactor:

- [x] Implement the narrow transport trait and restricted thermal wrapper.
- [x] Implement `FakeEcTransport` with no filesystem, clock, or global state.
- [x] Provide focused fake builders/helpers without letting tests bypass
  production validation.
- [x] Reach 100% line/meaningful branch coverage for protocol and fake modules.

Completion evidence (2026-07-18):

- The initial focused run,
  `cargo test --lib ec::transport::tests::restricted_adapter_emits_exact_get_set_and_automatic_envelopes`,
  failed before implementation with `E0405` for the absent `EcTransport` trait,
  `E0425` for the absent command, error, and journal types, and `E0433` for the
  absent restricted adapter. This established the red step.
- The raw `EcTransport`, command envelope, journal representation, and concrete
  adapter remain inside the private `ec::transport` module. The public EC
  surface re-exports only the typed `ThermalEc` operations and structured error
  types; it has no raw-command, RPM, or PWM operation.
- The deterministic fake initializes unique checked sensor/configuration pairs,
  decodes every normal GET and SET through the production codecs, preserves
  exact FIFO journal entries, and has no filesystem, clock, global state,
  unsafe code, or runtime dependency.
- Injected syscall and non-success EC outcomes are consumed once before SET
  mutation. Injected exact response bytes are explicitly post-command, so SET
  cannot report success while silently skipping its mutation; this also models
  ambiguous malformed SET responses and valid GET readback drift precisely.
- Focused EC tests pass (25 tests), and `make check` passes with 52
  hardware-independent unit tests. Pinned-nightly coverage is 100% of all 1,331
  library lines and all 42 measured branches. `ec::fake` covers 100% of 339
  lines and 12 branches; `ec::transport` covers 100% of 184 lines and 2
  branches; `ec::protocol` retains 100% line and measured-branch coverage.
- `cargo-mutants` 27.1.0 tested 38 targeted mutants across `ec::transport` and
  `ec::fake`: 30 were caught and 8 were unviable. Every unviable mutant was a
  generated `Default::default()` replacement for a deliberately non-`Default`
  type (`FakeEcTransport`, `ThermalConfig`, `CommandRecord`, `SensorIndex`,
  `TransportError`, or `EcError`); there were no missed or timed-out mutants.
- No real device, hardware path, filesystem, clock, process, or global state was
  accessed.

Checkpoint: `feat: add restricted EC transport and fake`

## Slice 1.4: local Linux ioctl adapter

Red tests around the safe boundary:

- [x] Test exact header fields: version, command, outsize, insize, and initial
  result.
- [x] Test contiguous header/shared-buffer sizing and reject arithmetic overflow
  before allocation or FFI.
- [x] Test short/negative syscall results, OS errors, non-success EC results,
  response-length contradictions, and successful response extraction.
- [x] Test read/write plus close-on-exec open options through an injected opener
  or boundary seam without opening the real device.
- [x] Assert the local ioctl request constant/layout against the official
  x86-64 Linux ABI value and add compile-time size/alignment checks.
- [x] Test no uninitialized response bytes can escape the adapter.

Green/refactor:

- [x] Implement a small local adapter using std/core FFI and local ABI
  definitions where practical; do not add a Cargo dependency merely to call one
  ioctl.
- [x] Confine unsafe code to `ec::linux`; add a specific `SAFETY` explanation to
  every unsafe block.
- [x] Ensure the FFI boundary knows nothing about sensors, profiles, fan policy,
  or thermal field meaning.
- [x] Map permission, missing-device, syscall, and EC-result failures into stable
  structured categories.
- [x] Record any truly untestable syscall line/branch as a narrow coverage
  exception; test everything immediately before and after it.
- [x] Confirm ordinary tests never open `/dev/cros_ec`.

Completion evidence (2026-07-18):

- The initial focused run,
  `cargo test --lib ec::linux::tests::official_x86_64_ioctl_abi_is_exact`,
  failed before implementation with `E0425` for the absent header size/type,
  ioctl request, initial result, and Linux transport symbols, plus `E0433` for
  the absent command buffer and contradiction type. This established the red
  step before any adapter implementation.
- The pinned Framework `framework-system` v0.6.5 source defines a `repr(C)`
  flexible header containing exactly five `u32` fields, uses ioctl magic
  `0xEC`, number 0, read/write direction, initializes result to `0xFF`, and
  interprets the syscall return as response byte count. The independently
  implemented x86-64 request is `0xC014EC00`; compile-time assertions require a
  20-byte, four-byte-aligned header. The pinned EmbeddedController header
  confirms `EC_RES_SUCCESS == 0` and the structured non-success results.
- `CommandBuffer` uses checked header-plus-maximum-shared-buffer sizing and an
  aligned, zero-initialized `Vec<u32>`. Request and response bytes are packed
  and extracted explicitly without transmute, padding assumptions, or
  uninitialized storage. Negative seam returns and returned lengths above
  `insize` are typed contradictions; short positive results return exactly the
  reported initialized bytes and then reach the existing exact typed-response
  validation.
- The injected seam verifies explicit test paths, `O_RDWR | O_CLOEXEC`, exact
  header/request bytes, ioctl value, generic open/ioctl failures, `ENOENT`, both
  `EPERM` and `EACCES`, EC failures, short/exact/contradictory results, close
  behavior, and zero-only response storage. The production default-device
  constructor and all real libc declarations/implementations are under
  `cfg(not(test))`; ordinary tests cannot resolve or open `/dev/cros_ec`.
- Unsafe review found only three libc call blocks in `ec::linux`, one each for
  open, ioctl, and close. Each has a local argument/lifetime/ownership `SAFETY`
  explanation. No other changed module contains unsafe code, and the boundary
  has no sensor, thermal, profile, or fan-policy knowledge.
- Focused Linux tests pass (12 tests). `make check` passes with 64
  hardware-independent tests, Rust 1.85.0 all-target/all-feature checking, and
  pinned-nightly coverage of all 1,697 measured library lines and all 46
  measured branches. `ec::linux` covers all 347 measured lines and all four
  measured branches.
- Targeted `cargo-mutants` 27.1.0 analysis of `src/ec/linux.rs`, excluding only
  the real `LinuxSyscalls` libc implementation and compile-guarded default-path
  constructor, tested 30 safe-boundary mutants: 27 were caught and three were
  compile-time-unviable `Default` substitutions for deliberately non-`Default`
  types. There were no missed or timed-out mutants.
- The expanded reproducible `make mutation-ec` gate was then rerun across the
  protocol, transport, fake, and Linux safe-boundary modules: 140 mutants were
  tested, 110 caught, and 30 compile-time-unviable, with no missed or timed-out
  mutant.
- The coverage-exception table names only the three real libc calls and the
  deliberately test-disabled default-path constructor. The injected seam
  covers all safe logic immediately before and after them; a real kernel/device
  call remains deferred to Slice 1.7's ignored read-only hardware target.
- No dependency, real device access, hardware test, actual ioctl, or commit was
  performed.

Checkpoint: `feat: add minimal Linux EC ioctl transport`

## Slice 1.5: platform identity and host discovery

Red tests using temporary fixture trees:

- [x] Match the exact manufacturer, product, board, BIOS, and EC identity fields
  required by the supported platform definition.
- [x] Reject missing, empty, malformed, permission-denied, conflicting, and
  unsupported identity fields with field-specific errors.
- [x] Discover `cros_ec` by hwmon `name`, independent of `hwmonN` ordering.
- [x] Map all expected sensors by label and reject missing, duplicate,
  unexpected, swapped, or malformed labels.
- [x] Parse temperature, actual RPM, and target RPM values with checked units.
- [x] Reject missing, nonnumeric, negative, overflowed, contradictory, or stale
  readings as designed.
- [x] Test fixture roots are explicit parameters and symlink/path behavior cannot
  escape the intended test root unexpectedly.
- [x] Test platform fingerprint equality, stable serialization fields, and
  useful mismatch diagnostics.

Green/refactor:

- [x] Implement `platform` definitions separately from filesystem readers.
- [x] Implement `hwmon` discovery against an injected root.
- [x] Preserve raw identity/telemetry values needed for diagnostics without
  permitting best-effort hardware guesses.
- [x] Reach full coverage for fixture-backed discovery and matching.

Completion evidence (2026-07-18):

- The first focused platform run,
  `cargo test --lib platform::tests::exact_supported_identity_matches_and_serializes_stably`,
  failed with E0425/E0433 for the absent supported definition, secure reader,
  identity function, and fingerprint. After the platform layer was green, the
  focused hwmon run failed with E0425/E0433 for absent discovery, sampling, and
  epoch APIs. A later regression test observed permission failure during layout
  revalidation incorrectly collapse to `ContradictoryLayout`; it failed with
  the exact observed and expected structured errors before the propagation fix.
- `platform` is pure and contains the exact A7/BIOS 03.20/EC `e0a4f2` plus EC
  board-version 10 definition and exact four-slot label layout. `host` owns the
  root-confined readers and robust EC report parser. Fingerprints compare
  normalized fields, retain the raw EC report for diagnostics, serialize fields
  in a stable order, and report all support mismatches in that order.
- `hwmon` finds `cros_ec` by `name` regardless of `hwmonN`, requires the exact
  `temp1`–`temp4` label mapping, and reads `tempN_input`, `fan1_input`, and
  `fan1_target` into checked `MilliCelsius`/`Rpm` values. Caller-supplied epochs
  make freshness explicit without inventing filesystem timestamps; the device
  name and label layout are revalidated before each sample.
- Fixture roots reject traversal and symlink escapes. Permission, missing, and
  other read outcomes use an injected deterministic seam. Unit-test builds have
  no production-root constructor; production hwmon class symlinks are confined
  to canonical targets below `/sys/devices`.
- Focused platform, host, and hwmon tests pass. The all-target suite passes with
  87 hardware-independent tests. Pinned-nightly coverage reports 100% of all
  measured library lines; the new platform, host, and hwmon modules each have
  100% line and function coverage. The final report covers 3,139 lines and 341
  functions, with 95.73% of 164 measured branches. Branch coverage was
  inspected: all
  meaningful hardware-independent decisions are exercised; remaining compiler
  regions are short-circuit/generic instrumentation artifacts or the existing
  documented OS boundaries.
- Rust 1.85.0 all-target/all-feature checking and strict Clippy pass. No runtime
  dependency, unsafe code, host sysfs read, hardware/device command, or commit
  was added or performed.
- The first targeted `make mutation-discovery` run tested 140 mutants in 47
  seconds: 108 were caught, 21 were compile-time-unviable, and 11 survived. The
  survivors exposed redundant EC missing-part flags and insufficient assertions
  around malformed hwmon names/files, zero-valued checked readings, normalized
  EC equality, and ordered mismatch formatting. The redundant branches were
  removed and focused tests were added for every meaningful survivor. The
  post-fix run used eight mutant workers under cargo-mutants' 16-task shared
  jobserver and tested 134 mutants in 14.9 seconds: 113 were caught and 21 were
  compile-time-unviable, with no misses or timeouts. `make mutation-discovery`
  is the reproducible target.
- Independent-review follow-up established three additional focused reds. The
  fingerprint test failed to compile with E0599 before the read-only accessor
  and private proof fields were added. The exact EC-field test expected
  `MissingPart` when `RO version` was absent but the old generic parser returned
  `Ok`. The canonical-label test expected `MalformedLabelFile` for
  `temp01_label` but discovery returned `Ok`. The focused suites are green after
  requiring exact RO/RW/build fields, preserving build case, ignoring unrelated
  `-ec:` diagnostics, rejecting noncanonical label filenames and leading-plus
  readings, and making `match_identity` the fingerprint's sole constructor.
- The verified production EC identity root is
  `/sys/class/chromeos/cros_ec`; the former debugfs path was removed. The two
  compile-guarded production sysfs constructors now have narrow entries in the
  global coverage-exception table, while all safe parsing, path confinement,
  and canonical-target logic remains fixture-covered. The fingerprint privacy
  compile-fail doctest passes.
- A fresh eight-worker mutation run after the independent-review changes tested
  145 mutants in 16 seconds: 118 were caught, 25 were compile-time-unviable,
  and two survived. The survivors inverted the repeated-field equality in
  `set_ec_build` and weakened the integer grammar's first disjunction. Focused
  tests now prove an identical repeated recognized EC field is accepted while
  a differing repeat conflicts, including a continuation that would otherwise
  hide the inversion. Empty, leading-plus, and nondigit readings are asserted
  independently, and the integer grammar was simplified so invalid syntax
  cannot fall through as overflow. The final eight-worker confirmation tested
  144 mutants in 16.1 seconds: 119 were caught and 25 were
  compile-time-unviable, with no misses or timeouts.
- The final canonical `make check` passes formatting, strict Clippy, all 87
  hardware-independent tests, Rust 1.85.0 checking, and pinned-nightly
  100%-line coverage.

Checkpoint: `feat: verify platform and discover EC telemetry`

## Slice 1.6: read-only status service and CLI

Red tests:

- [x] Test a status service composes platform identity, sensor mapping, hwmon
  values, and thermal GET results without issuing SET or AUTO_FAN_CTRL.
- [x] Test command-journal assertions prove status is read-only on every success
  and failure path.
- [x] Snapshot human output for supported, unsupported, partial, and failed
  status results.
- [x] Golden-test versioned JSON output, escaping, deterministic field order if
  emitted locally, raw Kelvin fields, and schema version.
- [x] Test broken-pipe and output errors without panicking.
- [x] Table-test exit codes for unsupported platform, permission, transport,
  malformed response, and presentation failures.
- [x] Test CLI argument validation without touching device or host paths.

Green/refactor:

- [x] Keep argument parsing/presentation thin; put behavior in library services.
- [x] Prefer a compact local parser/encoder if it remains safer and more
  auditable than an external dependency; record the decision either way.
- [x] Implement `framework-fanctl status [--json]` with no write-capable path.
- [x] Ensure diagnostics explain which platform/sensor expectation failed.

Completion evidence (2026-07-18):

- The first focused status test failed to compile because the GET-only EC
  capability, status service/report, and injected host APIs did not exist. A
  second presentation-focused red failed for the absent human/JSON, exit-code,
  writer, and CLI APIs.
- `ThermalReadEc` exposes only GET. Status is generic only over that capability,
  and the production opener returns an opaque GET-only adapter; compile-fail
  documentation proves SET and AUTO_FAN_CTRL cannot be named from the status
  boundary. The write-capable `ThermalEc` remains separate for later phases.
- Successful inspection validates identity and hwmon before opening the EC,
  then journals exactly four version-1 command `0x0051` GETs for sensors 0–3.
  Every host, open, and per-sensor failure path asserts no `0x0050` SET or
  `0x0052` AUTO_FAN_CTRL command is present.
- Human snapshots cover supported, unsupported, partial, and failed reports.
  Schema version 1 JSON has deterministic ordering, raw Kelvin fields, typed
  board-version output, and complete control-character escaping. The global
  dependency record explains why this fixed encode-only schema remains local.
- Exact arguments are `status` and `status --json`; all other forms return
  before host/device seams. Broken pipes return process success, other writer
  errors are presentation failures, and stable exit codes distinguish usage,
  unsupported platform, permission (including EC access denial), transport,
  malformed EC response, presentation, and verification failures.
- The final all-target suite passes with 101 hardware-independent tests. Strict
  Clippy and Rust 1.85.0 checks pass. LLVM reports 100% production-function
  coverage and 99.49% aggregate lines; the documented 21-line gap is confined
  to deliberately uncalled test-only generic/macro bodies plus the real-host
  composition boundary, so the canonical floor is 99.4%. Meaningful branches
  were reviewed and directly table-tested.
- `make mutation-status` tested 70 mutants with eight workers: 55 were caught
  and 15 were compile-time-unviable, with no misses or timeouts. The first run's
  three survivors added explicit error-priority and human-command tests before
  the clean confirmation.
- No runtime dependency, hardware access, real host read, SET, AUTO_FAN_CTRL, or
  commit was performed during implementation.

Checkpoint: `feat: add read-only status command`

## Slice 1.7: ignored read-only hardware verification

- [x] Create only `tests/hardware_readonly.rs`; do not create a write test in
  this phase.
- [x] Mark every real-hardware test ignored with a reason.
- [x] Verify exact platform identity and hwmon mapping.
- [x] Verify supported GET command/version and parse every live sensor response.
- [x] Assert the command journal/adapter path contains no SET or AUTO_FAN_CTRL.
- [x] Document the narrow invocation:
  `cargo test --test hardware_readonly -- --ignored`.
- [x] Do not run a broad `cargo test -- --ignored` command.
- [x] Capture sanitized validation results in this log without committing
  unnecessary machine identifiers.

Completion evidence (2026-07-18):

- Before the target existed,
  `cargo test --test hardware_readonly -- --ignored` failed with “no test target
  named `hardware_readonly`,” establishing the red without touching hardware.
- The only Phase 1 hardware integration file is `tests/hardware_readonly.rs`.
  Its single test is ignored with an explicit supported-hardware/read-only
  reason. Ordinary selection reports one ignored test and performs no host or
  device access.
- `make hardware-readonly` expands only to
  `cargo test --test hardware_readonly -- --ignored`; no broad ignored-test
  command was run. The first sandboxed invocation validated identity and hwmon,
  then failed closed at `/dev/cros_ec` open with ENOENT before any ioctl.
- The identical reviewed target was then invoked with host-device access. It
  passed in 0.01 seconds: the exact supported fingerprint and hwmon layout
  matched, the complete sample parsed, and all four live thermal configurations
  decoded through version-1 command `0x0051` GETs.
- The integration audit recorded one GET for each supported sensor and asserted
  that every command ID was neither `0x0050` SET nor `0x0052` AUTO_FAN_CTRL.
  The production factory exposed only `ThermalReadEc`; no write-capable API or
  hardware-write command was used.

Checkpoint after an explicitly invoked, successful read-only check:
`test: verify read-only EC inspection on supported hardware`

## Phase exit gate

- [x] Default tests pass with network disconnected and hardware inaccessible.
- [x] Protocol, units, fake transport, platform, hwmon, and status library code
  meet the line/branch target.
- [x] Any Linux syscall exception is exact, justified, and paired with an
  ignored real-hardware read test.
- [x] `status` cannot reach a write-capable API by construction.
- [x] No external runtime dependency was added without a recorded decision.
- [x] Format, clippy, all-target default tests, and coverage are green.
- [x] Every checkpoint commit is signed and reviewable.
- [x] Update this status and the phase index to `Complete`.
