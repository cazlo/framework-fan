# Phase 3: observability and replay

Status: Complete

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

- [x] Golden-test metadata, sample, decision, proposed/completed action, and error
  records as independent JSON Lines variants.
- [x] Require schema version, record type, platform fingerprint, configuration
  digest, and complete raw telemetry inputs where applicable: monotonic/elapsed/age
  nanoseconds, optional sensor/RPM/power data, aggregate and ordered per-core CPU,
  exact APU-rise ratio, and structured validity issues.
- [x] Test exact escaping, finite number rules, strict `null` optionals,
  unknown/missing/duplicate/reordered fields, integer/array bounds, unsupported
  versions, malformed/truncated lines, blank lines, oversized records, and final
  line without newline.
- [x] Test schema decode→encode stability for canonical fixtures.
- [x] Test future unknown record/version behavior is explicit rather than
  accidentally accepted.
- [x] Test raw values needed for deterministic replay are copied through a narrow
  sampler-to-schema conversion seam and never reconstructed from formatted strings.
- [x] Test configuration digest stability and sensitivity to semantic changes;
  define whether irrelevant formatting affects it.

Green/refactor:

- [x] Decide and record whether a local JSON Lines codec is still smaller/safer
  than a dependency given the required correctness and escaping surface.
- [x] Keep on-disk schema types separate from evolving internal domain types.
- [x] Add checked-in small golden fixtures for every record variant/version.
- [x] Reject non-finite JSON values before encoding.

Checkpoint: `feat: define versioned telemetry trace schema`

Completion evidence (2026-07-18):

- **Completeness-regression red:** against the original Slice 3.4 schema,
  `timeout 30s cargo test --lib
  trace::tests::sample_round_trip_preserves_simultaneous_ac_and_battery_presence
  -- --exact --nocapture` failed (exit 101) with
  `InvalidSyntax { line: 1, offset: 536, detail: "unexpected, unknown, missing,
  duplicate, or reordered field" }`. The prior schema had collapsed power to
  one enum and rejected the required independent `power` object.
- **Red:** after adding `src/trace.rs`'s focused tests and the six checked-in
  `tests/fixtures/trace-v1/*.jsonl` fixtures, `timeout 30s cargo test --lib
  trace::tests:: -- --nocapture` failed as intended (exit 101) before the
  codec existed. The compiler reported 25 expected unresolved Slice 3.4
  symbols, including `decode_json_lines`, `encode_json_lines`, `TraceRecord`,
  `TraceSample`, `TraceContext`, `ConfigurationDigest`, and
  `MAX_RECORD_BYTES`.
- **Schema/API:** `src/trace.rs` defines the fixed v1 on-disk model separately
  from the sampler, policy, and transaction domains: `TraceContext`,
  `TracePlatformFingerprint`, `TraceSample`, `TraceDecision`, `TraceAction`,
  `TraceError`, and `TraceRecord`. Every line has ordered `schema_version`,
  `record_type`, complete normalized platform fingerprint, and configuration
  digest. Sample, decision, both action outcomes, and error records also
  require an unsigned raw `monotonic_ns`. A sample retains `elapsed_ns` (or
  `null`), exact `age_ns`, optional four raw millidegree-Celsius values,
  optional actual/target RPM, optional aggregate plus strictly ordered per-core
  raw finite CPU percentages, optional independent AC/battery availability,
  optional exact APU-rise numerator/denominator, and an explicit validity
  boolean paired with bounded structured `category`/`detail`/`context` issues.
  `TraceSample::from_telemetry`
  copies those values through a caller-supplied issue mapper, rejects duration
  nanosecond overflow and non-finite CPU values, and does not weaken sampler
  encapsulation. The encoder never derives any replay input from human
  `Display` text.
- **Strictness and compatibility:** only schema version 1 and the six named
  record types are accepted. Future versions return
  `UnsupportedSchemaVersion`; future record names return `UnknownRecordType`.
  The bounded local decoder accepts the exact fixed field order and rejects
  unknown, missing, duplicated, reordered, malformed, truncated, or trailing
  content rather than silently accepting it. It accepts a final record without
  a newline, rejects blank lines, and caps each record at 16 KiB; the encoder
  applies that same cap after canonical serialization, so it cannot return a
  record that the decoder rejects only for size. JSON strings use the reviewed
  shared `status::push_json_string` encoder and a matching strict decoder;
  non-finite floating values reject before encoding and after parsing, while
  aggregate and per-core CPU percentages additionally reject outside the
  source domain of inclusive 0–100. Optional values must have their exact
  schema shape; they cannot be replaced by display strings or permissive
  coercions.
- **Fixtures:** one canonical newline-terminated v1 JSON Line exists for each
  independent variant: `metadata.jsonl`, `sample.jsonl`, `decision.jsonl`,
  `proposed-action.jsonl`, `completed-action.jsonl`, and `error.jsonl`.
  Focused tests decode then byte-for-byte re-encode each fixture.
- **Digest definition:** `ConfigurationDigest` is explicitly tagged
  `fnv1a64:` and hashes a length-delimited canonical tuple of the current
  validated configuration semantics: version, baseline name, and profiles
  sorted by name with raw sensor index/Kelvin endpoints. It is an accidental
  mismatch detector, not a cryptographic integrity mechanism. Comments,
  whitespace, table ordering, and currently deferred configuration fields are
  formatting/non-behavioral and therefore do not change it; a represented
  profile endpoint change does. This behavior is directly tested.
- **Dependency decision:** no dependency was added, but the prior local-JSON
  row was revised rather than claimed as already sufficient. It now records
  that Slice 3.4 is a third, materially larger fixed schema and enumerates the
  additional signed/floating/optional/nested/framing grammar and its focused
  proof surface. The local decision remains bounded to exact ordered schemas,
  a 16 KiB record cap, and no generic JSON value tree; a future arbitrary or
  third-party JSON schema requires reconsidering an external dependency.
- **Green/focused checks:** after the completeness correction,
  `timeout 45s cargo test --lib trace::tests:: -- --nocapture` passed 12 tests;
  `timeout 60s cargo fmt --all --check`,
  `timeout 120s cargo clippy --lib --all-features -- -D warnings`, and
  `timeout 120s cargo +1.85.0 check --all-targets --all-features` passed. No
  coverage or mutation run was performed; those broad gates remain
  parent-owned.
- **Follow-up codec-invariant correction (2026-07-18):** `timeout 30s cargo
  test --lib trace::tests::encoder_keeps_json_lines_within_decoder_record_limit
  -- --exact --nocapture` first failed (exit 101): an oversized public error
  record encoded successfully and then decoded as `RecordTooLarge`. The final
  focused `timeout 45s cargo test --lib trace::tests:: -- --nocapture` passed
  14 tests, including exact 16 KiB/one-byte-over record boundaries and both
  aggregate and per-core CPU values at 0, 100, just below 0, and just above
  100. The encoder returns `TraceEncodeError::RecordTooLarge` or
  `TraceEncodeError::CpuUtilizationOutOfRange`; decoding out-of-range CPU
  values returns `TraceDecodeError::CpuUtilizationOutOfRange` with line/offset.
  The follow-up `cargo fmt --all --check`, `cargo clippy --lib --all-features
  -- -D warnings`, `cargo +1.85.0 check --all-targets --all-features`, and
  `git diff --check` also passed; no coverage or mutation run was performed.
- **Coverage-gate correction (2026-07-18):** the parent red checkpoint is
  preserved verbatim: `timeout 240s make check` passed formatting, strict
  all-target Clippy, and all 416 hardware-independent tests (ignored hardware
  tests not selected), then failed only pinned-nightly coverage at **97.89%**
  workspace lines against `COVERAGE_MIN_LINES=98.2`; `trace.rs` was **91.68%**
  lines (120/1442 missed) and **79.27%** branches (34/164 missed). The focused
  suite now has 21 in-memory tests. It covers platform conversion; digest
  variants; every record and availability; valid sampler aggregate/per-core,
  power, and rise copying; every conversion/encode error; optional shapes;
  strict JSON tokens, strings, unicode, numbers, overflow, line/record
  framing, CPU ordering, validity, and issue bounds. The one permitted bounded
  `timeout 120s make coverage` run passed: **98.30%** workspace lines,
  **91.95%** workspace branches, and `trace.rs` **96.72%** lines / **96.30%**
  branches (the run preceded the final valid-sampler and mapper additions).
  The only remaining trace exceptions are four exact structural parser guards,
  documented in the README coverage-exceptions table: Rust-string boundary,
  ASCII-hex `u32` parsing, grammar-validated `f64` parsing, and the
  65,536-core guard made unreachable by the 16 KiB record cap. No threshold or
  module exclusion changed. The final parent `make check` passed with 426
  hardware-independent tests, **98.58%** workspace lines, and `trace.rs` at
  **99.45%** lines / **98.21%** branches.
