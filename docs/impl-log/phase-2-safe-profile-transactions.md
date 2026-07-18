# Phase 2: safe profile transactions

Status: Not started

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

- [ ] Construct a profile from only fan-off/fan-max endpoints; prove callers
  cannot supply or alter host/release safety fields through the profile API.
- [ ] Test `fan_off < fan_max < temp_host_warn` at equality and one-degree
  boundaries.
- [ ] Test platform policy lower/upper bounds for both endpoints.
- [ ] Test the initial direct-APU-only restriction and reject profiles targeting
  other sensors.
- [ ] Define and table-test aggressiveness ordering: lower/equal endpoints,
  incomparable mixed endpoints, equality, and boundary values.
- [ ] Test dynamic profiles cannot be less aggressive than the configured
  baseline.
- [ ] Test deterministic human/raw representations and diffs.

Green/refactor:

- [ ] Implement immutable profile/endpoints and explicit comparison results.
- [ ] Keep platform-independent ordering separate from platform-bound semantic
  validation.
- [ ] Reach full line/branch coverage including all rejection reasons.

Checkpoint: `feat: model and validate thermal profiles`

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
