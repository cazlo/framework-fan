# Phase 2: safe profile transactions

Status: In progress

Hardware authority: implement and unit-test writes against fakes; real hardware
writes require immediate explicit permission

Design source: `docs/design.md` sections 5, 9–12, 15–16, 19, 21, and 23–24

## Outcome

Deliver validated profiles, atomic boot-scoped baseline capture, dry-run diffs,
and verified GET → SET → GET apply/restore transactions. All behavior first
reaches full coverage through fake ECs and temporary filesystems. The phase may
prepare an ignored hardware-write test but must stop for Drew's permission
immediately before running it or any other mutating command.

## Slice 2.1: profile domain and aggressiveness

Red tests:

- [x] Construct a profile from only fan-off/fan-max endpoints; prove callers
  cannot supply or alter host/release safety fields through the profile API.
- [x] Test `fan_off < fan_max < temp_host_warn` at equality and one-degree
  boundaries.
- [x] Test platform policy lower/upper bounds for both endpoints.
- [x] Test the initial direct-APU-only restriction and reject profiles targeting
  other sensors.
- [x] Define and table-test aggressiveness ordering: lower/equal endpoints,
  incomparable mixed endpoints, equality, and boundary values.
- [x] Test dynamic profiles cannot be less aggressive than the configured
  baseline.
- [x] Test deterministic human/raw representations and diffs.

Green/refactor:

- [x] Implement immutable profile/endpoints and explicit comparison results.
- [x] Keep platform-independent ordering separate from platform-bound semantic
  validation.
- [x] Reach full line/branch coverage including all rejection reasons.

Checkpoint: `feat: model and validate thermal profiles`

Completion evidence (2026-07-18):

- `platform.rs` gained `EndpointBounds`, `PolicyBoundsError`, `ProfilePolicy`,
  and `direct_apu_profile_policy()` first. The focused red run,
  `cargo test --lib platform::tests::`, failed to compile with `E0422`/`E0433`
  for the absent `PolicyBoundsError`, `EndpointBounds`, and
  `direct_apu_profile_policy` symbols, before any implementation existed.
- The new `src/profile.rs` module was registered in `lib.rs` and populated
  with its complete test module before any production type existed. The
  focused red run, `cargo test --lib profile::`, failed to compile with
  `E0425`/`E0422` for the absent `Profile`, `ProfileRejection`, and related
  types, establishing the red step for the whole module at once.
- `Profile::new(sensor, fan_off, fan_max)` is the only constructor and takes
  exactly the sensor identity and the two desired fan endpoints; its fields
  are private, and there is no field or setter through which a caller could
  reach any of the six host/release safety fields. The compile-fail doctest
  on `Profile` attempts `profile.temp_host_warning = Celsius::new(70)...` and
  fails to compile (`cargo test --doc profile` passes as a compile-fail
  case), proving this structurally rather than only by convention.