- **Mutation red checkpoint and boundary follow-up (2026-07-18):** the parent
  ran `timeout 300s cargo mutants --jobs 1 --timeout 10
  --minimum-test-timeout 5 --file src/trace.rs`. Its baseline passed and it
  found 250 mutants, but the overall command reached its 300 s cap before
  completion. Before that cap it reported meaningful misses for
  `MAX_RECORD_BYTES`'s `16 * 1024 -> 16 + 1024`, issue-count/individual
  category-detail-context boundaries and their `|| -> &&` combinations in
  both conversion validation and encoder validation, the aggregate/core
  finite `&& -> ||` combination, and `Cursor::bounded_string`'s exact limit.
  The focused suite now explicitly asserts `MAX_RECORD_BYTES == 16_384`,
  exactly `MAX_ISSUES`/one-over, and exactly `MAX_ISSUE_FIELD_BYTES`/one-over
  independently for category, detail, and context through direct conversion
  validation, mapper-backed `TraceSample::from_telemetry`, public encoding,
  and strict decoder strings. It also covers every finite aggregate/core
  None/Some combination and either-side non-finite value. Compact direct
  grammar cases cover initial non-zero integers, fractions, and signed
  exponents; the equivalent first-digit arithmetic mutation was removed by
  using `saturating_add(1)`.
- **Focused reproducibility and timeout handling:** `make mutation-trace` is
  pinned to cargo-mutants 27.1.0, accepts `MUTANTS_JOBS`, and targets only
  `src/trace.rs`. The same initial run observed timeout-only non-advancing
  mutations in `Cursor::ws`, three `Cursor::string` offset advances, and
  `Cursor::number_token`, and `valid_json_number`; narrow description-level
  `--exclude-re` patterns match only those named helpers' `+= -> *=` or `-=`
  arithmetic replacements, never a whole parser helper.
  `cursor_helpers_advance_promptly_and_number_grammar_keeps_first_digits`
  directly proves the unmutated whitespace/string/number cursor advances and
  terminates. The corrected target was then run exactly once as
  `MUTANTS_JOBS=1 timeout 420s make mutation-trace`: all 229 generated mutants
  completed in 4 minutes, with **210 caught**, **19 compile-time unviable**, **0
  missed**, and **0 timed out**. The single worker prevented CPU fan-out.
- **Final parent checkpoint:** `timeout 240s make check` passed with 426
  hardware-independent tests, 98.58% workspace lines, and `trace.rs` at
  99.45% lines / 98.21% branches. `MUTANTS_JOBS=1 timeout 420s make
  mutation-trace` also passed with no survivor or timeout.
- **Safety:** no real hardware path (`/proc`, `/sys`, DMI, hwmon,
  power-supply, or `/dev/cros_ec`) was opened. No ignored/hardware test,
  write-capable command, or git write command ran, and no Slice 3.5-or-later
  code was touched. No command exceeded its timeout.

## Slice 3.5: atomic record path

Red tests:

- [x] Emit metadata first, then complete sample/decision/action/error records in
  deterministic order.
- [x] Test flush/write failures, partial records, output already exists policy,
  owner permissions, cancellation, and bounded buffering.
- [x] Test proposed actions are clearly distinguishable from completed hardware
  writes.
- [x] Test observe-only recording cannot construct or call a write executor.
- [x] Test configuration/platform changes during a recording are represented or
  cause a clear stop rather than silently changing replay context.

Green/refactor:

- [x] Implement `framework-fanctl record OUTPUT.jsonl` with explicit ownership of
  output and cleanup policy.
- [x] Reuse the sampler and trace codec without embedding policy side effects.
- [x] Ensure errors remain replay/debug useful without logging unrelated system
  information.

Checkpoint: `feat: record deterministic observe-only traces`

Completion evidence (2026-07-18):

- **Red:** `src/record.rs` was created with only its `#[cfg(test)] mod tests`
  populated (22 tests referencing not-yet-existing production symbols) and
  `pub mod record;` added to `src/lib.rs`. `timeout 60s cargo test --lib
  record:: -- --nocapture` failed to compile as intended with 51
  unresolved-symbol errors (E0405/E0425/E0433), including `cannot find trait
  RecordSource`, `cannot find function run_record`, `run_cli`,
  `open_record_output`, `StandardIssueMapper`, and `next_epoch`/
  `next_deadline` (noted as "exists but is inaccessible" in `crate::watch`,
  confirming the deliberate choice not to widen that module's private
  scheduler arithmetic -- see below). This established the module's API
  surface and behavior before any production code existed.
- **A production bug the red-then-green cycle itself caught:** the first
  green implementation discarded the result of the trailing
  `TraceRecord::Error` write on the conversion-failure and context-changed
  paths (`let _ = emit(...)`), always reporting the *original* failure even
  when that secondary write itself failed against an already-broken sink.
  `conversion_failure_when_the_sink_is_already_broken_propagates_the_sink_error`
  failed with `left: Err(Conversion(TooManyIssues)) right:
  Err(Sink(Other))`, exposing the bug; it was fixed by consolidating all
  three "stop and try to explain why" call sites (conversion failure,
  context-changed, encode failure) through one `stop_with_error_record`
  helper that always propagates the *secondary* sink failure over the
  primary one it was trying to explain.
- **Design/API:** `RecordSource::sample(epoch) -> Result<TraceSample,
  TraceConversionError>` is the only observation capability `run_record`
  requires; a source owns both telemetry sampling and its conversion into
  the on-disk schema (via `TraceSample::from_telemetry` and a caller-chosen
  `TraceIssueMapper`), so orchestration never touches `crate::sampler`'s
  internal domain types directly. `run_record` writes `TraceRecord::Metadata`
  first and exactly once, then loops: check cancellation, sample, compare
  the sample's own `context` field against the context captured at
  metadata-write time, encode-and-write a `TraceRecord::Sample`, then
  schedule the next tick through the identical fixed-deadline, `O(1)`
  scheduler arithmetic `watch.rs` already proved safe (see below). Every
  record is fully serialized into one in-memory `String` and delivered with
  one `write_all` + `flush` before the next tick is even sampled, so nothing
  accumulates across ticks (bounded buffering) and a write/flush failure
  never leaves a torn line reported as success (`write_all` is all-or-error
  at the Rust API boundary; the return value never claims success for a
  failed call). `open_record_output` refuses to overwrite an existing
  destination (`create_new`) and creates a fresh file owner-only (`0600`),
  mirroring `snapshot.rs`'s established convention; unlike this crate's
  `/proc`/`/sys`/DMI/`/dev/cros_ec` production-only openers, it operates on
  a caller-supplied path, so it is ordinary, always-compiled, directly
  testable code exercised with real temporary directories exactly like
  `snapshot::capture_original_snapshot`'s own tests.
- **Output ownership and cleanup policy (chosen and tested):** refuse to
  overwrite (`AlreadyExists` is a `RecordOpenError`, mapped to
  `ExitCode::PolicyRefusal`); owner-only `0600` permissions, asserted
  directly on the real file's mode bits; and **leave a partial file in place
  on both cancellation and error** rather than deleting it -- every record
  already written is a complete, independently replayable JSON Lines prefix
  (metadata, zero or more samples, at most one trailing error record), so
  deleting it would destroy debugging evidence at exactly the moment it is
  most valuable. `cli_leaves_the_partial_output_in_place_after_a_mid_recording_error`
  proves this directly: after a context-changed failure, the real output
  file still exists and decodes to exactly `[Metadata, Sample, Error]`.
- **Bounded buffering:** `many_samples_stream_in_order_without_reordering_or_batching`
  drives 200 samples end-to-end through fixed one-record-at-a-time
  scheduling and asserts every decoded record lands at its exact expected
  position with the exact expected `monotonic_ns`, demonstrating streaming
  rather than any growing in-memory collection (the function signature
  itself has no `Vec<TraceRecord>` parameter or return that would require
  materializing a whole trace).
- **Config/platform-change policy (chosen and tested):** the context
  (platform fingerprint + configuration digest) is captured once, before the
  loop, from the metadata record. If a later sample's own `context` field
  differs, `run_record` stops with `RecordError::ContextChanged` and writes
  one trailing `TraceRecord::Error` that stays tied to the *original*
  context rather than silently adopting the new one --
  `context_change_mid_recording_stops_with_a_clear_error_using_the_original_context`
  asserts the error record's `context` field equals the original, not the
  changed, context. The production `LiveRecordSource` deliberately captures
  its context once at construction and returns it unchanged on every tick
  (a documented simplification, not a coverage gap: the comparison branch
  itself is fully exercised through a fake source that varies context across
  calls).
- **Observe-only structural proof:** `src/record.rs` has no import of
  `crate::ec`, `crate::transaction`, or any other write-executor capability
  (verified by source review of every `use` in the file); its only
  capability trait, `RecordSource`, returns a `TraceSample`/typed conversion
  error, never anything resembling an EC transport. No function in the
  module ever constructs a `TraceRecord::ProposedAction`,
  `TraceRecord::CompletedAction`, or `TraceRecord::Decision` -- confirmed
  both by review and by
  `run_record_never_emits_a_proposed_or_completed_action_or_decision_record`,
  which decodes every record a representative run produces and asserts each
  one is `Metadata`, `Sample`, or `Error`. Because this module has no EC
  capability of any kind, it structurally cannot construct or call a write
  executor, so it can only ever emit proposed/no action, never a completed
  one -- and today it emits neither, since Phase 4's policy/decision layer
  does not exist yet (decision/proposed-action records remain
  `crate::trace`-schema-supported for that future slice, not produced by
  anything in this one).
