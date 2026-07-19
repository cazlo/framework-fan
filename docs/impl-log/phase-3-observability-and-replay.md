# Phase 3: observability and replay

Status: In progress

Hardware authority: default tests use fixtures; live collection is read-only and
observe-only

Design source: `docs/design.md` sections 13, 16–19, and 23

## Outcome

Deliver deterministic telemetry sampling, `watch`, versioned JSON Lines record
and replay, and one explanation path shared by live and replayed decisions. Real
trace collection may read supported telemetry but must not issue thermal SET or
automatic-fan-control commands.

## Slice 3.1: CPU statistics parser and utilization deltas

Red tests:

- [x] Parse aggregate and per-core Linux `/proc/stat` CPU lines while ignoring
  unrelated records deliberately.
- [x] Test minimum and extended field counts, whitespace variants, large
  counters, malformed names/values, duplicate aggregate/core lines, missing
  aggregate data, and non-UTF-8 input policy.
- [x] Define idle/total arithmetic including idle+iowait and guest counter
  handling; encode the choice in named tests.
- [x] Test first sample (no delta), zero delta, 0%, 100%, fractional utilization,
  counter wrap/reset, hot-added/removed cores, and inconsistent snapshots.
- [x] Property-test utilization is finite and in `[0, 100]` for every accepted
  monotonic counter pair.
- [x] Test aggregate and per-core failures retain enough context without
  silently producing plausible values.

Green/refactor:

- [x] Keep parsing pure over bytes/text and delta calculation pure over typed
  snapshots.
- [x] Do not read `/proc/stat` inside the parser.
- [x] Reach full line/branch coverage and mutation-test counter arithmetic.

Checkpoint: `feat: parse CPU telemetry deterministically`

Completion evidence (2026-07-18):

- **Red:** after adding the focused parser/delta tests, `cargo test --lib
  cpu::proc_stat_tests:: -- --nocapture` failed as intended before production
  code existed: `E0425 cannot find type CpuSnapshot`, `E0425 cannot find
  function parse_proc_stat`, and `E0433 cannot find type CpuParseError`
  (25 unresolved-symbol errors in total). This established the tests' API and
  behavior before implementation.
- **Design/API:** `parse_proc_stat(&[u8])` is a pure byte parser returning a
  `CpuSnapshot` with mandatory aggregate counters and a `BTreeMap` of logical
  cores; it performs no filesystem I/O. It accepts only canonical `cpu` and
  `cpuN` records, rejects malformed/duplicate/missing CPU data with line and
  record context, and deliberately ignores unrelated *valid UTF-8* records.
  The explicit non-UTF-8 policy is fail-closed for the entire byte input,
  including unrelated records. `cpu_utilization_deltas` is separately pure
  over typed snapshots: first samples have no delta, hot-added/removed cores
  are omitted until paired, and any aggregate or paired-core contradiction
  returns a contextual error rather than a partial plausible value.
- **Arithmetic:** idle is `idle + iowait`; total is user through steal; guest
  and guest_nice are parsed but deliberately excluded because Linux already
  accounts for them in user/nice. Counter decreases are reset/wrap failures;
  an idle delta greater than total delta is an inconsistent snapshot. Zero
  elapsed counters yield 0%; all accepted monotonic pairs use the finite,
  checked `[0, 100]` `CpuUtilization` type. The named deterministic property
  test exhausts a constructed bounded set of accepted monotonic counter pairs
  and asserts this invariant for each one.
- **Green/focused checks:** `cargo fmt --all --check`, `cargo clippy --lib
  --all-features -- -D warnings`, and `cargo test --lib cpu:: -- --nocapture`
  passed (20 CPU tests). The wider safe checks also passed: `cargo clippy
  --all-targets --all-features -- -D warnings` and `cargo test --all-targets
  --all-features` (374 library tests; both hardware integration tests remained
  ignored and were not selected). After independent diff inspection, the
  orchestrator ran the canonical `make check` broad gate; formatting, strict
  all-target Clippy, the same 374-test suite, Rust 1.85.0 all-target/all-feature
  checking, and pinned-nightly coverage all passed.
- **Coverage:** `cargo +nightly-2026-07-18 llvm-cov --lib --all-features
  --workspace --branch --show-missing-lines --fail-under-lines 98.2` passed.
  `cpu.rs` reports 100.00% lines (514/514) and 100.00% branches (40/40); the
  workspace reports 98.37% lines, above its existing 98.2% floor. No new
  coverage exception was added.
