# Implementation log

Status: planning

This directory turns the phases in `docs/design.md` into executable,
test-driven work. It is both the implementation checklist and the durable log
of what was validated. Update it as implementation proceeds; checked boxes must
correspond to code, tests, or recorded evidence in the repository history.

## Working rules

- Work in red-green-refactor slices and commit coherent green checkpoints.
- Default tests are entirely hardware-independent.
- Target 100% line and branch coverage for nontrivial hardware-independent
  library code.
- Explain every accepted coverage gap by exact boundary and test it as far as a
  fake or seam can reach.
- Keep read-only and write-capable hardware tests ignored, separate, and
  explicitly named.
- Obtain fresh permission from Drew immediately before any command capable of a
  hardware write. The environment acknowledgement is an additional guard, not
  permission.
- Prefer the standard library and a small local ioctl adapter. Record and
  justify any external Cargo dependency before adding it.
- Preserve the design's allowlist: thermal GET/SET and automatic fan control
  only. Never add manual RPM/PWM or generic raw EC commands.

## Phase index

| Phase | Checklist | Status | Hardware authority reached |
|---|---|---|---|
| 1. Protocol and inspection | [phase-1-protocol-and-inspection.md](phase-1-protocol-and-inspection.md) | Complete | Read-only only |
| 2. Safe profile transactions | [phase-2-safe-profile-transactions.md](phase-2-safe-profile-transactions.md) | In progress | Write-capable code; gated tests |
| 3. Observability and replay | [phase-3-observability-and-replay.md](phase-3-observability-and-replay.md) | Not started | Read-only/observe only |
| 4. Policy daemon | [phase-4-policy-daemon.md](phase-4-policy-daemon.md) | Not started | Writes only after explicit review and permission |
| 5. Hardened deployment | [phase-5-hardened-deployment.md](phase-5-hardened-deployment.md) | Not started | Deployment-specific approval |

Allowed status values are `Not started`, `In progress`, `Blocked`, and
`Complete`. When status changes, update both this table and the corresponding
phase document.

## Global definition of done

- [ ] The shipped behavior matches `docs/design.md`, or an explicit design
  amendment explains the difference.
- [ ] Every production module has focused success, boundary, and error tests.
- [ ] All hardware-independent tests pass without opening real device or host
  telemetry paths.
- [ ] `cargo fmt --check` passes.
- [ ] `cargo clippy --all-targets --all-features -- -D warnings` passes.
- [ ] `cargo test --all-targets --all-features` passes without ignored hardware
  tests being selected.
- [ ] Line coverage is 100% for nontrivial hardware-independent library code,
  or each remaining line is listed in the coverage exceptions table below.
- [ ] Branch coverage is inspected and all meaningful hardware-independent
  branches are exercised.
- [ ] Mutation testing has been applied to stable safety/policy code, with
  surviving meaningful mutants addressed or explained.
- [ ] Unsafe code is confined to the Linux transport boundary, locally
  justified, and surrounded by tested safe code.
- [ ] Machine-readable schemas are versioned and compatibility behavior is
  tested.
- [ ] No runtime Cargo dependency lacks a recorded rationale and license check.
- [ ] Public/adapted source retains required attribution.
- [ ] User-facing failure modes have structured error categories and stable exit
  code mapping.
- [ ] Hardware-write behavior was never exercised without explicit permission,
  exact platform checks, readback verification, and an applicable recovery
  path.
- [ ] Documentation covers installation, permissions, recovery, BIOS updates,
  and the boundary between read-only, observe, and write modes.

## Coverage exceptions

Keep this table empty unless a gap cannot be covered without a real kernel,
hardware, or process boundary. An exception names exact functions/branches,
not an entire file.