- **Scheduler arithmetic reuse decision:** `next_deadline`/`next_epoch` are
  duplicated verbatim into `src/record.rs` as private functions (with their
  own direct `Duration::MAX` regression test,
  `epoch_and_clock_overflow_at_the_scheduler_boundary_stop_with_a_structured_error`)
  rather than widening `watch.rs`'s already-complete, mutation-tested public
  surface for this slice. `ScheduleClock`/`Sleeper`/`Cancellation`/
  `ScheduleError`/`SleepOutcome` (already `pub`) are reused directly via
  `use crate::watch::{...}` with zero changes to `watch.rs`.
- **Green/focused checks:** `timeout 60s cargo fmt --all --check`,
  `timeout 120s cargo clippy --lib --all-features -- -D warnings`, and
  `timeout 60s cargo test --lib record:: -- --nocapture` (22 tests) passed.
  `timeout 240s cargo clippy --all-targets --all-features -- -D warnings`,
  `timeout 240s cargo test --all-targets --all-features` (448
  hardware-independent tests; both hardware integration tests remained
  ignored and were not selected), and `timeout 120s cargo +1.85.0 check
  --all-targets --all-features` all passed.
- **CLI wiring:** `framework-fanctl record OUTPUT.jsonl --config FILE` is
  wired into `src/bin/framework-fanctl.rs` via
  `framework_fan::record::run_production_cli`, following the exact
  `watch`/`apply`/`restore` dispatch pattern already in that file. A `make
  mutation-record` target was added mirroring `mutation-watch` (pinned
  `cargo-mutants` version guard, `--file src/record.rs`, `--exclude-re`
  covering only the `cfg(not(test))` production adapters
  `LiveRecordSource`/`LiveOpenError`/`ProductionTelemetryClock`/
  `ProductionScheduleClock`/`ProductionSleeper`/`ProcessCancellation`/
  `run_production_cli`); it was deliberately **not run** -- the parent runs
  mutation once the slice is stable.
- **Design amendment:** design.md §16 lists `framework-fanctl record
  OUTPUT.jsonl` without a `--config` flag, but `TraceContext` (§17) requires
  a `configuration_digest` on every line, and this program has no default
  `Configuration` value absent a TOML source (`ConfigurationDigest` can only
  be built `from_configuration`, and `Configuration` only exists after
  `config::validate` succeeds against a real document). `record` therefore
  requires `--config FILE`, mirroring `validate`/`profiles`/`replay`/
  `explain`'s identical flag. `docs/design.md` §16 has been updated to read
  `framework-fanctl record OUTPUT.jsonl --config FILE` to keep the design
  and implementation from silently diverging.