- **Mutation testing:** the new focused `make mutation-cpu` target ran
  `cargo-mutants` 27.1.0 against only `src/cpu.rs`: 61 mutants, 49 caught, 12
  compile-time-unviable `Default::default()` substitutions for deliberately
  non-`Default` CPU domain types, 0 missed, and 0 timeouts. No exclusions were
  added.
- **Hardware statement:** no real `/proc`, `/sys`, DMI, power-supply path, or
  `/dev/cros_ec` was opened; no ignored tests, hardware command, write-capable
  command, or git write command was run. Inputs were byte strings and ordinary
  hardware-independent test fixtures only. No Cargo dependency or `unsafe`
  code was added.

## Slice 3.2: power and aggregate telemetry sampling

Red tests using injected roots and clock:

- [x] Discover AC/battery state by stable attributes rather than enumerated
  directory names.
- [x] Test AC present/absent/unknown, multiple supplies, malformed values,
  permission errors, and disappearing files.
- [x] Build a `TelemetrySample` with monotonic timestamp, elapsed interval, all
  expected temperatures, actual/target RPM, aggregate/per-core CPU utilization,
  and power state.
- [x] Test elapsed time comes only from the injected monotonic clock and rejects
  zero/backward/overflowed intervals.
- [x] Compute APU temperature rise per second with exact boundary tests and no
  dependence on display rounding.
- [x] Classify validity/age for missing, stale, malformed, duplicated, and
  contradictory inputs.
- [x] Test a partial read cannot combine values from inconsistent sampling epochs
  without being marked invalid.
- [x] Test every host filesystem error becomes data/structured error as designed,
  not a panic.

Green/refactor:

- [x] Implement the sampler over injected roots/readers and `FakeClock`.
- [x] Separate raw observation, typed conversion, and validity classification.
- [x] Keep a complete invalid sample replayable when doing so is safe.
- [x] Ensure default tests never read host `/proc`, `/sys`, or power-supply paths.

Checkpoint: `feat: aggregate typed telemetry samples`

Completion evidence (2026-07-18):

- **Red:** `cargo test --lib sampler:: -- --nocapture` was run immediately
  after adding the focused test module and before its production symbols
  existed. It failed to compile with 51 expected unresolved-symbol errors,
  including `E0433 cannot find type TelemetrySampler`, `PowerState`,
  `FakeClock`, and `E0425 cannot find function read_power_state`/
  `convert_observation`. This established the aggregation contract before the
  implementation.
- **Design/API:** new `src/sampler.rs` keeps the layers explicit:
  `FilesystemObserver` gathers an epoch-tagged `RawObservation` only through
  injected `RootedFileReader` roots; `convert_observation` performs pure typed
  conversion/delta/rise work; and `TelemetryValidity` contains the structured
  `TelemetryIssue` classification. `TelemetrySampler<C: MonotonicClock>` owns
  the prior sample and obtains timestamps only from its injected clock;
  `FakeClock` is the deterministic test implementation. There is deliberately
  no production default `/proc`, `/sys`, hwmon, DMI, or power-supply-path
  wrapper in this slice.
- **Power:** `read_power_state` identifies every direct child only by its
  `type` attribute. The explicit `online` allowlist is `UPS`, `Mains`, `USB`,
  `USB_DCP`, `USB_CDP`, `USB_ACA`, `USB_C`, `USB_PD`, `USB_PD_DRP`, `BrickID`,
  and `Wireless`; only `Battery` is read through `present`, and unknown or
  unrelated types are ignored. Directory names are never interpreted. Multiple
  supplies combine with logical-any semantics, absent relevant supplies remain
  `Unknown`, and missing/disappearing files, permission errors, malformed text,
  and invalid binary values become `PowerError` data rather than panics. An
  orchestrator-found regression test first demonstrated the prior `Mains`-only
  routing failure: `cargo test --lib
  sampler::tests::power_recognizes_all_external_supply_types_and_routes_batteries_separately
  -- --exact --nocapture` failed because `UPS` with `online=1` returned AC
  `Unknown`. The table now proves every allowlisted type, including `USB_C` and
  `USB_PD`, contributes AC presence while preserving Battery/unknown routing.
- **Integrity:** each raw component carries the epoch at which it was read.
  Epoch mismatches are invalid and their value is omitted, so a partial read
  cannot silently combine sampling epochs. A safely read sibling value remains
  in the otherwise-invalid `TelemetrySample`, making the complete diagnostic
  observation replayable without presenting it as valid. Existing exact hwmon
  errors supply missing/malformed/duplicate/contradictory classification; CPU
  parse/delta errors and all root-reader failures are similarly retained in
  `TelemetryIssue`.
