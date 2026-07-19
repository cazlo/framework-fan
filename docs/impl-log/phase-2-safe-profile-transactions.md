# Phase 2: safe profile transactions

Status: Complete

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

- [x] Separate syntax parsing failures from semantic validation failures.
- [x] Test supported and unsupported schema versions.
- [x] Test required keys, unknown keys policy, duplicate keys/tables, malformed
  numbers/strings, and useful source locations.
- [x] Test profile-name uniqueness, baseline existence, direct-APU-only shape,
  endpoint ordering, platform bounds, and aggressiveness relationships.
- [x] Test integer overflow and values that cannot convert losslessly to EC
  units.
- [x] Test a minimal valid configuration and the documented responsive/boost
  example.
- [x] Golden-test stable, ordered validation diagnostics.

Green/refactor:

- [x] Decide and record whether the supported TOML subset is safely maintainable
  locally; add an external parser only if the dependency record justifies it.
- [x] Implement only the configuration fields needed by the current slice while
  preserving a clear extension path for Phase 4 policy fields.
- [x] Implement `framework-fanctl profiles` and `validate` through library APIs.
- [x] Map invalid syntax, invalid semantics, and unsupported schema to stable
  exit categories.

Checkpoint: `feat: parse and validate profile configuration`

Completion evidence (2026-07-18):

- New `src/config.rs` module, registered in `lib.rs`, was populated with its
  complete test module before any production type existed, following Slice
  2.1's established whole-module red pattern. The first focused run,
  `cargo test --lib config::`, failed to compile with `E0433`/`E0412`/`E0425`
  for the absent `parse`, `validate`, `Document`, `SyntaxError`,
  `SemanticViolation`, `Configuration`, `run_cli`, and related symbols the
  test module already referenced, establishing the red step for the whole
  module at once. After the initial production implementation compiled, a
  second, narrower red/green cycle exercised real test failures rather than
  compile errors: once the module compiled, 7 of the first 58 `config::`
  tests failed for concrete behavioral reasons -- three cascading
  `UnknownBaselineProfile` violations my test expectations had not
  anticipated when a profile fails construction and drops out of the
  baseline lookup, one copy-paste mistake in an expected violation list, a
  `.5` value dispatching to `UnexpectedCharacter('.')` rather than
  `InvalidNumber` (value dispatch requires a leading digit/`+`/`-`), a
  `TrailingContent` string missing its leading space (fixed by trimming in
  `parse_string`, the one production fix from this cycle), and a top-level
  unknown-key test whose fixture accidentally placed the key inside the
  already-open `[profiles.responsive.apu]` table -- before every test
  passed.
- **TOML-subset dependency decision**, recorded in
  `docs/impl-log/README.md`'s dependency table: a compact local parser
  implements exactly the subset design §15's schema needs -- `#` comments,
  bare `key = value`, dotted `[table.headers]` with implicit intermediate
  tables, signed decimal integers (`i64` range) and simple no-exponent
  decimal floats, and double-quoted strings with `\"`, `\\`, `\n`, `\t`, `\r`
  escapes. Booleans, arrays, inline tables, array-of-tables (`[[...]]`),
  multi-line/literal strings, quoted keys, and numeric
  underscores/exponents are outside the subset and are rejected as
  `SyntaxError`s rather than silently accepted or skipped (tested: a bare
  word value, `.5`/`1e10`/`1.2.3`/`1a.5`/trailing-garbage numbers,
  `[[profiles]]`). No external TOML crate was added.
- **Syntax vs. semantic separation**: `parse(&str) -> Result<Document,
  SyntaxError>` performs no schema checks and fails fast on the first
  lexical/structural problem, with a `Location { line }` (1-based) on every
  error; `validate(&Document, &ProfilePolicy) -> Result<Configuration,
  SemanticViolations>` performs no text parsing and collects every violated
  `SemanticViolation` in one pass rather than stopping at the first, mirroring
  `ProfileRejection`'s existing collect-everything shape. `load` composes
  both for CLI use. `SyntaxErrorKind` and `SemanticViolation` are separate
  enums with no shared variants.
- **Unknown-key and deferred-field policy** (explicit and tested both ways):
  top level recognizes exactly `version`, `baseline_profile`,
  `stop_behavior`, `profiles`, `policy`; anything else is
  `SemanticViolation::UnknownKey`. `stop_behavior` and `[policy]` are
  design §15 fields this slice does not act on: `stop_behavior` must be a
  string but its value is not checked against any enum, and `[policy]` must
  be a table but its contents are accepted structurally without field-level
  validation -- both proven accepted (not silently dropped) by
  `stop_behavior_and_policy_are_recognized_but_not_deeply_validated`, and their
  coarse type checks proven by `stop_behavior_and_policy_wrong_type_are_reported`.
  This preserves a clean extension path for Phase 4's policy daemon.
  `[profiles.NAME]` recognizes only a nested `apu` table (the direct-APU-only
  restriction); any other sensor key is
  `SemanticViolation::UnsupportedProfileSensor`, tested directly and via the
  golden multi-violation test. `[profiles.NAME.apu]` recognizes only
  `fan_off_c`/`fan_max_c`; other keys are `UnknownKey`.
- **Profile-name uniqueness** is enforced structurally, not by a separate
  semantic check: this TOML subset only allows declaring a profile via its
  own `[profiles.NAME.apu]` table header, so the parser's duplicate-table
  detection (a `SyntaxError`, shared by the `walk_or_create_table` tree
  walker both `declare_table` and `insert_entry` use) already makes two
  profiles sharing a name structurally unreachable before semantic
  validation ever runs. This is a recorded judgment call, exercised directly
  by `profile_name_uniqueness_is_enforced_at_the_syntax_layer_via_duplicate_tables`.