- **Safety:** no real `/proc`, `/sys`, DMI, hwmon, power-supply path, or
  `/dev/cros_ec` was opened; no ignored/hardware test, write-capable
  command, or git write command ran. `open_record_output`'s own tests use
  real temporary directories (unique per-process/sequence names, matching
  `snapshot.rs`'s established fixture convention) rather than any host path,
  and clean up via `Drop` (verified no leftover
  `framework-fan-record-*` directories remained in `/tmp` after the run).
  No Cargo dependency or `unsafe` code was added.
- **Not validated here (parent-owned):** coverage and mutation testing were
  deliberately not run; `make mutation-record` is defined but unexecuted.
- **Coverage follow-up (2026-07-18):** the parent orchestrator's workspace
  coverage gate passed, but a per-file check found `src/record.rs` at
  73.53% branch coverage, all in deterministic presentation/mapping code the
  22-test red/green cycle above happened not to exercise directly:
  `RecordError`'s and `RecordOpenError`'s `Display` arms,
  `From<RecordEmitError> for RecordError`, `record_open_error_code`,
  `record_error_code`, `io_error_code`, and `write_text_or_exit`'s
  broken-pipe/other-write-error arms. Nine focused tests were added to the
  existing `#[cfg(test)] mod tests` (golden `Display` strings mirroring
  `lock.rs`'s `lock_errors_have_stable_display_messages` precedent, direct
  calls into each private mapping function for every arm, and a
  broken-pipe/other-error writer pair reusing `watch.rs`'s established
  failing-writer pattern) with no production code changes -- all previously
  uncovered arms mapped exactly to their documented `ExitCode`/message and
  no bug was found. `record.rs`'s suite is now 30 tests; the full workspace
  suite is 456 tests, all passing.

- **Parent broad gate and mutation (2026-07-18):** after independently
  inspecting the slice and coverage-fix diffs, the orchestrator ran canonical
  `timeout 400s make check`: formatting, strict all-target Clippy, all 456
  hardware-independent tests (ignored hardware tests not selected), Rust
  1.85.0 all-target/all-feature checking, and pinned-nightly coverage all
  passed at 98.51% workspace lines. `record.rs` reports 97.40% lines and
  every remaining listed miss is a test-module guard line (never-called
  seams/`panic!` guards, the accepted pattern the README documents for
  sibling modules); every production arm is covered. The parent then ran
  `MUTANTS_JOBS=1 timeout 580s make mutation-record` exactly once: 45
  mutants tested in 43 seconds, 31 caught, 14 compile-time-unviable
  `Default::default()` substitutions, 0 missed, 0 timeouts.

## Slice 3.6: deterministic replay

Red tests:

- [x] Feed recorded samples and recorded monotonic timestamps to a fake/pure
  decision consumer without reading live files, clock, or EC device.
- [x] Assert exact old state, new state, desired profile, and reason sequence—not
  only final state.
- [x] Replay the same trace repeatedly and assert byte-for-byte equivalent
  machine output.
- [x] Test metadata/config digest mismatch, unsupported version, sequence gaps,
  out-of-order/backward timestamps, missing records, action inconsistencies, and
  embedded error records.
- [x] Assert replay cannot open `/dev/cros_ec` and has no write executor.
- [x] Test alternate validated config input changes only policy-derived records
  and is clearly labeled.

Green/refactor:

- [x] Implement `framework-fanctl replay INPUT.jsonl [--config FILE]` over pure
  replay orchestration.
- [x] Keep recorded facts distinct from newly computed decisions.
- [x] Make deterministic replay fixtures usable directly by Phase 4 policy tests.

Checkpoint: `feat: replay traces without hardware access`

Completion evidence (2026-07-19):

- **Red:** `src/replay.rs` did not exist. Its first version populated only
  `#[cfg(test)] mod tests` (referencing not-yet-existing production symbols)
  plus a temporary generator test that printed the checked-in fixture text
  (removed once the fixture file existed), and `pub mod replay;` was added to
  `src/lib.rs`. `timeout 120s cargo test --lib replay:: -- --nocapture` failed
  immediately, but for a real filesystem reason rather than a placeholder one:
  the test module already `include_str!`'d the not-yet-created checked-in
  fixture, so the compiler reported `error: couldn't read
  src/../tests/fixtures/trace-v1/replay-small.jsonl: No such file or directory
  (os error 2)` at both `include_str!` call sites, refusing to compile the
  test binary at all. This module's production API and its comprehensive test
  suite were designed together (the seam design required working through the
  decision-consumer contract, the action-inconsistency rule, and the
  alternate-config labeling scheme as one coherent whole before either half
  could be written usefully); the genuine failing-compile step above was
  preserved rather than fabricating a separate unresolved-symbol run. Once a
  placeholder fixture file existed, a first `cargo test` run against the full
  test module still failed for real, substantive reasons before the design was
  correct: `replay_records`'s original single-pass implementation called
  `consumer.observe()` for a `Sample` *before* checking that sample's
  timestamp ordering, so
  `replay_rejects_backward_or_out_of_order_timestamps` and
  `cli_maps_replay_structural_errors_to_verification_and_reports_the_message`
  panicked with `consumer exhausted` (the fixed test-double queues did not
  anticipate the consumer being invoked for the very sample that turns out to
  be out of order). This exposed a real design question -- should a
  structurally invalid trace ever partially execute policy logic on
  inconsistent data? -- resolved by splitting `replay_records` into two
  passes: `validate_trace_structure` proves the entire trace is sound (no
  `DecisionConsumer` observation at all) before a second, trivial pass invokes
  the consumer only once full structural validity is already established. The
  final `timeout 120s cargo test --lib replay:: -- --nocapture` run passed all
  44 tests.
- **Decision-consumer seam:** `pub trait DecisionConsumer { fn observe(&mut
  self, sample: &TraceSample) -> Option<ComputedDecision>; }`. It is called
  only for `TraceRecord::Sample` records, in trace order, each with its own
  recorded `monotonic_ns`; every other recorded record kind (including a
  Phase-4-produced recording's own `Decision`/`ProposedAction`/
  `CompletedAction`) passes through unchanged without ever being shown to the
  trait. This is the exact seam design §14's `fn step(config, state, sample)
  -> Decision` will implement in Phase 4: implementors hold their own running
  policy state across calls (`&mut self`), and nothing about the trait
  signature or `replay_records`'s orchestration needs to change when Phase 4
  arrives. `ComputedDecision { monotonic_ns, previous_state, next_state,
  desired_profile, reason }` mirrors `TraceDecision`'s shape without being
  tied to the on-disk schema, since a computed decision is never itself
  written back into a trace file. `ReplayRecord::{Recorded(TraceRecord),
  Computed(ComputedDecision)}` keeps recorded facts and policy-derived output
  as distinct enum variants (never conflatable by a caller pattern-matching on
  the type), and `replay_records` never constructs a `ProposedAction`/
  `CompletedAction`/`Decision` itself --
  `replay_never_constructs_a_proposed_or_completed_action_the_input_did_not_already_contain`
  proves this directly, and source review confirms the module has no
  `crate::ec`/`crate::transaction`/`crate::sampler` import of any kind (unlike
  `record.rs`/`watch.rs`, replay needs no scheduling, sleeping, or
  cancellation seam either, since it is a pure synchronous pass over an
  already-complete trace, not a live loop).
- **Action-inconsistency rule (chosen and tested):** a
  `TraceRecord::ProposedAction` is inconsistent unless a
  `TraceRecord::Decision` was seen since the start of the trace or the last
  resolved action (`ReplayError::ActionWithoutDecision`) --
  `replay_rejects_a_proposed_action_without_a_preceding_decision` and
  `replay_rejects_a_second_proposed_action_that_reuses_an_earlier_decision`
  (a second proposal without its own fresh decision still fails: decisions
  are not reusable). A `TraceRecord::CompletedAction` is inconsistent unless
  it exactly matches a currently outstanding `ProposedAction` for the same
  `sensor_index` with equal `candidate_fan_off_kelvin`/
  `candidate_fan_max_kelvin` (`ReplayError::CompletedActionWithoutProposal`)
  -- tested for no proposal at all
  (`replay_rejects_a_completed_action_with_no_outstanding_proposal_at_all`),
  mismatched candidate endpoints
  (`replay_rejects_a_completed_action_whose_candidate_endpoints_do_not_match_the_open_proposal`),
  and completing the same resolved proposal twice
  (`replay_rejects_completing_the_same_proposal_twice`). A full valid
  decision→proposed→completed sequence passes through completely unchanged
  (`replay_records_passes_through_a_well_formed_decision_proposed_and_completed_action_sequence_unchanged`),
  and that same test's fixture uses `NeverConsumer` to additionally prove the
  consumer is invoked only for `Sample` records. Simplification not tested:
  a second `ProposedAction` for a *different, already-open* sensor is not
  itself flagged (only "no fresh decision since the last resolved action"
  is checked); this narrower rule was sufficient for every acceptance
  scenario and keeps the state machine to one `HashMap<u32, TraceAction>`.
- **Other structural validation:** the trace must begin with
  `TraceRecord::Metadata` (`ReplayError::MissingMetadata`, tested for both an
  empty slice and a trace starting with a sample); a second `Metadata` record
  anywhere later is `ReplayError::UnexpectedMetadata`; recorded timestamps
  (`monotonic_ns` on every non-metadata record kind) must be non-decreasing
  (`ReplayError::TimestampOutOfOrder`, with an exact-equal-timestamp positive
  test alongside the backward-timestamp negative one); an embedded
  `TraceRecord::Error` passes through unchanged and does not stop replay
  (`replay_records_passes_through_an_embedded_error_record_unchanged_and_keeps_replaying`);
  unsupported schema version and malformed lines already come typed from
  `trace::decode_json_lines` and are wrapped as `ReplayError::Decode`
  (`replay_trace_maps_a_malformed_line_to_a_structured_decode_error`,
  `replay_trace_maps_an_unsupported_schema_version_to_a_structured_decode_error`).
- **Determinism:** `replaying_the_same_trace_repeatedly_yields_byte_for_byte_identical_output`
  replays identical trace text through three independently constructed fake
  consumers (fresh instances, since a consumer is mutated/exhausted across a
  run) and asserts the `encode_replay_output` text is byte-identical across
  all three; the same is proven again directly against the checked-in fixture
  in `replay_small_fixture_replays_byte_for_byte_identically_on_a_second_pass`.
- **Alternate-config labeling design (chosen and tested):** design §16's
  planned `replay INPUT.jsonl [--config FILE]` interface did not have a way to
  distinguish "an ordinary replay that happens to pass `--config`" from "an
  intentional what-if replay under a different configuration than what was
  recorded," yet the acceptance criteria require both a structured-error path
  for an unrequested digest mismatch and a clearly labeled alternate path.
  `docs/design.md` §16 was amended (mirroring Slice 3.5's own precedent of
  amending the planned CLI when reality demands an explicit safety flag) to
  `replay INPUT.jsonl [--config FILE [--allow-alternate-config]]`; §17 gained
  a paragraph describing the same behavior. `run_cli`'s resolution: no
  `--config` -> `alternate_configuration = false`, no digest check at all; a
  `--config` whose validated digest equals the trace's own recorded digest ->
  `false` (not alternate, just confirmed); a `--config` whose digest differs
  -> `ReplayError::ConfigDigestMismatch` (`ExitCode::Verification`) unless
  `--allow-alternate-config` was also given, in which case
  `alternate_configuration = true`. The label is a single top-level
  `ReplayOutput::alternate_configuration: bool`, never computed from whether
  the decisions actually differ:
  `alternate_configuration_label_appears_even_when_computed_output_happens_to_be_identical`
  feeds two consumers that happen to produce identical `ComputedDecision`
  sequences under `alternate_configuration` `false` and `true` and asserts the
  encoded header line still differs only in that field.
  `alternate_validated_config_input_changes_only_policy_derived_records` feeds
  two *different* consumers (simulating two different validated
  configurations) and asserts every `ReplayRecord::Recorded` entry is
  identical between the two runs while the `ReplayRecord::Computed` entries
  differ. `cli_digest_mismatch_without_allow_alternate_is_a_structured_error_and_never_replays`,
  `cli_digest_mismatch_with_allow_alternate_labels_output_as_alternate`, and
  `cli_digest_match_with_config_is_not_labeled_alternate` prove the same three
  cases end-to-end through `run_cli`.
- **CLI and machine output:** `run_cli` validates arguments (the fixed
  `replay INPUT.jsonl [--config FILE [--allow-alternate-config]]` shape,
  rejecting `--allow-alternate-config` without `--config` as a usage error
  since that argument shape does not exist) before ever calling `read_input`
  or `read_config`
  (`cli_validates_arguments_before_touching_input_or_config`, using
  panic-on-call fakes for both), then reads the trace input, decodes it,
  confirms leading metadata, resolves the optional config digest, and only
  then calls `replay_records`
  (`cli_maps_input_read_failure_to_a_stable_exit_code_before_touching_config`,
  `cli_maps_trace_decode_failure_to_verification_before_touching_config`,
  `cli_requires_leading_metadata_before_touching_config`, and
  `cli_maps_config_read_parse_and_semantic_failures_to_stable_exit_codes` each
  prove one stage fails before the next stage's seam is ever touched). Unlike
  `record`/`watch`/`apply`, replay never reads or matches live platform
  identity -- there is no host to verify against, only the trace's own
  already-recorded platform fingerprint -- so `run_cli` has no
  `PlatformIdentity`/`SUPPORTED_PLATFORM` parameter at all. Machine output is
  a small, versioned, self-designed JSON Lines presentation (not the trace
  schema itself, since replay output is asymmetric -- some lines wrap an
  entire recorded `TraceRecord`, others are a computed decision with no
  recorded counterpart): a `replay_header` line carries `schema_version` and
  `alternate_configuration`; a `recorded` line embeds `trace::encode_record`'s
  own canonical encoding verbatim as its `record` field's raw JSON value, so a
  recorded line's bytes are identical whether read from the original trace or
  from replay output; a `computed_decision` line has its own small explicit
  schema reusing `status::push_json_string`'s escaping. All three are golden
  string-tested, including a computed decision `reason` containing a quote,
  newline, and backslash to prove the shared escaper is actually exercised
  (`encode_replay_output_escapes_computed_decision_strings`).
- **Structural read-only, no-write-executor proof:** `src/replay.rs` has no
  `use` of `crate::ec`, `crate::transaction`, or `crate::sampler` (confirmed
  by source review of every `use` in the file, mirroring `record.rs`'s own
  established review style); there is no clock trait, no scheduling loop, and
  no `/dev/cros_ec` path or constant anywhere in the module -- replay is a
  pure synchronous pass over an already-decoded `&[TraceRecord]`, structurally
  simpler than `record.rs`/`watch.rs` in this respect since it has no live
  observation seam to prove safe, only an absence to review. The
  `#[cfg(not(test))] run_production_cli` reads only the two caller-named files
  through `std::fs::read_to_string` (the input trace and, if given, the
  config file) and uses `NullDecisionConsumer` (a documented Phase-3
  placeholder that never computes a decision, matching `record.rs`'s own
  documented absence of a real policy layer) -- it opens no `/proc`, `/sys`,
  hwmon, power-supply, DMI, or `/dev/cros_ec` path, and constructs no EC
  transport or write executor of any kind.
- **Fixture for Phase 4 reuse:** `tests/fixtures/trace-v1/replay-small.jsonl`
  is a small, hand-crafted, deterministic v1 trace (metadata plus three
  samples with rising then falling APU temperature, fan speed, and CPU
  utilization across three one-second ticks) generated once through this
  crate's own `trace::encode_json_lines` (to guarantee byte-exact schema
  conformance rather than hand-typed JSON) and checked in verbatim; no real
  telemetry, username, path, or serial appears anywhere in it.
  `replay_small_fixture_decodes_and_replays_deterministically` and
  `replay_small_fixture_replays_byte_for_byte_identically_on_a_second_pass`
  prove it decodes, replays, and reproduces byte-for-byte, and a future Phase
  4 policy test can `include_str!`/`trace::decode_json_lines` it directly
  without depending on any of this module's test-only fixture builders.