- **Arithmetic:** zero, backward, and nanosecond-representation-overflow
  intervals are rejected. `ApuTemperatureRise` stores raw millidegree and
  nanosecond values and compares thresholds by exact integer cross
  multiplication; the 4,000/3,999 m°C/s boundary tests do not use a formatted
  temperature or a rounded floating-point presentation value.
- **Green/focused checks:** `cargo fmt --all --check`, `cargo clippy --lib
  --all-features -- -D warnings`, and `cargo test --lib sampler:: --
  --nocapture` passed (18 sampler tests). Wider safe checks also passed:
  `cargo clippy --all-targets --all-features -- -D warnings` and `cargo test
  --all-targets --all-features` (392 tests; the two hardware integration tests
  remained ignored and were not selected). After inspecting both the complete
  slice and the external-supply correction, the orchestrator ran canonical
  `make check`; formatting, strict all-target Clippy, the same 392-test suite,
  Rust 1.85.0 all-target/all-feature checking, and pinned-nightly coverage all
  passed.
- **Coverage:** `cargo +nightly-2026-07-18 llvm-cov --lib --all-features
  --workspace --branch --show-missing-lines --fail-under-lines 98.2` passed at
  98.44% workspace lines. `sampler.rs` reports 99.50% lines (803/807) and
  100.00% meaningful branches (38/38). The only three missed source lines are
  `convert_observation`'s defensive `apu_rise` `Err` arm; it is structurally
  unreachable in a converted filesystem observation because `HwmonSample` has
  private fields/no public constructor and `hwmon::read_sample` rejects every
  negative temperature, leaving its two non-negative parsed inputs unable to
  overflow checked subtraction. The underlying public `apu_rise` overflow is
  still directly tested with the widest valid `MilliCelsius` inputs. This
  narrow compiler/data-model exception is recorded in the README coverage
  table; no meaningful sampler branch is omitted.
- **Mutation testing:** `make mutation-sampler` (new focused target) ran
  `cargo-mutants` 27.1.0 against `src/sampler.rs` only: 60 mutants, 34 caught,
  26 compile-time-unviable `Default::default()` substitutions for deliberately
  non-`Default` domain types, 0 missed, and 0 timeouts. The initial run found
  three meaningful misses (type-whitespace validation and two APU-rise
  observability paths); focused tests were added, then the final run was clean.
- **No hardware access:** all inputs were in-memory fixture readers/byte
  strings and `FakeClock`; no real `/proc`, `/sys`, DMI, hwmon, power-supply
  path, `/dev/cros_ec`, ignored test, hardware command, or write-capable
  command was opened/run. No dependency or `unsafe` code was added, and no git
  write command (`add`, `commit`, `reset`, `clean`, etc.) was run.

## Slice 3.3: watch and structured live presentation

Red tests:

- [ ] Test one-shot and bounded multi-sample watch orchestration with a fake
  clock/sleeper; no wall-clock sleeps in unit tests.
- [ ] Test interval scheduling after slow reads, interrupted sleeps, clock
  anomalies, and clean cancellation.
- [ ] Snapshot human watch output and golden-test versioned JSON output for valid,
  degraded, and error samples.
- [ ] Test broken pipe exits cleanly and other output errors map predictably.
- [ ] Assert watch opens no write-capable EC path and emits no SET or
  AUTO_FAN_CTRL commands.

Green/refactor:

- [x] Implement `framework-fanctl watch [--json]` as a thin adapter.
- [x] Share formatting types with status without coupling calculation to display.
- [x] Keep foreground cancellation/process handling behind testable seams.

Checkpoint: `feat: add read-only telemetry watch`

Recovery evidence and bounded validation (2026-07-18):

- **Red-test record:** no pre-green failing execution was preserved with this
  interrupted handoff, so the five red-test checkboxes deliberately remain
  unchecked. The listed deterministic tests exist and pass, but this log does
  not claim a red observation it cannot substantiate.
- **Runaway incident and remediation:** the first catch-up implementation
  advanced a deadline one interval at a time. A fake clock jump to
  `Duration::MAX` therefore made the old test/mutation binaries spin once per
  missed nanosecond-scale interval. Four processes reached about 95–96% CPU
  for 7–9 minutes; the orchestrator interrupted the predecessor and terminated
  only the exact runaway PIDs `3155766`, `3156679`, `3157840`, and `3159163`,
  then verified they had exited and host CPU returned to normal. `next_deadline`
  now uses checked `elapsed / interval + 1` slot arithmetic and checked
  multiplication/addition to select the first fixed deadline after the read in
  O(1), with no loop proportional to elapsed time. Zero intervals, backwards
  time, end-of-`Duration` conversion/addition overflow, and missed intervals
  all return structured scheduler errors. The direct `Duration::MAX` regression
  was run first as `timeout 10s cargo test --lib
  watch::tests::scheduler_cancellation_and_overflow_boundaries_do_not_sample_again
  -- --exact`; it passed in 0.00 s (401 filtered), rather than hanging.