| Code location | Uncovered behavior | Why a fake is insufficient | Validation substitute | Tracking issue |
|---|---|---|---|---|
| `ec::linux::LinuxSyscalls::{open, ioctl, close}` | The three real libc calls and their kernel-return branches | The injected seam proves all safe inputs and outcomes but cannot prove that the running kernel accepts the request or that a real device returns the expected ABI | Compile and lint the non-test implementation; exercise every safe pre/post-boundary path through `TestSyscalls`; defer the real read-only command to Slice 1.7's ignored `hardware_readonly` target | Phase 1 Slice 1.7 |
| `ec::linux::LinuxEcTransport<LinuxSyscalls>::open_default_device` | Resolution and opening of the production `/dev/cros_ec` path | The constructor is deliberately absent under `cfg(test)` so an ordinary test cannot resolve or open the real device | Non-test all-target/MSRV compile checks plus explicit injected-path open tests; defer real-path use to Slice 1.7 | Phase 1 Slice 1.7 |
| `host::read_default_platform_identity` | Canonical opening and live layout of `/sys/class/dmi/id` and `/sys/class/chromeos/cros_ec` | The default constructor is deliberately absent under `cfg(test)`; fixtures prove root confinement and parsing but cannot prove the running kernel exposes the production class paths | Non-test all-target/MSRV compile checks plus explicit `SecureRoot` fixture tests; verify both live paths only in Slice 1.7's ignored `hardware_readonly` target | Phase 1 Slice 1.7 |
| `hwmon::discover_default_cros_ec` | Canonical opening of `/sys/class/hwmon` and confinement of its kernel-managed links below `/sys/devices` | The default constructor is deliberately absent under `cfg(test)`; fixtures prove strict and explicitly allowed canonical targets but cannot prove the live sysfs link topology | Non-test all-target/MSRV compile checks plus root/symlink fixture tests; verify the live class link only in Slice 1.7's ignored `hardware_readonly` target | Phase 1 Slice 1.7 |
| `status::LinuxStatusHost::{read_identity, read_telemetry}` | Thin composition over the preceding production sysfs constructors | Ordinary tests deliberately cannot resolve live host roots; every decision immediately after this wiring is exercised through `StatusHost` fakes | Non-test all-target/MSRV compile checks, exact fixture-backed host tests, and Slice 1.7's ignored read-only target | Phase 1 Slice 1.7 |
| `status::tests` generic early-return helpers | LLVM 21-line accounting gap from deliberately uncalled test-only opener closures and macro/generic instantiations; no production function is uncovered | Executing those bodies would violate the assertions that invalid/failed paths never open the device | All 101 tests pass, production functions report 100% function coverage, the named no-open assertions pass, and `make mutation-status` has no survivors | Compiler instrumentation artifact |
| `config::tests::never_read` and `config::run_cli`/`write_all_or_exit`/`write_profiles`'s generic instantiations | The panic body of a test-only injected `read_config` closure that must never be called (2 lines, listed by `--show-missing-lines`), plus a further LLVM per-monomorphization accounting gap from `run_cli`'s `A`/`S`/`R`/`W` type parameters (and the `impl Write` parameters on the small helpers it calls) being instantiated once per distinct argument-collection/closure/writer type across the CLI test suite; this shows up both as a summary line-count gap (`config.rs`'s reported total exceeds its `--show-missing-lines` list by 19) and as five reported "missed branches" that all resolve to guard/condition lines inside those same generic functions -- the same phenomenon as the `status::tests` row above, now compounded by a second generic `run_cli` | Executing the panic body would violate `argument_validation_completes_before_any_filesystem_access`'s assertion that invalid CLI arguments never reach the injected reader; the per-instantiation gap is inherent to source-based coverage merging distinct monomorphized function bodies, not a missing test, and `config::run_cli` reports 100% function coverage in the merged view | The merged `--show-missing-lines` view confirms only the two never-called lines are genuinely unexecuted; every argument shape, reader outcome, and writer outcome is otherwise exercised (including both directions of every real production branch in `config.rs`, verified against the merged per-branch text report), and `make mutation-config` has no survivors; `COVERAGE_MIN_LINES` moved from 99.4 to 99.3 to accommodate this file's aggregate contribution, mirroring how 99.4 already sat below status.rs's own 99.49% measured floor | Compiler instrumentation artifact |
| `snapshot::default_runtime_dir` | Resolution of the real `XDG_RUNTIME_DIR` environment variable | The default constructor is deliberately absent under `cfg(test)`, matching `host::read_default_platform_identity`'s existing pattern; the tested seam `snapshot::resolve_runtime_dir` takes an already-read `Option<&str>` and covers every absent/relative/absolute branch without touching the real environment | Non-test all-target/MSRV compile checks plus exhaustive `resolve_runtime_dir` unit tests | Phase 2 Slice 2.4 |
| `snapshot::capture_original_snapshot`'s `write_all`/`sync_all` failure mapping (2 lines) and `snapshot::load_original_snapshot`'s post-`open_confined_dir` `symlink_metadata` non-`NotFound` mapping (1 line) | The generic `SnapshotError::Io(kind)` passthrough on a write failure after the owner-only temporary file is already open, and on a stat failure for the snapshot file inside an already-confirmed-`0700`-and-owned-by-us directory | Both require a real disk-level fault (`ENOSPC`/`EDQUOT`/`EIO`) or a same-uid concurrent deletion between two syscalls on a directory the running test already proved is fully readable/writable/executable by the current owner; no fixture or fake can honestly reproduce a write or stat failure against a directory whose own permission bits guarantee success, and the project's established fixture-tree convention (real temporary directories, not an injected filesystem trait) does not extend to fault injection | The identical `SnapshotError::Io(kind)`/`SnapshotError::Rename(kind)` wrapping pattern is proven correct in isolation by the pure `finish_link_failure` unit test (`finish_link_failure_distinguishes_already_exists_from_other_io_errors`), and every other I/O branch these two functions contain (missing runtime root, non-absolute root, unusable/unsearchable root, directory creation failure, directory escape/wrong-mode, file escape/not-regular/wrong-mode/too-large, `AlreadyExists` on the final `hard_link`) is independently exercised by dedicated tests; `make mutation-snapshot` has no unexplained survivors | Phase 2 Slice 2.4 |
| `snapshot::tests` `let ... else { panic!(...) }` guard bodies (5 lines: `capture_creates_an_atomic_owner_only_snapshot_with_full_fingerprint_and_all_sensors`, `every_sensor_records_exact_raw_kelvin_fields_byte_for_byte`, `decode_rejects_every_malformed_shape_in_one_table`, `require_matching_fingerprint_accepts_the_same_platform_and_lists_every_mismatch_otherwise` twice) | Test-only panic bodies proving a `CaptureOutcome`/`SnapshotError` variant that must always be returned in that test really was returned, mirroring `status::tests`' and `config::tests`' own accepted early-return/never-called-closure pattern above | Executing any of these panics would mean the test's own assertion about production behavior had already failed | All `snapshot::tests` pass, and every production branch these guards protect is otherwise exercised by the malformed-shape table, the fingerprint-mismatch test, and the create/load round-trip tests | Compiler instrumentation artifact |
| `snapshot::Cursor::bump` (`--exclude-re`d from `make mutation-snapshot`, not a coverage gap) | Two mutants (`bump` always returning `None`, or always returning `Some(Default::default())` without advancing the iterator) report `TIMEOUT` rather than `MISSED`/`caught` | A dedicated direct unit test (`cursor_bump_advances_and_agrees_with_peek`) fails immediately (not a hang) against both mutations when run in isolation (manually verified); `cargo-mutants` runs the whole test binary as one process per mutant, and a *different*, unrelated test that also happens to call `skip_ws` over genuine pending whitespace (`decode_accepts_every_supported_escape_and_insignificant_whitespace`) spins forever on the same broken, non-advancing `bump`, keeping the process alive past the tool's 20s timeout regardless of the dedicated test's own quick failure | Manual reproduction: temporarily replacing `bump`'s body with `None` and running only `cargo test --lib snapshot::tests::cursor_bump_advances_and_agrees_with_peek` fails in well under a second with a clear assertion diff; the mutant is genuinely caught, just not cleanly by the mutation harness's whole-process timeout model | Phase 2 Slice 2.4 |
| `lock::attempt_create`'s non-`AlreadyExists` `open` error mapping (1 line) and its `write!`/`sync_all` failure cleanup-and-return (2 lines), plus the two pass-through call sites in `lock::acquire_after_contention` and `lock::acquire_lock_at` that only reach `LockError::Io` through that same failure (1 line each) | The generic `CreateError::Io(kind)`/`LockError::Io(kind)` passthrough when creating or writing the lock file fails for a reason other than the destination already existing | Reaching this requires a real disk-level fault (`ENOSPC`/`EDQUOT`/`EIO`) inside a confined `framework-fan` directory a running test has already proven is `0700` and owned by the current user -- the exact same class of untestable-without-fault-injection gap as `snapshot::capture_original_snapshot`'s own `write_all`/`sync_all` failure mapping above, which this function's structure deliberately mirrors (open owner-only, write, `sync_all`, clean up on failure) | The identical `AlreadyExists`-versus-other dispatch this relies on is proven correct in isolation by `attempt_create`'s own successful-creation and lost-race (`AlreadyExists`) tests, `LockError::Io`'s `Display` message is proven by `lock_errors_have_stable_display_messages`, and every other branch `attempt_create`/`acquire_after_contention`/`acquire_lock_at` contain (successful creation, contention with a live holder, reclaim of a stale/malformed/symlinked/unreclaimable lock) is independently exercised by `acquire_lock_at_resolves_every_existing_lock_file_shape`'s table and the surrounding focused tests; `make mutation-lock` has no unexplained survivors | Phase 2 Slice 2.5 |
| `lock::tests::acquire_lock_at_resolves_every_existing_lock_file_shape`'s `panic!` inside `result.unwrap_or_else` (1 line) | A test-only panic body proving a reclaimable-lock-file case really was reclaimed (an `Ok` outcome), mirroring `snapshot::tests`'/`status::tests`'/`config::tests`' own accepted never-called-unless-the-test-itself-already-failed pattern above | Executing this panic would mean the test's own assertion about production behavior had already failed | All `lock::tests` pass, and every case in the table (dead/live/malformed/empty/dangling-symlink/symlink-to-live-content/unreclaimable-directory) asserts its expected `Ok`/`Err` outcome directly | Compiler instrumentation artifact |
| `transaction::apply_profile`'s `snapshot::capture_original_snapshot` non-`AlreadyExists`/non-`SnapshotMissing` `Err` mapping to `ApplyRefusal::BaselineCaptureFailed` (1 line) | The generic `SnapshotError` passthrough when the boot-scoped baseline's own temporary-file write or final `hard_link` install fails | `apply_profile` calls `lock::acquire_lock(runtime_dir)` (which itself calls `snapshot::open_confined_dir(runtime_dir, true)`) as its unconditional first step, before ever reaching the capture call; any directory-level failure (`RuntimeDirNotAbsolute`/`RuntimeDirUnusable`/`RuntimeDirEscape`/`RuntimeDirWrongOwnerOrMode`) that could make `capture_original_snapshot`'s own identical `open_confined_dir` call fail has therefore already been caught earlier as `ApplyRefusal::LockContended`, structurally pre-empting this line for every directory-shaped fault; the only remaining ways `capture_original_snapshot` itself can fail are the exact real disk-level faults (`ENOSPC`/`EDQUOT`/`EIO`, or a non-`AlreadyExists` `hard_link` failure) `snapshot.rs`'s own coverage-exceptions rows above already document as untestable without fault injection | The identical `Err`-mapping dispatch pattern (`Ok`/`Err` -> a distinct typed refusal) is proven correct for every OTHER `apply_profile` refusal branch by dedicated tests (`apply_refuses_when_lock_is_already_held_and_issues_no_ec_commands`, `apply_refuses_when_an_existing_baseline_snapshot_cannot_be_trusted`, and the rest of `transaction::tests`), and `capture_original_snapshot` itself is independently fully tested by Slice 2.4's own suite; `make mutation-transaction` has no unexplained survivors | Phase 2 Slice 2.6 |
| `transaction::tests` `match`/`let ... else` catch-all `panic!` bodies (19 lines across `propose_apply`/`apply_profile` outcome-shape assertions) and the shared never-called `never_read_clock` clock seam (1 line, consolidating what would otherwise be a dozen separate never-invoked inline closures -- one per test asserting a refused/no-op transaction never reads the clock -- into a single named function) | Test-only bodies proving a specific `ProposeOutcome`/`ApplyOutcome` variant, or the absence of any clock read, that must always hold in that test really did hold, mirroring `snapshot::tests`'/`status::tests`'/`config::tests`'/`lock::tests`' own accepted never-called-unless-the-test-itself-already-failed pattern above | Executing any of these panics would mean the test's own assertion about production behavior had already failed | All `transaction::tests` pass, and every production branch these guards protect is otherwise exercised directly (every `ApplyOutcome`/`ProposeOutcome` variant has its own dedicated positive-path test elsewhere in the module) | Compiler instrumentation artifact |

## Dependency and development-tooling decisions

The default is no external Cargo dependency. Add a row before changing
`Cargo.toml`.

| Capability | Candidate | Std/local alternative considered | Decision and rationale | License reviewed |
|---|---|---|---|---|
| Minimum supported Rust validation | Rust 1.85.0 toolchain | Checking only with the default installed compiler would not detect accidental MSRV drift | Approved pinned development toolchain outside the crate; `make msrv` runs `cargo +1.85.0 check --all-targets --all-features`, and the canonical `make check` includes it | Apache-2.0 OR MIT |
| Development coverage reporting | `cargo-llvm-cov` 0.8.7 with pinned nightly LLVM tools | Direct `llvm-cov` scripting would duplicate target discovery/report wiring | Approved development-only tool installed outside the crate; adds no runtime or `Cargo.toml` dependency | Apache-2.0 OR MIT |
| Development mutation testing | `cargo-mutants` 27.1.0 | Hand-editing mutations would be incomplete and difficult to reproduce | Approved development-only tool installed outside the crate; `make mutation-ec` targets protocol, restricted transport, fake, and safe Linux boundary logic; `make mutation-discovery` targets platform identity and hwmon (including Slice 2.1's `EndpointBounds`/`ProfilePolicy` additions); `make mutation-status` targets status policy and its GET-only transport path; `make mutation-profile` targets the pure profile domain and aggressiveness ordering added in Slice 2.1; `make mutation-config` targets Slice 2.2's TOML-subset parser, semantic validator, and CLI dispatch in `config.rs`; `make mutation-thermal` targets Slice 2.3's pure thermal safety validator and candidate construction in `thermal.rs`; `make mutation-snapshot` targets Slice 2.4's boot-scoped snapshot codec, atomic capture, and confined loader in `snapshot.rs` (excludes the compile-guarded `default_runtime_dir`, the equivalent `OriginalSnapshot::schema_version -> u32 with 1` mutant, and `Cursor::bump`'s two harness-timeout mutants -- see `docs/impl-log/README.md`'s coverage exceptions table for the reviewed rationale on each); `make mutation-lock` targets Slice 2.5's process-local mutation lock in `lock.rs` (no exclusions -- the first and only run tested 14 mutants in 8 seconds: 10 caught, 4 unviable `Default::default()` substitutions for deliberately non-`Default` types, 0 missed, 0 timeouts); `make mutation-transaction` targets Slice 2.6's verified apply transaction (safety-field comparisons, ordering, and readback equality) in `transaction.rs` (no exclusions -- the first run tested 22 mutants in 10 seconds: 12 caught, 8 unviable `Default::default()` substitutions, and 2 missed separator-comparison mutants in `ApplyRefusal`/`AmbiguousApply`'s `Display` impls, both killed by tightening loose `is_empty()` assertions into exact golden strings mirroring `thermal.rs`'s own `thermal_refusal_collects_every_violated_reason_together` precedent; the re-run tested 22 mutants in 10 seconds: 14 caught, 8 unviable, 0 missed, 0 timeouts). Targets exclude only compile-guarded real OS boundaries and review equivalent/unviable mutants rather than weakening tests. They default to eight mutant workers under cargo-mutants' shared CPU jobserver after an unchanged discovery run improved from 47 to 14.9 seconds; override with `MUTANTS_JOBS=N` when needed | MIT OR Apache-2.0 |
| Status/snapshot JSON encoding and boot-scoped snapshot decoding | No new crate; compact local encoder, extended in Slice 2.4 with a strict local decoder for the fixed snapshot schema | A general JSON dependency would add a larger dependency and audit surface for two fixed, small, machine-generated-and-consumed schemas (the status report, encode-only, and the boot-scoped original-configuration snapshot, encode *and* decode) | Slice 1.6 approved a local encoder with golden field-order, raw-number, and control-character escaping tests, noting decoding was deferred to whenever a phase needed it. Slice 2.4 needed decoding (`restore` must read a previously captured snapshot back) and resolved the deferral: `src/snapshot.rs` reuses `status.rs`'s exact escaping implementation (`push_json_string`/`push_kelvin_array`, widened from private to `pub(crate)` rather than duplicated) for encoding, and adds a small fixed-grammar decoder -- not a general `JsonValue`/object-map parser -- that expects every key at its exact known position, mirroring `ec::protocol`'s fixed-layout wire-codec precedent rather than building generality this project's only JSON producer and consumer (itself) does not need. Strict rejection of anything outside the exact expected shape (wrong key, wrong type, wrong array length, unsupported schema version, trailing content, malformed/truncated escapes) is tested by `decode_rejects_every_malformed_shape_in_one_table` and neighboring focused tests; unsigned-integer-only number grammar (no sign, no fraction, no exponent) matches the fixed schema's all-nonnegative fields exactly, mirroring how `config.rs`'s TOML-subset parser deliberately supports no more grammar than its schema needs. No external JSON crate was added | N/A |
| Configuration parsing (design §15 TOML) | A TOML crate (e.g. `toml`/`toml_edit`) vs. a compact local parser for the exact supported subset | An external TOML crate would add a sizeable dependency (plus its own transitive `serde`-family surface for full-featured crates) to parse a deliberately small, fixed subset: comments, bare `key = value`, dotted `[table.headers]`, signed decimal integers/simple floats, and double-quoted strings with five escapes -- no arrays, inline tables, array-of-tables, dates, or numeric underscores/exponents are needed by the current or near-term (Phase 4 `[policy]`) schema | Approved local parser in `src/config.rs`, mirroring the established local-implementation precedent (status JSON row above): strict rejection of anything outside the subset (unknown syntax is a `SyntaxError`, never silently accepted or skipped), syntax errors carry a 1-based source line and are a type wholly separate from semantic validation's `SemanticViolations`, and every syntax/semantic branch is exercised by focused tests plus `make mutation-config`. Revisit and reconsider an external crate only if a future phase needs a materially larger subset (arrays, dates, inline tables) that would make continued hand-maintenance unsafe or unclear | N/A |
| Process-local mutation lock exclusivity primitive (design §21/§11 step 1) | A real Linux `flock(2)` advisory lock (kernel-guaranteed self-release on process death, but `std` has no wrapper, so it would need a small dedicated `unsafe`-confined module extending `AGENTS.md`'s "confine unsafe/FFI to the Linux transport boundary" policy to a second boundary) vs. a pure-`std`, no-`unsafe` `O_EXCL`-create-plus-PID-plus-`/proc`-liveness-probe mechanism | `AGENTS.md` and this project's prior discovery/snapshot work (`host::SecureRoot`, `snapshot::open_confined_dir`, `hwmon` discovery) all separately chose real-uid/owner comparisons over a `geteuid()` FFI call to keep `unsafe` confined to exactly the EC transport boundary (`ec::linux`); a mutation lock is not that transport, and the accepted tradeoff of the pure-`std` mechanism (a holder killed by an uncatchable signal leaves a stale lock file until the next acquisition attempt reclaims it, rather than the kernel releasing it immediately, plus a theoretical PID-reuse-before-reclaim window) is fully deterministic and fixture-testable, unlike a change to what `unsafe` is allowed to touch | **Decision: pure `std`, no `unsafe`; the unsafe-boundary policy was considered and explicitly NOT extended.** `src/lock.rs`'s `attempt_create` uses `OpenOptions::create_new` (`O_CREAT\|O_EXCL`) to atomically create the lock file with the holder's PID as its content; `acquire_after_contention` treats a lock file whose recorded PID has no `/proc/<pid>` entry (a plain filesystem read, never a signal) as stale and reclaims it once. The full mechanism, its tradeoffs, and the rejected `flock` alternative are recorded in `src/lock.rs`'s own module doc comment ("Lock mechanism decision" section) and exercised by `acquire_lock_at_resolves_every_existing_lock_file_shape`'s table (dead/live/malformed/empty/dangling-symlink/symlink-to-live-content/unreclaimable-directory) plus `make mutation-lock` (0 missed, 0 timeouts). No external crate or new `unsafe` block was added | N/A |

## Hardware-write approval record

This table documents approvals after they are granted; it never grants them.
Approval must still be obtained in the active conversation immediately before
the command is run.

| Date/time | Exact command | Intended writes | Safety/recovery summary | Approval reference | Result |
|---|---|---|---|---|---|
| _None_ | | | | | |

## Commit checkpoint template

Use this at the end of each slice:

- [ ] The new test was observed failing for the expected reason.
- [ ] The smallest implementation makes the focused test pass.
- [ ] Refactoring preserved behavior.
- [ ] Applicable formatting, lint, unit, and coverage checks are green.
- [ ] No hardware-write command was run; or current explicit approval and its
  result are recorded above.
- [ ] Design and implementation-log documents are current.
- [ ] Diff contains one coherent change and no secrets/generated noise.
- [ ] SSH signing key is available and the checkpoint commit is signed.

## Planning checkpoint validation

Validated on 2026-07-18 before the initial implementation-plan commit:

- `cargo fmt --check`: passed.
- `cargo clippy --all-targets --all-features -- -D warnings`: passed.
- `cargo test --all-targets --all-features`: passed (the initial scaffold has
  zero tests).
- `git diff --check`: passed.
- `cargo llvm-cov`: not run because the tool is not installed yet; installing
  and verifying coverage tooling is an explicit Phase 1 entry task.
- Hardware access: none.