- **Coverage note on one documented `.expect()`:**
  `encode_replay_output`'s `trace::encode_record(...).expect(...)` call is
  reachable only if a caller hand-builds an invalid `TraceRecord` and threads
  it through `replay_records` unchanged (every record `run_cli`'s own path
  produces already came from `trace::decode_json_lines`, whose validation
  `trace::encode_record` only re-confirms); rather than leaving this as an
  unproven coverage exception, `encode_replay_output_panics_for_a_hand_built_invalid_recorded_sample`
  (a `#[should_panic]` test, mirroring `lock.rs`'s existing
  `panic::catch_unwind` precedent for exercising an intentionally-panicking
  path) directly constructs such a record and asserts the exact panic
  message, so the branch is genuinely executed and covered rather than
  requiring a README coverage-exceptions row.
- **Green/focused checks:** `timeout 60s cargo fmt --all --check`,
  `timeout 120s cargo clippy --lib --all-features -- -D warnings`, and
  `timeout 120s cargo test --lib replay:: -- --nocapture` (44 tests) passed.
  `timeout 240s cargo clippy --all-targets --all-features -- -D warnings`,
  `timeout 240s cargo test --all-targets --all-features` (500
  hardware-independent tests; both hardware integration tests remained
  ignored and were not selected), and `timeout 120s cargo +1.85.0 check
  --all-targets --all-features` all passed.
- **Clippy note:** `ReplayRecord` needed one documented
  `#[allow(clippy::large_enum_variant)]`: `ComputedDecision` deliberately
  does not repeat a full `TraceContext` (unlike every `TraceRecord` variant,
  which is why `TraceRecord` itself never triggered this lint), so it is
  much smaller than a boxed-or-not `TraceRecord`; a replay's
  `Vec<ReplayRecord>` stays bounded by the same 16 KiB-per-line trace this
  crate already holds fully in memory elsewhere, so boxing the larger variant
  was judged to add indirection without a measurable benefit.
- **CLI wiring:** `framework-fanctl replay INPUT.jsonl [--config FILE
  [--allow-alternate-config]]` is wired into `src/bin/framework-fanctl.rs` via
  `framework_fan::replay::run_production_cli`, following the exact
  `watch`/`record` dispatch pattern already in that file, placed before the
  catch-all `status` arm. A `make mutation-replay` target was added mirroring
  `mutation-record` (pinned `cargo-mutants` version guard, `--file
  src/replay.rs`, `--exclude-re 'run_production_cli'` for the sole
  `cfg(not(test))` adapter); it was deliberately **not run** -- the parent
  runs mutation once the slice is stable.
- **Not validated here (parent-owned):** coverage and mutation testing were
  deliberately not run; `make mutation-replay` is defined but unexecuted.
- **Safety:** no real `/proc`, `/sys`, DMI, hwmon, power-supply path, or
  `/dev/cros_ec` was opened; no ignored/hardware test, write-capable command,
  or git write command ran. No Cargo dependency or `unsafe` code was added.
  `docs/impl-log/prompts/phase-3-claude.md` was not touched.