- **Production symlink confinement:** `LiveWatchSource::open` now calls
  `SecureRoot::allow_canonical_target("/sys/devices")` immediately after opening
  `/sys/class/power_supply`. This is the same narrow class-root pattern as
  `hwmon::discover_default_cros_ec`: power-supply class children may resolve
  into the kernel's `/sys/devices` tree, while every other canonical escape is
  still rejected. No live path was opened to validate it; non-test production
  code was compiled by the all-target Clippy and MSRV checks below.
- **Focused and broad bounded checks:** `timeout 30s cargo test --lib
  watch::tests:: -- --nocapture` passed all 10 watch tests; `timeout 60s cargo
  fmt --all --check`, `timeout 120s cargo clippy --all-targets --all-features --
  -D warnings`, and `timeout 120s cargo +1.85.0 check --all-targets
  --all-features` passed. `timeout 120s cargo test --all-targets --all-features`
  passed 402 tests, with ignored hardware integration tests not selected.
  `timeout 120s make coverage` passed at 98.47% workspace line coverage
  (98.2% gate); `watch.rs` reports 99.23% lines, 100.00% functions, and
  100.00% branches. The sole displayed `watch.rs` source miss is the
  `run_watch` epoch-overflow return: a real loop would need more than `u64::MAX`
  successful samples to reach it, so the exact error is instead asserted
  directly through `next_epoch(u64::MAX)`. LLVM attributes five aggregate
  misses to that one generic-call-site source line; this narrow accounting
  exception is recorded in the implementation-log README.
  The parent then repeated the direct `Duration::MAX` regression under a 10 s
  timeout (0.00 s test time) and ran the canonical `timeout 240s make check`;
  the complete gate passed in 5.6 s with the same 402 tests and 98.47% line
  coverage. Neither command selected an ignored hardware test.
- **Mutation evidence:** `MUTANTS_JOBS=1 timeout 120s make mutation-watch`
  completed once with a single worker (the tool's own 20 s per-test timeout was
  also in effect): 47 mutants, 38 caught, 9 compile-time-unviable
  `Default::default()` substitutions, 0 missed, and 0 timeouts. It was not
  retried and no parallel eight-worker run was made during recovery.