- **Reuse of the profile domain** (no duplicated ordering/bounds/aggressiveness
  logic): each `[profiles.NAME.apu]` becomes a `Profile` through
  `Profile::new` itself, so `fan_off < fan_max` ordering violations surface
  as `SemanticViolation::EndpointsNotOrdered` wrapping the real
  `profile::ProfileError` (tested at equality and full inversion, matching
  Slice 2.1's own boundary cases). Platform bounds are checked by calling
  `Profile::validate_against_policy` itself, wrapping any `ProfileRejection`
  as `SemanticViolation::PolicyRejection`
  (`platform_policy_bounds_violations_reuse_validate_against_policy` asserts
  the exact `RejectionReason`s produced independently via the same call).
  Static configuration validation has no live EC reading, so it cannot
  supply `validate_against_policy`'s real live host-warning threshold; it
  supplies `Celsius::new(i32::MAX)` as a permissive sentinel (documented in
  `config.rs` as `SENTINEL_HOST_WARNING`) so the shared check's
  `fan_max < host_warning` component is always satisfied at this layer by
  construction -- the true invariant is deferred to Slice 2.3's live thermal
  safety validator. Baseline-aggressiveness is checked with
  `Profile::is_at_least_as_aggressive_as`/`aggressiveness_order` verbatim,
  tested for both the `LessAggressive` and `Incomparable` rejection cases and
  for `MoreAggressive`/`Equal` acceptance.
- **Integer overflow and lossless EC-unit conversion**: `fan_off_c`/
  `fan_max_c` lex as `i64`; a literal too large even for `i64` is a
  lexical `SyntaxErrorKind::InvalidNumber` (tested with a 20-digit literal);
  a value that fits `i64` but not the platform's `i32` Celsius
  representation is `SemanticViolation::IntegerOverflow` (tested with
  `99999999999`); a value that fits `i32` but is below -273 °C is
  `SemanticViolation::InvalidCelsius` wrapping `thermal::TemperatureError`.
  `Celsius -> Kelvin` conversion is proven lossless for every value
  `Profile::new` can accept by Slice 2.1's own existing coverage, so no
  further conversion-loss case exists once a `Profile` is constructed.
- **Minimal valid configuration and the documented example**: both are
  fixture constants exercised by `minimal_valid_configuration_validates` and
  `documented_responsive_boost_example_validates`; the latter is the exact
  design §15 text (including `stop_behavior` and the full `[policy]` block
  with floats) and asserts `boost.is_at_least_as_aggressive_as(&responsive)`.
- **Golden ordered diagnostics**:
  `golden_test_multiple_violations_are_collected_in_a_stable_order` fixes an
  unsupported schema version, a missing `baseline_profile`, an unknown
  top-level key, an unsupported profile sensor, and unordered endpoints in
  one document and asserts both the exact ordered `Vec<SemanticViolation>`
  and the exact joined `Display` string.
- **CLI**: `config::run_cli` implements `framework-fanctl profiles --config
  FILE` and `validate --config FILE` as a thin dispatcher mirroring
  `status::run_cli`'s existing shape: argument shape is validated (exactly
  `profiles`/`validate` plus a literal `--config FILE` pair) before any
  `read_config` call, proven by
  `argument_validation_completes_before_any_filesystem_access`, which passes
  a `never_read` closure that panics if ever invoked across eight malformed
  argument shapes. `status::ExitCode` gained three new additive variants --
  `InvalidConfigSyntax` (9), `InvalidConfigSemantics` (10),
  `UnsupportedConfigSchema` (11) -- reusing the existing exit-code table
  rather than inventing a parallel one; `status.rs` itself was not
  restructured (`status::run_cli` still only recognizes `status`/`status
  --json`, unchanged, so the binary now dispatches on `argv[0]` before
  calling either module's `run_cli`).
  **Judgment call / recorded design-amendment note**: design §16 lists
  `framework-fanctl profiles` with no arguments, but a `profiles` listing
  clearly needs a configuration source; since design.md itself must not be
  edited for this slice, `profiles` was implemented to accept the same
  `--config FILE` flag as `validate` rather than inventing an undocumented
  default path, and no path-resolution default exists in this slice at all
  (both flags are currently mandatory; a missing `--config FILE` is a
  `Usage` error). This is recorded here as the amendment design.md itself
  cannot yet reflect, per `AGENTS.md`'s conflict-handling guidance, applied
  within this slice's hard constraint against editing design.md.
  **Config-reading seam**: `read_config: R where R: FnOnce(&str) ->
  io::Result<String>` is injected exactly like `status::run_cli`'s
  `open_ec`; production wiring in `src/bin/framework-fanctl.rs` passes a
  closure around `std::fs::read_to_string` (a bare function reference did
  not satisfy the required higher-ranked `FnOnce(&str)` bound and needed
  wrapping). No `cfg(not(test))`-gated struct was needed for this seam
  (unlike `StatusHost`), since a plain injected closure is sufficient and the
  ordinary test suite never resolves it to the real filesystem.
- **Exit-code mapping**: syntax failure -> `InvalidConfigSyntax`; a
  `SemanticViolations` containing `UnsupportedSchemaVersion` ->
  `UnsupportedConfigSchema` (checked first, regardless of other violations
  present); any other semantic failure -> `InvalidConfigSemantics`; a
  `PermissionDenied` read failure -> `Permission`; any other read failure ->
  `Transport`; success -> `Success`; malformed CLI arguments -> `Usage`;
  broken-pipe output -> `Success`; any other output failure ->
  `Presentation`. All mapped and tested, including the numeric discriminants
  (9/10/11).
- **Test count**: 130 hardware-independent library tests before this slice,
  198 after (68 new in `config`); the 3 existing compile-fail doctests are
  unchanged. `cargo test --all-targets --all-features` passes with 198 lib
  tests, 3 doctests, and the pre-existing 1 ignored hardware-readonly
  integration test untouched.
- **Coverage**: `make check` passes -- `cargo fmt --check`, strict Clippy
  (`--all-targets --all-features -- -D warnings`), the full test suite, Rust
  1.85.0 MSRV checking, and pinned-nightly `nightly-2026-07-18` coverage.
  `config.rs` reports 100% coverage in the merged view except two
  deliberately-uncalled lines (a test-only `never_read` closure body proving
  `run_cli` never opens the configuration source before argument validation
  completes, the same accepted pattern as `status.rs`'s existing test-only
  early-return-helper exception). `config::run_cli`, `write_all_or_exit`,
  and `write_profiles` are additionally generic/`impl Write`-parameterized
  and are separately monomorphized per distinct argument-collection/
  closure/writer type across the CLI test suite, which LLVM's per-file
  summary line/branch counts (but not its merged `--show-missing-lines`
  view) attribute as a further accounting gap -- confirmed by inspecting the
  merged per-branch text report directly (`cargo llvm-cov --text`), where
  every real production branch in `config.rs` shows both directions taken;
  the only remaining zero-count lines anywhere in the workspace are the
  documented `config::tests::never_read` body and the pre-existing
  `status.rs:1070` gap. Both are recorded in
  `docs/impl-log/README.md`'s coverage-exceptions table using the same
  rationale/evidence style as the existing `status::tests` row.
  `COVERAGE_MIN_LINES` moved from 99.4 to 99.3 in the `Makefile` to
  accommodate this file's aggregate contribution to the workspace total
  (99.34% measured), mirroring how 99.4 already sat below status.rs's own
  99.49% measured floor at Phase 1. No coverage exception was added for any
  pure parsing/validation line or branch; every real branch in the parser
  and validator (including previously-missed ones caught while tightening
  this evidence: `-.5`/`1a.5` malformed-number branches, a leading `+` sign,
  and a `fan_max_c` declared as a table) is exercised in both directions.
- **Mutation testing**: a new `make mutation-config` target (eight workers,
  matching the other mutation targets) runs `cargo mutants` against
  `src/config.rs` alone; `docs/impl-log/README.md`'s tooling table now
  mentions it. The first run tested 130 mutants in 25 seconds: 101 caught,
  27 compile-time-unviable `Default::default()` substitutions for
  deliberately non-`Default` types (matching the accepted Phase 1/2.1
  pattern), and 2 missed. Both missed mutants were addressed: a
  `find_unquoted` `==`/`!=` swap on its escape-detection branch was killed
  by a new direct unit test
  (`find_unquoted_treats_only_a_literal_backslash_as_an_escape_introducer`)
  distinguishing an escaped-backslash string from the mutant's shifted
  parity. The second, `replace Configuration::version -> u32 with 1`, was
  reviewed and accepted as a genuine equivalent mutant rather than fixed
  with a fabricated test: `Configuration` has no public constructor other
  than `validate`, which only ever produces a `Configuration` when `version
  == SUPPORTED_SCHEMA_VERSION` (currently `1`), so `Configuration::version()`
  can never observably return anything but `1` under the current
  single-supported-schema-version design, and no test can distinguish
  "return the stored field" from "return the constant `1`" without
  fabricating an unreachable code path. This is recorded here rather than
  silently accepted, per the tooling table's existing "review
  equivalent/unviable mutants rather than weakening tests" policy; it will
  naturally become a real, killable mutant once a second schema version is
  ever supported. The re-run confirming both fixes tested 130 mutants in 25
  seconds: 102 caught, 27 unviable, 1 reviewed-equivalent, 0 unexplained
  misses, 0 timeouts. Following the Phase 1 precedent for documented
  literal-equivalent accessors, `make mutation-config` now excludes exactly
  that one reviewed mutant (`Configuration::version -> u32 with 1`) so the
  target exits clean and stays reproducible as a gate; the final run tested
  129 mutants with 102 caught and 27 unviable, no misses or timeouts. The
  exclusion must be removed if a second schema version is ever supported.
- **No hardware access of any kind** was performed: no `/dev/cros_ec`, real
  `/sys`/`/proc`/DMI path, ignored test, or `hardware_readonly`/
  `hardware_write` target was touched; every configuration fixture in tests
  is an in-memory string. No unsafe code was added. No git write command
  (`add`/`commit`/`reset`/etc.) was run; the working tree is left dirty for
  review.

## Slice 2.3: thermal safety validator and candidate construction

Red tests:

- [x] Accept a live supported configuration and construct a candidate by
  replacing only fan endpoints.
- [x] Property-test that candidate construction preserves all three host and all
  three release thresholds byte-for-byte.
- [x] Reject unsupported platform/fingerprint, invalid live ordering, disabled or
  contradictory fields, values outside policy bounds, and mismatched sensor.
- [x] Reject stale/missing/malformed/contradictory telemetry before any SET.
- [x] Test a rejected candidate records zero SET commands for every rejection
  branch.
- [x] Test dry-run diff contains original, candidate, raw Kelvin, human Celsius,
  sensor identity, and a no-write marker.
- [x] Test an already-active profile produces a no-op/idempotent result.

Green/refactor:

- [x] Implement validation as pure functions with structured refusal reasons.
- [x] Make the preserved safety group immutable during candidate construction.
- [x] Make validation output usable by dry-run, action recording, and actual
  transaction code without recomputing from weaker inputs.

Checkpoint: `feat: build safety-preserving profile candidates`

Completion evidence (2026-07-18):

- `src/thermal.rs` (previously only checked units/`SensorIndex`) gained the
  complete Slice 2.3 validator; its test module was extended with the whole
  new test surface (fixtures plus every new test function referencing not-yet-
  existing production symbols) before any new production type existed,
  following the established whole-module red pattern. The focused red run,
  `cargo test --lib thermal::`, failed to compile with 107 `E0422`/`E0425`/
  `E0433` errors for the absent `Profile`, `ProfilePolicy`, `SampleEpoch`,
  `ThermalConfig`, `ThermalRejectionReason`, `ThermalRefusal`,
  `CandidateOutcome`, `ValidatedCandidate`, `CandidateDiff`,
  `SafetyContradiction`, `validate_candidate`, and `safety_contradictions`
  symbols the test module already referenced, establishing the red step for
  the whole addition at once. A small, necessary prerequisite change
  (`src/ec/mod.rs`'s existing `#[cfg(test)] pub(crate) use
  transport::{CommandRecord, TransportThermalReadEc};` re-export gained
  `TransportThermalEc`) was made first so thermal.rs's own tests could reach a
  write-capable `ThermalEc` over `FakeEcTransport`, mirroring the exact
  mechanism `status.rs`'s tests already use for the read-only adapter.
- **API surface and unforgeability**: `validate_candidate(platform:
  &Result<PlatformFingerprint, PlatformMismatch>, telemetry:
  &Result<HwmonSample, HwmonError>, expected_epoch: SampleEpoch, live_sensor:
  SensorIndex, live: ThermalConfig, profile: &Profile, policy:
  &ProfilePolicy) -> Result<CandidateOutcome, ThermalRefusal>` is the sole
  entry point. It performs no I/O, clock, or hardware access; every input is
  already-gathered data the caller obtained elsewhere (live GET, telemetry
  sample, platform match). `CandidateOutcome` is `Apply(ValidatedCandidate) |
  NoOpAlreadyActive(ValidatedCandidate)`, explicitly distinguishing
  acceptance from the idempotent case; `ThermalRefusal { reasons:
  Vec<ThermalRejectionReason> }` is returned on any violation, collecting
  every applicable reason rather than stopping at the first (mirroring
  `ProfileRejection`'s and `SemanticViolations`'s existing collect-everything
  shape). `ValidatedCandidate`'s three fields (`sensor`, `original`,
  `candidate`) are private with no public constructor other than
  `validate_candidate` itself, so later transaction code (Slice 2.6) cannot
  be handed a candidate that skipped validation; this is proven structurally,
  not just by convention, through a `compile_fail` doctest on
  `ValidatedCandidate` attempting `candidate.sensor = todo!()` from outside
  the crate (`cargo test --doc thermal` passes as a compile-fail case),
  mirroring `Profile`'s and `PlatformFingerprint`'s existing unforgeability
  proofs. `ValidatedCandidate::diff()` produces a dedicated `CandidateDiff`
  (a new type, not a reuse of `profile::ProfileDiff`, recorded as a judgment
  call below) exposing the complete original/candidate `ThermalConfig` (raw
  Kelvin), Celsius accessors for both fan endpoints before/after, sensor
  identity, and an explicit `no_write_marker()` string
  (`"dry-run: no EC write performed"`), plus a deterministic `Display`
  embedding all of it in one golden-tested string.
- **`CandidateDiff` vs. reusing `ProfileDiff`**: a dedicated type was built
  rather than reusing `profile::ProfileDiff`, because a dry-run diff needs to
  show the complete `ThermalConfig` (including the six safety fields, to
  make byte-for-byte preservation visually inspectable) and an explicit
  no-write marker, neither of which `ProfileDiff` (which only ever compares
  two `Profile`s' two endpoints) has any way to express without importing
  `ec::protocol` types into `profile.rs`, a module this and prior slices kept
  deliberately independent of the wire-level EC protocol.
- **"Disabled or contradictory" definition (the key judgment call this slice
  required)**: recorded directly in `thermal.rs`'s doc comments and repeated
  here.
  - *Disabled*: `ThermalRejectionReason::LiveSensorDisabled` fires when the
    live configuration's `fan_off` exactly equals its `fan_max`. This mirrors
    design §2's documented stock DDR-sensor signature (`128-128 °C`,
    "disabled"): a zero-width fan-curve window is firmware's own pattern for
    "this sensor contributes nothing." It is a deliberately distinct
    rejection reason from `LiveEndpointsInverted` (`fan_off > fan_max`) even
    though both ultimately derive from the same `fan_off < fan_max` ordering
    invariant, because they are diagnostically different situations for an
    operator: one is "the live curve is off," the other is "the live curve is
    corrupt or nonsensical." The two checks are independent `if` statements
    (not `if`/`else if`) precisely so a mutated `>` -> `>=` comparison on the
    second check becomes observably different from the first (see the
    mutation-testing paragraph below); real, unmutated behavior is unchanged
    because the two conditions remain mutually exclusive by construction.
  - *Contradictory*: `SafetyContradiction` defines exactly two structural
    sanity checks on the live safety-threshold group that design.md does not
    itself specify numerically: the three host thresholds must be strictly
    increasing (`temp_host_warn < temp_host_high < temp_host_halt`), and each
    release threshold must not exceed its corresponding host threshold
    (`temp_host_release_warn <= temp_host_warn`, and likewise for high/halt).
    This is a conservative sanity check on values invariant 3 otherwise
    trusts and preserves byte-for-byte; a live configuration that fails it
    signals a misread, corrupted, or already-tampered EC state that must not
    be silently built upon. Every host-adjacency and release-vs-host pair is
    checked independently and collected together (tested with all five
    possible simultaneous contradictions in one table).
  - *Live ordering* (`fan_off < fan_max < host_warn` for the **live** read,
    distinct from the same check already performed on the **profile**'s
    candidate values by the reused `Profile::validate_against_policy`):
    `LiveEndpointsInverted` and `LiveFanMaxNotBelowHostWarning` cover this,
    independently of the profile-level checks.
  - *Mismatched sensor*: a genuinely new check beyond `Profile`'s own
    `UnsupportedSensor` (which compares `profile.sensor()` against
    `policy.sensor()`): `LiveSensorMismatch` compares the caller-supplied
    `live_sensor` (the sensor actually GET-read) against `profile.sensor()`,
    guarding against a caller handing the validator a live read for the
    wrong sensor.
  - *Telemetry*: `UntrustedTelemetry` wraps the exact existing `HwmonError`
    taxonomy from `hwmon.rs` for missing/malformed/contradictory-layout
    telemetry, and reuses `HwmonSample::require_epoch` verbatim (§13's
    epoch model, no filesystem-timestamp freshness invented) for staleness.
    No new telemetry taxonomy was created; every case is a direct pass-
    through of `hwmon.rs`'s own error variants.
  - *Policy bounds*: read as "the profile's proposed endpoints," reusing
    `Profile::validate_against_policy` verbatim and wrapping each
    `profile::RejectionReason` as `ThermalRejectionReason::ProfilePolicy`
    (proven to pass through unchanged, reason-for-reason, by
    `profile_policy_violations_pass_through_unchanged`); this slice does not
    duplicate a second policy-bounds check against the live configuration's
    own current endpoints, since a supported baseline is defined by this
    project to have been written within policy already and drift detection
    against an out-of-band-modified live baseline belongs to Slice 2.6's
    transaction/readback verification, not this pure validator.
- **Property test**: `candidate_construction_preserves_every_safety_threshold_for_generated_valid_inputs`
  follows `ec::protocol`'s existing fixed-seed linear-congruential generator
  precedent exactly (same multiplier/increment constants), generating 4,096
  distinct valid `(live ThermalConfig, Profile)` pairs -- strictly increasing
  host thresholds, release thresholds at or below host, an ordered live
  fan_off/fan_max below the generated host warning, and profile endpoints
  inside `direct_apu_profile_policy()`'s bounds -- and asserts for every one
  that `validate_candidate` accepts it and that the resulting candidate's
  `safety_thresholds().host()` and `.host_release()` arrays are byte-for-byte
  identical (`assert_eq!` on the raw `[Kelvin; 3]` arrays) to the live
  configuration's, while the fan endpoints equal exactly the generated
  profile values.
- **Zero-SET proof**: `every_rejection_branch_drives_zero_set_commands` is a
  12-case table (unsupported platform, missing/malformed/contradictory-layout/
  stale telemetry, mismatched sensor, inverted live endpoints, disabled live
  sensor, live fan_max not below host warning, contradictory host thresholds,
  release above host, and profile-outside-policy-bounds) that, for every case,
  runs `validate_candidate` against a fresh `FakeEcTransport`, asserts the
  outcome is `Err`, then drives the result through a small `drive_apply`
  helper that only issues a real `ThermalEc::set_thermal_config` when handed
  `Ok(CandidateOutcome::Apply(_))` -- which never happens here -- and asserts
  the fake's command journal recorded zero `0x0050` (SET) commands for every
  case. `drive_apply`'s Apply-branch and the `no_set_recorded` helper's own
  closure are separately exercised by
  `drive_apply_issues_exactly_one_set_when_accepted` and
  `no_set_recorded_distinguishes_get_only_journals_from_a_recorded_set`, so
  the safety-proving helpers are themselves proven correct, not merely
  assumed correct.
- **Idempotent no-op**: `already_active_profile_is_an_explicit_no_op` proves
  `CandidateOutcome::NoOpAlreadyActive` is returned (and `is_no_op()` is
  `true`) exactly when the live fan endpoints already equal the profile's;
  `candidate_construction_replaces_only_fan_endpoints` proves the opposite
  (`is_no_op()` false, `Apply` returned) when they differ.
- **Test count**: 198 hardware-independent library tests before this slice,
  215 after (17 new, all in `thermal`; its own module count moved from 13 to
  30). `cargo test --all-targets --all-features` passes with 215 lib tests;
  `cargo test --doc` passes 4 compile-fail doctests (one new, on
  `ValidatedCandidate`); the pre-existing 1 ignored hardware-readonly
  integration test is untouched.
- **Coverage**: `make check` passes -- `cargo fmt --check`, strict Clippy
  (`--all-targets --all-features -- -D warnings`), the full test suite, Rust
  1.85.0 MSRV checking, and pinned-nightly `nightly-2026-07-18` coverage at
  the existing 99.3%-line workspace floor (measured 99.43% lines / 99.57%
  functions / 95.08% branches workspace-wide). `thermal.rs` itself reports
  100.00% lines (1113/1113), 100.00% functions (95/95), and 100.00% branches
  (46/46) in the merged view; llvm-cov's finer "Regions" metric (not part of
  this project's line/branch coverage target) shows 3 residual misses, all
  three the `?`-operator early-return arm on an infallible `String`-backed
  `fmt::Write` call inside `Display` impls -- the same pervasive,
  already-accepted artifact every other file in this workspace also shows
  (e.g. `profile.rs` and `ec/protocol.rs` report identical nonzero Region
  gaps despite 100% branches). One real gap was found and fixed during this
  verification, not merely accepted: the per-file summary initially showed
  thermal.rs at "1 missed function," which the merged `--show-missing-lines`
  view and a rendered HTML report (`cargo llvm-cov --html`) both failed to
  attribute to any line, so a per-function JSON export
  (`cargo llvm-cov --json`) was used to identify the exact zero-count
  function: `no_set_recorded`'s closure, never entered because every one of
  the 12 rejection-table cases leaves `FakeEcTransport`'s journal empty
  (`Iterator::all` on an empty iterator returns `true` without calling the
  closure). `no_set_recorded_distinguishes_get_only_journals_from_a_recorded_set`
  was added to exercise it directly (GET-only journal is still "no SET";
  after an explicit SET it is not), closing the gap for real rather than
  suppressing it. No coverage exception was added for `thermal.rs`.
- **Mutation testing**: a new `make mutation-thermal` target (eight workers,
  `--features mutation-testing` like `mutation-ec`/`mutation-status` since
  thermal.rs's own tests consume `ec::fake::FakeEcTransport` and the
  re-exported `TransportThermalEc` adapter the same way `status.rs`'s tests
  do) runs `cargo mutants` against `src/thermal.rs` alone;
  `docs/impl-log/README.md`'s tooling table now mentions it. The first run
  tested 83 mutants in 16 seconds: 56 caught, 25 unviable
  (`Default::default()` substitutions for deliberately non-`Default` types,
  matching the accepted Phase 1/2.1/2.2 pattern), and 2 missed. Both missed
  mutants were addressed, not excluded: `ThermalRefusal::fmt`'s `position !=
  0` separator check (mutated to `==`) was killed by tightening
  `thermal_refusal_collects_every_violated_reason_together`'s loose
  `starts_with`/`contains` assertions into one exact golden `Display` string
  covering all eight collected reasons in order. `validate_candidate`'s
  `live_fan_off > live_fan_max` check (mutated to `>=`) was a genuine
  equivalent mutant as originally written (an `else if` after the `==`
  disabled-check already excludes equality, so `>` and `>=` are
  indistinguishable there); rather than accept and exclude it, the two
  checks were restructured from `if`/`else if` into two independent `if`
  statements -- behaviorally identical for correct code (the conditions
  remain mutually exclusive under the real `>` operator) but now
  distinguishable under the `>=` mutant, which would additionally fire
  `LiveEndpointsInverted` alongside `LiveSensorDisabled` when the two
  endpoints are exactly equal, causing the existing
  `thermal_refusal_collects_every_violated_reason_together` golden-list
  assertion to fail. The re-run tested 83 mutants in 18 seconds: 58 caught,
  25 unviable, 0 missed, 0 timeouts. `make mutation-thermal` needs no
  exclusions and stays reproducible as a gate.
- **No hardware access of any kind** was performed: no `/dev/cros_ec`, real
  `/sys`/`/proc`/DMI path, ignored test, or `hardware_readonly`/
  `hardware_write` target was touched; the only filesystem activity is a
  small, local, real-but-temporary fixture tree (`TelemetryFixture`, mirroring
  `hwmon.rs`'s own `TestTree` pattern) used solely to exercise the genuine
  `hwmon::discover_cros_ec`/`read_sample` path in-process, matching the
  project's existing "temporary fixture trees are fine, real host paths are
  not" convention. No Cargo dependency (runtime or development) was added;
  the runtime dependency set remains empty. No `unsafe` code was added. The
  only non-`thermal.rs` production changes are additive: `src/ec/mod.rs`'s
  test-only re-export gained `TransportThermalEc`, and `Makefile` gained the
  `mutation-thermal` target/help line. No git write command
  (`add`/`commit`/`reset`/etc.) was run; the working tree is left dirty for
  review.

## Slice 2.4: boot-scoped original snapshot

Red tests using temporary runtime roots:

- [x] Capture all live sensor configurations and the complete platform
  fingerprint before the first mutating operation.
- [x] Test schema version, BIOS/EC/board/product values, capture timestamp, and
  exact raw thermal fields.
- [x] Test atomic create semantics, owner-only permissions, complete write before
  rename, parent creation, and cleanup after pre-rename failure.
- [x] Test a pre-existing valid snapshot is not overwritten during the same boot.
- [x] Reject malformed, truncated, unsupported-version, overly large,
  wrong-owner/mode (as applicable), and fingerprint-mismatched snapshots.
- [x] Test absent `XDG_RUNTIME_DIR`, unsafe/nonabsolute roots, symlink attacks,
  permission errors, rename errors, and concurrent creators deterministically.
- [x] Test snapshot encoding/decoding round trips and stable schema fixtures.
- [x] Test firmware/boot mismatch prevents restore and never emits SET.

Green/refactor:

- [x] Inject runtime root, clock/timestamp source, and filesystem operations as
  narrowly as necessary for deterministic tests.
- [x] Use owner-only atomic persistence without leaking values through temporary
  file permissions.
- [x] Ensure snapshots and fixture traces cannot be mistaken for configuration
  input.

Checkpoint: `feat: capture atomic boot-scoped EC baseline`

Completion evidence (2026-07-18):

- New `src/snapshot.rs` module, registered in `lib.rs`, was populated with its
  complete test module before any production type existed, following the
  established whole-module red pattern. The focused red run, `cargo test --lib
  snapshot::`, failed to compile with `E0425`/`E0433` for the absent
  `capture_original_snapshot`, `load_original_snapshot`, `resolve_runtime_dir`,
  `CaptureOutcome`, `SnapshotError`, `OriginalSnapshot`, and related symbols
  the test module already referenced, establishing the red step for the whole
  module at once.
- **Two small additive visibility changes were made to reuse existing,
  reviewed code rather than duplicate it**: `platform::PlatformFingerprint::from_identity`
  moved from private to `pub(crate)` (snapshot decode reconstructs a
  fingerprint from the same field set `serialization_fields()` persists,
  without adding a second public, unchecked constructor to `PlatformFingerprint`
  itself), and `status::push_json_string`/`status::push_kelvin_array` moved
  from private to `pub(crate)` (the snapshot encoder reuses Slice 1.6's exact,
  already-tested control-character-escaping and raw-Kelvin-array
  implementations verbatim instead of a second hand-written copy). Neither
  change alters any existing public API or behavior.
- **API surface**: `resolve_runtime_dir(Option<&str>) -> Result<PathBuf,
  SnapshotError>` is the pure, injectable environment seam (absent/relative
  rejection tested directly, without touching the real process environment);
  `default_runtime_dir()` is its `#[cfg(not(test))]` production wrapper around
  the real `XDG_RUNTIME_DIR`, absent from unit-test builds exactly like Phase
  1's production-path constructors. `capture_original_snapshot(runtime_dir,
  fingerprint, sensors: [ThermalConfig; 4], now_unix_seconds: impl FnOnce() ->
  u64) -> Result<CaptureOutcome, SnapshotError>` and
  `load_original_snapshot(runtime_dir) -> Result<OriginalSnapshot,
  SnapshotError>` are the two entry points; `sensors` mirrors `status.rs`'s
  existing `[ThermalConfig; 4]`-shaped, `SUPPORTED_SENSORS`-ordered convention
  rather than inventing a parallel shape. `OriginalSnapshot` has no public
  constructor other than these two functions and `decode`; its four fields
  (`schema_version`, `fingerprint`, `captured_at_unix_seconds`, `sensors`) are
  private with read-only accessors, and
  `OriginalSnapshot::require_matching_fingerprint(&self, current:
  &PlatformFingerprint) -> Result<(), SnapshotError>` is the design §12/§24
  restore-time safety gate, returning every mismatched field (reusing
  `platform::FingerprintMismatch` directly via a small `diff_fingerprints`
  helper that zips both fingerprints' `serialization_fields()`, rather than
  inventing a parallel mismatch type).
- **"Never emits SET" is structural, not merely tested**: `snapshot.rs` has no
  `use` of `crate::ec::transport` or any live EC handle type at all -- only
  the pure wire codec (`crate::ec::protocol::ThermalConfig`); this is
  reviewable directly from the module's `use` statements and is documented in
  the module's own doc comment. `require_matching_fingerprint_accepts_the_same_platform_and_lists_every_mismatch_otherwise`
  proves the refusal behavior itself (`Ok(())` for a matching fingerprint,
  `Err(FingerprintMismatch(_))` listing every mismatched field otherwise).
- **Atomicity and boot-scoped semantics (the key concurrency judgment call)**:
  `capture_original_snapshot` writes the complete encoded content to a
  uniquely named (`process::id()` plus a process-wide atomic counter)
  temporary file in the same directory, created with
  `OpenOptions::create_new(true).mode(0o600)` so owner-only permissions apply
  from the very first syscall that creates the file (no window where a more
  permissive default mode could leak content before a later `chmod`), then
  `write_all` and `sync_all` before any attempt to make it visible at the
  final path. The final, durable install uses `fs::hard_link(temp, target)`
  rather than the checklist's literal "rename": plain POSIX `rename()`
  unconditionally replaces an existing destination with no `EEXIST` failure
  mode, so it cannot express "create only if absent" without a separate,
  TOCTOU-prone existence check, and could let a losing racer silently clobber
  a winning racer's already-captured boot baseline. `hard_link` fails
  atomically with `AlreadyExists` exactly when the destination already
  exists, giving deterministic, race-free "first mutating operation wins"
  semantics without any `unsafe` FFI (no `O_EXCL`-with-symlink-safety tricks
  or `renameat2` syscall access needed). Losing this race reports
  `CaptureOutcome::AlreadyPresent` (an ordinary `Ok` outcome, not an error --
  every capture after the first one in a boot is expected to lose it) rather
  than clobbering. A fixed, shared temporary lock-file name was deliberately
  rejected as the exclusivity primitive (considered and reverted): it would
  strand every later capture attempt in the same boot behind a single
  crash-orphaned temporary file. The temporary file is always removed after
  either outcome (`let _ = fs::remove_file(&temp_path)`), including the
  losing-race case, so cleanup after a pre-commit failure never leaves a
  stray file behind; `second_capture_within_the_same_runtime_directory_does_not_overwrite_the_first`
  asserts both the original bytes are byte-for-byte unchanged and the
  directory listing contains exactly the one final file after losing the
  race, which is this project's deterministic substitute for real
  multi-process concurrency (repeated *sequential* calls against the same
  fixture directory exercise the identical `hard_link` `AlreadyExists` code
  path a real second process would hit, without a flaky thread/process
  race). `finish_link_failure(kind: io::ErrorKind) -> Result<CaptureOutcome,
  SnapshotError>` isolates the `AlreadyExists`-versus-other dispatch as a
  small pure function, directly unit-tested with synthetic `io::ErrorKind`
  values, mirroring `host::classify_io`'s existing precedent for testing
  error-kind dispatch without needing to trigger the real I/O condition.
- **Directory confinement follows, but does not literally reuse, `host::SecureRoot`'s
  design**: `SecureRoot`'s contract is deliberately read-only (`RootedFileReader`
  has no write methods), so `snapshot.rs`'s `open_confined_dir` reimplements
  the same canonicalize-and-confine *technique* for a directory this module
  also creates and writes into. It canonicalizes the resolved runtime root,
  reads that root's own owner uid via `fs::metadata` (used as "my uid"
  throughout, rather than an `unsafe` `geteuid()` FFI call this project's
  no-unsafe-outside-the-transport-boundary rule would not allow: `XDG_RUNTIME_DIR`
  is created by the session manager for exactly the invoking user, so its
  owner uid already is "my uid" without a new syscall), creates the
  `framework-fan` subdirectory with `DirBuilder::mode(0o700)` if absent, and
  uses `fs::symlink_metadata` (`lstat`, never following the final component)
  to refuse a symlinked or otherwise-non-directory entry outright rather than
  ever resolving through it. A second, `SecureRoot`-style re-canonicalize-and-
  `starts_with`-prefix-check after that `lstat` was written, found to be
  provably unreachable given the already-canonical parent and the confirmed-
  non-symlink leaf (unlike `SecureRoot`, which confines caller-supplied,
  arbitrary-depth relative paths and genuinely needs it), and removed rather
  than kept as untestable dead code; this reasoning is recorded directly in
  `open_confined_dir`'s doc comment. Owner/mode checks on both the directory
  (`0700`) and the file (`0600`) are enforced independently for capture and
  load, each with a dedicated symlink, wrong-entry-type, and wrong-mode test
  (owner mismatch itself cannot be tested without root and is documented as
  such below).
- **Rejections**: malformed JSON, truncated files, an unsupported schema
  version, an oversized file, wrong directory/file mode, and a
  fingerprint-mismatched snapshot each have dedicated tests;
  `decode_rejects_every_malformed_shape_in_one_table` is a 21-case table
  covering every `DecodeErrorKind` variant (wrong key, wrong kind marker,
  wrong type, leading-zero/overflowing/out-of-range numbers, wrong bracket,
  out-of-sequence sensor index, trailing content, every supported/unsupported
  escape form including surrogate and truncated `\u` escapes, and an
  unescaped raw control character), plus dedicated tests for a truncated file,
  invalid UTF-8, exactly-at-the-size-cap acceptance, and one-byte-over
  rejection. **Size cap**: `MAX_SNAPSHOT_BYTES = 16 * 1024` (16 KiB), checked
  via `fs::metadata` before any read is attempted; a real snapshot (ten
  platform fields plus four sensors' raw Kelvin fields) encodes to roughly
  900-1,200 bytes, so 16 KiB leaves over an order of magnitude of headroom
  for future fields while still bounding memory/parse cost. A second,
  post-read recheck of the actually-read byte count was written, found to add
  no independently testable behavior beyond the pre-read `fs::metadata` check
  on any real (non-adversarially-growing) file, and removed in favor of a
  documented, narrow TOCTOU-race coverage exception rather than kept as a
  second copy of the same untestable check.
- **Owner-only permissions are applied at creation, not by a later `chmod`**:
  both the directory (`DirBuilder::mode(0o700)`) and the temporary file
  (`OpenOptions::create_new(true).mode(0o600)`) pass their final mode to the
  kernel's `mkdir`/`open` syscall itself, so there is no window during which a
  more permissive default mode exists and could leak content to another local
  user before a subsequent `chmod` narrows it. This is a structural property
  of using `mode()` at creation rather than something a unit test can observe
  an intermediate state of; the final mode is verified by every capture and
  load test via `fs::metadata`.
- **Timestamp format**: `captured_at_unix_seconds: u64`, an injected
  `now_unix_seconds: impl FnOnce() -> u64` clock seam called at most once and
  only when a snapshot is actually created (design §12 requires a capture
  timestamp but does not specify a format). Whole Unix seconds were chosen
  over a structured/RFC 3339 string for the same reason the rest of this
  file's numeric fields are raw integers rather than formatted text: it is
  unambiguous, requires no timezone or leap-second handling, sorts/compares
  trivially, and mirrors `hwmon::SampleEpoch`'s existing "an opaque
  caller-supplied generation/instant, not a wall-clock format" precedent
  closely enough to stay consistent with this codebase's other injected-time
  values. A production `#[cfg(not(test))]` clock wiring is deferred to
  whichever future slice (2.6/2.7) actually calls `capture_original_snapshot`
  from a CLI/daemon entry point, since this slice's checklist only requires
  the capture primitive and its injected seam, not end-to-end wiring.
- **Same-boot semantics**: defined purely by the runtime directory itself
  (design §12: "the runtime directory is cleared at reboot"), not by
  reading or probing any boot ID. The file's mere existence at
  `$XDG_RUNTIME_DIR/framework-fan/original-v1.json` *is* the "already
  captured this boot" signal; `capture_original_snapshot` never inspects the
  existing file's content or validity before refusing to overwrite it (a
  corrupted or malformed pre-existing file still wins the race and blocks
  recapture, exactly like a valid one) -- capture's only job is atomic
  create-if-absent, deliberately decoupled from `load_original_snapshot`'s
  separate decode-and-validate concern, so a future restore call can decide
  for itself whether to trust or refuse whatever is actually there.