- **Parent mutation run (2026-07-19):** the parent's single-worker `make
  mutation-replay` (cargo-mutants 27.1.0) reported 44 mutants (31 caught, 11
  unviable, 2 missed). Both misses were in `validate_trace_structure`'s
  completed-action endpoint check (`replace && with || `, line 290) and
  `parse_replay_arguments`'s `"replay"` command-guard (`replace ... with
  true`, line 462); neither had a test proving exactly one of the two
  checked conditions on its own forces rejection. Fixed with two new tests,
  `replay_rejects_a_completed_action_whose_fan_max_endpoint_does_not_match_the_open_proposal`
  and
  `replay_rejects_a_completed_action_whose_fan_off_endpoint_does_not_match_the_open_proposal`
  (each holds one candidate endpoint equal to the open proposal and varies
  only the other), and by adding `["notreplay", "in.jsonl"]` and `["watch",
  "in.jsonl", "--config", "c.toml"]` cases to the existing
  `cli_validates_arguments_before_touching_input_or_config` table (both
  otherwise replay-shaped, both rejected as usage errors via the same
  `never_read_config`/`never_read_input` seams). `cargo test --lib replay::`
  now runs 46 tests; full `cargo test --all-targets --all-features` (502
  hardware-independent tests) and `cargo fmt --all --check`/`cargo clippy
  --all-targets --all-features -- -D warnings` all still pass.

- **Parent broad gate and mutation re-run (2026-07-19):** after independently
  inspecting the slice and mutant-kill diffs, the orchestrator's canonical
  `timeout 500s make check` passed (502 hardware-independent tests, ignored
  hardware tests not selected, workspace coverage above the 98.2% floor;
  `replay.rs`'s only listed line misses are test-module never-called guard
  seams, the accepted pattern). The single-worker
  `MUTANTS_JOBS=1 timeout 580s make mutation-replay` re-run completed all 44
  mutants in 44 seconds: 33 caught, 11 unviable, 0 missed, 0 timeouts.

## Slice 3.7: shared explanation path

Red tests:

- [x] Format every structured decision reason, threshold comparison, dwell
  counter, validity failure, and proposed action consistently.
- [x] Assert live and replay explanation for the same sample/decision are equal.
- [x] Snapshot concise human and versioned machine explanation output.
- [x] Test sensitive/unrelated platform data is excluded.
- [x] Test `explain` rejects incomplete context rather than inventing a reason.

Green/refactor:

- [x] Implement one library explanation model used by live logs, replay, and
  `framework-fanctl explain`.
- [x] Preserve raw evaluated values and configured thresholds in reasons.

Checkpoint: `feat: explain live and replayed decisions`

Completion evidence (2026-07-19):

- **Red:** `src/explain.rs` was created with only its `#[cfg(test)] mod
  tests` populated (35 tests referencing not-yet-existing production
  symbols) and `pub mod explain;` added to `src/lib.rs`. `timeout 120s cargo
  test --lib explain:: -- --nocapture` failed to compile as intended with
  118 unresolved-symbol errors (`E0422`/`E0425`), including `cannot find
  struct ThresholdComparison`, `DwellCounter`, `ValidityFailure`,
  `ActionReason`, `Explanation`, `ExplainedTrace`, and `cannot find function
  format_human`/`encode_json_lines` (the last resolving to the wrong,
  inaccessible `status.rs`/`watch.rs` private functions of the same name,
  confirming the test module's own namespacing). This established the
  module's complete API surface and behavior before any production code
  existed.
- **Design/API:** `src/explain.rs` defines one structured, typed
  `ExplainedReason` sum type -- `Decision { previous_state, next_state,
  desired_profile, reason }`, `Threshold(ThresholdComparison)`,
  `Dwell(DwellCounter)`, `Invalid(ValidityFailure)`,
  `ProposedAction(ActionReason)`, `CompletedAction(ActionReason)` -- and one
  `Explanation { monotonic_ns, reasons: Vec<ExplainedReason> }` wrapper
  grouping every reason contributing to one tick. `ThresholdComparison`
  holds a raw evaluated `RawTemperature` (`MilliCelsius` or `Kelvin`, never
  reparsed from a formatted string), a raw `configured_threshold`
  (`RawTemperature` again), and a `ComparisonDirection`
  (`AtOrAbove`/`Below`). `DwellCounter` holds a closed `DwellSubject`
  (`BoostMinimumDuration`/`LowLoadExit`/`DegradedRecovery` -- design §14's
  three named dwell requirements, chosen as a closed enum rather than free
  text so the shared formatter never depends on caller-supplied wording),
  `current_count`, and `required_count`. `ValidityFailure` reuses
  `crate::trace::TraceIssue` directly rather than inventing a second
  category/detail/context shape. `ActionReason` holds a sensor and both
  previous and candidate `Kelvin` fan-curve endpoints; proposed-vs-completed
  stays distinct at the `ExplainedReason` enum-variant level (mirroring
  `TraceRecord::ProposedAction`/`CompletedAction`'s own convention) rather
  than a same-shaped variant with an easy-to-miss boolean field. Every type
  in the model is `Eq`-comparable (no `f64` anywhere), and none carries a
  `TraceContext`/`TracePlatformFingerprint` field.
- **One shared formatter, two presentations:** `ExplainedReason`/
  `Explanation` each implement `fmt::Display` for concise human text (one
  block per tick, one indented line per reason); `format_human(&ExplainedTrace)`
  wraps that with a versioned header and an explicit "(no explainable
  decisions, actions, or validity failures)" line for an empty trace rather
  than printing nothing. `encode_json_lines(&ExplainedTrace)` is the
  versioned machine presentation: a `explain_header` line, then one
  `explanation` line per tick with a `reasons` array whose elements carry a
  `kind` discriminator (`decision`/`threshold_comparison`/`dwell_counter`/
  `validity_failure`/`proposed_action`/`completed_action`) and that kind's
  own typed fields (`RawTemperature` becomes `{"unit":...,"value":...}`),
  reusing `status::push_json_string`'s escaping. Both presentations are
  golden-string-tested for every reason kind in one call
  (`encode_json_lines_encodes_every_reason_kind_with_a_stable_shape`,
  `format_human_produces_a_versioned_header_then_one_block_per_entry`).
- **Live vs. replay equality:** `explain_recorded_decision(&TraceDecision)`
  is the "live" entry point -- the exact struct a live daemon's own decision
  logging (design §18) would write. `explain_computed_decision(&ComputedDecision)`
  is the replay-derived entry point, from `crate::replay::DecisionConsumer`.
  Both build an identical `Explanation` shape and both are formatted only
  through `format_human`/`encode_json_lines`, so
  `explain_recorded_and_explain_computed_produce_byte_identical_output_for_equivalent_facts`
  constructs equivalent-valued `TraceDecision`/`ComputedDecision` values and
  asserts the formatted human and JSON output is byte-for-byte identical
  between the two entry points.
- **Reuse, not duplication:** `explain_records(records, consumer)` calls
  `crate::replay::replay_records` for every structural trace validation
  (leading metadata, non-decreasing timestamps, action consistency) and
  simply maps any `ReplayError` into `ExplainError::Trace` --
  `explain_records_maps_replay_structural_errors_through` proves an
  out-of-order-timestamp trace surfaces the identical `ReplayError::TimestampOutOfOrder`
  replay itself would report. It then walks the already-validated
  `ReplayRecord` sequence: `Metadata` and a healthy (valid) `Sample` produce
  no entry (nothing happened, not an error); an invalid `Sample` becomes one
  `Explanation` with one `ExplainedReason::Invalid` per recorded
  `TraceIssue`; `Decision`/`ProposedAction`/`CompletedAction`/`Error` records
  and any `ReplayRecord::Computed` decision each become their own
  `Explanation`. A recorded `TraceError` is presented as a validity failure
  (documented in `explain_trace_error`'s doc comment as the closest existing
  structured shape, avoiding a sixth reason kind). `explain_trace(input,
  consumer)` mirrors `replay_trace`'s own shape (decode, then explain) for
  library callers.
- **Incomplete-context rejection (defined precisely):** two distinct levels.
  Trace-level: `explain`'s CLI rejects a trace failing replay's own
  structural validation (missing/duplicate metadata, malformed JSON,
  non-monotonic timestamps, orphaned actions) before ever attempting an
  explanation, via the reused `ReplayError`
  (`cli_requires_leading_metadata_before_touching_config`,
  `cli_maps_trace_decode_failure_to_verification_before_touching_config`).
  Decision-level: `explain_decision(monotonic_ns, recorded: Option<&TraceDecision>,
  computed: Option<&ComputedDecision>)` is a focused pure function pairing
  one tick with what (if anything) explains it; when both are `None` it
  returns `ExplainError::NoDecisionForSample { monotonic_ns }` rather than
  inventing a placeholder reason
  (`explain_decision_rejects_a_sample_with_no_recorded_or_computed_decision`).
  This is deliberately distinct from `explain_validity` returning `None` for
  an already-valid sample, which is not an error -- a healthy tick
  genuinely has nothing to explain. `explain_records`'s own trace-walk never
  calls `explain_decision` for a tick that produced neither kind of
  decision (it simply emits no decision entry for that tick), so the
  rejection rule is proven as a focused, directly reusable library function
  without conflating "nothing happened" with "something happened but
  couldn't be explained."
- **Sensitive data excluded (structural, not filtered):** no type in this
  module -- `ThresholdComparison`, `DwellCounter`, `ValidityFailure`,
  `ActionReason`, `ExplainedReason`, `Explanation`, `ExplainedTrace` --
  carries a `TraceContext` or `TracePlatformFingerprint` field at all,
  mirroring `replay.rs`'s own documented choice not to repeat a full
  `TraceContext` in `ComputedDecision`.
  `explain_output_never_contains_platform_fingerprint_fields` feeds
  `explain_records` a full context-bearing trace (realistic `sys_vendor`,
  `board_name`, `bios_vendor`, `ec_build`, `bios_version`,
  `product_version`, and a real-shaped `fnv1a64:` digest) containing a
  decision, a proposed action, a completed action, and an error record, then
  asserts neither the human nor the JSON output of the full explained trace
  contains any of `"Framework"`, `"FRANMDCP07"`, `"INSYDE"`, `"e0a4f2"`,
  `"03.20"`, `"A7"`, or `"fnv1a64"`.
- **CLI:** `framework-fanctl explain INPUT.jsonl [--config FILE] [--json]`
  mirrors `replay`'s argument-validation-before-any-read convention
  (`cli_validates_arguments_before_touching_input_or_config`,
  `cli_maps_input_read_failure_to_a_stable_exit_code_before_touching_config`).
  Unlike `replay`, `explain` has no `--allow-alternate-config`: a `--config`
  whose digest differs from the trace's own recorded digest is
  unconditionally `ExplainError::ConfigDigestMismatch`
  (`cli_digest_mismatch_is_a_structured_error_and_never_explains`), since
  `explain` presents what actually happened, never a what-if. `--json`
  selects `encode_json_lines`; its absence selects `format_human`
  (`cli_happy_path_without_config_prints_human_output_by_default`,
  `cli_json_flag_prints_versioned_machine_output`). `design.md` §16 was
  amended from `explain INPUT.jsonl [--config FILE]` to `explain
  INPUT.jsonl [--config FILE] [--json]` to keep the design and
  implementation from silently diverging, mirroring Slices 3.5/3.6's own
  precedent of amending the planned CLI when a concrete flag is needed;
  §18's existing "a single `explain` presentation path should format both
  live and replayed policy decisions" sentence already matched this slice's
  design and needed no change.
- **Structural read-only, no-write-executor proof:** `src/explain.rs` has no
  `use` of `crate::ec`, `crate::transaction`, or `crate::sampler`'s live
  observer, and no clock trait of any kind (confirmed by source review of
  every `use` in the file, mirroring `replay.rs`'s own established review
  style) -- every input is either a caller-supplied structured value (tests,
  `explain_decision`) or an already-decoded/replayed `TraceRecord`/
  `ComputedDecision`. The `#[cfg(not(test))] run_production_cli` reads only
  the two caller-named files (`INPUT.jsonl` and, if given, `--config FILE`)
  through `std::fs::read_to_string` and reuses `crate::replay::NullDecisionConsumer`
  (matching `record.rs`'s/`replay.rs`'s own documented absence of a real
  Phase 4 policy layer) -- it opens no `/proc`, `/sys`, hwmon,
  power-supply, DMI, or `/dev/cros_ec` path, and constructs no EC transport
  or write executor of any kind.
- **Green/focused checks:** `timeout 60s cargo fmt --all --check`,
  `timeout 120s cargo clippy --lib --all-features -- -D warnings`, and
  `timeout 120s cargo test --lib explain:: -- --nocapture` (35 tests)
  passed. `timeout 240s cargo clippy --all-targets --all-features --
  -D warnings`, `timeout 240s cargo test --all-targets --all-features`
  (537 hardware-independent tests, up from 502; both hardware integration
  tests remained ignored and were not selected), and `timeout 120s cargo
  +1.85.0 check --all-targets --all-features` all passed.
- **CLI wiring:** `framework-fanctl explain INPUT.jsonl [--config FILE]
  [--json]` is wired into `src/bin/framework-fanctl.rs` via
  `framework_fan::explain::run_production_cli`, following the exact
  `watch`/`record`/`replay` dispatch pattern already in that file, placed
  before the catch-all `status` arm. A `make mutation-explain` target was
  added mirroring `mutation-replay` (pinned `cargo-mutants` version guard,
  `--file src/explain.rs`, `--exclude-re 'run_production_cli'` for the sole
  `cfg(not(test))` adapter); it was deliberately **not run** -- the parent
  runs mutation once the slice is stable.
- **Not validated here (parent-owned):** coverage and mutation testing were
  deliberately not run; `make mutation-explain` is defined but unexecuted.
- **Safety:** no real `/proc`, `/sys`, DMI, hwmon, power-supply path, or
  `/dev/cros_ec` was opened; no ignored/hardware test, write-capable
  command, or git write command ran. No Cargo dependency or `unsafe` code
  was added. `docs/impl-log/prompts/phase-3-claude.md` was not touched.