- **Read-only structural proof and boundaries:** `watch.rs` has no EC
  transport, transaction, SET, or `AUTO_FAN_CTRL` import/capability;
  `WatchSource` exposes only `sample`, and the binary routes `watch` directly
  to `run_production_cli` rather than a writer-bearing command path. The live
  adapter opens only the established read-only hwmon tree, `/proc`, and the
  confined power-supply root. Those OS/process-only `cfg(not(test))` paths
  (`LiveWatchSource`, production clocks/sleeper, and process cancellation) are
  compiled but not live-tested; `ProcessCancellation` currently always reports
  false, so a real graceful signal hook remains a production-readiness gap even
  though fake cancellation behavior is fully tested. No real `/proc`, `/sys`,
  DMI, hwmon, power-supply path, or `/dev/cros_ec` was opened by this recovery;
  no ignored, hardware-readonly, or hardware-write test/command was run and no
  hardware state changed. After every load-bearing command, process inspection
  found no remaining Cargo/rustc/test/mutation child process (only that
  inspection command's own sandbox/shell wrapper). This recovery agent sent no
  signal and made no git add/commit/reset/clean operation.

## Slice 3.4: versioned trace schema and JSON Lines codec

Red tests:

- [ ] Golden-test metadata, sample, decision, proposed/completed action, and error
  records as independent JSON Lines variants.
- [ ] Require schema version, record type, platform fingerprint, configuration
  digest, and monotonic values where applicable.
- [ ] Test exact escaping, finite number rules, unknown/missing/duplicate fields,
  unsupported versions, malformed/truncated lines, blank lines, oversized
  records, and final line without newline.
- [ ] Test schema decode→encode stability for canonical fixtures.
- [ ] Test future unknown record/version behavior is explicit rather than
  accidentally accepted.
- [ ] Test raw values needed for deterministic replay are never reconstructed
  from formatted strings.
- [ ] Test configuration digest stability and sensitivity to semantic changes;
  define whether irrelevant formatting affects it.

Green/refactor:

- [ ] Decide and record whether a local JSON Lines codec is still smaller/safer
  than a dependency given the required correctness and escaping surface.
- [ ] Keep on-disk schema types separate from evolving internal domain types.
- [ ] Add checked-in small golden fixtures for every record variant/version.
- [ ] Reject non-finite JSON values before encoding.

Checkpoint: `feat: define versioned telemetry trace schema`

## Slice 3.5: atomic record path

Red tests:

- [ ] Emit metadata first, then complete sample/decision/action/error records in
  deterministic order.
- [ ] Test flush/write failures, partial records, output already exists policy,
  owner permissions, cancellation, and bounded buffering.
- [ ] Test proposed actions are clearly distinguishable from completed hardware
  writes.
- [ ] Test observe-only recording cannot construct or call a write executor.
- [ ] Test configuration/platform changes during a recording are represented or
  cause a clear stop rather than silently changing replay context.

Green/refactor:

- [ ] Implement `framework-fanctl record OUTPUT.jsonl` with explicit ownership of
  output and cleanup policy.
- [ ] Reuse the sampler and trace codec without embedding policy side effects.
- [ ] Ensure errors remain replay/debug useful without logging unrelated system
  information.

Checkpoint: `feat: record deterministic observe-only traces`

## Slice 3.6: deterministic replay

Red tests:

- [ ] Feed recorded samples and recorded monotonic timestamps to a fake/pure
  decision consumer without reading live files, clock, or EC device.
- [ ] Assert exact old state, new state, desired profile, and reason sequence—not
  only final state.
- [ ] Replay the same trace repeatedly and assert byte-for-byte equivalent
  machine output.
- [ ] Test metadata/config digest mismatch, unsupported version, sequence gaps,
  out-of-order/backward timestamps, missing records, action inconsistencies, and
  embedded error records.
- [ ] Assert replay cannot open `/dev/cros_ec` and has no write executor.
- [ ] Test alternate validated config input changes only policy-derived records
  and is clearly labeled.

Green/refactor:

- [ ] Implement `framework-fanctl replay INPUT.jsonl [--config FILE]` over pure
  replay orchestration.
- [ ] Keep recorded facts distinct from newly computed decisions.
- [ ] Make deterministic replay fixtures usable directly by Phase 4 policy tests.

Checkpoint: `feat: replay traces without hardware access`

## Slice 3.7: shared explanation path

Red tests:

- [ ] Format every structured decision reason, threshold comparison, dwell
  counter, validity failure, and proposed action consistently.
- [ ] Assert live and replay explanation for the same sample/decision are equal.
- [ ] Snapshot concise human and versioned machine explanation output.
- [ ] Test sensitive/unrelated platform data is excluded.
- [ ] Test `explain` rejects incomplete context rather than inventing a reason.

Green/refactor:

- [ ] Implement one library explanation model used by live logs, replay, and
  `framework-fanctl explain`.
- [ ] Preserve raw evaluated values and configured thresholds in reasons.

Checkpoint: `feat: explain live and replayed decisions`

## Slice 3.8: representative trace collection and fixture review

This slice is read-only but touches live telemetry. It must not select a
write-capable binary/test mode.

- [ ] Review the exact read-only record command and confirm the code path cannot
  issue SET or AUTO_FAN_CTRL.
- [ ] Capture idle, transient load, sustained load, AC/battery, and
  suspend/resume traces separately.
- [ ] Record BIOS/EC/platform compatibility metadata needed for interpretation.
- [ ] Review every trace for usernames, paths, serials, workload secrets, and
  unnecessary machine identifiers.
- [ ] Minimize useful traces into deterministic fixtures while preserving
  relevant timing/thermal behavior.
- [ ] Add fixture tests asserting exact record and eventual policy sequences.
- [ ] Document provenance and sanitization beside checked-in fixtures.

Checkpoint: `test: add sanitized representative telemetry traces`

## Phase exit gate

- [ ] CPU, power, sampler, clock, trace, replay, and explanation code meet the
  coverage target with deterministic tests.
- [ ] Live watch/record paths are demonstrably read-only.
- [ ] Replay cannot access live telemetry, clocks, or EC transport.
- [ ] Schema fixtures and compatibility/error behavior are checked in.
- [ ] Representative fixtures pass privacy review.
- [ ] Format, clippy, all-target default tests, and coverage are green.
- [ ] Every checkpoint commit is signed and reviewable.
- [ ] Update this status and the phase index to `Complete`.