- `Profile::new` enforces only the platform-independent ordering invariant
  `fan_off < fan_max` (tested at equality, one-degree separation, and full
  inversion). `Profile::validate_against_policy(policy, host_warning)` is a
  separate pure function that accepts the platform's `ProfilePolicy` and a
  live host-warning threshold as explicit parameters; it checks the
  direct-APU-only sensor restriction, both endpoints' platform policy bounds,
  and `fan_max < host_warning` independently, collecting every violated
  reason into one `ProfileRejection` rather than short-circuiting on the
  first failure (tested with a four-reason combined rejection and each
  reason's exact message and boundary values).
- Platform policy bounds for the initial direct-APU sensor
  (`fan_off` 40–75 °C, `fan_max` 60–95 °C on sensor 3) are a conservative
  judgment call, since design.md documents only the responsive/boost example
  values (`fan_off` 50–55 °C, `fan_max` 80–85 °C) and the stock narrow
  103–105 °C firmware curve, not exact policy-bound numbers. This is recorded
  here rather than silently assumed; revisiting these bounds after
  observe-mode traces remains open per design §25.
- `AggressivenessOrder` is an explicit four-variant comparison result
  (`Equal`, `MoreAggressive`, `LessAggressive`, `Incomparable`) computed from
  a pure component-wise comparison of both endpoints. A table test exercises
  every combination against a fixed baseline: identical, both endpoints more
  aggressive, one endpoint more aggressive at a time, a one-degree-only
  change, the symmetric less-aggressive cases, and both directions of mixed
  (incomparable) change; a separate test confirms every case profile is
  `Equal` to itself. `Profile::is_at_least_as_aggressive_as` reduces the
  four-way result to the pure form of design §5 invariant 9 and §19.4's
  property (`Equal` or `MoreAggressive` only; incomparable/mixed profiles are
  rejected), tested against the same nine-case table.
- `Profile` implements `Display` for a deterministic human Celsius
  representation and a separate `serialization_fields()` method returning a
  stably ordered raw representation with both Celsius and Kelvin values,
  mirroring `PlatformFingerprint::serialization_fields()`'s existing pattern.
  `Profile::diff` produces an immutable `ProfileDiff` of per-endpoint
  `EndpointDiff` values (original/candidate Celsius and Kelvin, and a
  `changed()` flag) plus sensor identity, with deterministic `Display`
  covering changed, unchanged, and sensor-changed cases, and a self-diff
  identity case.
- Test count: 101 hardware-independent library tests before this slice, 130
  after (9 in `platform` including 5 new, 24 new in `profile`); one new
  compile-fail doctest brings the doctest total to 3. `cargo test
  --all-targets --all-features` passes with 130 lib tests plus the existing 1
  ignored hardware-readonly integration test untouched.
- `make check` passes: `cargo fmt --check`, strict Clippy
  (`--all-targets --all-features -- -D warnings`), the full test suite, Rust
  1.85.0 MSRV checking, and pinned-nightly `nightly-2026-07-18` coverage at
  the repository's existing 99.4%-line floor (`COVERAGE_MIN_LINES` in the
  `Makefile`, unchanged from Phase 1's documented `status.rs` exception).
  `profile.rs` itself reports 100.00% of 503 lines, 100.00% of 55 functions,
  and 100.00% (20/20) of measured branches; `platform.rs`'s new bounds/policy
  code likewise reports 100.00% lines/functions/branches. The only remaining
  uncovered line in the whole workspace is the pre-existing, already
  documented `status.rs:1070` test-only generic gap; no new coverage
  exception was added.
- A new `make mutation-profile` target (eight workers, matching
  `mutation-ec`/`mutation-discovery`/`mutation-status`) targets
  `src/profile.rs` alone; `docs/impl-log/README.md`'s tooling table now
  mentions it. The first and only run tested 48 mutants in 9 seconds: 32 were
  caught and 16 were compile-time-unviable `Default::default()`
  substitutions for deliberately non-`Default` types (`Celsius`, `Kelvin`,
  `SensorIndex`, `AggressivenessOrder`, `RejectionReason`, `EndpointDiff`,
  `ProfileDiff`), matching Phase 1's accepted unviable-mutant pattern. There
  were no missed or timed-out mutants, so no survivor required a new test or
  an explained gap.
- No hardware access of any kind was performed: no `/dev/cros_ec`, real
  `/sys`/`/proc`/DMI path, ignored test, or `hardware_readonly`/
  `hardware_write` target was touched. No Cargo dependency (runtime or
  development) was added; the runtime dependency set remains empty. No
  `unsafe` code was added. No git write command (`add`/`commit`/`reset`/etc.)
  was run; the working tree is left dirty for review.

## Slice 2.2: configuration parsing and validation needed for apply

Red tests:

- [ ] Separate syntax parsing failures from semantic validation failures.
- [ ] Test supported and unsupported schema versions.
- [ ] Test required keys, unknown keys policy, duplicate keys/tables, malformed
  numbers/strings, and useful source locations.
- [ ] Test profile-name uniqueness, baseline existence, direct-APU-only shape,
  endpoint ordering, platform bounds, and aggressiveness relationships.
- [ ] Test integer overflow and values that cannot convert losslessly to EC
  units.
- [ ] Test a minimal valid configuration and the documented responsive/boost
  example.
- [ ] Golden-test stable, ordered validation diagnostics.

Green/refactor:

- [ ] Decide and record whether the supported TOML subset is safely maintainable
  locally; add an external parser only if the dependency record justifies it.
- [ ] Implement only the configuration fields needed by the current slice while
  preserving a clear extension path for Phase 4 policy fields.
- [ ] Implement `framework-fanctl profiles` and `validate` through library APIs.
- [ ] Map invalid syntax, invalid semantics, and unsupported schema to stable
  exit categories.

Checkpoint: `feat: parse and validate profile configuration`

## Slice 2.3: thermal safety validator and candidate construction

Red tests:

- [ ] Accept a live supported configuration and construct a candidate by
  replacing only fan endpoints.
- [ ] Property-test that candidate construction preserves all three host and all
  three release thresholds byte-for-byte.
- [ ] Reject unsupported platform/fingerprint, invalid live ordering, disabled or
  contradictory fields, values outside policy bounds, and mismatched sensor.
- [ ] Reject stale/missing/malformed/contradictory telemetry before any SET.
- [ ] Test a rejected candidate records zero SET commands for every rejection
  branch.
- [ ] Test dry-run diff contains original, candidate, raw Kelvin, human Celsius,
  sensor identity, and a no-write marker.
- [ ] Test an already-active profile produces a no-op/idempotent result.

Green/refactor:

- [ ] Implement validation as pure functions with structured refusal reasons.
- [ ] Make the preserved safety group immutable during candidate construction.
- [ ] Make validation output usable by dry-run, action recording, and actual
  transaction code without recomputing from weaker inputs.

Checkpoint: `feat: build safety-preserving profile candidates`

## Slice 2.4: boot-scoped original snapshot

Red tests using temporary runtime roots:

- [ ] Capture all live sensor configurations and the complete platform
  fingerprint before the first mutating operation.
- [ ] Test schema version, BIOS/EC/board/product values, capture timestamp, and
  exact raw thermal fields.
- [ ] Test atomic create semantics, owner-only permissions, complete write before
  rename, parent creation, and cleanup after pre-rename failure.
- [ ] Test a pre-existing valid snapshot is not overwritten during the same boot.
- [ ] Reject malformed, truncated, unsupported-version, overly large,
  wrong-owner/mode (as applicable), and fingerprint-mismatched snapshots.
- [ ] Test absent `XDG_RUNTIME_DIR`, unsafe/nonabsolute roots, symlink attacks,
  permission errors, rename errors, and concurrent creators deterministically.
- [ ] Test snapshot encoding/decoding round trips and stable schema fixtures.
- [ ] Test firmware/boot mismatch prevents restore and never emits SET.

Green/refactor:

- [ ] Inject runtime root, clock/timestamp source, and filesystem operations as
  narrowly as necessary for deterministic tests.
- [ ] Use owner-only atomic persistence without leaking values through temporary
  file permissions.
- [ ] Ensure snapshots and fixture traces cannot be mistaken for configuration
  input.

Checkpoint: `feat: capture atomic boot-scoped EC baseline`

## Slice 2.5: process-local mutation lock

Red tests:

- [ ] Acquire one advisory runtime lock and reject a second mutator with owner
  context where available.
- [ ] Test lock release on normal return, every error return, and panic unwind
  where safe to assert.
- [ ] Test read-only status does not require the mutation lock.
- [ ] Test apply/restore acquire the lock before baseline capture or EC mutation.
- [ ] Test unsafe lock paths, symlinks, permission failures, and stale-file
  behavior without host-global state.

Green/refactor:

- [ ] Implement an RAII lock guard using the smallest auditable local OS
  boundary.
- [ ] Keep locking distinct from transaction validation and EC transport.

Checkpoint: `feat: serialize local EC mutations`

## Slice 2.6: verified apply transaction against fake EC

Red tests:

- [ ] Assert successful apply order is lock → live GET → validate/capture as
  applicable → SET complete candidate → GET readback.
- [ ] Assert exactly one SET occurs and only after every prerequisite succeeds.
- [ ] Verify exact candidate equality and original six safety fields after
  readback.
- [ ] Test read-before-write failure, SET syscall failure, SET EC failure,
  readback failure, endpoint mismatch, safety-field drift, and unexpected sensor
  drift as separate structured errors.
- [ ] Test no blind rollback occurs after ambiguous SET failure.
- [ ] Test errors report expected and observed values when a readback exists.
- [ ] Test reapplying the active profile is idempotent and emits no SET.
- [ ] Test automatic-fan-control command placement for mutating mode, including
  failure behavior, without using real hardware.
- [ ] Test every return path releases the mutation lock.
- [ ] Property-test that no generated rejected transaction mutates fake state.

Green/refactor:

- [ ] Implement one transaction service shared by CLI and future daemon.
- [ ] Return typed proposed/completed/refused/ambiguous outcomes suitable for
  human, JSON, trace, and exit-code layers.
- [ ] Ensure fake command-journal assertions cover every branch.
- [ ] Mutation-test safety-field comparisons, ordering, and readback equality.

Checkpoint: `feat: apply profiles with verified EC transactions`

## Slice 2.7: verified restore transaction against fake EC

Red tests:

- [ ] Dry-run restoration from a matching snapshot without emitting SET or
  AUTO_FAN_CTRL.
- [ ] Restore every captured sensor needed by the baseline model in a defined,
  recorded order.
- [ ] Revalidate live platform/fingerprint immediately before restoration.
- [ ] Verify every restored configuration through readback.
- [ ] Test partial/ambiguous failure reports completed, failed, and unattempted
  sensors without blind retries.
- [ ] Test already-restored configurations are idempotent.
- [ ] Test automatic fan control is reasserted only in approved mutating mode.
- [ ] Test malformed/mismatched snapshots and stale telemetry emit no SET.

Green/refactor:

- [ ] Reuse the transaction validator/readback machinery rather than creating a
  weaker restore path.
- [ ] Provide precise recovery guidance for ambiguous outcomes.

Checkpoint: `feat: restore and verify captured EC baseline`

## Slice 2.8: apply/restore CLI surfaces

Red tests:

- [ ] Test `apply PROFILE --dry-run` and `restore --dry-run` never open a
  write-capable transport or issue AUTO_FAN_CTRL.
- [ ] Test mutating command argument validation completes before device access.
- [ ] Snapshot human and versioned JSON proposed/completed/refused/ambiguous
  outputs.
- [ ] Test stable exit-code mapping for invalid config, unsupported platform,
  permission, transport, verification, lock contention, and policy refusal.
- [ ] Test interruption before SET and after ambiguous SET produces accurate
  output and never a blind rollback.

Green/refactor:

- [ ] Implement thin CLI adapters over the shared transaction service.
- [ ] Clearly label dry-run, write intent, verification, and recovery state.
- [ ] Document that merely invoking a mutating command requires the explicit
  hardware-write approval gate during development/testing.

Checkpoint: `feat: expose dry-run apply and restore commands`

## Slice 2.9: ignored hardware-write test preparation

Preparation may be completed without performing a write:

- [ ] Create a separately named `tests/hardware_write.rs`; mark all tests ignored.
- [ ] Require the exact acknowledgement
  `FRAMEWORK_FAN_ALLOW_WRITE_TESTS=yes` in addition to ignore selection.
- [ ] Fail closed unless the full supported-platform fingerprint and live sensor
  layout match.
- [ ] Capture and validate the current complete configuration before SET.
- [ ] Choose bounded endpoints inside platform policy limits.
- [ ] Install a scope guard that attempts verified restoration on all ordinary
  exits and reports restoration failure prominently.
- [ ] Reassert automatic fan control and verify post-test state.
- [ ] Refuse to start if reliable capture/readback/restoration cannot be proven.
- [ ] Review the exact command and code diff without running it.

Mandatory stop before execution:

- [ ] Ask Drew for explicit permission in the current conversation.
- [ ] State the exact command, sensor/endpoints to be written, expected command
  order, platform guards, readback checks, and restoration behavior.
- [ ] Record the granted approval in `docs/impl-log/README.md`.
- [ ] Run only the exact approved command; do not broaden ignored-test selection.
- [ ] Record observed writes, readback, restoration, final state, and any errors.

Suggested command after—not before—approval:

```text
FRAMEWORK_FAN_ALLOW_WRITE_TESTS=yes \
  cargo test --test hardware_write -- --ignored
```

Checkpoint only after approved execution and verified restoration:
`test: verify bounded profile transaction on supported hardware`

## Phase exit gate

- [ ] Fake-backed tests exhaustively cover apply, ambiguous failure, readback,
  restore, baseline persistence, and locking.
- [ ] Profiles cannot represent changes to the six safety fields.
- [ ] Dry-run paths are structurally unable to write.
- [ ] Ordinary tests remain completely hardware-independent.
- [ ] Full line/branch target is met or exact OS-bound exceptions are recorded.
- [ ] Hardware-write tests remain ignored and doubly guarded.
- [ ] If hardware-write tests were run, current approval and successful final
  state/restoration evidence are recorded. Running them is not otherwise
  required to complete hardware-independent implementation.
- [ ] Format, clippy, all-target default tests, and coverage are green.
- [ ] Every checkpoint commit is signed and reviewable.
- [ ] Update this status and the phase index to `Complete`.