- **Follow-up coverage fix:** the parent's workspace-level coverage gate
  passed (98.21%, barely above the 98.2% floor), but `src/explain.rs` alone
  reported 95.36% lines with 17 uncovered production lines and 9/34 missed
  branches: `ComparisonDirection::Below`'s and `DwellSubject::DegradedRecovery`'s
  human `Display` arms, the JSON `Below`/`BoostMinimumDuration`/`LowLoadExit`
  arms, `explain_trace`'s success continuation into `explain_records`, the
  `--config FILE --json` five-argument shape in `parse_explain_arguments`,
  `leading_metadata_digest`'s non-metadata-first `MissingMetadata` arm, and
  `run_cli`'s error path when that arm fires. Six focused tests were added to
  close every one of those arms with exact-string/golden assertions rather
  than loose `matches!` checks: `comparison_direction_display_covers_both_variants`,
  `dwell_subject_display_covers_every_variant`,
  `encode_json_lines_encodes_the_below_direction_and_the_remaining_dwell_subjects`,
  `explain_trace_decodes_and_explains_a_well_formed_trace`,
  `cli_config_flag_reports_missing_leading_metadata_before_reading_config`, and
  `cli_config_and_json_flags_together_print_versioned_machine_output`. No
  production code changed -- every arm was already correct, just unexercised.
  `cargo test --lib explain:: -- --nocapture` now reports 41 tests (up from
  35), and `cargo test --all-targets --all-features` still reports the full
  hardware-independent suite green (543 tests, up from 537, both hardware
  integration tests still ignored).

- **Parent broad gate and mutation (2026-07-19):** after independently
  inspecting the slice and coverage-fix diffs, the orchestrator's canonical
  `timeout 500s make check` passed (543 hardware-independent tests, ignored
  hardware tests not selected, 98.27% workspace lines against the 98.2%
  floor; `explain.rs`'s only remaining listed line misses are test-module
  never-called guard seams, the accepted pattern). The single-worker
  `MUTANTS_JOBS=1 timeout 580s make mutation-explain` run completed all 67
  mutants in 73 seconds: 48 caught, 19 compile-time unviable, 0 missed,
  0 timeouts.

## Slice 3.8: representative trace collection and fixture review

This slice is read-only but touches live telemetry. It must not select a
write-capable binary/test mode.

- [x] Review the exact read-only record command and confirm the code path cannot
  issue SET or AUTO_FAN_CTRL.
- [x] Capture idle, transient load, sustained load, AC/battery, and
  suspend/resume traces separately. (Idle, transient-load, sustained-load,
  and continuous AC-present/battery-present state captured. Battery-only and
  suspend/resume legs were EXPLICITLY DEFERRED by Drew in the active
  conversation of 2026-07-19 -- they require his physical action and are
  tracked as pre-Phase-4 follow-up in PROVENANCE.md's "Pending scenarios"
  section; this checkbox is closed on the strength of that recorded
  decision, not on those captures existing.)
- [x] Record BIOS/EC/platform compatibility metadata needed for interpretation.
- [x] Review every trace for usernames, paths, serials, workload secrets, and
  unnecessary machine identifiers.
- [x] Minimize useful traces into deterministic fixtures while preserving
  relevant timing/thermal behavior.
- [x] Add fixture tests asserting exact record and eventual policy sequences.
- [x] Document provenance and sanitization beside checked-in fixtures.

Checkpoint: `test: add sanitized representative telemetry traces`

Live collection evidence (2026-07-19, orchestrator-run):

- **Command review before any live run:** the exact command class was
  `timeout <N>s ./target/debug/framework-fanctl record <OUT>.jsonl --config
  <CONFIG>` with the six-line responsive (55/85) configuration recorded in
  `tests/fixtures/trace-v1/PROVENANCE.md`. Reachable-capability review:
  `src/record.rs` contains no `crate::ec`, `crate::transaction`,
  `/dev/cros_ec`, `SET`, or `AUTO_FAN_CTRL` reference (verified by source
  grep and by reading every `use` declaration); the binary's `record` arm
  dispatches only to `record::run_production_cli`, whose only opens are the
  caller-named config file, `/sys/class/dmi/id` platform identity, the
  read-only cros-EC hwmon tree, `/proc`, the confined power-supply class
  root, and the newly created owner-only output file. No EC device open or
  write-capable command is reachable; the observe-only structural tests from
  Slice 3.5 cover the same property.
- **Captures (read-only, observe-only):** three runs on the supported
  Framework Laptop 13 AMD Ryzen 7040 host, each ended by `timeout`'s SIGTERM
  (per-line flush leaves every prefix valid): idle 32 samples; transient 45
  samples with a bounded 4-thread busy-loop burst (~15 s in, ~10 s long,
  each loop under its own `timeout 10s`); sustained 75 samples with an
  all-core 16-thread busy-loop (~55 s, each loop under `timeout 55s`). After
  each run, process inspection confirmed no busy-loop or recorder process
  remained. Load generation was pure computation; no EC or device command
  was issued by this slice, and the EC's own automatic control handled the
  fan response.
- **Compatibility metadata:** every capture's metadata line records the full
  public platform fingerprint (BIOS 03.20, EC build e0a4f2, board
  FRANMDCP07 A7) and configuration digest `fnv1a64:4a4f0cc5c17fd81d`;
  PROVENANCE.md tabulates the same fields beside the fixtures.
- **Raw-capture privacy review (parent):** all samples in all three raw
  captures are `valid:true` with empty issues, AC and battery both
  `present` throughout, and a case-insensitive scan for usernames, home
  paths, hostname, and serial-shaped strings found no matches; the schema
  itself carries no free-text fields beyond the bounded validity issues,
  which were empty. Raw captures live only in the session scratchpad and
  are deliberately NOT checked in (AGENTS.md forbids committing raw local
  telemetry); only the minimized verbatim-subset fixtures below enter the
  repository. The orchestrator independently re-verified each checked-in
  fixture is a byte-for-byte subset of its raw capture (`grep -vxFf` per
  file: 0 non-verbatim lines) before the checkpoint.
- **Pending legs resolved by explicit deferral:** battery-only and
  suspend/resume captures require physically unplugging AC power or
  suspending the machine -- both Drew-only actions. Asked in the active
  conversation on 2026-07-19, Drew chose "Defer both": Slice 3.8 closes with
  the three AC-powered captures, and the two remaining legs are tracked as
  follow-up in PROVENANCE.md before Phase 4 needs them.

Fixture minimization evidence (2026-07-19):

- **Scope:** this entry covers only the minimization, fixture tests, privacy
  re-review of selected lines, and provenance write-up performed against
  three raw read-only captures the orchestrator already collected and
  privacy-reviewed on the supported Framework Laptop 13 AMD 7040 platform
  (idle, transient-load, sustained-load; each a `record` run under a fixed
  `timeout`, ended by `SIGTERM`). The orchestrator's own review of the
  record command's reachable capability, the three capture runs themselves,
  and their whole-file privacy review are that separate evidence, recorded
  by the orchestrator; this entry does not repeat or re-claim them, and the
  first three checklist boxes above remain unchecked here because they are
  the orchestrator's to check.
- **Selection (verbatim, no fabrication):** each fixture keeps the raw
  capture's metadata line plus a small subset of its sample lines, in
  original order, selected only by line -- never edited, reordered, or
  renumbered. `idle.jsonl` keeps 11 of 32 raw samples (indices 1, 4, 7, 10,
  13, 16, 19, 22, 25, 28, 31); `transient-load.jsonl` keeps 13 of 45 (indices
  1, 5, 10, 16, 17, 19, 21, 24, 26, 30, 35, 40, 44, spanning pre-burst idle
  through the burst peak and recovery); `sustained-load.jsonl` keeps 14 of 75
  (indices 1, 5, 8, 9, 10, 14, 16, 20, 35, 50, 63, 64, 70, 74, spanning
  pre-load idle, the ramp, the overshoot peak, the sustained plateau, and the
  falling tail). Every selected fixture line was mechanically diffed against
  its corresponding raw-capture line and found byte-for-byte identical (no
  mismatches reported); `tests/fixtures/trace-v1/PROVENANCE.md` records the
  exact indices and the downsampling-cadence caveat (kept samples'
  `elapsed_ns`/`age_ns` still reflect the original ~1 Hz recorder cadence
  between *raw* samples, not between *kept* samples -- decode/replay only
  require non-decreasing `monotonic_ns`, which downsampling preserves).
- **Data correction:** the task briefing described the sustained scenario's
  peak as "77.9 &deg;C". Direct inspection of the raw capture shows the true
  instantaneous overshoot peak is 87.85 &deg;C (`monotonic_ns` 13001668537);
  ~76-81 &deg;C is instead the plateau the sensor settles onto for most of the
  sustained run. `sustained-load.jsonl` deliberately keeps the true 87850
  millicelsius overshoot sample, and this correction is recorded in
  `PROVENANCE.md` rather than silently matching the paraphrase.