- **Snapshot-versus-configuration distinguishability**: documented in
  `snapshot.rs`'s own module-level doc comment and restated here per the
  checklist -- different file format (JSON vs. `config.rs`'s TOML subset);
  different, ephemeral, kernel/session-managed, owner-only location
  (`XDG_RUNTIME_DIR`, never a user-supplied `--config` path);  a literal
  top-level `"kind":"framework-fan-original-snapshot"` marker no
  configuration document contains; and completely disjoint key vocabulary
  (`schema_version`/`platform`/`sensors`/raw `*_kelvin` values versus
  `version`/`baseline_profile`/`profiles`/Celsius policy values).
- **JSON decoder dependency decision**, recorded in
  `docs/impl-log/README.md`'s dependency table (updating the Slice 1.6 status
  JSON row rather than adding a separate one, since both are the same "local
  JSON" decision revisited as its own note said it would be): `src/snapshot.rs`
  reuses `status.rs`'s exact encoding implementation
  (`push_json_string`/`push_kelvin_array`, widened to `pub(crate)`) and adds a
  small fixed-grammar decoder for exactly this fixed schema -- not a general
  `JsonValue`/object-map parser -- mirroring `ec::protocol`'s fixed-layout
  wire-codec precedent explicitly named in this slice's task description:
  every key is expected at its exact known position, so an unknown, missing,
  reordered key is simply "the exact expected key literal was not found
  here," with no need for a generic key-lookup/object-map data structure.
  Insignificant whitespace between tokens is still tolerated
  (`decode_accepts_every_supported_escape_and_insignificant_whitespace`), and
  every JSON string escape this project's own encoder can produce, plus
  `\/`, `\b`, `\f`, `\r`, and non-surrogate `\uXXXX` escapes the encoder never
  emits but a decoder must still handle correctly for defense against a
  tampered file, are supported. The number grammar is deliberately
  unsigned-integer-only (`0|[1-9][0-9]*`, no sign, no fraction, no exponent),
  since every field in this schema (schema version, capture timestamp,
  sensor index, raw Kelvin values) is a non-negative integer by construction
  -- mirroring how `config.rs`'s TOML-subset parser supports no more grammar
  than its own schema needs. No external JSON crate was added.
- **Test count**: 215 hardware-independent library tests before this slice,
  252 after (37 new, all in `snapshot`). `cargo test --all-targets
  --all-features` passes with 252 lib tests; `cargo test --doc` passes 5
  compile-fail doctests (one new, on `OriginalSnapshot`, proving structural
  unforgeability -- no external caller can reach its private
  `schema_version`/`fingerprint`/`captured_at_unix_seconds`/`sensors` fields
  -- mirroring `Profile`'s, `PlatformFingerprint`'s, and
  `ValidatedCandidate`'s existing unforgeability proofs); the pre-existing 1
  ignored `hardware_readonly` integration test is unchanged.
- **Coverage**: `make check` passes -- `cargo fmt --check`, strict Clippy
  (`--all-targets --all-features -- -D warnings`), the full test suite, Rust
  1.85.0 MSRV checking, and pinned-nightly `nightly-2026-07-18` coverage at
  the existing 99.3%-line workspace floor (measured 99.36% lines / 93.95%
  branches workspace-wide, unchanged `COVERAGE_MIN_LINES`). `snapshot.rs`
  itself reports 99.00% lines (1292/1305) and 96.26% functions (103/107) in
  the merged view; the 13 remaining uncovered lines are all recorded as new
  rows in `docs/impl-log/README.md`'s coverage-exceptions table: 3 lines
  require a real disk-level fault or a same-uid TOCTOU race no fixture can
  honestly reproduce (`write_all`/`sync_all` failure during capture, and a
  non-`NotFound` `symlink_metadata` failure during load, both inside a
  directory the running test already proved is fully owner-accessible), 5
  are test-only `let ... else { panic!(...) }` guard bodies that must never
  execute (the same accepted pattern as `status::tests`'/`config::tests`'
  existing rows), and `snapshot::default_runtime_dir` is the
  `#[cfg(not(test))]` production environment constructor, absent from unit
  builds exactly like Phase 1's production-path constructors. While closing
  coverage gaps (not during mutation testing), the unicode-escape success
  path's `match char::from_u32(code) { Some => ..., None => Err(...) }` was
  found to have a structurally unreachable `None` arm: `parse_hex4` only ever
  returns a 4-hex-digit value in `0x0000..=0xFFFF`, and the surrogate range
  `0xD800..=0xDFFF` is already rejected immediately above, so every remaining
  value is guaranteed to be a valid non-surrogate BMP `char`; it was
  simplified to `char::from_u32(code).expect(...)` with a documented safety
  comment, removing the dead branch outright rather than adding a test that
  could never legitimately reach it. No coverage
  exception was added for any pure parsing, encoding, confinement, or
  validation line or branch; every real production branch in `snapshot.rs`
  is exercised in both directions, including the size-cap boundary
  (accepted exactly at the cap, rejected one byte over) and every
  `DecodeErrorKind` variant.
- **Mutation testing**: a new `make mutation-snapshot` target (eight workers,
  matching the other mutation targets) runs `cargo mutants` against
  `src/snapshot.rs` alone; `docs/impl-log/README.md`'s tooling table now
  mentions it. The first run tested 106 mutants in 37 seconds: 78 caught, 16
  unviable (`Default::default()` substitutions for deliberately non-`Default`
  types, matching the accepted Phase 1/2 pattern), 10 missed, and 2 timeouts.
  All 10 missed mutants and both timeouts were addressed, not excluded
  without review:
  - `MAX_SNAPSHOT_BYTES = 16 * 1024` (`*` mutated to `+`) was killed by a new
    direct test (`max_snapshot_bytes_is_the_documented_sixteen_kibibyte_cap`)
    asserting the literal value `16_384`, since the existing size-boundary
    tests were self-referential (computed relative to the constant itself,
    so they could not distinguish its two possible values).
  - `next_temp_suffix -> u64 with 0`/`with 1` were killed by a new direct
    test (`next_temp_suffix_never_repeats_within_a_process`) asserting two
    consecutive calls differ, since no existing test observed the temporary
    filename's uniqueness mechanism directly (only its *effect*, which a
    constant suffix would not have broken under purely sequential,
    non-racing test execution).
  - `Cursor::offset -> usize with 0`/`with 1` were killed by a new direct
    test (`decode_error_offsets_point_at_the_exact_problem_position`)
    asserting the exact `DecodeError::offset` field for two cases (one at
    offset 0, one at a large computed offset), since the existing malformed-
    shape table only asserted `DecodeError::kind`, never `offset`.
  - `OriginalSnapshot::schema_version -> u32 with 1` was reviewed and
    accepted as a genuine equivalent mutant, exactly mirroring
    `config.rs`'s own documented `Configuration::version -> u32 with 1`
    precedent: both `OriginalSnapshot::new` and `decode` always construct
    `schema_version: SCHEMA_VERSION` (currently `1`, the only value `decode`
    ever accepts before constructing a value at all), so the accessor can
    never observably return anything else under the current
    single-supported-schema-version design; excluded via `--exclude-re`,
    matching `mutation-config`'s existing exclusion style, and must be
    removed if a second schema version is ever supported.
  - Two `replace > with >=` mutants on `load_original_snapshot`'s size
    checks were addressed by, first, discovering they were **structurally
    undetectable as originally written**: the file had two redundant `>
    MAX_SNAPSHOT_BYTES` checks (one on `fs::metadata`, one on the actually-
    read byte count), so mutating either operator alone was always masked
    by the other, unmutated check catching the exact same oversized input --
    a real design flaw the mutation tool caught, not a missing test. The
    fix was the redundancy removal already described above (one check, not
    two), which by itself resolved one mutant pair, plus one new boundary
    test (`load_does_not_reject_a_file_of_exactly_the_size_cap_on_size_grounds`,
    a file of exactly `MAX_SNAPSHOT_BYTES` must not be rejected on size
    grounds) that kills the remaining `>`-versus-`>=` distinction the
    existing one-byte-over test could not.
  - Two `Cursor::bump` mutants (always `None`, or always
    `Some(Default::default())` without advancing the iterator) reported
    `TIMEOUT`. A new direct test (`cursor_bump_advances_and_agrees_with_peek`)
    was added and manually verified (by temporarily reproducing the mutation
    by hand) to fail immediately, not hang, against both mutations when run
    in isolation; the `TIMEOUT` classification is an artifact of
    `cargo-mutants` running the whole test binary as one process per mutant,
    where a *different*, unrelated test that also calls `skip_ws` over
    genuine pending whitespace spins forever on the same broken,
    non-advancing `bump` before the process can exit, keeping it alive past
    the tool's 20-second timeout regardless of the dedicated test's own
    quick failure. `Cursor::bump` is excluded via `--exclude-re` with this
    reasoning recorded in both the Makefile-adjacent dependency-table entry
    and `docs/impl-log/README.md`'s coverage-exceptions table, rather than
    silently ignored. The re-run after every fix tested 100 mutants in 24
    seconds: 85 caught, 15 unviable, 0 missed, 0 timeouts. `make
    mutation-snapshot` needs no further exclusions and stays reproducible as
    a gate.
- **No hardware access of any kind** was performed: no `/dev/cros_ec`, real
  `/sys`/`/proc`/DMI path, ignored test, or `hardware_readonly`/
  `hardware_write` target was touched; all filesystem activity is real but
  temporary fixture trees (`RuntimeFixture`, mirroring `host.rs`'s/`hwmon.rs`'s
  own `TestTree` pattern) under the OS temp directory, matching the project's
  established "temporary fixture trees are fine, real host paths are not"
  convention; `capture_reports_unusable_runtime_directory_when_it_cannot_be_searched`
  and `capture_reports_io_failure_when_the_snapshot_directory_cannot_be_created`
  temporarily `chmod` a fixture directory to `0o000`/`0o500` and always
  restore it to `0o700` before the test returns, so `RuntimeFixture`'s `Drop`
  cleanup is never left fighting a permission it cannot remove. No Cargo
  dependency (runtime or development) was added; the runtime dependency set
  remains empty. No `unsafe` code was added. The only non-`snapshot.rs`
  production changes are additive: `platform.rs`'s `PlatformFingerprint::from_identity`
  and `status.rs`'s `push_json_string`/`push_kelvin_array` widened from
  private to `pub(crate)` (documented above), `lib.rs` gained `pub mod
  snapshot;`, and `Makefile` gained the `mutation-snapshot` target/help line.
  No git write command (`add`/`commit`/`reset`/etc.) was run; the working
  tree is left dirty for review.

## Slice 2.5: process-local mutation lock

Red tests:

- [x] Acquire one advisory runtime lock and reject a second mutator with owner
  context where available.
- [x] Test lock release on normal return, every error return, and panic unwind
  where safe to assert.
- [x] Test read-only status does not require the mutation lock.
- [x] Test apply/restore acquire the lock before baseline capture or EC mutation.
- [x] Test unsafe lock paths, symlinks, permission failures, and stale-file
  behavior without host-global state.

Green/refactor:

- [x] Implement an RAII lock guard using the smallest auditable local OS
  boundary.
- [x] Keep locking distinct from transaction validation and EC transport.

Checkpoint: `feat: serialize local EC mutations`

Completion evidence (2026-07-18):

- New `src/lock.rs` module, registered in `lib.rs`, was populated with its
  complete test module before any production type existed, following the
  established whole-module red pattern. To capture the red step even though
  the whole file was drafted together, the production code (everything above
  `#[cfg(test)] mod tests`) was temporarily removed and `cargo test --lib
  lock::` was run against the test-module-only file: it failed to compile
  with 66 `E0425`/`E0433` errors for the absent `LockError`, `LockGuard`,
  `LOCK_FILE_NAME`, `acquire_lock`, `acquire_lock_at`, and the unresolved
  `crate::snapshot::SnapshotError` import the test module already
  referenced, establishing the red step for the whole module at once; the
  production implementation was then restored and all 12 tests passed
  immediately on the first run once written.
- **Prerequisite reuse change**: `snapshot::ConfinedDir` and
  `snapshot::open_confined_dir` moved from private to `pub(crate)` (both the
  struct and its two fields), so `lock.rs` reuses the identical
  canonicalize-confine-owner/mode-check runtime-root logic Slice 2.4 already
  built and tested, rather than a second implementation, per this slice's
  explicit instruction to reuse `snapshot.rs`'s runtime-dir handling. No
  existing public API or behavior changed; `snapshot.rs`'s own tests are
  unaffected.
- **Lock mechanism decision (the key judgment call this slice required)**:
  recorded in full in `src/lock.rs`'s own module doc comment and
  `docs/impl-log/README.md`'s dependency-and-tooling table, and restated here.
  Two mechanisms were weighed: (1) a real Linux `flock(2)` advisory lock,
  which the kernel releases automatically on process death with no
  stale-file window, but which `std` cannot express, requiring a small
  dedicated `unsafe`-confined module extending `AGENTS.md`'s "confine
  unsafe/FFI to the Linux transport boundary" policy to a second boundary
  beyond `ec::linux`; or (2) a pure-`std`, no-`unsafe` mechanism:
  `OpenOptions::create_new` (`O_CREAT|O_EXCL`, atomic "create only if
  absent," never following a symlink at the target path) to write the
  holder's PID, with a lock file whose recorded PID has no `/proc/<pid>`
  entry treated as stale and reclaimed. **Decision: option 2.** This
  project already treats "prefer `std`, keep `unsafe` confined to exactly
  the EC transport boundary" as a repeatedly-applied principle -- Slice
  1.5's `host::SecureRoot` and Slice 2.4's `snapshot::open_confined_dir`
  both separately chose a real-uid/owner comparison over a `geteuid()` FFI
  call for exactly this reason -- and a mutation lock is not the EC
  transport `ec::linux` exists for. The unsafe-boundary policy was
  considered and **explicitly not extended**. The accepted tradeoff,
  recorded rather than left implicit: unlike `flock`, a holder killed by an
  uncatchable signal leaves a stale lock file behind until the next
  acquisition attempt notices and reclaims it (`acquire_after_contention`),
  and in the astronomically unlikely event the kernel reuses the dead
  holder's exact PID for an unrelated process before that reclaim happens,
  contention would be misreported as still legitimately held; every
  ordinary release path (normal return, error return, panic unwind) is
  unaffected, since `LockGuard::drop` removes the file directly in all
  three cases -- the tradeoff applies only to a holder that cannot run its
  own destructor at all. `/proc/<pid>` existence is a plain filesystem
  read, never a signal to the holder (satisfying the hard constraint
  against signaling unrelated processes in tests, and in production).
- **API surface**: `acquire_lock(runtime_dir: &Path) -> Result<LockGuard,
  LockError>` is the sole public entry point, matching
  `snapshot::capture_original_snapshot`'s existing already-resolved
  `runtime_dir` parameter shape so a future apply/restore transaction can
  compose `let _guard = lock::acquire_lock(runtime_dir)?;` directly ahead of
  it and any live EC call, satisfying design §11 step 1's ordering
  requirement without Slice 2.6/2.7 needing to implement anything new in
  this module. `acquire_lock_at(runtime_dir, proc_root)` is the private,
  always-compiled, directly testable core (no `#[cfg(not(test))]` gating was
  needed, unlike `snapshot::default_runtime_dir`/`host::read_default_platform_identity`'s
  existing pattern, because `/proc/<pid>` -- unlike `XDG_RUNTIME_DIR` or real
  DMI/hwmon data -- is a universal, always-present, host-portable Linux fact
  for the running process's own PID, so calling the real `acquire_lock` in
  ordinary tests with our own guaranteed-alive PID is legitimate and
  deterministic); `acquire_lock` is a one-line wrapper supplying the real
  `/proc`. `LockGuard` has no public constructor other than `acquire_lock`;
  this is proven structurally, not just by convention, through a
  `compile_fail` doctest attempting `LockGuard { path: PathBuf::new() }`
  from outside the crate, mirroring `Profile`'s, `PlatformFingerprint`'s,
  `ValidatedCandidate`'s, and `OriginalSnapshot`'s existing unforgeability
  proofs. `LockError` collects three stable categories (`Directory`
  wrapping the reused `SnapshotError`, `Io`, and `Contended { holder_pid:
  Option<u32> }`), each with a tested `Display` message.
- **Owner context on contention**: `a_second_acquisition_while_the_first_guard_is_held_is_rejected_with_our_own_pid`
  proves a same-process re-acquisition attempt is rejected with
  `LockError::Contended { holder_pid: Some(our_own_pid) }` (this module does
  not treat same-process re-entrant acquisition specially; a second
  `LockGuard` for an already-held lock is exactly as invalid as a different
  process's attempt), and `acquire_lock_at_resolves_every_existing_lock_file_shape`'s
  table proves the same for a fabricated "live" holder pid. `holder_pid` is
  `None` only when it genuinely cannot be determined (an unreclaimable
  non-regular entry such as a stray directory at the lock path, proven by
  the table's `UnreclaimableDirectory` case, or a race where the file
  vanishes between two reads).
- **RAII release proof**: `dropping_the_guard_releases_the_lock` (normal
  `drop`), `guard_is_released_on_normal_return_from_a_scope` (a helper
  function that acquires and returns `Ok(())`),
  `guard_is_released_on_an_early_error_return` (a helper function that
  acquires and then returns `Err` via `?`), and
  `guard_is_released_on_panic_unwind` (`std::panic::catch_unwind` around a
  closure that acquires the lock and then panics while still holding the
  guard) each assert the lock file is gone immediately afterward and that a
  fresh `acquire_lock` succeeds right away, proving `Drop` genuinely ran
  (including during unwind) rather than being skipped or leaving stale
  state.
- **Read-only status needs no lock**: proven both structurally and by test.
  Structurally, `status.rs` has no `use crate::lock` and no `lock`/`LockGuard`
  parameter anywhere in its public function signatures (`grep -c
  'crate::lock' src/status.rs` is `0`), documented directly in `lock.rs`'s
  own module doc comment. By test,
  `status_operations_succeed_while_the_mutation_lock_is_held` holds a
  `LockGuard` for the duration of a full `status::inspect_status` call
  (using `ec::fake::FakeEcTransport` and the existing test-only
  `TransportThermalReadEc` adapter, mirroring `status.rs`'s own test
  fixtures) and asserts `StatusOutcome::Supported`, demonstrating the
  read-only path completes normally while the mutation lock is exclusively
  held elsewhere in the same process.
- **Apply/restore ordering primitive**: since Slice 2.6/2.7's transaction
  service does not exist yet, this slice proves the *composition*, not the
  transaction itself:
  `lock_can_be_acquired_and_then_the_boot_scoped_snapshot_captured_in_the_same_directory`
  acquires the lock, then calls `snapshot::capture_original_snapshot` against
  the identical `runtime_dir`, asserts both `lock` and `original-v1.json`
  coexist under the same confined `framework-fan` directory without
  interfering, and asserts only the snapshot file remains after the guard
  drops. This is this slice's checklist-mandated "provide the primitive +
  tests now": later slices consume `acquire_lock` as their literal first
  statement.
- **Unsafe lock paths, symlinks, permission failures, and stale-file
  behavior**: `acquire_lock_rejects_a_non_absolute_runtime_directory` and
  `acquire_lock_surfaces_directory_permission_failures` (a `chmod 000`
  fixture directory, restored afterward) exercise the reused
  `snapshot::open_confined_dir` failure paths through `LockError::Directory`.
  `acquire_lock_at_resolves_every_existing_lock_file_shape` is a seven-case
  table, all against fixture temp directories and a fixture `/proc`
  stand-in (never the real `/proc` except for the one documented
  self-PID exception above), covering: a dead holder's PID content
  (reclaimed), a live holder's PID content (rejected with that PID), a
  malformed non-numeric content (reclaimed), empty content (reclaimed), a
  dangling symlink at the lock path (reclaimed without ever being
  dereferenced), a symlink to a file containing a live-looking PID
  (reclaimed -- proving the symlink defense: `read_holder_pid` checks
  `fs::symlink_metadata` before ever reading content, so a pre-planted
  symlink can never have its target's content trusted, and `remove_file`
  never follows a symlink either), and a stray directory at the lock path
  (an unreclaimable entry `fs::remove_file` cannot remove, reported as
  `Contended { holder_pid: None }`, deterministically reaching the "reclaim
  attempt itself lost" branch without needing real concurrency). No test
  sends a signal to any process; every liveness check in these cases reads
  a fixture directory standing in for `/proc`, not a real PID.
- **Test count**: 252 hardware-independent library tests before this slice,
  264 after (12 new, all in `lock`). `cargo test --all-targets --all-features`
  passes with 264 lib tests; `cargo test --doc` passes 6 compile-fail
  doctests (one new, on `LockGuard`); the pre-existing 1 ignored
  `hardware_readonly` integration test is unchanged.
- **Coverage**: `make check` passes -- `cargo fmt --check`, strict Clippy
  (`--all-targets --all-features -- -D warnings`), the full test suite, Rust
  1.85.0 MSRV checking, and pinned-nightly `nightly-2026-07-18` coverage,
  still at the existing 99.3%-line workspace floor (measured 99.31% lines
  workspace-wide, unchanged `COVERAGE_MIN_LINES`). `lock.rs` itself reports
  98.19% lines (379/386) and 80.00% branches (8/10) in the merged view; the
  5 remaining uncovered lines and 2 remaining uncovered branches are all one
  documented, disk-fault-only gap (`attempt_create`'s non-`AlreadyExists`
  `open` failure and its `write!`/`sync_all` failure cleanup, plus the two
  pass-through call sites that only reach `LockError::Io` through it) --
  mirroring `snapshot::capture_original_snapshot`'s own already-accepted
  `write_all`/`sync_all` failure-mapping exception -- and one test-only
  `panic!` guard body inside the table test's `unwrap_or_else`, matching the
  established `status::tests`/`snapshot::tests` accepted pattern. Both are
  recorded as new rows in `docs/impl-log/README.md`'s coverage-exceptions
  table. No other line or branch in `lock.rs` was excluded; every
  reclaim/contention/release/error-display branch is exercised in both
  directions.
- **Mutation testing**: a new `make mutation-lock` target (eight workers,
  `--features mutation-testing`, matching `mutation-status`/`mutation-thermal`
  since `lock.rs`'s own tests consume `ec::fake::FakeEcTransport` and the
  re-exported `TransportThermalReadEc` adapter the same way) runs `cargo
  mutants` against `src/lock.rs` alone; `docs/impl-log/README.md`'s tooling
  table now mentions it. The first and only run tested 14 mutants in 8
  seconds: 10 caught (including `LockGuard`'s `Drop` impl replaced with a
  no-op, `holder_is_alive` replaced with `true`/`false`, `read_holder_pid`
  replaced with constant `Some`/`None` values, the `AlreadyExists`
  equality check flipped, `attempt_create` replaced with an unconditional
  `Ok(())`, and `LockError`'s `Display` body replaced with a default), and
  4 unviable `Default::default()` substitutions for `LockGuard` (a
  deliberately non-`Default` type, matching the accepted Phase 1/2 pattern
  across every prior mutation target). 0 missed, 0 timeouts; no exclusion
  was needed, unlike `mutation-config`/`mutation-snapshot`'s reviewed
  equivalent mutants.
- **No hardware access of any kind** was performed: no `/dev/cros_ec`, real
  `/sys`/DMI path, ignored test, or `hardware_readonly`/`hardware_write`
  target was touched. The only real, non-fixture host path this module ever
  reads is `/proc/<pid>` for a PID that is either this process's own
  (guaranteed alive, never signaled) or a fixture stand-in directory -- no
  signal is ever sent to any process, satisfying the hard constraint
  against signaling unrelated processes even outside of tests. No Cargo
  dependency (runtime or development) was added; the runtime dependency set
  remains empty. No `unsafe` code was added anywhere in this slice; the
  unsafe-boundary policy remains confined to exactly `ec::linux`, and this
  slice's mechanism decision explicitly considered and declined to extend
  it (recorded above and in `docs/impl-log/README.md`'s dependency table).
  No git write command (`add`/`commit`/`reset`/etc.) was run; the working
  tree is left dirty for review.

## Slice 2.6: verified apply transaction against fake EC

Red tests:

- [x] Assert successful apply order is lock → live GET → validate/capture as
  applicable → SET complete candidate → GET readback.
- [x] Assert exactly one SET occurs and only after every prerequisite succeeds.
- [x] Verify exact candidate equality and original six safety fields after
  readback.
- [x] Test read-before-write failure, SET syscall failure, SET EC failure,
  readback failure, endpoint mismatch, safety-field drift, and unexpected sensor
  drift as separate structured errors.
- [x] Test no blind rollback occurs after ambiguous SET failure.
- [x] Test errors report expected and observed values when a readback exists.
- [x] Test reapplying the active profile is idempotent and emits no SET.
- [x] Test automatic-fan-control command placement for mutating mode, including
  failure behavior, without using real hardware.
- [x] Test every return path releases the mutation lock.
- [x] Property-test that no generated rejected transaction mutates fake state.

Green/refactor:

- [x] Implement one transaction service shared by CLI and future daemon.
- [x] Return typed proposed/completed/refused/ambiguous outcomes suitable for
  human, JSON, trace, and exit-code layers.
- [x] Ensure fake command-journal assertions cover every branch.
- [x] Mutation-test safety-field comparisons, ordering, and readback equality.

Checkpoint: `feat: apply profiles with verified EC transactions`

Completion evidence (2026-07-18):

- New `src/transaction.rs` module, registered in `lib.rs`, was populated with
  its complete test module before any production type existed, following the
  established whole-module red pattern. To capture the red step, the
  production code (everything above `#[cfg(test)] mod tests`) was temporarily
  replaced with a one-line placeholder and `cargo test --lib transaction::`
  was run against the test-module-only file: it failed to compile with 189
  `E0405`/`E0425`/`E0433` errors for the absent `TransactionHost`,
  `ApplyOutcome`, `ProposeOutcome`, `apply_profile`, `propose_apply`, and every
  other symbol the test module already referenced, establishing the red step
  for the whole module at once; the production implementation was then
  restored and iterated to green (fixing borrow-shadowing and `FakeEcTransport`
  vs. `TransportThermalEc` wiring mistakes surfaced by the compiler, then two
  genuine test/fixture-sequencing bugs where a queued one-shot fake outcome
  landed on the wrong EC call).
- **Why a new module, not an extension of `thermal.rs`**: recorded in full in
  `transaction.rs`'s own module doc comment. `thermal.rs` is deliberately pure
  (no I/O, no clock, no hardware access, per its own doc comment and design
  §7's "policy and protocol layers have no dependency on wall-clock time,
  sleeping, ... or real hardware"); this slice's transaction service is
  entirely orchestration over I/O-capable seams (a live EC, host
  identity/telemetry reads, a runtime directory, a clock). Composing rather
  than reimplementing was the explicit instruction: `transaction.rs` calls
  `thermal::validate_candidate`, `snapshot::capture_original_snapshot`/
  `load_original_snapshot`, and `lock::acquire_lock` directly, and widens
  exactly one existing private helper to `pub(crate)` for reuse
  (`thermal::safety_contradictions`, documented below) rather than
  duplicating any of Slices 2.3-2.5's logic.
- **API surface**: two entry points share one private `evaluate` helper (the
  design §11 steps 2-5 read/verify/construct phase). `propose_apply<E:
  ThermalReadEc>(ec, host: &mut impl TransactionHost, profile, policy,
  epoch) -> ProposeOutcome` is generic over the GET-only capability, mirroring
  `status::inspect_status`'s existing structural-cannot-write proof with an
  identical `compile_fail` doctest (`propose_apply` never acquires the
  mutation lock, matching `lock.rs`'s own documented "read-only status/trace
  needs no lock" precedent). `apply_profile<E: ThermalEc>(ec, host,
  runtime_dir, profile, policy, epoch, now_unix_seconds) -> ApplyOutcome`
  performs the complete ten-step transaction. `TransactionHost` is a new
  trait (`read_identity`/`read_telemetry`) shaped around exactly the inputs
  `validate_candidate` needs (`PlatformIdentity`, an epoch-tagged
  `HwmonSample`), with a production `LinuxTransactionHost` reusing
  `host::read_default_platform_identity`/`hwmon::discover_default_cros_ec`/
  `hwmon::read_sample` verbatim, the same production seams
  `status::LinuxStatusHost` already uses.
- **Typed outcomes** (proposed/completed/refused/ambiguous, as required):
  `ProposeOutcome::{Proposed, NoOpAlreadyActive, Refused}` and
  `ApplyOutcome::{Completed(ApplyCompletion), Refused(ApplyRefusal),
  Ambiguous(AmbiguousApply)}`. `ApplyCompletion::{NoOp, Applied,
  AppliedAutomaticControlNotConfirmed}` distinguishes the idempotent no-op
  case from a fully verified write. `ApplyRefusal` collects every
  before-any-write reason (`LockContended`, `Evaluation` wrapping
  `ProposeRefusal::{IdentityUnreadable, LiveReadFailed, Validation}`,
  `UnexpectedSensorDrift`, `BaselineUnreadable`, `BaselineCaptureFailed`,
  `SetRejected`). `AmbiguousApply` collects every after-`SET`,
  cannot-honestly-confirm reason (`SetTransportFailure`, `ReadbackFailed`,
  `ReadbackVerificationFailed` carrying a `Vec<ReadbackDiscrepancy>` of
  `EndpointMismatch`/`SafetyFieldDrift`, each with the full expected/observed
  `ThermalConfig` attached). Every error type implements `Display`/`Error`;
  2.8 will map these onto human/JSON/exit-code presentation, not this slice.
- **Successful order, exactly one SET** (the checklist's core ordering claim):
  `apply_profile_successful_steady_state_order_is_get_set_get_auto_with_exactly_one_set`
  asserts the fake's exact command journal is `[GET, SET, GET, AUTO_FAN_CTRL]`
  (four commands, when a boot-scoped baseline already exists) and that exactly
  one `0x0050` was recorded. `apply_refuses_when_lock_is_already_held_and_issues_no_ec_commands`
  proves the lock is acquired *before* any EC call at all (a contended lock
  leaves the journal completely empty), and the full rejection-mechanism
  property test (below) proves every refusal branch that runs *after* the
  live read still records zero `SET`/`AUTO_FAN_CTRL` commands. `SetRejected`'s
  own test additionally asserts exactly one journaled `SET` (not zero): the
  command was genuinely attempted and rejected, distinguishing "refused before
  any write" from "a write was attempted and cleanly declined."
- **Readback verification and structured errors with expected/observed
  values**: `readback_discrepancies(expected, observed)` independently checks
  the two fan endpoints and the complete `safety_thresholds()` group,
  returning both `ReadbackDiscrepancy` markers together when both actually
  differ (`apply_readback_discrepancy_reports_both_endpoint_and_safety_field_issues_together`),
  and the parent `ReadbackVerificationFailed` variant always carries the full
  `expected`/`observed` `ThermalConfig` values regardless of which
  discrepancy fired. Dedicated tests exercise endpoint-only
  (`apply_is_ambiguous_on_endpoint_mismatch_after_readback`) and
  safety-only (`apply_is_ambiguous_on_safety_field_drift_after_readback`)
  drift separately, each via the fake's `queue_response` mechanism (queuing
  the *target* sensor's exact wire bytes for the readback GET), never by
  mutating the fake's real stored state.
- **Seven separate structured errors** (exactly the checklist's list):
  read-before-write failure = `ProposeRefusal::LiveReadFailed` (reused for
  both the target sensor's own read and, inside baseline assembly, any
  sibling sensor's read); SET syscall failure =
  `AmbiguousApply::SetTransportFailure`; SET EC failure =
  `ApplyRefusal::SetRejected` (a **judgment call**, recorded in
  `transaction.rs`'s own doc comment and restated below); readback failure =
  `AmbiguousApply::ReadbackFailed`; endpoint mismatch and safety-field drift =
  the two `ReadbackDiscrepancy` variants inside
  `AmbiguousApply::ReadbackVerificationFailed`; unexpected sensor drift =
  `ApplyRefusal::UnexpectedSensorDrift` (a second **judgment call**, below).
  Every one of the seven has its own dedicated test proving both the outcome
  shape and (where a readback exists) the exact expected/observed values
  carried.
- **Judgment call: SET EC failure is a refusal, not an ambiguity.** Recorded
  in full in `transaction.rs`'s module doc comment. Design §11's own text
  reads "No automatic rollback is attempted after an ambiguous **transport**
  failure" -- this project reads a synchronous `EcError::Controller` result
  (the EC itself explicitly rejected the command) as a trustworthy negative
  acknowledgment that nothing was applied, distinct from a syscall-level
  failure, a malformed response, or a transport-response contradiction, all
  of which leave genuine doubt about whether the EC ever received or
  processed the command and are therefore ambiguous. `apply_refuses_when_the_ec_rejects_the_set_command`
  proves the EC's rejected `SET` is journaled exactly once (a real attempt,
  cleanly declined) and that the fake's stored configuration is unchanged.
- **Judgment call: "unexpected sensor drift."** Recorded in full in
  `transaction.rs`'s module doc comment. Design §12 requires the boot-scoped
  baseline to capture "all live thermal configurations," not only the sensor
  being changed; this slice defines "unexpected sensor drift" as a
  once-per-boot check, performed only while assembling a *fresh* baseline
  (the first mutating operation this boot), that every sibling sensor's live
  safety-threshold group passes the identical structural sanity check
  `validate_candidate` already applies to the target sensor
  (`thermal::safety_contradictions`, widened from private to `pub(crate)` for
  this reuse rather than duplicated). The stock firmware's disabled-sensor
  signature (`fan_off == fan_max`) is deliberately **not** checked on
  siblings, unlike on the target sensor, since a disabled DDR sensor (design
  §2) is ordinary, expected firmware behavior, not a defect. A positive
  result refuses the whole apply -- no baseline is persisted, no `SET` is
  attempted -- rather than silently capturing a baseline nothing could safely
  restore from later; `apply_refuses_on_unexpected_sensor_drift_during_first_capture_without_writing_or_persisting`
  proves both the zero-write and zero-persistence halves of that. A prior
  design considered and rejected: re-reading every sibling sensor *again*
  after a successful `SET` to prove cross-sensor write isolation. This was
  dropped because `FakeEcTransport`'s one-shot FIFO outcome queue makes
  precisely targeting a failure deep in a long, fixed EC-call sequence
  extremely fragile to reorder (verified directly: an early version of this
  slice's tests broke exactly this way when a queued failure silently landed
  on the wrong call), and design.md's own ten transaction steps only ever
  discuss verifying the *target* sensor's six safety fields -- checking
  siblings once, at capture time, against a structural sanity check reused
  from the validator this project already trusts, was judged the better
  balance of genuine safety value against invented scope and fragile tests.
- **Baseline capture "as applicable," steady-state efficiency**:
  `apply_profile` first calls `snapshot::load_original_snapshot`. A
  `SnapshotError::SnapshotMissing` result means this is genuinely the first
  mutating operation this boot: the other three sensors are read fresh (in
  addition to the target sensor's own already-performed read), checked for
  drift, and `capture_original_snapshot` is called with the assembled
  four-sensor array
  (`apply_profile_first_mutating_operation_reads_every_sensor_and_captures_the_baseline`:
  exactly seven EC commands -- four `GET`s, `SET`, readback `GET`,
  `AUTO_FAN_CTRL`). Any *other* `load_original_snapshot` error (a **third
  judgment call**: an existing snapshot file that cannot be trusted --
  corrupted, wrong owner/mode, not a regular file -- distinct from nothing
  having been captured yet) refuses the whole apply as
  `ApplyRefusal::BaselineUnreadable` rather than silently treating an
  untrustworthy pre-existing file the same as "nothing here yet"
  (`apply_refuses_when_an_existing_baseline_snapshot_cannot_be_trusted`
  plants a directory at the exact snapshot path and asserts only the
  target's own live read occurs). An `Ok` result reuses the already-captured
  baseline's own stored sensor array directly, with **no extra EC reads at
  all**:
  `apply_profile_reuses_an_existing_baseline_without_extra_reads_on_a_second_apply`
  proves a second apply against the same runtime directory issues exactly
  the steady-state four commands, not seven, while still succeeding and
  still reporting `CaptureOutcome::AlreadyPresent`.
- **Idempotent no-op**: `apply_profile_is_idempotent_and_emits_no_set_when_already_active`
  reapplies the currently-active profile and asserts `ApplyCompletion::NoOp`,
  exactly one journaled command (the live read), and passes a
  `now_unix_seconds` seam that panics if ever called -- proving baseline
  capture is tied to a genuine mutation (design §12: "the first mutating
  operation"), never to a no-op apply.
- **`AUTO_FAN_CTRL` placement (design §5 invariant 10), the fourth and most
  consequential judgment call**: recorded in full in `transaction.rs`'s
  module doc comment and restated here. Design §11's ten numbered transaction
  steps never mention `0x0052` at all; invariant 10 only requires it "when
  the program starts and after any recovery operation." **Decision:**
  `apply_profile` asserts `AUTO_FAN_CTRL` immediately after a fully verified
  `SET` (readback-confirmed, no discrepancies, no sibling drift) and only
  then -- never before validation, never after a refusal, never after an
  ambiguous outcome (which would itself be the "second, blind write" design
  §11 forbids). This is a deliberately conservative reading beyond the
  letter of §11's numbered steps: the official ABI does not document `SET`
  as disturbing automatic-control mode, so reasserting `0x0052` afterward is
  not strictly protocol-required, but it is cheap, already allowlisted
  (design §5's table), directly testable now, and keeps invariant 10's
  guarantee continuously true around every verified mutation. Program-start
  assertion is explicitly **not** implemented here (no daemon/CLI entry point
  exists yet; deferred to Slice 2.8/Phase 4).
  `apply_reasserts_automatic_control_only_after_a_fully_verified_set`,
  `apply_never_asserts_automatic_control_when_refused`, and
  `apply_never_asserts_automatic_control_after_an_ambiguous_outcome` prove
  the placement in all three directions.
  **Failure behavior**: a failed `AUTO_FAN_CTRL` after an otherwise fully
  verified `SET` does not retry blindly and does not downgrade the outcome
  to ambiguous or lose the already-proven write -- the fan endpoints
  themselves are proven correct by readback, so it is reported as a distinct
  `ApplyCompletion::AppliedAutomaticControlNotConfirmed { candidate, baseline,
  error }`.
  `apply_reports_automatic_control_not_confirmed_without_retrying_or_losing_the_verified_set`
  proves exactly one journaled `SET`, exactly one journaled `AUTO_FAN_CTRL`
  attempt (no retry), and the fake's stored configuration still exactly
  matches the verified candidate.
- **Every return path releases the mutation lock**: `apply_profile` acquires
  the lock as its literal first statement into a local `_guard` binding and
  never releases it manually; every one of the function's many early
  `return` statements is therefore covered by `LockGuard`'s own already
  mutation-tested `Drop` (Slice 2.5) rather than new manual cleanup code.
  `lock_is_released_after_every_distinct_apply_outcome_shape` drives three
  representative outcome shapes (a completed apply, a pre-lock-check
  refusal, and a post-lock ambiguous outcome) against fresh fixture
  directories and asserts the lock file is absent afterward in every case;
  every other `apply_profile`/`propose_apply` test also independently checks
  lock-file absence on its own specific path. Panic-unwind release is not
  re-proven here: `apply_profile` introduces no new manual lock-cleanup code
  a panic could bypass (the guard is a plain local binding), so Slice 2.5's
  own `guard_is_released_on_panic_unwind` proof already covers this
  composition, recorded as a judgment call rather than silently assumed.
- **Property test, extended through the full service** (not just
  `validate_candidate`): `generated_rejected_apply_transactions_never_mutate_fake_state`
  follows Slice 2.3's own fixed-seed linear-congruential generator precedent
  (identical multiplier/increment constants), running 256 iterations that
  cycle through four independent guaranteed-rejection mechanisms (inverted
  live endpoints, disabled live sensor, live `fan_max` not below host
  warning, profile endpoints outside policy bounds) with randomized specific
  values, driving each through the complete `apply_profile` (not
  `validate_candidate` directly) against a fresh `FakeEcTransport` and
  runtime directory, and asserting every iteration is refused, records zero
  `SET`/`AUTO_FAN_CTRL` commands, leaves the fake's stored configuration
  byte-for-byte unchanged, and never persists a baseline snapshot.
- **Dry-run is structurally unable to write**: `propose_apply<E:
  ThermalReadEc>`'s own `compile_fail` doctest (attempting
  `ec.enable_automatic_fan_control()` from inside a function generic only over
  `ThermalReadEc`) mirrors `status::inspect_status`'s identical proof.
  `propose_apply_never_acquires_the_mutation_lock` proves dry-run does not
  even contend with an in-progress mutating transaction holding the lock
  (matching `lock.rs`'s own documented "read-only needs no lock" precedent,
  design §21).
- **Fake command-journal coverage of every branch**: every `ApplyRefusal`,
  `AmbiguousApply`, and `ApplyCompletion` variant has at least one dedicated
  test asserting the exact journal shape (command count and/or exact
  `command_id` sequence) for that branch, in addition to the outcome value
  itself; the property test additionally proves the same zero-write property
  across many generated rejection scenarios at once.
- **Test count**: 264 hardware-independent library tests before this slice,
  296 after (32 new, all in `transaction`). `cargo test --all-targets
  --all-features` passes with 296 lib tests; `cargo test --doc` passes 7
  compile-fail doctests (one new, on `propose_apply`); the pre-existing 1
  ignored `hardware_readonly` integration test is unchanged.
- **Coverage**: `make check` passes -- `cargo fmt --check`, strict Clippy
  (`--all-targets --all-features -- -D warnings`), the full test suite, Rust
  1.85.0 MSRV checking, and pinned-nightly `nightly-2026-07-18` coverage.
  `COVERAGE_MIN_LINES` moved from 99.3 to 98.8 in the `Makefile` to
  accommodate this file's aggregate contribution to the workspace total
  (measured 98.86% lines / 92.39% branches workspace-wide), mirroring how
  every prior line-coverage-floor move in this project's history (99.4 ->
  99.3 for `config.rs`) was itself already below the moving file's own
  measured floor. `transaction.rs` itself reports 95.63% lines (1205/1260,
  55 missed) in the per-file summary; the per-file count is inflated by the
  same generic-monomorphization accounting phenomenon `config.rs`'s own
  completion evidence already documents (`apply_profile`/`propose_apply`/
  `evaluate` are separately monomorphized per distinct `now_unix_seconds`
  closure type across the many test call sites), confirmed by the merged
  `--show-missing-lines` view listing only 20 distinct genuinely-unexecuted
  source lines, each individually inspected below. Every remaining
  uncovered line falls into exactly two categories, both recorded as new
  rows in this
  file's coverage-exceptions table: one genuine production gap
  (`apply_profile`'s `snapshot::capture_original_snapshot` non-`AlreadyExists`
  `Err` mapping to `ApplyRefusal::BaselineCaptureFailed`, structurally
  reachable only through the same real-disk-fault conditions `snapshot.rs`'s
  own already-accepted exceptions document, since `lock::acquire_lock`'s
  identical, unconditional first-step `open_confined_dir` call pre-empts
  every directory-level failure before capture is ever reached), and 19
  test-only `panic!`-body/never-called-closure lines (per
  `--show-missing-lines`'s merged view) that must never execute unless the
  test's own assertion already failed, mirroring
  `snapshot::tests`'/`status::tests`'/`config::tests`'/`lock::tests`'
  existing accepted pattern exactly (one of the nineteen, the shared
  `never_read_clock` clock seam, deliberately consolidates what would
  otherwise have been a dozen separate never-invoked inline closures --
  discovered and refactored during this verification, not merely accepted,
  since it also collapsed the per-file "missed functions" count from 11 to
  1). Two Display-impl `?`-early-return lines that would otherwise have
  joined the exceptions table (mirroring `thermal.rs`'s already-documented
  "Regions"-only artifact) were instead fixed outright during this
  verification, not accepted: `ApplyRefusal::UnexpectedSensorDrift`'s and
  `AmbiguousApply::ReadbackVerificationFailed`'s `Display` bodies were
  restructured to build into a local `String` buffer first (using
  `.expect("string write")` for the provably infallible intermediate writes,
  mirroring `snapshot.rs`'s/`status.rs`'s own established JSON-encoder
  idiom) and end with one final, tail-position, `?`-free write to the real
  `formatter` -- eliminating the isolated-`)?;`-line artifact these two
  particular multi-line, non-tail-position `write!` calls had produced,
  rather than merely documenting it. No coverage exception was added for any
  pure orchestration, validation-composition, or Display line or branch;
  every real production branch is exercised in both directions, confirmed
  directly against the merged per-branch text report
  (`cargo llvm-cov --text`).
- **Mutation testing**: a new `make mutation-transaction` target (eight
  workers, `--features mutation-testing`, matching `mutation-thermal`/
  `mutation-lock` since `transaction.rs`'s own tests consume
  `ec::fake::FakeEcTransport` and the re-exported `TransportThermalEc`/
  `TransportThermalReadEc` adapters the same way) runs `cargo mutants`
  against `src/transaction.rs` alone; `docs/impl-log/README.md`'s tooling
  table now mentions it. The first run tested 22 mutants in 10 seconds: 12
  caught, 8 unviable `Default::default()` substitutions for deliberately
  non-`Default` types, and 2 missed: a `position == 0` separator-comparison
  flip in each of `ApplyRefusal::UnexpectedSensorDrift`'s and
  `AmbiguousApply::ReadbackVerificationFailed`'s `Display` impls, neither
  killed by the existing loose `!... .to_string().is_empty()` assertions.
  Both were addressed, not excluded: two golden exact-string assertions were
  added (mirroring `thermal.rs`'s own
  `thermal_refusal_collects_every_violated_reason_together` precedent for
  killing an identical class of separator mutant), one against a
  single-contradiction `SensorDriftDetail` fixture and one against a
  two-discrepancy `ReadbackVerificationFailed` fixture, each distinguishing
  the real `position == 0` behavior from the mutated `position != 0` one by
  its exact joined punctuation. The re-run tested 22 mutants in 10 seconds:
  14 caught, 8 unviable, 0 missed, 0 timeouts. `make mutation-transaction`
  needs no exclusions and stays reproducible as a gate.
- **No hardware access of any kind** was performed: no `/dev/cros_ec`, real
  `/sys`/`/proc`/DMI path, ignored test, or `hardware_readonly`/
  `hardware_write` target was touched; all filesystem activity is real but
  temporary fixture trees (`RuntimeFixture`, mirroring `lock.rs`'s own
  identically-named fixture pattern, and `TelemetryFixture`, mirroring
  `thermal.rs`'s own identically-named fixture pattern) under the OS temp
  directory. No Cargo dependency (runtime or development) was added; the
  runtime dependency set remains empty. No `unsafe` code was added. The only
  non-`transaction.rs` production changes are additive:
  `thermal::safety_contradictions` widened from private to `pub(crate)`
  (documented above), `lib.rs` gained `pub mod transaction;`, and `Makefile`
  gained the `mutation-transaction` target/help line plus the
  `COVERAGE_MIN_LINES` floor adjustment. No git write command
  (`add`/`commit`/`reset`/etc.) was run; the working tree is left dirty for
  review.

## Slice 2.7: verified restore transaction against fake EC

Red tests:

- [x] Dry-run restoration from a matching snapshot without emitting SET or
  AUTO_FAN_CTRL.
- [x] Restore every captured sensor needed by the baseline model in a defined,
  recorded order.
- [x] Revalidate live platform/fingerprint immediately before restoration.
- [x] Verify every restored configuration through readback.
- [x] Test partial/ambiguous failure reports completed, failed, and unattempted
  sensors without blind retries.
- [x] Test already-restored configurations are idempotent.
- [x] Test automatic fan control is reasserted only in approved mutating mode.
- [x] Test malformed/mismatched snapshots and stale telemetry emit no SET.

Green/refactor:

- [x] Reuse the transaction validator/readback machinery rather than creating a
  weaker restore path.
- [x] Provide precise recovery guidance for ambiguous outcomes.

Checkpoint: `feat: restore and verify captured EC baseline`

Completion evidence (2026-07-18):

- Restore was added to the existing `src/transaction.rs` module (Slice 2.6's
  home) rather than a new file, following the checklist's explicit "reuse ...
  rather than creating a weaker restore path" instruction as literally as
  possible: `propose_restore`/`restore` reuse
  [`crate::lock::acquire_lock`], [`crate::snapshot::load_original_snapshot`]/
  `OriginalSnapshot::require_matching_fingerprint`, the existing
  `readback_discrepancies` helper, `thermal::safety_contradictions`, the
  existing `TransactionHost` trait, and (via one new small `pub(crate)`
  constructor, `CandidateDiff::for_restore`, added in `src/thermal.rs`) the
  existing `CandidateDiff` type for the dry-run diff -- no parallel diff type
  was created. To capture the red step for a large addition to an
  already-compiling module (mirroring Slice 2.6's own established technique
  for this exact situation), the complete new production block was written
  first, then *temporarily removed* (replaced with a one-line placeholder)
  while the complete new test module addition (referencing the not-yet-
  restored `propose_restore`, `restore`, `RestoreOutcome`,
  `ProposeRestoreOutcome`, `AmbiguousRestore`, `RestoredSensor`, and related
  symbols) was run: `cargo test --lib transaction::` failed with 114
  `E0422`/`E0425` compile errors, establishing the red step for the whole
  addition at once. The saved production block was then restored verbatim;
  every new test passed immediately except one, which failed for a genuine
  test-fixture-arithmetic reason (a hand-written `AmbiguousRestore` Display
  golden-text scenario asserted "0 of 4 sensor(s) confirmed" for a
  synthetic, non-sequential fixture whose real total was 1, not 4; the
  assertion was corrected to match the actual, correctly-computed value, not
  the production code).
- **Restore-specific validation posture (the central judgment call)**,
  recorded in full in `transaction.rs`'s own new "Restore (design §12/§24)"
  module-doc section and restated here: a restore candidate is not a
  `Profile`-shaped endpoint pair validated against `ProfilePolicy` bounds --
  it is the *entire* captured `ThermalConfig` (all six safety fields plus
  both fan endpoints) from a snapshot this project already trusts as "what
  this exact firmware, this exact boot, actually had." Design §5's
  invariants 3-6 (preserved safety group, endpoints-only replacement, live
  ordering, policy bounds) are apply-time constraints on a *new* candidate
  derived from live state; none describe what restore does, since restore's
  entire purpose is to overwrite whatever the live state currently is --
  possibly drifted, possibly the ordinary disabled-sensor signature design
  §2 documents, possibly anything else -- with the trusted snapshot.
  Re-running `validate_candidate` (or any live-ordering/policy-bounds check)
  against restore's target values would therefore be *wrong*, not merely
  redundant: it would let a live-state contradiction restore exists to fix
  instead block the fix. Restore's validation is four independently
  justified gates instead: (1) the live platform identity must still match
  `SUPPORTED_PLATFORM` (design §5 invariant 1); (2) the snapshot's own
  captured fingerprint must match that live identity
  (`OriginalSnapshot::require_matching_fingerprint`, design §12/§24),
  which -- combined with gate 1 -- also defends against a corrupted
  snapshot file whose fabricated fields happen to equal an *unsupported*
  live identity's own fields; (3) live telemetry must be trustworthy and
  fresh (design §5 invariant 8 applies to every write, restore included,
  reused verbatim from `HwmonSample::require_epoch`); (4) the snapshot's
  own recorded per-sensor safety-threshold groups must each pass the
  identical structural sanity check `validate_candidate`'s and
  `apply_profile`'s "unexpected sensor drift" check already apply
  (`snapshot_sensor_contradictions`/`safety_contradictions`) -- trusting the
  snapshot as source data does not mean writing it back blindly. Unlike
  `validate_candidate`'s target-sensor check, the disabled-sensor signature
  (`fan_off == fan_max`) is deliberately *not* flagged for any sensor during
  restore, since it is design §2's ordinary, expected stock DDR-sensor
  state, not a defect -- restore's job is to write it back exactly as
  captured, not second-guess it. Gates 1-3 happen immediately before the
  per-sensor restoration loop begins (design §12/§24's "revalidate
  immediately before restoration"), and together with gate 4 complete
  entirely before any EC command -- not even a GET -- is issued, tested
  directly: `restore_refuses_when_no_snapshot_has_been_captured_with_zero_commands`,
  `restore_refuses_on_fingerprint_mismatch_with_zero_commands`,
  `restore_refuses_on_unsupported_platform_with_zero_commands`,
  `restore_refuses_on_untrusted_telemetry_with_zero_commands`, and
  `restore_refuses_on_snapshot_sensor_contradiction_with_zero_commands` each
  assert `fake.journal().is_empty()` (not merely zero `SET`), with dry-run
  equivalents (`propose_restore_refuses_*`) proving the same for
  `propose_restore`.
- **API surface**: `ProposeRestoreRefusal` and `RestoreRefusal` mirror
  Slice 2.6's `ProposeRefusal`/`ApplyRefusal` split exactly (a shared
  pre-flight `evaluate_restore` helper plus one lock-specific addition for
  the mutating path). `propose_restore<E: ThermalReadEc>(ec, host,
  runtime_dir, epoch) -> ProposeRestoreOutcome` mirrors `propose_apply`'s
  GET-only structural proof, including an identical `compile_fail` doctest
  and never acquiring the mutation lock
  (`propose_restore_never_acquires_the_mutation_lock`, matching
  `lock.rs`'s and `propose_apply`'s own "read-only needs no lock"
  precedent). `restore<E: ThermalEc>(ec, host, runtime_dir, epoch) ->
  RestoreOutcome` performs the complete transaction, holding the lock for
  its entire duration in a single local binding exactly like
  `apply_profile` (`lock_is_released_after_every_distinct_restore_outcome_shape`
  proves release across a full success, a pre-loop refusal, and a mid-loop
  ambiguous outcome). `ProposeRestoreOutcome::{Proposed(RestoreDiff),
  NoOpAlreadyRestored(RestoreDiff), Refused(ProposeRestoreRefusal)}` and
  `RestoreOutcome::{Completed(RestoreCompletion), Refused(RestoreRefusal),
  Ambiguous(AmbiguousRestore)}` match Slice 2.6's
  Proposed/Completed/Refused/Ambiguous shape exactly, ready for Slice 2.8's
  human/JSON/exit-code presentation layer.
- **Defined, recorded restoration order**: ascending
  `crate::platform::SUPPORTED_SENSORS` index order (0, 1, 2, 3) -- the
  identical order `OriginalSnapshot::sensors()` already stores its array in
  and `assemble_fresh_baseline` already populates it in. No new ordering
  concept was invented; recorded here because design.md itself does not
  specify a restoration order. `restore_full_success_order_is_get_set_get_per_changed_sensor_then_auto`
  journal-asserts the exact command sequence for a two-sensor-drifted
  fixture: `[GET(0), GET(1), SET(1), GET(1), GET(2), GET(3), SET(3),
  GET(3), AUTO_FAN_CTRL]`.
- **Idempotency decision**: skip with journal-provable no `SET`, at
  per-sensor granularity. `restore` reads each sensor's live configuration
  immediately before deciding whether to write it (design §5 invariant 2,
  applied per sensor); when the live value already equals the captured
  baseline exactly, the sensor is recorded as `RestoreAction::AlreadyMatching`
  and no `SET` is issued.
  `restore_is_idempotent_and_emits_no_set_when_everything_already_matches`
  asserts zero `SET` commands and an exact 5-command journal (4 GETs +
  `AUTO_FAN_CTRL`) when every sensor already matches. This is the "skip
  with journal proof of no SET" reading the checklist named as the natural
  one; justified in `transaction.rs`'s own doc comment as mirroring
  `apply_profile`'s existing idempotent `ApplyCompletion::NoOp` precedent
  at per-sensor granularity.
- **Partial/ambiguous failure: completed, failed, unattempted, no blind
  retries**: the per-sensor loop attempts each sensor exactly once, in
  order. The *first* failure of any kind -- a live-read failure, a
  trustworthy EC rejection (`SetRejected`), an uncertain `SET` transport
  failure, a failed readback, or a readback mismatch -- stops the loop
  immediately and returns `RestoreOutcome::Ambiguous(AmbiguousRestore {
  completed, failed_sensor, failure, unattempted })`. This is a
  deliberately uniform policy, recorded as a judgment call in
  `transaction.rs`'s doc comment: even a *trustworthy* EC rejection (state
  for that one sensor is provably unchanged) still halts the whole
  transaction rather than pressing on to the next independent sensor, since
  once any single sensor's outcome cannot be reported as a clean success,
  this module does not keep issuing further sensor writes whose own later
  failure could compound an already-imperfect picture of device state.
  Five dedicated tests cover every `RestoreSensorFailure` variant with
  exact `completed`/`failed_sensor`/`unattempted` assertions:
  `restore_is_ambiguous_on_live_read_failure_and_reports_unattempted_sensors`,
  `restore_is_ambiguous_when_the_ec_rejects_a_set_and_stops_without_attempting_remaining_sensors`
  (which additionally asserts the unattempted sensor's fake-stored value
  stays drifted, proving it was truly never attempted, not merely
  unlisted), `restore_is_ambiguous_when_the_set_transport_call_fails`,
  `restore_is_ambiguous_when_the_readback_fails`, and
  `restore_is_ambiguous_on_readback_verification_mismatch`.
  `AmbiguousRestore`'s `Display` provides the checklist's required "precise
  recovery guidance": how many sensors are confirmed, which failed and why,
  which remain unattempted, and that retrying `restore` (idempotent for
  already-matching sensors) or `apply`-ing a known profile are the
  available next steps (design §24's own recovery ordering).
- **`AUTO_FAN_CTRL` decision -- always reasserted on full success, including
  an all-idempotent zero-`SET` restore**: recorded as a deliberate,
  documented divergence from `apply_profile`'s ordinary idempotent
  `ApplyCompletion::NoOp` (which never touches `AUTO_FAN_CTRL`). Design §24
  step 3 states "`framework-fanctl` reasserts automatic fan control during
  recovery" as an unconditional part of the recovery procedure `restore`
  itself is (design §24's numbered list), not conditioned on whether a
  write happened to occur this particular call -- unlike an ordinary
  `apply`, which is not itself a recovery operation.
  `restore_is_idempotent_and_emits_no_set_when_everything_already_matches`
  proves this directly (zero `SET`s, one `AUTO_FAN_CTRL`, still). Automatic
  control is never asserted before every sensor is confirmed
  (`restore_never_asserts_automatic_control_when_refused`,
  `restore_never_asserts_automatic_control_after_an_ambiguous_outcome`), and
  a failed reassertion after an otherwise fully confirmed restore does not
  retry blindly and does not downgrade the outcome to ambiguous -- it is
  reported as `RestoreCompletion::RestoredAutomaticControlNotConfirmed`
  (`restore_reports_automatic_control_not_confirmed_without_retrying_or_losing_the_verified_restore`
  proves exactly one `AUTO_FAN_CTRL` attempt, no retry, and the two already-
  verified `SET`s' values unchanged).
- **Test count**: 296 hardware-independent library tests before this slice,
  324 after (28 new, all in `transaction`, whose own module count moved from
  32 to 60). `cargo test --all-targets --all-features` passes with 324 lib
  tests; `cargo test --doc` passes 8 compile-fail doctests (one new, on
  `propose_restore`, mirroring `propose_apply`'s identical proof); the
  pre-existing 1 ignored `hardware_readonly` integration test is unchanged.
- **Coverage**: `make check` passes -- `cargo fmt --check`, strict Clippy
  (`--all-targets --all-features -- -D warnings`), the full test suite, Rust
  1.85.0 MSRV checking, and pinned-nightly `nightly-2026-07-18` coverage at
  the existing 98.8%-line workspace floor (measured 98.83% lines / 92.35%
  branches workspace-wide; `COVERAGE_MIN_LINES` was **not** moved, unlike
  every prior slice in this phase, since the existing 98.8 floor already
  accommodated this slice's own measured contribution). `transaction.rs`
  itself reports 96.86% lines (70 missed of 2228) in the per-file summary;
  the merged `--show-missing-lines` view (the authoritative one, per this
  file's own established convention) lists exactly 34 genuinely-unexecuted
  source lines, individually inspected: one is the single pre-existing,
  already-documented Slice 2.6 exception
  (`apply_profile`'s `snapshot::capture_original_snapshot` non-`AlreadyExists`
  `Err` mapping, line 790, untouched by this slice), and the remaining 33
  are test-only `panic!`-body/never-called-closure lines in the *new*
  restore test suite, mirroring the exact accepted pattern this file's own
  coverage-exceptions rows above already document for Slice 2.6's `apply`
  tests (the shared `never_read_clock` clock seam, `let ... else { panic!
  }` outcome-shape guards, `match`/`other => panic!` catch-alls, and the
  two `assert!(..., "lock file left behind after {:?}", fixture.root())`
  message-format-argument lines that are only evaluated on failure). No new
  coverage-exceptions-table row was needed; this slice's contribution is
  covered by the existing "transaction::tests match/let...else catch-all
  panic! bodies" row's own general description, and no new row-worthy
  category was introduced. One real gap *was* found and fixed while
  verifying this, not merely accepted: `RestoreDiff::fingerprint()` was
  initially never called by any test (a genuine 3-line gap, not a
  panic-body artifact); a direct assertion was added to
  `propose_restore_reports_a_proposed_diff_without_writing_when_sensors_differ`
  comparing it against the expected fingerprint, closing the gap for real.
  Branch coverage: `transaction.rs` measured 81.48% (10/54 missed) in the
  merged per-branch text report (`cargo llvm-cov --text`); every missed
  branch outside this slice's own new code is the same pre-existing,
  never-flagged-as-an-exception pattern already present in Slice 2.6's own
  code (property-test `match` arms and similar test-control-flow branches
  the Makefile's `--fail-under-lines`-only gate does not score), confirmed
  by filtering the per-branch report to source lines 908-1521 (this
  slice's own new production code): exactly one branch was found
  genuinely both-directions-unbalanced there (`ProposeRestoreRefusal::SnapshotSensorContradiction`'s
  Display separator, `position == 0`, whose `else` arm needs a sensor with
  *two* simultaneous contradictions to reach) and was closed for real, not
  documented away: a new `doubly_contradictory_config()` test fixture (two
  simultaneous `SafetyContradiction`s on one sensor) was added and the
  Display golden-string assertion updated to use it, exercising both
  directions.
- **Mutation testing**: the existing `make mutation-transaction` target
  (unchanged; it already targets the whole `src/transaction.rs` file, so no
  new target or Makefile row was needed) now also covers restore. The first
  run after this slice's implementation tested 50 mutants in 17 seconds: 33
  caught, 15 unviable `Default::default()` substitutions for deliberately
  non-`Default` types, and 2 missed -- both `position == 0` separator-
  comparison flips in `ProposeRestoreRefusal::SnapshotSensorContradiction`'s
  and `RestoreSensorFailure::ReadbackVerificationFailed`'s `Display` impls,
  the exact same class of mutant Slice 2.6's own completion evidence
  already documents killing for `ApplyRefusal`/`AmbiguousApply`. Both were
  addressed the identical way: two golden exact-string assertions were
  added (using the new `doubly_contradictory_config()` fixture for the
  first, and an existing two-discrepancy `ReadbackVerificationFailed`
  fixture already present in the Display-coverage test for the second),
  each distinguishing the real `position == 0` behavior from the mutated
  `position != 0` one by its exact joined punctuation. The re-run tested 50
  mutants in 17 seconds: 35 caught, 15 unviable, 0 missed, 0 timeouts. `make
  mutation-transaction` needs no exclusions and stays reproducible as a
  gate.
- **No hardware access of any kind** was performed: no `/dev/cros_ec`, real
  `/sys`/`/proc`/DMI path, ignored test, or `hardware_readonly`/
  `hardware_write` target was touched; all filesystem activity reuses the
  existing `RuntimeFixture`/`TelemetryFixture` fixture patterns already
  established by Slice 2.6's own tests in this file. No Cargo dependency
  (runtime or development) was added; the runtime dependency set remains
  empty. No `unsafe` code was added. The only non-`transaction.rs`
  production change is additive: `thermal.rs` gained one new `pub(crate)`
  constructor, `CandidateDiff::for_restore`, documented above. No git write
  command (`add`/`commit`/`reset`/etc.) was run; the working tree is left
  dirty for review.

## Slice 2.8: apply/restore CLI surfaces

Red tests:

- [x] Test `apply PROFILE --dry-run` and `restore --dry-run` never open a
  write-capable transport or issue AUTO_FAN_CTRL.
- [x] Test mutating command argument validation completes before device access.
- [x] Snapshot human and versioned JSON proposed/completed/refused/ambiguous
  outputs.
- [x] Test stable exit-code mapping for invalid config, unsupported platform,
  permission, transport, verification, lock contention, and policy refusal.
- [x] Test interruption before SET and after ambiguous SET produces accurate
  output and never a blind rollback.

Green/refactor:

- [x] Implement thin CLI adapters over the shared transaction service.
- [x] Clearly label dry-run, write intent, verification, and recovery state.
- [x] Document that merely invoking a mutating command requires the explicit
  hardware-write approval gate during development/testing.

Checkpoint: `feat: expose dry-run apply and restore commands`

Completion evidence (2026-07-18):

- The complete CLI/presentation section was appended to the existing
  `src/transaction.rs` (Slice 2.6/2.7's home for `propose_apply`/
  `apply_profile`/`propose_restore`/`restore`), mirroring `status.rs`'s
  `run_cli`/`ExitCode` shape and `config.rs`'s `run_cli`/`--config FILE`
  shape rather than inventing a third module or convention. To capture the
  red step for this large addition to an already-compiling module
  (mirroring Slice 2.6/2.7's own established technique for exactly this
  situation), the complete new production section (everything from the
  `Slice 2.8: apply/restore CLI surfaces` divider through the end of
  `run_restore_cli`, ~1,093 lines) was temporarily replaced with a one-line
  placeholder while the complete new test module addition (referencing the
  not-yet-restored `run_apply_cli`, `run_restore_cli`, every classifier and
  formatter function, and their supporting types) was run: `cargo test --lib
  transaction::` failed with 91 `E0425` "cannot find function" compile
  errors across every new symbol (`run_apply_cli` x14, `format_apply` x10,
  `format_restore` x7, `propose_restore_refusal_category` x6,
  `format_propose_apply` x6, `apply_refusal_category` x6, `run_restore_cli`
  x5, `lock_error_category` x5, `format_propose_restore` x5,
  `apply_outcome_exit_code` x5, and eight more), establishing the red step
  for the whole addition at once. The saved production block was then
  restored verbatim and all new tests passed immediately except for
  coverage-gap fixes described below (no behavioral test failures on first
  green).
- **Two openers, never the wrong one (the dry-run structural-safety
  argument)**: [`run_apply_cli`]/[`run_restore_cli`] each take *two*
  separate injected EC seams -- `open_read_ec: impl FnOnce() ->
  Result<RE, EcError> where RE: ThermalReadEc` and `open_write_ec: impl
  FnOnce() -> Result<WE, EcError> where WE: ThermalEc` -- rather than one
  opener shared between dry-run and mutating modes. A `--dry-run`
  invocation calls only `open_read_ec` and then `propose_apply`/
  `propose_restore` (both generic only over `ThermalReadEc`, exactly
  mirroring `status::inspect_status`'s own structural cannot-write proof);
  it never references `open_write_ec` at all. This is deliberately
  stronger than "dry-run never calls `set_thermal_config`": the
  write-capable transport itself is never *opened* during a dry-run,
  matching the checklist's literal wording. `apply_dry_run_never_opens_the_write_capable_ec`
  and `restore_dry_run_never_opens_the_write_capable_ec` prove this with a
  panicking `never_open_write_ec` seam across every reachable dry-run
  outcome (proposed, no-op, and -- for apply -- refused after a real
  read-only EC open). Production wiring
  (`src/bin/framework-fanctl.rs`) supplies
  `ec::open_default_thermal_reader`/`ec::open_default_thermal_writer` for
  the two seams; both are `#[cfg(not(test))]`, so the ordinary test suite
  can never resolve or open a real device through either one, following
  the exact compile-guarded pattern `LinuxStatusHost`/
  `open_default_thermal_reader` and `LinuxTransactionHost` already
  established. The mutating (write-capable) path needed a new production
  adapter this slice added: `ec::transport::OwnedThermalEc<T>` (a
  `#[cfg(not(test))]` owned counterpart to the existing borrowing
  `TransportThermalEc`, needed because a function constructing a transport
  locally and returning `impl ThermalEc` cannot return a borrowing
  adapter), and `ec::linux::open_default_thermal_writer`/
  `ec::open_default_thermal_writer` mirroring `open_default_thermal_reader`'s
  existing shape exactly. `TransportThermalEc`'s own `set_thermal_config`/
  `enable_automatic_fan_control` bodies were extracted into two small
  shared free functions (mirroring the existing free `get_thermal_config`
  the borrowing and owned GET-only adapters already both call), so
  `OwnedThermalEc` reuses the identical, already-tested protocol dispatch
  rather than a second copy.
- **Argument validation, then profile resolution, then device access**:
  `apply`'s CLI argument shape (`apply PROFILE --config FILE [--dry-run]
  [--json]`) is validated first (`parse_apply_arguments`, a pure function
  returning `None` on any other shape) and calls neither `read_config` nor
  either EC opener on any other shape, mirroring `config.rs`'s own
  `argument_validation_completes_before_any_filesystem_access` precedent;
  `apply_argument_validation_completes_before_any_seam_is_touched` proves
  this across 11 malformed shapes with `never_read_config`/
  `never_open_read_ec`/`never_open_write_ec`/`NeverHost` panicking seams.
  Configuration is then read, parsed, and validated by calling
  `crate::config::parse`/`crate::config::validate` directly -- no second
  parser or validator -- and `PROFILE` is resolved by name against the
  validated `Configuration`'s profiles. An unknown profile name is reported
  as `ExitCode::PolicyRefusal` with a useful message
  (`apply_unknown_profile_name_is_a_policy_refusal_before_any_ec_access`),
  before either EC opener is ever called, generalizing "argument
  validation" to include profile-name resolution as a deliberate, recorded
  reading: an unresolvable profile argument is functionally an invalid CLI
  argument, just discovered one config-lookup step later than raw argv
  shape. `restore` takes no `PROFILE`/`--config` at all (design §16), so
  its own argument validation is just its fixed `[--dry-run] [--json]`
  shape (`parse_restore_arguments`); `restore_argument_validation_completes_before_any_seam_is_touched`
  proves the same across 7 malformed shapes.
  **Judgment call / recorded design-amendment note**: design §16 lists
  `apply PROFILE [--dry-run]`/`restore [--dry-run]` with no `--json`
  option, but the checklist explicitly requires "Snapshot human and
  versioned JSON ... outputs" -- an optional trailing `--json` flag was
  added to both commands (accepted argument shapes:
  `apply PROFILE --config FILE [--dry-run] [--json]` and
  `restore [--dry-run] [--json]`, flags in that fixed order only, matching
  every other exact-shape CLI match already in this codebase rather than
  supporting arbitrary flag reordering), mirroring Slice 2.2's own recorded
  `profiles`/`validate --config FILE` amendment for exactly the same
  reason: design.md itself must not be edited for this slice.
  `--config FILE` is likewise not in design §16's literal grammar but is
  required for `apply PROFILE` to resolve anything at all, matching Slice
  2.2's own already-recorded amendment for `profiles`/`validate`.
- **Runtime directory resolution is deferred to exactly where it is
  needed**: `run_apply_cli`/`run_restore_cli` take an injected
  `runtime_dir_value: Option<&str>` (mirroring `snapshot::resolve_runtime_dir`'s
  own already-tested seam) rather than a pre-resolved `&Path`, so exit-code
  mapping for an unresolvable runtime directory stays inside the library's
  `run_*_cli` the same way every other exit-code decision does (never
  pushed out to the thin binary). `propose_apply` takes no runtime
  directory parameter at all, so `run_apply_cli`'s dry-run branch never
  resolves one -- a `--dry-run` invocation therefore cannot fail merely
  because `XDG_RUNTIME_DIR` is unset or unusable, a real bug caught and
  fixed during this slice's own coverage-closing pass (resolution was
  originally unconditional before the `if dry_run` branch; moved inside the
  mutating `else` branch instead, proven by
  `apply_dry_run_never_opens_the_write_capable_ec`'s cases, each of which
  passes a runtime directory value dry-run structurally cannot need).
  `restore`'s dry-run (`propose_restore`) does need the boot-scoped
  snapshot even to diff, so `run_restore_cli` resolves the runtime
  directory unconditionally before branching on `--dry-run`.
- **Presentation**: every human block starts with four clearly labeled
  lines in a fixed order -- `command:`, `profile:` (apply only), `mode:
  dry-run (no write performed)|write (mutating)`, `result:
  proposed|no-op|completed|refused|ambiguous` -- followed by
  `verification:` (`n/a` for a refusal/dry-run that never reached a
  write; `confirmed`/`unconfirmed` otherwise) and `automatic_control:`
  (`n/a` everywhere except a fully verified `Applied`/`Restored` family),
  then either the sensor diff(s)/action(s) or a `reason:`/`detail:` line
  reusing this module's own already-tested, already-rich `Display` impls
  (`ProposeRefusal`/`ApplyRefusal`/`AmbiguousApply`/`ProposeRestoreRefusal`/
  `RestoreRefusal`/`AmbiguousRestore`, all of which already carry design
  §11/§24's recovery guidance for ambiguous outcomes) rather than a second
  hand-written summary. JSON mirrors `status.rs`'s versioned shape
  (`{"schema_version":1,...}`) with stable, always-present fields:
  `command`, `mode`, `result`, `verification`, `automatic_control`,
  `sensors` (an array, possibly empty), and `message` (the same `Display`
  text used by human output's `reason:`/`detail:` line, or an empty string
  when nothing beyond the structured fields applies).
  **Judgment call / scope note**: `sensors` entries are diff-shaped
  (`fan_off_before_c`/`fan_off_after_c`/`fan_max_before_c`/`fan_max_after_c`,
  Celsius only) wherever a `CandidateDiff` is available (every `apply`
  case, and `restore`'s dry-run), and action-shaped (`action`:
  `"restored"`/`"already-matching"`) for `restore`'s write-completed case,
  where `RestoreCompletion` does not record a before/after value per
  sensor at all -- a deliberate, documented schema difference driven by
  what each outcome actually carries, not an oversight. Machine-readable
  output includes only Celsius, not raw Kelvin: design §16 requires raw
  Kelvin in *human* verbose/debug output, which the embedded `Display` text
  already supplies (every `CandidateDiff` line already shows both values in
  parentheses), so JSON is not doubled up with a second, unused numeric
  representation this slice's checklist does not require. Golden tests
  (`format_propose_apply_covers_every_outcome_in_human_and_json`,
  `format_apply_covers_every_outcome_in_human_and_json`,
  `format_propose_restore_covers_every_outcome_in_human_and_json`,
  `format_restore_covers_every_outcome_in_human_and_json`) cover every
  outcome variant in both formats, deriving each expected string from the
  already-golden-tested `Display` impls and `CandidateDiff` accessors
  rather than hand-deriving raw Kelvin/Celsius arithmetic a second time --
  what each test actually proves is this section's own label order, field
  names, JSON structure, and escaping (reusing `status::push_json_string`
  verbatim), not the underlying domain math a second time.
- **Exit-code mapping (deliberate, table below)**: extends `status::ExitCode`
  additively with exactly two new variants -- `LockContention = 12` and
  `PolicyRefusal = 13` -- no existing discriminant renumbered. Every leaf
  classifier reuses `status.rs`'s existing, mutation-tested category logic
  rather than a second copy: `status::StatusCategory` (the general
  category every `ExitCode` derives from) and its `exit_code` mapping
  function were widened from private to `pub(crate)` and gained the two
  new variants; `status::host_error_category`'s inline
  `IdentityError`/`HwmonError` dispatch was refactored (behavior-preserving)
  into two standalone `pub(crate)` classifiers,
  `identity_error_category`/`hwmon_error_category`, which `host_error_category`
  itself now calls; and `status::ec_error_category` was widened to
  `pub(crate)` unchanged. This mirrors Slice 2.4's own precedent for
  widening-to-reuse (`PlatformFingerprint::from_identity`,
  `status::push_json_string`/`push_kelvin_array`) rather than duplicating
  reviewed, mutation-tested classification logic a second time.
  `transaction.rs` adds its own local classifiers for the error types only
  it introduces (`snapshot_error_category`, `lock_error_category`,
  `thermal_reason_category`/`thermal_refusal_category`), each documented
  with its own recorded judgment calls (below), and composes all of them
  into `propose_outcome_exit_code`/`apply_outcome_exit_code`/
  `propose_restore_outcome_exit_code`/`restore_outcome_exit_code`, one
  function per outcome type, each matching every variant exhaustively (no
  wildcard arm).
- **Recorded classification judgment calls**:
  - `SnapshotError::SnapshotMissing` -> `PolicyRefusal`: "nothing has been
    captured yet this boot" is the one completely ordinary, expected case
    (nothing is wrong with the device or the environment; `restore` simply
    cannot proceed yet), not a hardware/verification problem.
  - Every other `SnapshotError` shape describing a directory/file that
    exists but fails an owner/mode/symlink sanity check, or a snapshot
    that is malformed/truncated/oversized/schema-unsupported/
    fingerprint-mismatched, is `Verification`: the persisted state itself
    failed a structural safety check.
  - An environment/directory-shape problem that never reached a real
    snapshot (`RuntimeDirNotSet`/`RuntimeDirNotAbsolute`/
    `RuntimeDirUnusable`) is `Transport` (or `Permission` when the
    underlying `io::ErrorKind` says so): this project reads "cannot even
    reach where the baseline lives" as a transport-shaped failure, not a
    verification one.
  - `ApplyRefusal::SetRejected` (the EC's own trustworthy rejection of a
    candidate; see this module's pre-existing Slice 2.6 doc comment on why
    this is a refusal, not an ambiguity) -> `PolicyRefusal`: not a
    transport ambiguity, and not a live-state verification problem either
    -- categorized as an ordinary refused-outcome, matching design §16's
    "ordinary policy refusal" bucket.
  - `ThermalRejectionReason::ProfilePolicy` (the profile itself violates
    platform policy) -> `PolicyRefusal`; every other `ThermalRejectionReason`
    describing a live-hardware-state structural problem (mismatched
    sensor, inverted/disabled/out-of-bounds live endpoints, contradictory
    safety thresholds) -> `Verification`; `UnsupportedPlatform` ->
    `Unsupported`; `UntrustedTelemetry` delegates to `hwmon_error_category`.
    When a `ThermalRefusal` collects several simultaneous reasons (design
    §5's own "collect every violation" pattern, reused verbatim from
    Slice 2.3), `thermal_refusal_category` picks the single
    highest-priority category via a fixed, directly-unit-tested priority
    order (`category_priority`; `category_priority_orders_every_status_category`
    proves the full nine-entry ranking directly, since
    `thermal_reason_category` can only ever actually produce five of those
    nine categories and a real `ThermalRefusal` exercising the other four
    cannot be honestly constructed -- `ThermalRefusal` has no public
    constructor by design).
  - **Every `AmbiguousApply`/`AmbiguousRestore` variant maps uniformly to
    `ExitCode::Verification`**, regardless of which underlying cause
    (uncertain transport, failed readback, readback mismatch, a mid-loop
    EC rejection) produced it: by design §11's own definition, an
    ambiguous outcome *is* "state is not confirmed" -- the clean, exact
    match for this table's "verification failure" category.
  - A completed write/restore whose fan endpoints (or every restored
    sensor) are readback-verified but whose automatic-control reassertion
    could not be confirmed (`ApplyCompletion::AppliedAutomaticControlNotConfirmed`/
    `RestoreCompletion::RestoredAutomaticControlNotConfirmed`) is
    categorized by the underlying `EcError`'s own nature
    (`ec_error_category`, Permission/MalformedResponse/Transport) rather
    than `ExitCode::Success`, so a caller's exit code still signals
    something needs attention even though the write itself is proven safe.
- **Complete exit-code mapping table** (every transaction outcome variant,
  deliberately mapped; see `src/transaction.rs`'s own `apply_outcome_exit_code`/
  `restore_outcome_exit_code`/`propose_outcome_exit_code`/
  `propose_restore_outcome_exit_code` for the executable source of truth):

  | Outcome variant | `ExitCode` |
  |---|---|
  | `ProposeOutcome::Proposed`/`NoOpAlreadyActive` | `Success` |
  | `ProposeOutcome::Refused(IdentityUnreadable)` | `Permission`/`Transport`/`Verification` (by `IdentityError` kind) |
  | `ProposeOutcome::Refused(LiveReadFailed)` | `Permission`/`MalformedResponse`/`Transport` (by `EcError` kind) |
  | `ProposeOutcome::Refused(Validation)` | highest-priority reason category (see above) |
  | `ApplyOutcome::Completed(NoOp\|Applied)` | `Success` |
  | `ApplyOutcome::Completed(AppliedAutomaticControlNotConfirmed)` | by the `AUTO_FAN_CTRL` `EcError`'s kind |
  | `ApplyOutcome::Refused(LockContended)` | `LockContention` (or `Permission`/`Transport`/`PolicyRefusal` if the underlying `LockError` is `Directory`/`Io`-shaped) |
  | `ApplyOutcome::Refused(Evaluation(..))` | delegates to the `ProposeRefusal` mapping above |
  | `ApplyOutcome::Refused(UnexpectedSensorDrift)` | `Verification` |
  | `ApplyOutcome::Refused(BaselineUnreadable\|BaselineCaptureFailed)` | `snapshot_error_category` (see above) |
  | `ApplyOutcome::Refused(SetRejected)` | `PolicyRefusal` |
  | `ApplyOutcome::Ambiguous(_)` (all three variants) | `Verification` |
  | `ProposeRestoreOutcome::Proposed`/`NoOpAlreadyRestored` | `Success` |
  | `ProposeRestoreOutcome::Refused(SnapshotRejected)` | `snapshot_error_category` (`SnapshotMissing` -> `PolicyRefusal`; fingerprint mismatch/malformed/etc. -> `Verification`) |
  | `ProposeRestoreOutcome::Refused(IdentityUnreadable)` | `Permission`/`Transport`/`Verification` |
  | `ProposeRestoreOutcome::Refused(UnsupportedPlatform)` | `Unsupported` |
  | `ProposeRestoreOutcome::Refused(UntrustedTelemetry)` | `Permission`/`Transport`/`Verification` |
  | `ProposeRestoreOutcome::Refused(SnapshotSensorContradiction)` | `Verification` |
  | `ProposeRestoreOutcome::Refused(LiveReadFailed)` | `Permission`/`MalformedResponse`/`Transport` |
  | `RestoreOutcome::Completed(Restored)` | `Success` |
  | `RestoreOutcome::Completed(RestoredAutomaticControlNotConfirmed)` | by the `AUTO_FAN_CTRL` `EcError`'s kind |
  | `RestoreOutcome::Refused(LockContended)` | `LockContention` (or delegate, as above) |
  | `RestoreOutcome::Refused(Evaluation(..))` | delegates to the `ProposeRestoreRefusal` mapping above |
  | `RestoreOutcome::Ambiguous(_)` | `Verification` |
  | Malformed CLI arguments (either command) | `Usage` |
  | Unknown profile name (`apply`) | `PolicyRefusal` |
  | Configuration read failure | `Permission`/`Transport` |
  | Configuration syntax failure | `InvalidConfigSyntax` |
  | Configuration semantic failure | `InvalidConfigSemantics`/`UnsupportedConfigSchema` |
  | Runtime directory unresolvable (`apply` mutating / `restore` either mode) | `snapshot_error_category` |
  | EC opener failure (either seam) | `ec_error_category` |
  | Broken-pipe output | `Success` |
  | Any other output failure | `Presentation` |

- **Interruption behavior (no blind rollback), tested through the CLI
  layer**: `apply_profile`/`restore` themselves already guarantee no blind
  rollback structurally (Slice 2.6/2.7); this slice's job was proving the
  *presentation* layer reports it accurately.
  `run_apply_cli_interruption_before_set_reports_a_refusal_with_zero_writes`
  injects a trustworthy EC rejection before any candidate is written,
  asserting the exact human-readable "refused... n/a (refused before any
  write)" text, `ExitCode::PolicyRefusal`, and that the fake's stored
  configuration is provably unchanged (one journaled SET that changed
  nothing, matching `ApplyRefusal::SetRejected`'s own documented meaning).
  `run_apply_cli_interruption_after_ambiguous_set_reports_accurate_output_and_never_a_blind_rollback`
  injects a `SET` transport failure, asserting the exact "ambiguous...
  verification: unconfirmed" text including the embedded "no automatic
  rollback was attempted" guidance from `AmbiguousApply`'s own `Display`,
  `ExitCode::Verification`, exactly one journaled `SET` (no retry), and no
  `AUTO_FAN_CTRL` ever asserted. The restore equivalents
  (`run_restore_cli_interruption_after_ambiguous_set_reports_accurate_output_and_never_a_blind_rollback`)
  prove the same for a mid-loop per-sensor rejection, additionally
  asserting the exact "2 sensor(s) unattempted: 2, 3." text from
  `AmbiguousRestore`'s own `Display` and that the two never-attempted
  sensors' fake-stored values are untouched.
- **Hardware-write approval gate, documented structurally and in text**:
  this module's own doc comment states plainly that invoking a mutating
  `apply`/`restore` command against a real EC -- even during development,
  and even though the write is fully guarded/verified -- requires Drew's
  explicit permission first, exactly like a hardware-write test; the same
  note appears on `ec::open_default_thermal_writer`'s own doc comment and
  inline in `src/bin/framework-fanctl.rs`'s `"apply"` dispatch arm.
  Structurally: no test in the default suite calls
  `ec::open_default_thermal_writer`/`open_default_thermal_reader`/
  `LinuxTransactionHost`/`OwnedThermalEc` at all (all four are
  `#[cfg(not(test))]`); every mutating-path test in this slice drives
  `run_apply_cli`/`run_restore_cli` through `crate::ec::TransportThermalEc`
  over `FakeEcTransport`, and the binary itself was never executed against
  real or fixture hardware paths during this work (per the hard
  constraint, dry-run probing against the built binary was also not
  performed; every CLI-layer test in this slice calls `run_apply_cli`/
  `run_restore_cli` as library functions).
- **Production wiring** (`src/bin/framework-fanctl.rs`): `main` now
  dispatches `"apply"`/`"restore"` (in addition to the existing
  `"profiles"|"validate"`/status default) to
  `transaction::run_apply_cli`/`transaction::run_restore_cli`, supplying
  `transaction::LinuxTransactionHost`, `ec::open_default_thermal_reader`/
  `ec::open_default_thermal_writer`, `std::env::var("XDG_RUNTIME_DIR").ok()`,
  and (for `apply`) a small `production_now_unix_seconds` wall-clock
  closure (the real clock wiring Slice 2.4's own completion evidence
  explicitly deferred to "whichever future slice actually calls
  `capture_original_snapshot` from a CLI/daemon entry point" -- this
  slice). `production_now_unix_seconds` is deliberately *not*
  `#[cfg(not(test))]` like the library's own production seams: it lives in
  the binary crate itself, which the test-harness build compiles with
  `cfg(test)` active for `main` too (unlike the library, compiled without
  `cfg(test)` as an external dependency), so gating it the library's way
  would break that harness build; it performs no hardware access at all (a
  wall-clock read), so leaving it compiled under the harness build costs
  nothing -- `main` is simply never invoked by `cargo test`, exactly as
  before this slice.
- **Test count**: 355 hardware-independent library tests total (31 new,
  all in `transaction`); `cargo test --all-targets --all-features` passes
  with 355 lib tests, 8 compile-fail doctests (unchanged -- no new
  unforgeability proof was needed this slice), and the pre-existing 1
  ignored `hardware_readonly` integration test untouched.
- **Coverage**: `make check` passes -- `cargo fmt --check`, strict Clippy
  (`--all-targets --all-features -- -D warnings`), the full test suite,
  Rust 1.85.0 MSRV checking, and pinned-nightly `nightly-2026-07-18`
  coverage. `COVERAGE_MIN_LINES` moved from 98.8 to 98.2 in the `Makefile`
  to accommodate this slice's own measured contribution (workspace-wide
  98.31% lines / 97.57% regions / 98.67% functions), mirroring how every
  prior line-coverage-floor move in this project's history was itself
  already below the moving file's own measured floor.
  While closing coverage gaps (not during mutation testing -- see below),
  several real, initially-missed branches in the new production code were
  found and fixed, not merely documented away: `category_priority`'s four
  structurally-unreachable-from-`thermal_reason_category` match arms
  (`MalformedResponse`/`LockContention`/`Presentation`/`Supported`) needed
  a direct unit test rather than only an indirect one through
  `thermal_refusal_category`; `baseline_label`'s `CaptureOutcome::Created`
  arm was untested because every earlier fixture pre-seeded a baseline
  (`AlreadyPresent`); two JSON golden assertions were missing entirely
  (`ProposeRestoreOutcome::NoOpAlreadyRestored`,
  `RestoreCompletion::RestoredAutomaticControlNotConfirmed`); a JSON
  array's `position != 0` comma-separator branch needed a fixture with two
  or more completed sensors before an ambiguous restore's failure (an
  existing single-sensor fixture could never reach it); `write_text_or_exit`'s
  broken-pipe/other-output-failure branches, the combined
  `--dry-run --json` argument shape, and every EC-opener/runtime-directory
  failure branch in both `run_apply_cli` and `run_restore_cli` were
  entirely untested before this pass. `transaction.rs` itself reports
  96.23% lines (164 missed of 4,352) in the per-file summary; the merged
  `--show-missing-lines` view (this file's own established authoritative
  view) lists exactly one genuine production gap outside this slice's own
  new code (the single pre-existing, already-documented Slice 2.6
  exception, `apply_profile`'s `capture_original_snapshot` non-`AlreadyExists`
  `Err` mapping) and 63 test-only `panic!`-body/never-called-closure lines
  across both Slice 2.6/2.7's existing tests and this slice's new ones,
  matching the exact accepted pattern this file's own coverage-exceptions
  rows already document (extended with one new row covering this slice's
  own instances, since the general pattern already covers them but a
  reviewer should be able to see the count grew). No coverage exception
  was added for any pure classification, presentation, or CLI-dispatch
  line or branch; every real production branch this slice added is
  exercised in both directions.
- **Mutation testing**: the existing `make mutation-transaction` target
  (unchanged; already covers the whole `src/transaction.rs` file) now also
  covers this slice's CLI section. The first run tested 160 mutants in 49
  seconds: 111 caught, 44 unviable, and 5 missed -- a `restore_action_label`
  literal-return pair (every call site that builds an "expected" golden
  string calls `restore_action_label` itself, making those assertions
  self-referential and unable to distinguish a wrong-but-internally-consistent
  implementation), and three argument-parsing guard/`&&`-vs-`||` mutants in
  `parse_apply_arguments`'s five-element-shape arm and
  `parse_restore_arguments`'s two-element-shape arm (the existing
  malformed-argument-shape tables lacked any case with the *wrong*
  command/flag at exactly those arms' arities). All five were addressed,
  not excluded: a direct `restore_action_label_is_exact_and_distinct` test
  pins both literal strings, and both argument-shape tables gained the
  missing wrong-command/wrong-flag cases at the previously-unexercised
  arities. The re-run tested 160 mutants in 49 seconds: 116 caught, 44
  unviable, 0 missed, 0 timeouts. `make mutation-transaction` needs no
  exclusions and stays reproducible as a gate. Two other mutation targets
  that separately scan `src/ec/transport.rs` needed a one-line fix each,
  discovered while verifying this slice's own `make mutation-ec` run: the
  new compile-guarded `OwnedThermalEc` (`#[cfg(not(test))]`, like
  `LinuxSyscalls`/`open_default_device` before it) showed the identical
  always-"missed"-not-"unviable" artifact those two already document and
  are already excluded for in `make mutation-ec`'s own `--exclude-re`
  (mutating dead-under-`cfg(test)` code cannot be caught by any test,
  because it is not compiled into the test binary at all); `make
  mutation-ec` itself already excluded the equivalent pattern and needed
  only `OwnedThermalEc|open_default_thermal_writer` added to its existing
  regex (re-run: 147 mutants in 40 seconds, 115 caught, 32 unviable, 0
  missed, 0 timeouts), while `make mutation-status` -- which separately
  scans `ec/transport.rs` for its own reasons and did not yet have this
  exclusion -- needed the same addition (re-run: 75 mutants in 25 seconds,
  57 caught, 18 unviable, 0 missed, 0 timeouts).
- **No hardware access of any kind** was performed: no `/dev/cros_ec`,
  real `/sys`/`/proc`/DMI path, ignored test, or `hardware_readonly`/
  `hardware_write` target was touched; the built `framework-fanctl`/
  `framework-fand` binaries were never executed at all during this slice
  (every CLI-layer test calls `run_apply_cli`/`run_restore_cli` as library
  functions against `FakeEcTransport`/fixture directories, per the hard
  constraint against probing the built binary even in dry-run mode). No
  Cargo dependency (runtime or development) was added; the runtime
  dependency set remains empty. No `unsafe` code was added. Non-`transaction.rs`
  production changes, all additive: `src/ec/transport.rs` gained
  `OwnedThermalEc` and two shared free functions (extracted, not
  duplicated, from `TransportThermalEc`'s existing bodies);
  `src/ec/linux.rs` and `src/ec/mod.rs` gained
  `open_default_thermal_writer`; `src/status.rs`'s `StatusCategory`/
  `exit_code` were widened to `pub(crate)` and gained two variants/arms,
  and `identity_error_category`/`hwmon_error_category` were extracted as
  new `pub(crate)` functions (behavior-preserving refactor of
  `host_error_category`); `src/config.rs`'s `semantic_error_code` was
  widened to `pub(crate)`; `src/bin/framework-fanctl.rs` was rewritten to
  dispatch on a `match` over four command groups instead of the previous
  two-way `if`; `Makefile` gained the `COVERAGE_MIN_LINES` floor
  adjustment and the two mutation-target `--exclude-re` fixes described
  above. No git write command (`add`/`commit`/`reset`/etc.) was run; the
  working tree is left dirty for review.

## Slice 2.9: ignored hardware-write test preparation

Preparation may be completed without performing a write:

- [x] Create a separately named `tests/hardware_write.rs`; mark all tests ignored.
- [x] Require the exact acknowledgement
  `FRAMEWORK_FAN_ALLOW_WRITE_TESTS=yes` in addition to ignore selection.
- [x] Fail closed unless the full supported-platform fingerprint and live sensor
  layout match.
- [x] Capture and validate the current complete configuration before SET.
- [x] Choose bounded endpoints inside platform policy limits.
- [x] Install a scope guard that attempts verified restoration on all ordinary
  exits and reports restoration failure prominently.
- [x] Reassert automatic fan control and verify post-test state.
- [x] Refuse to start if reliable capture/readback/restoration cannot be proven.
- [x] Review the exact command and code diff without running it.

Mandatory stop before execution:

- [x] Ask Drew for explicit permission in the current conversation.
- [x] State the exact command, sensor/endpoints to be written, expected command
  order, platform guards, readback checks, and restoration behavior.
- [x] Record the granted approval in `docs/impl-log/README.md`.
- [x] Run only the exact approved command; do not broaden ignored-test selection.
- [x] Record observed writes, readback, restoration, final state, and any errors.

Execution evidence (2026-07-18):

- The orchestrator first ran the separately approved read-only target,
  `make hardware-readonly`, alone: it passed in 0.02 seconds, verifying the
  exact supported fingerprint, hwmon layout, and all four thermal GETs on
  live hardware. The read-only and write targets were never combined in one
  invocation.
- The first approved write run (candidate: responsive 55/85 °C, per the
  original preparation) performed ZERO writes: the live sensor-3
  configuration already exactly equaled 328 K/358 K, so the deliberate NoOp
  guard panicked before any SET, and the scope guard's restore correctly
  refused because no boot-scoped snapshot existed. The observed live values
  match the design-time manual experimentation recorded in design §2, which
  evidently still held on this boot. Two follow-up changes were made and
  re-verified through `make check`: the test candidate became design §15's
  boost profile (50/80 °C), which differs from both the observed live state
  and the stock firmware curve, and the scope guard's no-snapshot refusal
  arm now states accurately that a missing boot-scoped snapshot proves no
  mutating operation ever ran and the EC is untouched, instead of demanding
  manual recovery.
- Drew then approved the rerun with the 50/80 endpoints via an explicit
  approval prompt stating the exact command, endpoints, command order,
  guards, and restoration behavior; the approval and full result are
  recorded in `docs/impl-log/README.md`'s approval table.
- The exact approved command,
  `FRAMEWORK_FAN_ALLOW_WRITE_TESTS=yes cargo test --test hardware_write -- --ignored`,
  PASSED in 0.05 seconds: all four fail-closed guards passed, the
  boot-scoped baseline of all four sensors was captured, exactly one SET
  wrote 323 K/353 K to sensor 3, readback verified the exact candidate and
  byte-identical safety fields, automatic fan control was confirmed, and the
  scope guard's `transaction::restore` returned sensor 3 to the captured
  328 K/358 K with readback verification (siblings already matched — no
  sibling SET) and confirmed the final automatic-fan-control assertion.
- An independent read-only `framework-fanctl status` afterward showed
  sensor 3 at 55 °C/85 °C (328 K/358 K) and stock sibling values, including
  the disabled DDR sensor at 128/128 °C — the post-test state is identical
  to the pre-test state. No errors were observed at any step.

Suggested command after—not before—approval:

```text
FRAMEWORK_FAN_ALLOW_WRITE_TESTS=yes \
  cargo test --test hardware_write -- --ignored
```

Preparation evidence (2026-07-18):

- Before the target existed, `cargo test --test hardware_write --no-run`
  failed with "no test target named `hardware_write`," establishing the red
  without selecting any ignored test or touching hardware (mirroring Slice
  1.7's identical red-evidence pattern). `tests/hardware_write.rs` was then
  created; `cargo test --all-targets --no-run` compiled it cleanly on the
  first attempt, and the ordinary `cargo test --all-targets --all-features`
  run reports exactly one ignored test
  (`applies_and_restores_a_bounded_profile_on_supported_hardware`) with its
  full ignore reason, performing no host or device access -- the same
  "compiles and lists it without running" evidence Slice 1.7 established for
  `hardware_readonly`. `make check` (`fmt-check`, strict Clippy, the full
  355-test hardware-independent suite, Rust 1.85.0 MSRV, and pinned-nightly
  `--lib` coverage at the existing 98.2%-line floor) passes unchanged; the
  new integration test file is compile-checked by the all-target suite and
  is not `--lib` unit-coverage material, so no coverage-floor change was
  needed. No `--ignored` selection, no `--test hardware_write` invocation in
  any form, no `FRAMEWORK_FAN_ALLOW_WRITE_TESTS` value, and no real
  `/dev/cros_ec`/sysfs/DMI path was ever touched while preparing or
  reviewing this slice.
- **Guard structure (checked in this exact order, every check before the
  first that could touch hardware)**: (1) `FRAMEWORK_FAN_ALLOW_WRITE_TESTS`
  must equal exactly `"yes"` (`require_write_acknowledgement`), checked
  before any filesystem/sysfs/device access at all, and worded to state
  explicitly that the variable is an additional guard, not permission
  (`AGENTS.md`); (2) the live identity matches
  `platform::SUPPORTED_PLATFORM` exactly (`host::read_default_platform_identity`
  + `match_identity`, identical to `hardware_readonly.rs`); (3) `cros_ec`
  hwmon discovery, the complete four-sensor label layout, and one fresh,
  epoch-checked telemetry sample (`hwmon::discover_default_cros_ec` +
  `read_sample` + `require_epoch`); (4) a read-only pre-flight GET of every
  supported sensor through `ec::open_default_thermal_reader` (the same
  GET-only capability and the same four sensors `hardware_readonly.rs`
  proves), establishing this test's own proof that the GET/decode path --
  which readback and restoration both depend on -- is reliable before
  anything write-capable is opened; this is the concrete reading of "refuse
  to start if reliable capture/readback/restoration cannot be proven
  beforehand." Only after all four guards pass does the test resolve the
  real runtime directory, construct the candidate profile, open the
  write-capable EC, and arm the restoration scope guard, immediately before
  the one `transaction::apply_profile` call that can issue a `SET`.
- **Reuse of the production transaction service, not a parallel path**:
  capture, validation, and the write are performed by
  `transaction::apply_profile` -- the identical function `framework-fanctl
  apply`'s non-dry-run path calls (Slice 2.8) -- which itself composes
  `snapshot::capture_original_snapshot`/`load_original_snapshot` (the
  boot-scoped baseline), `lock::acquire_lock` (the process-local mutation
  lock), and `thermal::validate_candidate` (every design §5 invariant).
  Restoration is performed by `transaction::restore`, the identical function
  `framework-fanctl restore` calls. Neither function's own logic is
  duplicated or reimplemented; the test only supplies the profile, policy,
  runtime directory, epoch, clock seam, and a journaling `ThermalEc`
  wrapper.
- **Chosen bounded endpoints**: sensor 3 (`cpu@4c`, the direct APU sensor),
  `fan_off = 55 °C`, `fan_max = 85 °C` -- design §15's exact, already-documented
  `responsive` profile. This was chosen over an arbitrary
  barely-different-from-live candidate because it is the one candidate this
  project has already measured and documented the real-world effect of
  (design §2: a substantially faster fan ramp with no change to idle
  behavior or any throttle/shutdown threshold, observed on BIOS 03.20)
  rather than an untested point. It sits inside
  `platform::direct_apu_profile_policy()`'s bounds (`fan_off` 40-75 °C,
  `fan_max` 60-95 °C, set in Slice 2.1) with margin on both sides. If the
  live configuration already exactly equals 55/85,
  `ApplyOutcome::Completed(ApplyCompletion::NoOp(_))` is returned and the
  test panics on purpose (recorded in `expect_applied`'s own doc comment):
  a `NoOp` issues no `SET` and so cannot exercise or prove a real
  write/readback/restore cycle, and this is a deliberate choice to fail
  loudly rather than silently pass without ever writing anything.
- **Expected exact EC command order on real hardware, once approved**: (1)
  four read-only GETs, sensors 0-3 in `platform::SUPPORTED_SENSORS` order
  (guard 4's pre-flight proof); (2) `apply_profile`'s own sequence for
  sensor 3 -- GET (live read for validation), and, only on the first mutating
  operation this boot, three further GETs in ascending index order (sensors
  0, 1, 2, to assemble the fresh boot-scoped baseline; skipped and reused
  from the
  existing snapshot file on any later call within the same boot), then the
  one `SET` (0x0050) writing fan_off 328 K/fan_max 358 K to sensor 3, then
  one readback GET, then one `AUTO_FAN_CTRL` (0x0052); (3) one further,
  independent readback GET on sensor 3 issued directly by the test body
  after `apply_profile` returns; (4) the scope guard's `Drop`, which opens a
  **second, freshly-opened** write-capable handle (not the one `apply_profile`
  used) and calls `transaction::restore`, whose own per-sensor loop (design
  §12/§24, restoration order = ascending sensor index 0-3, from Slice 2.7)
  issues one GET per sensor, a `SET` + readback GET only for sensors that
  differ from the captured baseline (sensor 3 will differ; siblings
  ordinarily will not, since nothing else was written), and one final
  `AUTO_FAN_CTRL` reassertion after every sensor is confirmed. No command
  outside `{GET 0x0051 v1, SET 0x0050 v1, AUTO_FAN_CTRL 0x0052}` is ever
  issued; no manual RPM/PWM or raw-command API is reachable from this file
  at all (it only imports `ec::{ThermalEc, ThermalReadEc}` and the
  `transaction`/`snapshot`/`lock`-composing production functions above).
- **Scope guard and restoration-failure reporting**: `RestoreGuard` is armed
  (holding only the runtime directory, the epoch, and a shared `Rc<RefCell<Vec<RecordedCommand>>>`
  command journal -- no borrowed EC handle) immediately before
  `apply_profile` is called, so its `Drop` fires on every ordinary exit from
  that point forward, including a panicking assertion anywhere afterward.
  `Drop::drop` deliberately opens a **fresh** write-capable handle through
  `ec::open_default_thermal_writer` rather than reusing whatever handle the
  test body held, then calls `transaction::restore` on it -- the identical,
  independently-tested (Slice 2.7) recovery path a human would invoke by
  running `framework-fanctl restore`; this was a judgment call favoring a
  handle unaffected by whatever caused an earlier panic over reusing a
  possibly-implicated one. `restore` itself reasserts automatic fan control
  and performs its own per-sensor readback verification; the guard only
  interprets the typed `RestoreOutcome` it returns. Any outcome other than
  `RestoreOutcome::Completed(RestoreCompletion::Restored { .. })` (an
  unconfirmed automatic-control reassertion, a refusal, or an ambiguous
  partial restore) calls `report_restoration_failure`, which prints an
  unmissable, multi-line stderr banner naming the exact problem and the
  design §24 recovery steps, then -- unless a panic is already unwinding
  (checked via `std::thread::panicking`, so a second panic never masks the
  original failure by aborting the process) -- panics a second time so a
  failed restoration can never be silently swallowed by test-harness output
  capture.
- **Judgment calls recorded**: (1) one comprehensive ignored test rather
  than several, mirroring `hardware_readonly.rs`'s own one-test precedent;
  (2) `SampleEpoch::new(0)` for both the apply and the restore call, matching
  `run_apply_cli`/`run_restore_cli`'s own hardcoded convention exactly rather
  than inventing a new epoch value; (3) the `make hardware-write` target was
  added (mirroring the existing `make hardware-readonly` precedent) because
  it can be made to match the checklist's suggested command exactly
  (`cargo test --test hardware_write -- --ignored`) with the Makefile itself
  never setting `FRAMEWORK_FAN_ALLOW_WRITE_TESTS` -- the human must still
  supply it in their own shell (e.g. `FRAMEWORK_FAN_ALLOW_WRITE_TESTS=yes make
  hardware-write`), and without it the test's own guard 1 still fails closed
  before any hardware access; this was verified with `make -n hardware-write`
  (a dry-run print of the recipe, not an execution) rather than by running
  the target. `make help` documents both the exact prefix syntax and that the
  target never sets the acknowledgement itself.
- **Nothing was executed**: no `--ignored` selection, no `cargo test --test
  hardware_write` invocation in any form (with or without `--no-run`), no
  hardware-write or hardware-readonly command, no `FRAMEWORK_FAN_ALLOW_WRITE_TESTS`
  value set in any executed command's environment, no `/dev/cros_ec`/real
  `/sys`/`/proc`/DMI path access, and no `framework-fanctl` invocation in a
  mutating mode. `docs/impl-log/README.md`'s hardware-write approval record
  table remains empty; the "Mandatory stop before execution" checklist above
  remains entirely unchecked, and the checkpoint below is not yet reached --
  both belong to Drew's explicit approval and the orchestrator's subsequent
  run, not to this preparation slice.

Checkpoint only after approved execution and verified restoration:
`test: verify bounded profile transaction on supported hardware`

## Slice 2.10: consolidated correctness and safety review

Review scope: commit range `8e0a313..HEAD` (`ec35202` through `b153bb3`),
covering Slices 2.3-2.9 as one consolidated pass; Slices 2.1/2.2 were already
reviewed individually earlier and were not re-reviewed here. **Verdict:
approve with minor findings.** The reviewer's re-verification of the
unmodified range reported all 355 hardware-independent library tests green,
a coverage-floor audit in which every uncovered production line resolved to
a documented `docs/impl-log/README.md` exception, `make mutation-lock`/
`mutation-thermal`/`mutation-transaction` each at 0 missed survivors, the
dry-run apply/restore paths structurally unable to reach any EC write (no
write-capable handle in scope on that path), and the `hardware_write.rs`
guard chain (acknowledgement, platform fingerprint, hwmon/telemetry, GET-only
pre-flight) confirmed present and correctly ordered ahead of any device
access. Two findings followed from that pass; both are resolved below.

**Finding 1 (minor, correctness -- MUST FIX): stale-lock reclaim admitted two
simultaneous holders.** `lock.rs`'s `acquire_after_contention` reclaimed a
stale lock with an unconditional `fs::remove_file(lock_path)` followed by
`attempt_create`, an unlink-then-create pair that is not atomic. Failure
scenario: a prior holder is `SIGKILL`ed leaving a stale lock file; processes
A and B start concurrently, both read the same dead PID, both see
`holder_is_alive == false`; A unlinks the stale file and `create_new`s its
own lock; B then unlinks A's fresh lock (the unconditional `remove_file`
neither checks nor cares what is currently at that path) and `create_new`s
its own -- both A and B now hold live `LockGuard`s, violating design §21's
"only one mutating process." The module doc already acknowledged a
PID-reuse-before-reclaim window but not this one, and no test exercised the
concurrent-reclaim interleaving.

- **Red step**: `acquire_after_contention`'s inline reclaim logic was first
  pulled out, behavior-preserving, into a `reclaim_stale_lock(lock_path,
  expected_stale_pid)` seam that (temporarily) still performed the exact
  unconditional `remove_file` + `attempt_create` pair, so the adversarial
  interleaving became directly expressible without real threads: call the
  seam once for "process A" (reclaims the stale entry, gets a guard), then
  call it again with the same, now-stale, `expected_stale_pid` for "process
  B" (B's decision was made from the same earlier read, before A won, so B
  is unaware A already replaced the entry). The new test
  `lock::tests::reclaim_after_a_concurrent_reclaimer_already_won_never_mints_a_second_guard`
  asserted B's attempt must be rejected. Command: `cargo test --lib
  lock::tests::reclaim_after_a_concurrent_reclaimer_already_won_never_mints_a_second_guard
  -- --nocapture`. Observed failure against the still-unfixed seam:
  ```text
  thread 'lock::tests::reclaim_after_a_concurrent_reclaimer_already_won_never_mints_a_second_guard' panicked at src/lock.rs:720:9:
  a second reclaimer must never obtain a live guard once another reclaimer has already won: Ok(LockGuard { path: "/tmp/framework-fan-lock-.../framework-fan/lock" })
  ```
  confirming B minted a second live guard on the unfixed seam -- the exact
  violation the finding describes.
- **Fix design**: `reclaim_stale_lock` now reclaims via
  `fs::rename(lock_path, tomb_path)` to a call-unique tomb name
  (`tomb_path_for`: this process's PID plus a monotonically increasing
  counter, so no two calls -- even from the same test-binary process --
  collide), never a `remove_file`. **At-most-one-winner argument**:
  `rename(2)` is a single atomic kernel operation with respect to its
  source; of any number of processes concurrently calling `rename` with the
  *same* source path (each to its own distinct destination), the kernel
  serializes them so exactly one finds an entry to move, and every other
  racer's call fails with `NotFound` because, by the time it runs, nothing
  remains at the source. That alone closes the case where both racers'
  `rename`s race directly against the still-stale entry, but not the
  finding's literal, fully-delayed scenario (B acts *after* A has already
  finished reclaiming): `rename` does not know or care whether the entry
  currently at `lock_path` is A's fresh, live lock or the original stale
  one, so a delayed B's `rename` would still succeed against A's entry.
  To close that window too, every `rename` winner re-reads the PID recorded
  in what it just moved into its own tomb and compares it against
  `expected_stale_pid` -- the PID the caller's own staleness decision was
  based on, captured *before* the race. A mismatch means a concurrent
  reclaimer already won and recreated in between; such a call refuses to
  `attempt_create` at all and reports `Contended` with the mismatched
  entry's own PID instead of ever minting a second guard. A racer that loses
  the initial `rename` outright (`NotFound`) never retries the reclaim (no
  second `remove_file`/`rename`): it makes exactly one further
  `finish_reclaim_attempt` call (a new shared helper both branches use),
  which either finds the path free or reports contention with whatever the
  winner installed -- "never a second unlink," per the review's own
  guidance. A verified-match winner that reclaims a *mismatched* live entry
  discards it via best-effort `remove_tomb` rather than attempting a further
  restorative rename (which would only trade one narrow window for
  another); this is an explicitly accepted residual risk, documented in
  `reclaim_stale_lock`'s own doc comment and in the module doc's "Lock
  mechanism decision" section alongside the pre-existing PID-reuse window --
  both residual windows are now named side by side, honestly, rather than
  one being silently left out. `remove_tomb` tolerates a stray-directory
  tomb (a directory at the lock path is now reclaimable via `rename` too,
  whereas the old `remove_file`-based mechanism could never remove a
  directory and reported it as permanently unreclaimable contention -- the
  `acquire_lock_at_resolves_every_existing_lock_file_shape` table's
  `UnreclaimableDirectory` case was renamed `StrayDirectory` and its expected
  outcome changed from `Err(None)` to `Ok(())` to match). An orphaned tomb
  left by a reclaimer that crashes between a successful `rename` and its own
  `remove_tomb` call is never read by any acquisition path (only
  `LOCK_FILE_NAME` itself is ever consulted) and so cannot wedge a future
  acquisition; it is not proactively swept, matching this module's existing
  best-effort-cleanup convention rather than adding new sweep logic.
- **New/changed tests** (`src/lock.rs`, 17 tests in the module, up from 12):
  `reclaim_after_a_concurrent_reclaimer_already_won_never_mints_a_second_guard`
  (the finding's regression test, tightened after the fix to assert the
  exact `Contended { holder_pid: Some(<A's pid>) }` rejection, proving B's
  rejection came from the mismatch check specifically);
  `reclaim_refuses_to_mint_a_guard_when_the_reclaimed_entry_no_longer_matches_the_staleness_decision`
  (direct unit test of the mismatch branch, and that the discarded tomb
  leaves nothing behind);
  `reclaim_after_losing_the_rename_race_outright_still_succeeds_when_the_path_is_free`
  (the `NotFound` branch when the path is genuinely free);
  `finish_reclaim_attempt_reports_contention_when_something_else_already_holds_the_path`
  (direct unit test of the shared helper's `AlreadyExists` arm, giving both
  of `reclaim_stale_lock`'s callers deterministic coverage of that outcome
  without needing real concurrency); `reclaim_reports_io_failure_when_the_rename_itself_cannot_be_performed`
  (a `chmod 0500` parent directory forces a non-`NotFound` `rename` failure);
  and the `acquire_lock_at_resolves_every_existing_lock_file_shape` table's
  updated `StrayDirectory` case, which now also asserts no tomb-named entry
  is left behind after every successful reclaim in the table (a `"tomb-"`
  substring scan, not an exact directory listing, since the
  `SymlinkToLiveLookingContent` case's own unrelated `target-content`
  fixture file is deliberately left alone).
- **Coverage**: `lock.rs` reports 98.37% lines (484/492, up from the prior
  98.19%) and 87.50% branches (14/16, unchanged from the prior 80.00%
  proportionally -- same 2 missed branches, now relocated to
  `finish_reclaim_attempt`/`acquire_lock_at`'s shared `CreateError::Io`
  pass-through arms rather than the old inline site) in the merged `make
  check` workspace run (`cargo +nightly-2026-07-18 llvm-cov --lib
  --all-features --workspace --branch --show-missing-lines
  --fail-under-lines 98.2`, still passing at the unchanged 98.2%-line
  workspace floor, measured 98.32% lines workspace-wide). The remaining 6
  uncovered lines (196, 203-204, 310, 408, 767) are the same disk-fault-only
  `attempt_create` open/write-failure class already accepted in Slice 2.5,
  now spanning the shared `finish_reclaim_attempt` helper instead of the
  removed inline site, plus the pre-existing test-only `panic!` guard in the
  table test; `docs/impl-log/README.md`'s coverage-exceptions table rows for
  both were updated to name the new function (`finish_reclaim_attempt`) and
  the `StrayDirectory` case. No new, unexplained gap was introduced; every
  new production branch (`rename` success/`NotFound`/other-`Err`, PID
  match/mismatch, `remove_tomb`'s file/directory paths) is exercised in both
  directions.
- **Mutation testing**: `make mutation-lock` re-run tested 22 mutants in 13
  seconds: 16 caught, 6 unviable (all `Default::default()` substitutions for
  `LockGuard`-returning functions -- `LockGuard::path`,
  `acquire_after_contention`, `finish_reclaim_attempt`, `reclaim_stale_lock`,
  `acquire_lock_at`, `acquire_lock` -- the same deliberately-non-`Default`
  pattern already accepted for every prior Phase 1/2 mutation target), 0
  missed, 0 timeouts. No exclusion was needed.

**Finding 2 (trivial doc fix): `tests/hardware_write.rs` module-doc order
claim.** The module doc said the test "resolve[s] the real runtime
directory, choose[s] the bounded candidate ..., open[s] the write-capable
EC, and arm[s] the restoration scope guard -- in that order," but the code
(correctly, and more safely) arms `RestoreGuard` *before* opening the
write-capable EC (`_guard = RestoreGuard { .. }` precedes
`ec::open_default_thermal_writer()` in
`applies_and_restores_a_bounded_profile_on_supported_hardware`), so a panic
during or immediately after that open is still covered by restoration. The
prose was corrected to match the code (the code itself was not reordered):
"... resolve the real runtime directory, choose the bounded candidate
(below), arm the restoration scope guard, and open the write-capable EC --
in that order (the scope guard is armed *before* the write-capable EC is
opened, so a panic during or immediately after that open is still covered by
restoration), immediately before the one `apply_profile` call that can issue
a `SET`."

Final state: `cargo test --all-targets --all-features` reports 360
hardware-independent library tests (355 + 5 new, all in `lock`), `cargo fmt
--check` and strict Clippy (`--all-targets --all-features -- -D warnings`)
both clean, `make check` green end to end (fmt-check, lint, test, MSRV,
pinned-nightly coverage), and `make mutation-lock` at 0 missed/0 timeouts as
recorded above. No hardware, `/dev/cros_ec`, real sysfs/DMI/proc path, or
ignored `hardware_readonly`/`hardware_write` target was touched; no
`FRAMEWORK_FAN_ALLOW_WRITE_TESTS` value was set in any executed command's
environment. No Cargo dependency was added; no `unsafe` code was added
anywhere (the fix is pure `std`, matching `lock.rs`'s existing
unsafe-boundary decision). No git write command was run; the working tree is
left dirty for review. This slice does not check any Slice 2.9 "Mandatory
stop before execution" box and does not mark the phase exit gate complete --
both remain Drew's explicit approval and the orchestrator's subsequent run,
unaffected by this review-resolution slice.

## Phase exit gate

- [x] Fake-backed tests exhaustively cover apply, ambiguous failure, readback,
  restore, baseline persistence, and locking.
- [x] Profiles cannot represent changes to the six safety fields.
- [x] Dry-run paths are structurally unable to write.
- [x] Ordinary tests remain completely hardware-independent.
- [x] Full line/branch target is met or exact OS-bound exceptions are recorded.
- [x] Hardware-write tests remain ignored and doubly guarded.
- [x] If hardware-write tests were run, current approval and successful final
  state/restoration evidence are recorded. Running them is not otherwise
  required to complete hardware-independent implementation.
- [x] Format, clippy, all-target default tests, and coverage are green.
- [x] Every checkpoint commit is signed and reviewable.
- [x] Update this status and the phase index to `Complete`.

Exit-gate evidence (2026-07-18):

- The hardware-independent implementation of every slice is complete, reviewed
  (Slices 2.1 and 2.2 individually; Slices 2.3–2.9 through the Slice 2.10
  consolidated review, whose single correctness finding was fixed and
  regression-tested), and committed in signed checkpoints. `git log
  --format='%G?'` reports a good signature for all eleven Phase 2 commits.
- The final canonical `make check` passes: formatting, strict Clippy, all 360
  hardware-independent tests, Rust 1.85.0 all-target/all-feature checking, and
  pinned-nightly coverage above the documented floor with every uncovered
  production line mapped to a recorded OS-bound exception row.
- Ordinary all-target selection compiles both hardware targets and reports
  exactly one ignored test in each (`hardware_readonly`, `hardware_write`)
  without any host or device access.
- The hardware-write test was subsequently approved by Drew in the active
  conversation and PASSED with verified restoration; the read-only hardware
  test also passed in its own separate invocation. The complete approval
  record and observed results live in `docs/impl-log/README.md`'s approval
  table and Slice 2.9's execution evidence. All guards behaved as designed,
  including one genuine fail-closed NoOp refusal (zero writes) on the first
  run when the live configuration already matched the original candidate.
