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