- **Red:** ten new tests were added to `src/replay.rs`'s existing
  `replay::tests` module against the already-written fixture files, then
  four of their expected values were deliberately corrupted by one unit each
  (`idle`'s and `transient-load`'s first `monotonic_ns`, `sustained-load`'s
  first `monotonic_ns`, and its recorded APU overshoot value) to prove the
  assertions are sensitive rather than vacuous. `timeout 120s cargo test
  --lib replay:: -- --nocapture` failed exactly as expected: four named
  tests failed with an exact `left == right` value mismatch on precisely the
  corrupted field, all 52 other `replay::` tests still passed. The
  corruption was then reverted.
- **Green:** `timeout 120s cargo test --lib replay:: -- --nocapture` passed
  56 tests (up from 46), all ten new ones green:
  `idle_fixture_has_the_expected_record_and_timestamp_sequence`,
  `idle_fixture_decodes_and_reencodes_byte_for_byte`,
  `idle_fixture_replays_byte_for_byte_identically_on_a_second_pass`,
  `transient_load_fixture_has_the_expected_record_and_timestamp_sequence`,
  `transient_load_fixture_decodes_and_reencodes_byte_for_byte`,
  `transient_load_fixture_replays_byte_for_byte_identically_on_a_second_pass`,
  `sustained_load_fixture_has_the_expected_record_and_timestamp_sequence`,
  `sustained_load_fixture_decodes_and_reencodes_byte_for_byte`,
  `sustained_load_fixture_replays_byte_for_byte_identically_on_a_second_pass`,
  `sustained_load_fixture_preserves_the_exact_apu_temperature_ramp`. Each
  fixture's record-and-timestamp test asserts the exact leading
  `Metadata`-then-`Sample*` type sequence and the exact selected
  `monotonic_ns` list; the reencode test asserts
  `trace::encode_json_lines(&trace::decode_json_lines(text)?)` equals the
  fixture text byte-for-byte; the replay-determinism test asserts two
  independent `replay_trace` + `encode_replay_output` passes with a fresh
  `NullDecisionConsumer` each produce byte-for-byte identical output;
  `sustained_load_fixture_preserves_the_exact_apu_temperature_ramp` asserts
  the exact 14-value millidegree sequence of the 4th (`cpu@4c`) sensor.
- **Eventual policy sequences (explicitly not done here):** "Add fixture
  tests asserting exact record and eventual policy sequences" is checked
  above only for its record-sequence half. No policy/decision assertions
  were added or are possible yet -- Phase 4's real reducer does not exist.
  These three fixtures are ready for that future work through the exact
  seam `replay-small.jsonl` already documents:
  `include_str!`/`trace::decode_json_lines` the fixture, then feed its
  samples to the real `DecisionConsumer` implementation once it exists.
- **Privacy re-review (fixture lines only):** every selected fixture line
  (not the full raw captures, which is the orchestrator's own review) was
  independently re-checked. A structural check confirmed every decoded
  record's JSON key set across all three fixtures matches exactly the
  existing metadata/sample schema's key set, with no extra or unexpected
  field; a substring grep for path/hostname/serial/secret-shaped text found
  no matches. Result: PASS, no redaction needed. Full detail in
  `tests/fixtures/trace-v1/PROVENANCE.md`.
- **Provenance document:** `tests/fixtures/trace-v1/PROVENANCE.md` records
  the capture platform's public fingerprint fields, the exact capture
  command shape and a pointer to the orchestrator's own read-only-path
  review, the six-line configuration used (identical across all three
  captures, `configuration_digest` `fnv1a64:4a4f0cc5c17fd81d` in every
  metadata/sample line, verified directly), per-scenario descriptions and
  load-generation method, the downsampling rule and its `elapsed_ns` caveat,
  the privacy review result, and an explicit statement that battery-only and
  suspend/resume scenarios remain uncaptured pending Drew's physical action.
- **Validation:** `timeout 60s cargo fmt --all --check` passed. `timeout
  120s cargo clippy --all-targets --all-features -- -D warnings` passed.
  `timeout 240s cargo test --all-targets --all-features` passed 553
  hardware-independent tests (up from 543), both hardware integration tests
  still ignored and not selected.
- **Not validated here (parent-owned):** coverage and mutation testing were
  deliberately not run, matching this phase's established
  implementation-agent/parent split.
- **Safety:** no real `/proc`, `/sys`, DMI, hwmon, power-supply path, or
  `/dev/cros_ec` was opened by this entry's own work; no hardware test,
  write-capable command, or git write command ran; the three raw capture
  files were only read, never modified or committed verbatim.
  `docs/impl-log/prompts/phase-3-claude.md` was not touched.

## Slice 3.9: consolidated correctness/safety review

Phase 2 validated the consolidated review cadence (recorded there as Slice
2.10); Phase 3 follows it. One read-only reviewer examined the complete
phase diff `dd2411a..dc2bf0b` (slices 3.1-3.8) after all implementation
slices were checkpointed.

Review record (2026-07-19):

- **Reviewer scope/conduct:** independent read of every new module's
  production code against the diff, with the phase log treated as claims to
  verify rather than evidence; full default suite re-run (553 tests, no
  ignored hardware test selected); findings required severity, file:line,
  a concrete failure mode, and demonstrating evidence; style/naming/
  speculative items were out of bounds.
- **Result: no substantive correctness or safety findings.** Explicitly
  verified: structural read-only proof for watch/record/replay/explain (no
  `crate::ec`/`crate::transaction` import, no `/dev/cros_ec` open, no SET/
  AUTO_FAN_CTRL capability reachable; only the pre-existing `apply`/`restore`
  CLI arms receive a thermal writer); zero changes to frozen Phase 1-2
  modules; checked CPU counter arithmetic (idle+iowait, guest exclusion,
  wrap/reset, zero-delta) and the exhaustive `[0,100]` property; byte-
  identical O(1) scheduler arithmetic in both `watch.rs` and `record.rs`
  with the `Duration::MAX` regression asserted in each; trace v1 codec
  strictness with symmetric 16 KiB encoder/decoder caps and strict-order
  field grammar; shortest-round-trip `f64` Display encoding as the only
  on-disk float (deterministic re-encode) and no `HashMap` iteration in any
  output path (replay's `open_proposals` map is get/insert/remove only);
  two-pass replay validation (structure fully proven before any consumer
  observation); sampler epoch isolation and exact u128 cross-multiplied
  APU-rise comparisons; fixture/PROVENANCE privacy (public model-level
  fingerprint only; PII grep clean).
- **Documented simplifications accepted, not defects:** completed-action
  matching ignores `previous_*` endpoints, and a second same-sensor
  proposal overwrites the first in `open_proposals`. No Phase 3 producer of
  decision/action records exists, so neither has a reachable failure mode
  today; both are recorded here for Phase 4 to revisit when the real
  reducer starts emitting those records.
- **Orchestrator evaluation:** the parent independently inspected every
  slice diff during the phase and concurs with the no-findings verdict; no
  fix agent was needed for this review.

Checkpoint: folded into the phase exit-gate checkpoint below (no code
changed by review).

## Phase exit gate

- [x] CPU, power, sampler, clock, trace, replay, and explanation code meet the
  coverage target with deterministic tests. (Every production arm in the new
  modules is covered; the only remaining listed misses are test-module
  never-called guard seams and the narrow structural exceptions recorded in
  the README coverage-exceptions table. Focused mutation targets for cpu,
  sampler, watch, trace, record, replay, and explain all ended with 0
  missed and 0 timed-out mutants.)
- [x] Live watch/record paths are demonstrably read-only. (Structural proof:
  no `crate::ec`/`crate::transaction` import or write-executor capability in
  `watch.rs`/`record.rs`; confirmed independently by the orchestrator's
  Slice 3.8 command review and the Slice 3.9 consolidated review.)
- [x] Replay cannot access live telemetry, clocks, or EC transport.
  (`replay.rs`/`explain.rs` have no clock trait, no sampler observer, no EC
  import; production CLIs read only the two caller-named files.)
- [x] Schema fixtures and compatibility/error behavior are checked in. (Six
  per-variant golden fixtures, `replay-small.jsonl`, and the three
  live-derived minimized fixtures with PROVENANCE.md; unsupported-version/
  unknown-record/malformed/oversize behavior is strictly tested.)
- [x] Representative fixtures pass privacy review. (Slice 3.8's dual review:
  parent raw-capture scan plus per-line fixture re-review; battery-only and
  suspend/resume legs explicitly deferred by Drew on 2026-07-19.)
- [x] Format, clippy, all-target default tests, and coverage are green.
  (Final exit-gate `timeout 500s make check`: 553 hardware-independent
  tests, ignored hardware tests not selected, 98.26% workspace lines
  against the 98.2% floor, exit 0, run 2026-07-19.)
- [x] Every checkpoint commit is signed and reviewable. (`git verify-commit`
  passed for all eight Phase 3 checkpoints 5a53264, 3165cc8, 2386fc6,
  a4796b2, 90a12b6, ccd1062, b2d3932, dc2bf0b; the exit-gate docs
  checkpoint is signed the same way.)
- [x] Update this status and the phase index to `Complete`.
