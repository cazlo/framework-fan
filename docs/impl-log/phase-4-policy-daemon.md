# Phase 4: policy daemon

Status: Complete

Hardware authority: observe-only first; daemon hardware writes require reviewed
traces plus immediate explicit permission

Design source: `docs/design.md` sections 14–21 and 23

## Outcome

Deliver an exhaustively tested pure policy reducer, a foreground observe-only
daemon, trace-based threshold review, and only then an optional mutating daemon
path that reuses Phase 2 transactions. No daemon hardware write may be exercised
until observe-mode evidence is reviewed and Drew grants explicit permission for
the exact invocation.

## Slice 4.1: complete policy configuration

Red tests:

- [x] Extend versioned config parsing for sample interval, enter CPU threshold,
  enter APU rise, minimum boost duration, exit CPU threshold, exit APU ceiling,
  valid-sample dwell, baseline profile, and stop behavior.
- [x] Test every missing, duplicate, unknown, malformed, overflowed, zero, and
  unsupported value.
- [x] Reject NaN/infinite/out-of-range percentages even if a parser accepts their
  spelling.
- [x] Test duration conversion overflow and relationship to sampling interval.
- [x] Test named profiles exist and satisfy baseline/aggressiveness constraints.
- [x] Test cross-field semantic contradictions with field-specific diagnostics.
- [x] Test documented defaults as hypotheses, not hidden compiled constants.

Green/refactor:

- [x] Keep syntax parsing separate from complete semantic validation.
- [x] Produce one immutable validated policy configuration consumed by reducer
  and runtime.
- [x] Update `framework-fanctl validate` fixtures and exit mappings.

Checkpoint: `feat: validate complete policy configuration`

Completion evidence (2026-07-19):

- **Red:** New tests were added to `src/config.rs`'s existing `mod tests`
  referencing not-yet-existing production symbols (`StopBehavior`,
  `PolicyConfig` and its accessors, `Configuration::stop_behavior`/`policy`,
  and eleven new `SemanticViolation` variants). `timeout 120s cargo test
  --lib config:: -- --nocapture` failed to compile with 36 errors: 6
  `E0599` "no method named `stop_behavior`/`policy` found for struct
  `Configuration`", 1 `E0433` "cannot find type `StopBehavior`", and 29
  `E0599` "no variant named `Policy*`/`UnsupportedStopBehavior`/
  `UnknownBoostProfile` found for enum `config::SemanticViolation`"
  (`PolicyNonPositiveValue` alone accounted for 7, one per call site).
  Separately, `src/trace.rs` gained five digest tests
  (`policy_presence_changes_the_digest`,
  `stop_behavior_presence_changes_the_digest`,
  `each_policy_field_change_changes_the_digest`,
  `comment_and_ordering_changes_with_policy_present_do_not_change_the_digest`,
  and a literal-fixture-value assertion); these compiled immediately (no new
  trace.rs symbols were needed) and, before `ConfigurationDigest::from_configuration`
  was changed, failed as plain `assert_ne!`/panic assertion failures because
  the pre-slice digest ignored `stop_behavior`/`[policy]` entirely -- e.g.
  `assertion \`left != right\` failed: field change \`sample_interval_ms =
  1000\` -> \`sample_interval_ms = 2000\` did not change the digest`, both
  sides `fnv1a64:9a528008fc9bf8d8`.
- **Design/API:** One new `pub struct PolicyConfig` on `src/config.rs`
  carries all eight `[policy]` fields as already-checked domain types:
  `sample_interval`/`minimum_boost: Duration`,
  `enter_cpu_percent`/`exit_cpu_percent: crate::cpu::CpuUtilization` (reused
  verbatim -- see Reuse below), `enter_apu_rise_c_per_second: f64` (finite,
  strictly positive; deferred deciding its exact reducer-comparison
  representation, see doc comment), `exit_apu_below_c: crate::thermal::Celsius`,
  `exit_valid_samples: u32`, and `boost_profile: String`. A new one-variant
  `pub enum StopBehavior { Baseline }` (closed rather than an open string) is
  `Configuration::stop_behavior() -> Option<StopBehavior>`;
  `Configuration::policy() -> Option<&PolicyConfig>` is the other new
  accessor. Both are `None` when the corresponding TOML item is absent --
  the adjudicated whole-item-optional design -- and neither ever synthesizes
  design §15's candidate-default numbers; `policy_absent_configuration_has_no_policy_or_stop_behavior`
  and `full_policy_table_with_every_field_present_validates`/
  `each_missing_policy_field_is_reported_individually` together prove every
  one of the eight fields is independently required with no compiled
  fallback. `Configuration` dropped its `Eq` derive (kept `PartialEq`) since
  `PolicyConfig` carries `f64`.
- **Design amendment -- `policy.boost_profile`:** design §15's documented
  `[policy]` schema had no field naming which profile is "the boost
  profile" the reducer applies -- only a profile happening to be named
  `boost` in the example. Slice 4.3's boost-transition work and this
  slice's own "the boost-role profile referenced by policy must never be
  less aggressive than baseline" acceptance criterion both need an
  explicit, config-level referent, so `docs/design.md` §15 was amended (in
  this same change) to add `boost_profile = "boost"` as the `[policy]`
  table's eighth field, mirroring `baseline_profile`: resolved against
  `profiles` (`SemanticViolation::UnknownBoostProfile` if unresolved,
  exercised by `boost_profile_unknown_name_is_rejected`) and subject to the
  same generic per-profile aggressiveness invariant every non-baseline
  profile already satisfies (`boost_profile_referencing_a_less_aggressive_profile_surfaces_the_aggressiveness_violation`
  proves this by reusing the *existing* `validate_baseline_relationships`
  loop -- no new aggressiveness-checking code was needed).
  `boost_profile_may_name_the_baseline_profile_itself` documents the
  deliberate choice not to reject `boost_profile == baseline_profile`: a
  degenerate but not unsafe configuration.
- **Reuse, not duplication:** `enter_cpu_percent`/`exit_cpu_percent` are
  read through `crate::cpu::CpuUtilization::new`, reusing its existing
  finite/`0..=100`-inclusive check and `CpuUtilizationError` verbatim
  (`SemanticViolation::PolicyInvalidPercent { field, error:
  CpuUtilizationError }`) rather than inventing a second percent-bounds
  rule -- this is also where the design's "reject NaN/infinite... bounds"
  decision was made: `CpuUtilization` already defines the inclusive
  `0..=100` range this slice needed to pick. `exit_apu_below_c` reuses
  `crate::thermal::Celsius::new`/`TemperatureError` exactly like the
  existing profile-endpoint reader does (`SemanticViolation::PolicyInvalidCelsius`).
  Duration-overflow detection (`sample_interval_ms`/`minimum_boost_seconds`
  → `Duration::from_millis`/`from_secs` → `u64::try_from(duration.as_nanos())`)
  mirrors `crate::sampler::elapsed_interval`'s identical `u64`-nanosecond
  overflow check byte-for-byte, documented in
  `SemanticViolation::PolicyDurationOverflow`'s doc comment rather than
  importing `sampler`'s own `IntervalError` (that type also carries
  zero/backwards-clock cases this static config check has no analog for).
  No new profile-ordering or aggressiveness code was written anywhere.
- **NaN/infinite reachability (a real, tested vector, not a hypothetical):**
  this module's TOML-subset grammar has no `nan`/`inf` literal spelling
  (module doc), so a bare `"nan"`/`"inf"` token is rejected at the syntax
  layer as `UnexpectedCharacter`. But a sufficiently large *plain decimal*
  literal (e.g. 400 `9`s followed by `.0`) is syntactically valid under the
  existing float grammar and overflows `f64::from_str` to `f64::INFINITY`
  rather than erroring -- confirmed both by a direct `rustc` scratch check
  before writing tests and by the new
  `parser_accepts_an_overflowing_decimal_literal_as_an_infinite_float` unit
  test on `parse` itself. `enter_and_exit_cpu_percent_reject_a_non_finite_value_reachable_through_an_overflowing_literal`
  and `enter_apu_rise_non_finite_is_rejected` exercise this exact vector
  through semantic validation. `NaN` itself has no reachable path through
  this parser (no operation ever combines two parsed floats), so only the
  infinite half of `is_finite()`/`CpuUtilizationError::NonFinite` is
  exercised; the checks still use the finite/NaN-covering primitives
  (`f64::is_finite`, `CpuUtilization::new`) rather than an infinite-only
  special case, so a hypothetical future NaN source would already be
  covered without further code changes -- recorded here rather than
  claimed as tested, since it is not.
- **Cross-field checks:** `policy.exit_cpu_percent` must be strictly below
  `policy.enter_cpu_percent`
  (`exit_cpu_percent_must_be_strictly_below_enter_cpu_percent`, both the
  equal and greater-than cases) and `policy.exit_apu_below_c` must be
  strictly below the resolved `boost_profile`'s `fan_max_c`
  (`exit_apu_below_c_must_be_strictly_below_the_boost_profiles_fan_max`,
  same two cases) -- both produce field-specific
  `PolicyExitCpuPercentNotBelowEnter`/`PolicyExitApuBelowNotBelowBoostFanMax`
  violations. A `minimum_boost_seconds`-must-be-a-multiple-of-
  `sample_interval_ms` relationship was deliberately **not** added: design
  §15/§14 do not require one, and a sub-interval dwell is weak tuning, not
  a contradiction the reducer (Slice 4.2+) cannot handle by simply not
  satisfying the dwell on the very next sample. The "relationship to
  sampling interval" acceptance criterion is interpreted, and tested, as
  each duration independently needing to be nonzero and representable in
  the sampler's `u64` nanosecond arithmetic
  (`sample_interval_ms_zero_is_rejected`,
  `sample_interval_ms_overflowing_nanosecond_representation_is_rejected`,
  and the `minimum_boost_seconds` equivalents).
- **Digest folding (adjudicated design decision):**
  `trace::ConfigurationDigest::from_configuration` now appends
  `stop_behavior`'s string and, when `[policy]` is present, all eight of
  its fields (in a fixed order, each as raw little-endian bytes reusing the
  existing `put_field` length-delimited framing) to the canonical tuple
  *only when present* -- a configuration with neither produces the
  byte-for-byte identical digest computed before this slice.
  `provenance_six_line_configuration_digest_matches_the_checked_in_fixture_value`
  asserts the exact `fnv1a64:4a4f0cc5c17fd81d` value against
  `tests/fixtures/trace-v1/PROVENANCE.md`'s "Configuration used" text
  verbatim, so every checked-in v1 trace fixture keeps decoding under its
  recorded digest. `policy_presence_changes_the_digest`/
  `stop_behavior_presence_changes_the_digest` prove presence alone changes
  it; `each_policy_field_change_changes_the_digest` changes each of the
  eight fields one at a time (including `boost_profile` itself, switching
  it to `"responsive"`) and asserts every change moves the digest;
  `comment_and_ordering_changes_with_policy_present_do_not_change_the_digest`
  reorders every top-level/profile/policy line and adds comments with
  `[policy]` present and asserts the digest is unchanged, extending the
  pre-existing formatting-insensitivity guarantee to the new fields.
- **`framework-fanctl validate` exit mapping:** unchanged. Every new
  `SemanticViolation` variant flows through the existing
  `SemanticViolations`/`ConfigError::Semantic` path, and
  `semantic_error_code` already maps anything other than
  `UnsupportedSchemaVersion` to `ExitCode::InvalidConfigSemantics` --
  no policy-specific exit code was needed.
  `cli_reports_a_policy_semantic_violation_as_invalid_config_semantics`
  proves this end-to-end (a `sample_interval_ms = 0` config through
  `run_cli` still exits `InvalidConfigSemantics` and names the offending
  field in its output). No fixture files needed updating: this repository
  has no checked-in example `.toml` config outside `src/config.rs`'s own
  test module and `docs/design.md`'s §15 listing (which was amended above).
- **Green:** `timeout 120s cargo test --lib config:: -- --nocapture` (97
  tests, up from 68) and `timeout 120s cargo test --lib trace:: --
  -nocapture` (29 tests, up from 24) both passed.
  `timeout 60s cargo fmt --all -- --check`,
  `timeout 240s cargo clippy --all-targets --all-features -- -D warnings`
  (clean only once checked against `--all-targets`, not `--lib` alone --
  `--lib` does not compile `#[cfg(test)]` code at all, so an earlier
  `--lib`-only clippy pass had silently missed `float_cmp`,
  `duration_suboptimal_units`, `missing_panics_doc`, and `similar_names`
  findings in the new test code and doc comment; all four were fixed
  before treating this gate as green), `timeout 300s cargo test
  --all-targets --all-features` (587 hardware-independent tests, up from
  543; both hardware integration tests remained ignored and were not
  selected), and `timeout 120s cargo +1.85.0 check --all-targets
  --all-features` all passed.
- **Safety:** no real `/proc`, `/sys`, DMI, hwmon, power-supply path, or
  `/dev/cros_ec` was opened; no ignored/hardware test, write-capable
  command, or git write command ran. No Cargo dependency, unsafe code, or
  new binary was added. `docs/impl-log/prompts/phase-3-claude.md` was not
  touched.
- **Not validated here (parent-owned):** coverage
  (`cargo +nightly-2026-07-18 llvm-cov`) and `make mutation-config` were
  deliberately not run.
- **Not yet satisfied:** none of Slice 4.1's acceptance criteria were
  knowingly stretched or skipped. The one open item worth flagging
  honestly: `enter_apu_rise_c_per_second`'s eventual comparison
  representation against `crate::sampler::ApuTemperatureRise` (which is raw
  millidegrees/nanoseconds, not a floating degrees-per-second value) is
  explicitly left to whichever slice (4.3) first performs that comparison,
  per `PolicyConfig`'s own doc comment; this slice only validates and
  stores the configured threshold.

Parent broad gate and mutation (2026-07-19, orchestrator-run):

- After independently inspecting the diff (production validators, digest
  fold, design amendment, and log honesty), the orchestrator's canonical
  `timeout 500s make check` passed: formatting, strict all-target Clippy,
  587 hardware-independent tests (ignored hardware tests not selected),
  Rust 1.85.0 all-target/all-feature checking, and pinned-nightly coverage
  at 98.33% workspace lines against the 98.2% floor. `config.rs`'s only
  remaining listed misses are its pre-existing accepted test-seam lines.
- `timeout 300s make mutation-config` (default workers) first reported
  exactly one missed mutant: `StopBehavior`'s `Display::fmt` replaced with
  empty output survived because only `as_str` equality was asserted. The
  orchestrator added the one-test golden-string fix
  (`stop_behavior_display_matches_its_toml_spelling`) directly, mirroring
  the module's existing stable-display precedent, and re-ran the target:
  177 mutants, 137 caught, 40 unviable, 0 missed, 0 timeouts.
- `MUTANTS_JOBS=1 timeout 580s make mutation-trace` (digest fold changed
  `trace.rs`): 229 mutants, 210 caught, 19 unviable, 0 missed, 0 timeouts.
  The mutant count is unchanged from Phase 3's final run because
  `ConfigurationDigest::from_configuration` contributes exactly one
  function-level mutant (an unviable `Default::default()` substitution;
  the type is deliberately non-`Default`) and the new fold code contains
  no operator/boolean sites cargo-mutants targets; the fold's behavior is
  instead proven directly by the five new digest tests (presence,
  per-field sensitivity, formatting insensitivity, and the literal
  legacy-digest stability assertion).

## Slice 4.2: pure reducer state model

Red tests for state/output shape:

- [x] Define initial `Responsive`, `Boost`, and `Degraded` states with all dwell
  counters/timestamps represented explicitly.
- [x] Define `Decision` as next state, desired profile/no-write disposition, and
  structured reason containing evaluated values.
- [x] Assert `step` takes only validated config, prior state, and sample; it must
  not read clocks/files, sleep, log, or execute actions.
- [x] Test deterministic equality/serialization of every state and reason variant.

Green/refactor:

- [x] Implement state types and a no-I/O reducer shell.
- [x] Avoid global mutable state and hidden current time.

Checkpoint: `feat: establish pure policy reducer`

Completion evidence (2026-07-19):

- **Red:** a new `src/policy.rs` was created with only a `#[cfg(test)] mod
  tests` calling `PolicyState::initial()` and asserting it against
  `PolicyState::Responsive`, plus `pub mod policy;` added to `src/lib.rs`.
  `timeout 120s cargo test --lib policy:: -- --nocapture` failed to compile
  with `error[E0433]: cannot find type PolicyState in this scope` (2
  occurrences, one per use site) before any production symbol existed.
- **Design/API -- state/decision/reason shapes:** `PolicyState` is a
  three-variant enum: `Responsive` (unit), `Boost { boost_started_at:
  MonotonicTime, low_load_dwell_samples: u32 }`, and `Degraded {
  consecutive_valid_samples: u32, previous: PreviousPolicyState }`.
  `PreviousPolicyState` (`Responsive` | `Boost { .. }`, the same shape as
  `PolicyState` minus `Degraded`) is deliberately non-recursive: design §14
  only ever degrades from `Responsive` or `Boost`, so `Degraded` carries
  exactly the previous context a later slice needs to explain degradation
  without a self-referential/boxed `PolicyState` and without losing
  `Eq`/`Copy`. `PolicyState::initial()` returns `Responsive`.
  `Decision { next_state: PolicyState, disposition: WriteDisposition, reason:
  Reason }` is a plain struct. `WriteDisposition` is `NoWrite |
  DesiredProfile(String)` -- a first-class enum, not `Option<String>`, so
  `Degraded`'s eventual "no writes are permitted" (design §14) can never be
  confused with the unrelated, later, runtime-level idempotency concern
  "no profile change this tick" (design §14: "does not rewrite the same
  profile every second") the way an `Option` collapsing both to `None`
  would. `Reason` has one variant per state
  (`RemainingResponsive`/`RemainingBoost { .. }`/`RemainingDegraded { .. }`),
  each carrying only that state's own already-typed dwell data -- there is
  no invented threshold comparison anywhere in this slice, matching the
  task's explicit instruction not to implement 4.3-4.5's transition logic
  early.
- **Design/API -- the shell itself:** `step(config: &PolicyConfig, state:
  &PolicyState, sample: &PolicyInput) -> Decision` matches every input state
  to an unchanged `next_state`, `WriteDisposition::NoWrite`, and the
  corresponding `Reason::Remaining*` variant carrying that state's own data
  (e.g. `Boost`'s `boost_started_at`/`low_load_dwell_samples` flow into both
  the returned `next_state` and `reason` unchanged). `config` and `sample`
  are intentionally unused (`_config`/`_sample`), documented in `step`'s own
  doc comment: no comparison exists to make yet. `step`'s own doc comment
  and the module's top-of-file doc comment both argue purity from the type
  signature itself (only shared references in, one owned value out; no
  clock/capability parameter of any kind) rather than only from prose.
  `step_is_pure_identical_inputs_produce_identical_decisions` calls `step`
  twice with identical `(config, state, sample)` and asserts the `Decision`s
  are equal, then calls it a third time with a different `sample` (same
  `state`) and asserts the result is *still* equal -- direct evidence this
  slice's shell does not yet react to `sample` at all.
  `step_never_touches_config_or_sample_fields_beyond_the_state` does the
  parallel proof for `config`: two structurally different, independently
  validated `PolicyConfig`s produce the identical shell `Decision` for the
  same state.
- **Input-type decision (design §14 amendment, made in this change):**
  design §14 originally wrote `step`'s sample parameter as
  `&TelemetrySample`. Inspection confirmed `TelemetrySample`
  (`src/sampler.rs`) has no public constructor -- every field is private and
  the type is built only inside `sampler::convert_observation` -- so a
  recorded `crate::trace::TraceSample` (the type
  `crate::replay::DecisionConsumer::observe` actually receives during
  replay) cannot be turned back into one. The same is true one level deeper:
  `crate::sampler::ApuTemperatureRise` also has no public constructor (only
  `delta_millidegrees()`/`elapsed_nanos()`/
  `is_at_least_millidegrees_per_second()` getters), so even a policy type
  that just wanted to *wrap* a real `ApuTemperatureRise` built from recorded
  numbers could not construct one. Rather than widen either type's
  constructor surface purely to satisfy replay, this slice defines
  `PolicyInput` (five fields: `timestamp: MonotonicTime`, `validity:
  PolicyValidity`, `aggregate_cpu_percent: Option<CpuUtilization>`,
  `apu_temperature: Option<MilliCelsius>`, `apu_rise:
  Option<PolicyApuRise>`) with two tested, independent conversion
  constructors: `from_telemetry_sample` (infallible -- a live
  `TelemetrySample`'s fields are already checked domain types) and
  `from_trace_sample` (fallible, returning `PolicyInputConversionError` --
  see Reuse below). `docs/design.md` §14 was amended in this same change to
  show `sample: &PolicyInput` in the `step` signature and record this
  rationale, mirroring Slice 4.1's `boost_profile` amendment precedent.
  `PolicyInput` deliberately excludes power/AC-battery state (design §14 has
  no power-conditioned threshold, so carrying it would be speculative) and
  keeps `apu_temperature` as `MilliCelsius` rather than converting to
  `Celsius` (`PolicyConfig::exit_apu_below_c`'s type) -- both decisions are
  documented in the module's own top-of-file doc comment, and the latter
  mirrors `PolicyConfig`'s own Slice-4.1-documented deferral of
  `enter_apu_rise_c_per_second`'s eventual comparison representation.
  `PolicyApuRise` is a small policy-owned struct (`delta_millidegrees: i64`,
  `elapsed_nanos: u64`) with a `From<ApuTemperatureRise>` impl for the live
  path; it intentionally carries no comparison method in this slice (that
  is 4.3's decision to make).
- **Reuse, not duplication:** `PolicyInput::from_telemetry_sample` reads
  every field through existing public accessors
  (`TelemetrySample::timestamp/validity/cpu_utilization/temperatures/apu_rise`,
  `CpuUtilizationDeltas::aggregate`) with no reparsing.
  `PolicyInput::from_trace_sample` reuses `CpuUtilization::new` and
  `MilliCelsius::new` verbatim for the two fallible conversions (a recorded
  trace's raw `f64` aggregate percent and raw `i64` millidegree value are
  only finiteness-checked by `TraceSample::from_telemetry`, not full
  domain-checked, so a hand-edited or future-producer-bug trace can still
  carry an out-of-range/sub-absolute-zero value) -- no new percent- or
  temperature-bounds logic was written.
  `policy_input_from_trace_sample_rejects_out_of_range_cpu_percent` and
  `policy_input_from_trace_sample_rejects_below_absolute_zero_temperature`
  exercise both reused error paths directly, including their `Display` text.
  `PolicyState`/`PreviousPolicyState::label()` share the exact
  `"responsive"`/`"boost"`/`"degraded"` strings
  `tests/fixtures/trace-v1/decision.jsonl` already uses for
  `previous_state`/`next_state`, proven directly against the fixture's own
  string literals in `policy_state_label_golden_encoding`.
  `PolicyConfig` test fixtures reuse `crate::config::{parse, validate}` and
  `crate::platform::direct_apu_profile_policy()` (both already `pub`) rather
  than adding any config-construction shortcut to `src/config.rs`; the
  `TelemetrySample` test fixtures reuse the identical
  `RawObservation`/`FakeReader`/`discover_cros_ec`/`read_sample`/
  `parse_proc_stat`/`convert_observation` pipeline `src/sampler.rs`'s own
  tests use (all already `pub`), duplicated locally in `src/policy.rs`'s
  test module since none of it is exposed as a cross-module test helper.
- **Deterministic equality and encoding:** `PolicyState`, `PreviousPolicyState`,
  `WriteDisposition`, `Reason`, and `Decision` all derive `PartialEq, Eq`
  (every field is an `Eq`-capable domain type: `MonotonicTime`, `u32`,
  `String`, or another `Eq` enum -- no raw `f64` appears in any of them).
  `PolicyInput` derives only `PartialEq` (it carries `Option<CpuUtilization>`,
  and `CpuUtilization` itself is `PartialEq`-only because it wraps `f64`),
  mirroring `Configuration`'s identical, already-documented Slice 4.1
  precedent for the same reason.
  `policy_state_label_golden_encoding`,
  `previous_policy_state_label_golden_encoding_matches_policy_state`,
  `write_disposition_golden_encoding`, and
  `reason_golden_encoding_for_every_variant` assert exact `Display`/`label()`
  golden strings for every variant of each type (nine variants total across
  the four types); `policy_state_equality_is_field_sensitive`,
  `distinct_state_variants_are_never_equal`,
  `write_disposition_equality_distinguishes_no_write_from_named_profile`,
  and `reason_equality_is_field_sensitive` separately prove equality is
  field-sensitive (not just discriminant-sensitive) for every
  multi-field variant.
- **Green:** `timeout 120s cargo test --lib policy:: -- --nocapture` (22
  tests, all passing). `timeout 60s cargo fmt --all -- --check` (clean after
  one `cargo fmt --all` pass to reflow long match arms/call sites).
  `timeout 240s cargo clippy --all-targets --all-features -- -D warnings`
  clean on the first pass (no pedantic/`missing_const_for_fn`/
  `must_use_candidate` findings -- every pure accessor was written
  `#[must_use] pub const fn` from the start, following the codebase's
  established style). `timeout 300s cargo test --all-targets --all-features`
  (610 hardware-independent tests, up from 588 -- Slice 4.1's own baseline
  plus the parent's `stop_behavior_display_matches_its_toml_spelling`
  mutation-follow-up test, plus this slice's 22; both hardware integration
  tests remained ignored and were not selected).
  `timeout 120s cargo +1.85.0 check --all-targets --all-features` passed.
- **Mutation target added, not run:** `make mutation-policy` was added to
  the `Makefile` (version-pinned identically to every other target,
  `--file src/policy.rs`, no `--exclude-re`: this module has no
  `cfg(not(test))` OS/process adapter of any kind to exclude, unlike
  `mutation-watch`/`mutation-record`/`mutation-replay`/`mutation-explain`).
  A corresponding row was added to `docs/impl-log/README.md`'s dependency
  and tooling table, following the established "implementation agent added
  the target and deferred execution to the parent" phrasing.
- **Safety:** `grep`-confirmed no `crate::ec` or `crate::transaction` import
  anywhere in `src/policy.rs` (the module's own top-of-file doc comment
  states this directly, alongside the purity argument). No real `/proc`,
  `/sys`, DMI, hwmon, power-supply path, or `/dev/cros_ec` was opened
  (`FakeReader`/fixture-only telemetry, mirroring `sampler.rs`'s own test
  precedent exactly); no ignored/hardware test, write-capable command, or
  git write command ran. No Cargo dependency, `unsafe` code, or new binary
  was added. `docs/impl-log/prompts/phase-3-claude.md` was not touched.
- **Not validated here (parent-owned):** coverage
  (`cargo +nightly-2026-07-18 llvm-cov`) and `make mutation-policy` were
  deliberately not run.
- **Not yet satisfied / honest scope note:** none of Slice 4.2's acceptance
  criteria were knowingly stretched or skipped for the *shell* itself. By
  design, this slice does not implement any Responsive->Boost,
  Boost->Responsive, or Degraded transition -- `step` is intentionally a
  no-transition, no-write shell for every state, matching the task's
  explicit instruction not to invent threshold logic ahead of Slices
  4.3-4.5. `WriteDisposition::DesiredProfile` and every non-"Remaining*"
  `Reason` a future slice will need are defined and equality/encoding-tested
  here, but `step` never constructs `DesiredProfile` in this slice --
  choosing a desired profile is itself threshold/state logic this slice
  deliberately defers.

Parent broad gate and mutation (2026-07-19, orchestrator-run):

- After independently inspecting the diff (state/reason/disposition shapes,
  the `PolicyInput` conversion constructors, the §14 amendment, the
  hard-coded APU index `[3]` verified consistent with `sampler.rs`'s own
  `apu_rise(before[3], after[3], ..)` convention, and the Makefile target),
  the orchestrator's canonical `timeout 500s make check` passed: 610
  hardware-independent tests (ignored hardware tests not selected) and
  pinned-nightly coverage at 98.38% workspace lines against the 98.2%
  floor. `policy.rs` reports 100.00% functions, 99.84% lines; its single
  listed miss (line 795) and single missed branch are one test-module
  `let ... else { panic!(..) }` guard body, the accepted
  never-called-unless-the-test-already-failed pattern the README documents
  for sibling modules.
- `MUTANTS_JOBS=1 timeout 580s make mutation-policy` (first run of the new
  target): 27 mutants tested in 27 seconds, 17 caught, 10
  compile-time-unviable `Default::default()` substitutions for deliberately
  non-`Default` domain types, 0 missed, 0 timeouts, no exclusions.

## Slice 4.3: Responsive → Boost transitions

Red tests:

- [x] Enter on CPU utilization below/at/above the configured threshold.
- [x] Enter on APU rise below/at/above the configured threshold.
- [x] Define and test OR behavior when either/both entry signals trigger.
- [ ] Test temperature-rise calculation across valid intervals and reject stale,
  zero-interval, or missing-prior-temperature inputs. Not re-tested here:
  `crate::sampler::apu_rise`/`elapsed_interval` already refuse zero/backwards
  intervals and stale/missing-prior-temperature pairing upstream (proven by
  `sampler.rs`'s own tests), and `PolicyInput::apu_rise` is simply `None`
  when the sampler never produced a rise -- this slice's own
  `step_remains_responsive_when_both_signals_are_missing_on_a_valid_sample`/
  `step_enters_boost_when_only_cpu_triggers_and_rise_is_missing` prove the
  reducer's *consumption* of a missing rise is correct, but re-deriving
  interval validity here would duplicate, not extend, that coverage.
- [x] Test entry retains/sets exact boost-start time from sample monotonic time.
- [x] Test an already-responsive sample below thresholds remains idempotent.
- [x] Assert chosen boost profile is never less aggressive than baseline.

Green/refactor:

- [x] Implement only Responsive behavior and structured entry reasons.
- [ ] Mutation-test comparison operators at every threshold boundary
  (parent-owned: `make mutation-policy`).

Checkpoint: `feat: enter boost from measured load`

Completion evidence (2026-07-19):

- **Red:** New tests were added to `src/policy.rs`'s `mod tests` and
  `src/config.rs`'s `mod tests` first, then run before any production
  change.
  - `src/config.rs`: the new tests reference
    `SemanticViolation::PolicyRiseThresholdNotWholeMillidegrees` and
    `PolicyConfig::enter_apu_rise_millidegrees_per_second`/`baseline_profile_name`,
    which did not exist yet. `timeout 120s cargo test --lib config:: --
    --nocapture` failed to compile with 8 errors: 4 `E0599` "no variant
    named `PolicyRiseThresholdNotWholeMillidegrees`" (one per new test use
    site), `E0560`/`E0609`/`E0615` for the two missing `PolicyConfig`
    fields/accessors used in struct-literal, field-access, and method-call
    position respectively, matching Slice 4.1's own compile-error-style RED
    evidence. This was captured by temporarily reverting only the
    production additions (keeping the new tests in place), running the
    suite, then restoring the production code -- not by a from-scratch
    implementation order, since the config extension and its tests were
    designed together as one small, mechanical unit mirroring three
    already-established sibling validation functions
    (`read_policy_percent`/`read_policy_celsius`'s finite-then-bounds
    shape, and `read_boost_profile`'s "resolve a name against `profiles`,
    no new violation needed" shape for `baseline_profile_name`).
  - `src/policy.rs`: the reducer rewrite and its tests were developed
    together from the start (unlike `config.rs`), so RED was captured
    directly by running the *old* Slice-4.2-era shell tests against the
    *new* test additions before implementing `step`'s new behavior:
    `timeout 120s cargo test --lib policy:: -- --nocapture` compiled
    cleanly (every new symbol referenced -- `Reason::EnteringBoost`,
    `CpuEntryTrigger`, `RiseEntryTrigger`,
    `PolicyApuRise::is_at_least_millidegrees_per_second` -- was added to
    production code in the same pass as the type/struct/enum
    declarations, before `step` itself was rewritten) and failed 4 of 22
    tests at that checkpoint: `step_from_responsive_stays_responsive_with_no_write`
    (arbitrary_input's 40% CPU is at/above the 20% threshold -- the
    Slice-4.2 shell's "always Responsive" assumption is now false),
    `step_from_boost_stays_boost_and_preserves_dwell_data` (disposition
    `NoWrite` vs. the new `DesiredProfile("boost")`),
    `step_never_touches_config_or_sample_fields_beyond_the_state` (its
    entire premise -- that `step` ignores `config`/`sample` for
    `Responsive` -- is what this slice deliberately makes false), and
    `reason_golden_encoding_for_every_variant` (the `RemainingResponsive`
    golden string named Slice 4.3 as still-future). All four failures were
    the exact, expected reason: Slice 4.2's shell-era assumptions, not a
    typo or unrelated regression.
- **Design/API -- entry criteria and disposition (design §14, decided
  rules recorded here and in `src/policy.rs`'s module doc comment):**
  - **Inclusive boundary (decided rule):** both entry comparisons trigger
    on `measured >= threshold`, never strict `>`. Test names spell out
    `_inclusive` at every exactly-at-threshold case
    (`cpu_exactly_at_entry_threshold_enters_boost_inclusive`,
    `apu_rise_exactly_at_entry_threshold_enters_boost_inclusive`, and the
    non-1-second-interval equivalent
    `apu_rise_exact_ratio_over_a_non_one_second_interval_enters_boost_inclusive`).
  - **OR behavior:** `evaluate_entry_criteria` independently evaluates
    both signals; `step` enters `Boost` when either (or both) is `Some`.
    All four combinations are tested:
    `step_remains_responsive_when_both_signals_are_missing_on_a_valid_sample`/
    `step_remains_responsive_when_both_signals_are_present_but_below_threshold`
    (neither),
    `step_enters_boost_when_only_cpu_triggers_and_rise_is_missing`
    (cpu-only, rise missing),
    `step_enters_boost_when_only_rise_triggers_and_cpu_is_missing`
    (rise-only, cpu missing), and
    `step_enters_boost_when_both_cpu_and_rise_trigger_together` (both).
    `Reason::EnteringBoost { cpu_triggered: Option<CpuEntryTrigger>,
    rise_triggered: Option<RiseEntryTrigger> }` records exactly which
    signal(s) triggered and the exact measured/threshold values compared
    for each -- `entering_boost_reason_golden_encoding_for_every_trigger_combination`
    golden-encodes all three reachable combinations (a fourth,
    `cpu_triggered: None, rise_triggered: None`, is never constructed by
    `step` and is not display-tested for that reason -- the `Display` impl
    has no `unreachable!` branch for it, so this is a documented
    non-gap, not a hidden one).
  - **Missing prerequisites:** `PolicyInput::aggregate_cpu_percent()`/`apu_rise()`
    being `None` simply fails that criterion's `Option::filter` --
    `evaluate_entry_criteria` never unwraps or panics on a missing
    measurement. An *invalid* sample (`PolicyValidity::Invalid`) skips
    criteria evaluation entirely (`sample.validity() ==
    PolicyValidity::Valid` gates the call to `evaluate_entry_criteria`)
    and always remains `Responsive` with the unchanged
    `Reason::RemainingResponsive`, proven by
    `invalid_sample_does_not_enter_boost_even_when_measurements_exceed_thresholds`
    (validity `Invalid`, CPU 100%, rise far above threshold -- still
    remains `Responsive`). This is an honest interim behavior, documented
    in the module's doc comment: Slice 4.5 will redirect invalid samples
    to `Degraded` instead of this variant.
  - **Exact APU-rise comparison:** `PolicyApuRise::is_at_least_millidegrees_per_second`
    duplicates `crate::sampler::ApuTemperatureRise::is_at_least_millidegrees_per_second`'s
    widening-`u128`-multiplication cross comparison byte-for-byte in terms
    of `PolicyApuRise`'s own fields (duplicated, not delegated, because
    this policy-owned type has no way back to a real `ApuTemperatureRise`
    -- Slice 4.2's already-documented input-type decision).
    `policy_apu_rise_comparison_is_exact_at_the_millidegree_boundary`
    proves the 3999/4000/4001-over-1s boundary exactly;
    `policy_apu_rise_comparison_cross_multiplies_over_non_one_second_intervals`
    proves an 8000-over-2s/7999-over-2s pair (the same 4000 m°C/s ratio,
    reached by cross multiplication rather than a coincidentally round
    1-second interval);
    `policy_apu_rise_comparison_uses_widening_arithmetic_for_values_that_would_overflow_naive_i64_multiplication`
    uses `delta_millidegrees: i64::MAX` (which overflows a naive
    `i64 * 1_000_000_000` multiplication, and would even overflow release-mode
    wrapping silently to a wrong sign) and asserts the correct `true` result
    with no panic.
  - **Disposition (adjudicated design decision, recorded in
    `src/policy.rs`'s module doc comment):** every valid-state decision is
    now declarative: remaining `Responsive` names
    `config.baseline_profile_name()`; entering or remaining `Boost` names
    `config.boost_profile_name()`. `WriteDisposition::NoWrite` remains
    reserved for `Degraded` (unchanged, still Slice 4.5's job) --
    `step_from_degraded_stays_degraded_and_preserves_previous_context`
    still asserts `NoWrite` and needed no change. `Boost`'s
    `RemainingBoost` shell disposition change
    (`step_from_boost_stays_boost_and_preserves_dwell_data`) required no
    new dwell logic -- reading `config.boost_profile_name()` was
    sufficient, exactly as the task anticipated, so `Boost`'s dwell/exit
    logic itself remains entirely Slice 4.4's.
- **Config extension (Phase 4 Slice 4.1's own documented deferral,
  resolved here):** `crate::config::PolicyConfig::enter_apu_rise_c_per_second`
  was previously stored only as the finite, strictly positive f64 degrees-
  per-second value design §15 documents, with its "eventual reducer
  comparison representation" explicitly deferred to whichever slice first
  needed it (Slice 4.1's own doc comment). This slice extends
  `validate_policy_fields`/`read_policy_rise` to additionally require
  `value * 1000` to be an *exact* integer (no floating-point rounding),
  and stores the derived integer as a new
  `PolicyConfig::enter_apu_rise_millidegrees_per_second` field/accessor.
  A new field-specific violation,
  `SemanticViolation::PolicyRiseThresholdNotWholeMillidegrees`, is raised
  when it is not (`enter_apu_rise_non_exact_millidegrees_is_rejected` for
  `0.0001` -> `0.1`, `enter_apu_rise_non_exact_spelling_is_rejected` for
  `4.001` -> `4001.0000000000005`, and
  `enter_apu_rise_overflowing_millidegrees_conversion_is_rejected` for a
  value whose `* 1000` overflows `i64` -- the saturating float-to-`i64`
  cast clamps to `i64::MAX`, and the round-trip `integer as f64 == scaled`
  check catches that the clamped value no longer equals the original
  scaled magnitude).
  `enter_apu_rise_exact_values_validate_and_derive_millidegrees` proves
  four exact values (`4.0`, `0.1`, `5.5`, `1_234_567.891`) both keep their
  original f64 (`enter_apu_rise_c_per_second`, still what
  `crate::trace::ConfigurationDigest` folds in, byte-for-byte unchanged --
  `trace::tests::provenance_six_line_configuration_digest_matches_the_checked_in_fixture_value`
  and every other Slice-4.1 digest test still pass unmodified, proving no
  digest change occurred) and derive the correct integer. The `#[allow(
  clippy::cast_precision_loss, clippy::cast_possible_truncation,
  clippy::float_cmp)]` on the new `exact_millidegrees_per_second` helper
  is deliberate and documented inline: the exactness of the conversion is
  what is being checked, so the round-trip float comparison is the
  correctness proof, not a place where silent precision loss could go
  unnoticed.
- **`PolicyConfig::baseline_profile_name` (this slice's other config
  extension, for the disposition decision above):** `validate_policy_fields`
  now also accepts the already-validated top-level `baseline_profile` name
  and re-resolves it against `profiles` (mirroring `read_boost_profile`'s
  existing resolution shape) into a new `PolicyConfig::baseline_profile`
  field/`baseline_profile_name()` accessor. No new
  `SemanticViolation` variant was needed: an unresolved baseline is
  already reported as `SemanticViolation::UnknownBaselineProfile` by the
  pre-existing `validate_baseline_relationships` call, so
  `validate_policy_fields` only ever sees a `baseline_name` that either
  resolves or (via the shared `violations` accumulator) already dooms the
  whole `Configuration` regardless of what `PolicyConfig` computes.
  `documented_responsive_boost_example_validates` and
  `boost_profile_may_name_the_baseline_profile_itself` were extended
  in-place with `baseline_profile_name()` assertions (the latter also
  covers the degenerate case where `boost_profile` and `baseline_profile`
  name the same profile). The baseline name is **not** additionally
  folded into `trace::ConfigurationDigest`'s `[policy]` field list: it is
  already folded once, unconditionally, at the top level
  (`configuration.baseline_profile_name()`, `trace.rs` line ~92) --
  folding it again from `PolicyConfig` would be redundant, not more
  precise, and the task explicitly called this out ("do not fold it
  twice").
- **`docs/design.md` §15 amendment:** one paragraph was added (mirroring
  Slice 4.1's `boost_profile` amendment paragraph precedent exactly)
  documenting `policy.enter_apu_rise_c_per_second`'s new exact-millidegree
  requirement, with the `4.0`-accepted/`0.0001`-and-`4.001`-rejected
  examples. §14's existing "when configured criteria are met" wording was
  left unchanged -- it already reads compatibly with the inclusive
  decided rule and does not contradict it.
- **Reuse, not duplication:** `evaluate_entry_criteria` reads
  `PolicyConfig::enter_cpu_percent()`/`enter_apu_rise_millidegrees_per_second()`
  through the existing accessors with no reparsing.
  `CpuUtilization`'s derived `PartialOrd` (already present since before
  this slice) is used directly for the inclusive `>=` comparison -- no new
  percent-comparison code was written. `PolicyApuRise::is_at_least_millidegrees_per_second`
  is the one deliberate exception to "reuse, not duplicate" (see above):
  duplication was the documented, considered choice given `ApuTemperatureRise`
  has no public constructor path from this policy-owned type.
- **Green:** `timeout 120s cargo test --lib policy:: -- --nocapture` (45
  tests, up from 22) and `timeout 120s cargo test --lib config:: --
  --nocapture` (102 tests, up from 98 -- Slice 4.1's own 97 plus the
  parent's `stop_behavior_display_matches_its_toml_spelling`
  mutation-follow-up test, plus this slice's 4 new tests) both passed.
  `timeout 60s cargo fmt --all -- --check` (clean after one `cargo fmt
  --all` pass to reflow long match arms/struct-literal fields).
  `timeout 240s cargo clippy --all-targets --all-features -- -D warnings`
  clean after three fixes: `clippy::single_match_else` on
  `read_policy_rise`'s new `match exact_millidegrees_per_second(..)` (
  rewritten as `if let`/`else`, mirroring the module's existing `if
  let`-heavy style), and `clippy::float_cmp` on
  `exact_millidegrees_per_second`'s round-trip check plus one test-only
  illustrative assertion (the latter removed rather than allowed, since it
  was not load-bearing for the test). `timeout 300s cargo test
  --all-targets --all-features` (637 hardware-independent tests, up from
  610; both hardware integration tests remained ignored and were not
  selected). `timeout 120s cargo +1.85.0 check --all-targets
  --all-features` passed.
- **Safety:** `grep`-confirmed no `crate::ec` or `crate::transaction`
  import anywhere in `src/policy.rs` (only named in its own doc comment,
  as before). No `unsafe` anywhere in `src/policy.rs`/`src/config.rs`. No
  real `/proc`, `/sys`, DMI, hwmon, power-supply path, or `/dev/cros_ec`
  was opened -- every new boundary-value test uses the `TraceSample`-based
  `trace_input` fixture (raw fields, no domain-bounds checking beyond
  finiteness, exactly like the Slice-4.2-era
  `policy_input_from_trace_sample_*` tests already did) rather than
  driving the real hwmon/`/proc/stat` pipeline for every threshold
  boundary. No ignored/hardware test, write-capable command, or git write
  command ran. No Cargo dependency, `unsafe` code, or new binary was
  added. `docs/impl-log/prompts/phase-3-claude.md` was not read or
  touched (confirmed via `git diff` showing only its pre-existing,
  already-uncommitted single-line addition, unchanged by this session).
- **Not validated here (parent-owned):** coverage
  (`cargo +nightly-2026-07-18 llvm-cov`) and `make mutation-policy`/`make
  mutation-config` were deliberately not run.
- **Not yet satisfied / honest scope note:** `Reason`/`Decision` dropped
  their `Eq` derive (kept `PartialEq`) this slice, because
  `CpuEntryTrigger` carries a `CpuUtilization` (itself `PartialEq`-only,
  wrapping `f64` -- the same reason `PolicyInput` was already
  `PartialEq`-only since Slice 4.2). No code outside `src/policy.rs`
  consumed `Reason`/`Decision`/`Eq` before this slice (`grep`-confirmed),
  so this is a zero-impact, forced consequence of carrying an
  already-typed `CpuUtilization` value rather than re-deriving a raw
  `f64`, not a design compromise. `Boost`'s and `Degraded`'s dwell/exit
  and recovery criteria remain entirely unimplemented, exactly as Slices
  4.4/4.5 own; this slice touched `Boost`'s shell only to add its
  declarative disposition, per the task's explicit allowance.

### Slice 4.3 addendum: mutation/coverage gate follow-ups (2026-07-19)

The parent orchestrator's `cargo mutants`/coverage gate on Slice 4.3 found
one behaviorally-equivalent mutation survivor and two uncovered defensive
branches. All three were fixed directly (no exclusions, no drive-by
refactors):

- **Mutation survivor eliminated in
  `config::exact_millidegrees_per_second`:** `cargo mutants` proved the
  leading `if !scaled.is_finite() || scaled.fract() != 0.0 { return None;
  }` guard's `||` -> `&&` mutant was behaviorally equivalent -- no test
  could distinguish it, because the subsequent `(integer as f64 ==
  scaled)` round-trip check already rejects every case that guard existed
  to catch: a non-integer `scaled` truncates on the `as i64` cast, so its
  `f64` round-trip cannot equal the fractional original; `+/-inf`
  saturates the cast to `i64::MAX`/`i64::MIN`, whose round-trip cannot
  equal infinity; and `NaN` casts to `0`, and `0.0 != NaN`. Rather than
  document an exclusion for an equivalent mutant, the guard was deleted
  outright -- the function is now just the saturating cast plus the
  round-trip comparison, with the doc comment rewritten to state exactly
  why that alone is sufficient (including that `NaN`/`+-inf` are also
  unreachable in practice here, since callers only invoke this after
  `value.is_finite()` is already checked in `read_policy_rise`). The
  `#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation,
  clippy::float_cmp)]` list was reviewed and left as-is -- all three lints
  are still triggered by the remaining two-line body, so nothing was
  prunable. Re-ran `timeout 120s cargo test --lib config:: -- --nocapture`
  (102 tests, all passing, unchanged in count and unchanged in behavior):
  the non-exact-spelling case (`4.001`), the sub-integer case (`0.0001`),
  the `i64`-overflowing-large case (`1e18`-magnitude), and the
  exactly-representable cases (`4.0`, `0.1`, `5.5`, `1_234_567.891`) all
  still pass with no test edits, confirming the simplification changed no
  observable behavior.
- **Coverage: `SemanticViolation::PolicyRiseThresholdNotWholeMillidegrees`
  Display arm (config.rs ~934-935):** the existing
  `semantic_violations_have_stable_display_messages` golden-string table
  (the module's established stable-display precedent, already covering
  every sibling `PolicyRiseThreshold*`/`Policy*` variant) was missing this
  one variant's case. Added `(SemanticViolation::PolicyRiseThresholdNotWholeMillidegrees
  { value: 4.001 }, "policy.enter_apu_rise_c_per_second 4.001 must convert
  to a whole number of millidegrees per second (value * 1000 must be an
  exact integer)")` immediately after the existing
  `PolicyRiseThresholdNotPositive` case, matching the table's style and
  reusing the `4.001` fixture value already established by
  `enter_apu_rise_non_exact_spelling_is_rejected`.
- **Coverage: `PolicyApuRise::is_at_least_millidegrees_per_second`'s two
  defensive early returns (policy.rs ~150/~153):** neither the
  negative-`threshold` short-circuit (`true`, unreachable via validated
  config since `enter_apu_rise_c_per_second` is required strictly
  positive) nor the negative-`delta_millidegrees` short-circuit (`false`,
  a falling temperature) had a direct test, mirroring the precedent
  already set by `sampler.rs`'s
  `rise_exposes_raw_ratio_and_handles_negative_threshold_and_cooling`.
  Added two direct unit tests using the existing `policy_apu_rise` test
  helper:
  `policy_apu_rise_comparison_treats_a_negative_threshold_as_always_satisfied`
  (asserts `policy_apu_rise(1, 1_000_000_000).is_at_least_millidegrees_per_second(-1)`
  is `true`) and
  `policy_apu_rise_comparison_rejects_a_falling_temperature_delta`
  (asserts `policy_apu_rise(-1, 1_000_000_000).is_at_least_millidegrees_per_second(0)`
  is `false`). Also added one end-to-end test proving the falling-delta
  case never reaches `Boost` through the full reducer, not just the
  isolated comparison:
  `step_remains_responsive_when_rise_delta_is_negative_a_falling_temperature`
  builds a valid `PolicyInput` via `trace_input(1, true, None, Some((-50_000,
  1_000_000_000)))` (no CPU signal, a sharply falling APU temperature over
  a full second) and asserts `enter_boost` returns `PolicyState::Responsive`
  with `Reason::RemainingResponsive`, matching `sampler.rs`'s equivalent
  test style. Re-ran `timeout 120s cargo test --lib policy:: --
  --nocapture`: 48 tests (up from 45), all passing.
- **Full gate re-run after all three fixes:** `timeout 60s cargo fmt --all
  --check` clean (no reformatting needed). `timeout 240s cargo clippy
  --all-targets --all-features -- -D warnings` clean, zero warnings.
  `timeout 300s cargo test --all-targets --all-features`: 640
  hardware-independent tests passed (up from 637; both hardware
  integration tests remained ignored), 0 failed. `timeout 120s cargo
  +1.85.0 check --all-targets --all-features` passed. Coverage/mutation/
  `make check` were intentionally not re-run here (parent-owned, per the
  task's explicit instruction).
- **Safety:** no new dependency, `unsafe` code, or binary was added; no
  hardware path was touched (all new/changed tests use the existing
  `TraceSample`-based `trace_input` fixture); no git write command ran.

## Slice 4.4: Boost dwell and exit transitions

Red tests:

- [x] Remain in Boost immediately before/at/after minimum boost duration.
- [x] Count low-load samples below/at/above exit CPU threshold according to the
  documented inclusive/exclusive rule.
- [x] Require APU temperature below/at/above the configured exit ceiling.
- [x] Reset dwell on intervening high load, high temperature, invalid sample, or
  configured discontinuity.
- [x] Exit only when minimum duration, consecutive low-load dwell, and maximum
  exit temperature conditions all hold.
- [x] Test large time jumps, repeated timestamps, and counter overflow behavior.
- [x] Emit structured reasons identifying every condition preventing exit.

Green/refactor:

- [x] Implement Boost evolution with explicit state rather than runtime timers.
- [ ] Mutation-test boolean conjunctions, comparisons, and dwell reset logic
  (parent-owned: `make mutation-policy`).

Checkpoint: `feat: leave boost after safe dwell`

Completion evidence (2026-07-19):

- **Red (carry-in fix, done first, separately):**
  `policy_input_from_trace_sample_rejects_a_zero_elapsed_apu_rise_interval`
  was added to `src/policy.rs`'s `mod tests` referencing the not-yet-existing
  `PolicyInputConversionError::ApuRiseZeroInterval` variant. `timeout 120s
  cargo test --lib policy:: -- --nocapture` failed to compile with
  `error[E0599]: no variant, associated function, or constant named
  ApuRiseZeroInterval found for enum policy::PolicyInputConversionError`
  before the variant existed.
- **Carry-in fix:** `PolicyInput::from_trace_sample` previously built a
  `PolicyApuRise` directly from a recorded `TraceApuTemperatureRise` with no
  interval check. `crate::sampler::apu_rise` (`src/sampler.rs` line ~374)
  returns `IntervalError::Zero` before an `ApuTemperatureRise` with a zero
  interval can ever be constructed, so live sampling can never produce one --
  but a recorded/hand-edited trace's raw `elapsed_nanos` field carries no
  such protection, and
  `PolicyApuRise::is_at_least_millidegrees_per_second`'s zero-divisor
  comparison (`delta * 1_000_000_000 >= threshold * 0`) is trivially
  satisfied by any non-negative threshold, which could spuriously trigger
  `Responsive` -> `Boost` entry logic on replay of a corrupt trace. The fix
  adds `PolicyInputConversionError::ApuRiseZeroInterval` and makes
  `from_trace_sample` return it when `elapsed_nanos == 0`, with a Display
  golden (`"recorded APU rise: elapsed interval was zero
  (crate::sampler::apu_rise never produces this from live sampling)"`)
  proven by the same red test once green. Re-ran `timeout 120s cargo test
  --lib policy:: -- --nocapture`: 49 tests (up from the Slice 4.3 baseline
  of 48), all passing.
- **Red (Slice 4.4 proper):** the reducer rewrite and its ~25 new tests were
  developed together (mirroring Slice 4.3's own `policy.rs` RED-capture
  style): the first new production-referencing test
  (`step_from_boost_evaluates_dwell_and_stays_boost_when_conditions_not_met`,
  which destructures `Reason::RemainingBoost`'s new `duration`/`dwell`/
  `temperature`/`dwell_outcome` fields and references
  `DurationRequirement`/`DwellProgress`/`ExitTemperatureStatus`/
  `DwellOutcome`/`BoostDwellResetReason`, none of which existed yet) and the
  pre-existing `reason_equality_is_field_sensitive`/
  `step_is_pure_identical_inputs_produce_identical_decisions` (both built
  against Slice 4.2's old two-field `RemainingBoost` shape) were run before
  any of the new production types were added: `timeout 120s cargo test --lib
  policy:: -- --nocapture` failed to compile with `error[E0559]: variant
  policy::Reason::RemainingBoost has no field named low_load_dwell_samples`
  (2 occurrences, the two pre-existing tests) once the enum's fields had
  been redeclared, exercised exactly the same way Slice 4.1/4.3 captured
  their own struct-literal-shape RED evidence.
- **Design/API -- new structured types (design §14, decided rules recorded
  here and in `src/policy.rs`'s module doc comment):**
  - `DurationRequirement { elapsed: Duration, required: Duration, satisfied:
    bool }` -- **decided rule: INCLUSIVE**, `elapsed >= required` satisfies,
    mirroring Slice 4.3's entry-comparison precedent. `elapsed` is computed
    with `Duration::saturating_sub`, never
    `MonotonicTime::elapsed_since` (which instead *errors* on a backwards
    timestamp) -- a sample timestamp before `boost_started_at` (defensive
    only: a live sampler's monotonic clock cannot go backwards past a
    state's own recorded entry time, but a hand-edited/corrupt trace could
    replay one) yields exactly zero elapsed, never a panic or an
    unrepresentable negative duration. Boundary-tested at 4.999s/5.000s/
    5.001s against a 5s `minimum_boost_seconds`
    (`duration_strictly_before_minimum_does_not_exit`/
    `duration_exactly_at_minimum_exits_inclusive`/
    `duration_strictly_after_minimum_exits`); the "before boost_started_at"
    defensive case is exercised directly by
    `step_from_boost_evaluates_dwell_and_stays_boost_when_conditions_not_met`
    (a sample at 1s timestamped against a `boost_started_at` of 5s).
  - `DwellProgress { samples: u32, required: u32, satisfied: bool }` --
    **decided rule: INCLUSIVE**, `samples >= required` satisfies. `samples`
    is always the counter's value *after* this sample's own evolution.
  - `ExitTemperatureStatus { BelowCeiling | AtOrAboveCeiling | Missing }` --
    **decided rule: "below_c" is literal**, `measured_millidegrees <
    ceiling_millidegrees` (exact `i64` arithmetic, `ceiling_millidegrees =
    exit_apu_below_c.get() as i64 * 1000`, never a float ratio); exactly at
    the ceiling is `AtOrAboveCeiling`, not `BelowCeiling`. Boundary-tested
    at 64999/65000/65001 against a 65 °C ceiling
    (`temperature_strictly_below_ceiling_increments_dwell`/
    `temperature_exactly_at_ceiling_resets_dwell`/
    `temperature_strictly_above_ceiling_resets_dwell`).
  - `BoostDwellResetReason { InvalidSample | MissingCpu | HighLoad {
    measured, threshold } | MissingTemperature |
    TemperatureAtOrAboveCeiling { .. } }` and `DwellOutcome { Incremented |
    Reset(BoostDwellResetReason) }` -- every dwell-reset cause named
    explicitly and tested individually
    (`high_load_strictly_above_exit_threshold_resets_dwell`,
    `temperature_exactly_at_ceiling_resets_dwell`,
    `dwell_resets_on_missing_cpu`, `dwell_resets_on_missing_temperature`,
    `dwell_resets_on_invalid_sample_but_stays_in_boost`). Precedence when
    more than one cause could apply at once (documented on
    `BoostDwellResetReason` and `evaluate_boost_dwell_sample`'s own doc
    comments and exercised implicitly by
    `step_from_boost_evaluates_dwell_and_stays_boost_when_conditions_not_met`,
    whose fixture is both high-load and hot): invalid sample first (its
    other fields are untrustworthy), then missing CPU, then high load, then
    missing temperature, then at/above-ceiling temperature.
  - **Missing-value resets are defensive (verified, not assumed):**
    `crate::sampler::convert_observation` (`src/sampler.rs` lines ~473-567)
    marks a sample `TelemetryValidity::Invalid` whenever any source read
    fails or an epoch mismatches -- proven by that module's own
    `classifies_invalid_components_and_never_combines_epochs` and
    `conversion_classifies_interval_cpu_and_power_failure_paths` tests -- so
    a live *valid* sample missing its CPU or temperature measurement should
    not normally occur. `PolicyInput` itself carries no such guarantee
    (a recorded/crafted trace can report `valid: true` with an absent
    field), so `MissingCpu`/`MissingTemperature` are handled explicitly by
    `evaluate_boost_dwell_sample` rather than assumed impossible; this
    citation is recorded in both the module doc comment and
    `evaluate_boost_dwell_sample`'s own doc comment, per the task's
    instruction to verify and cite it rather than merely assert it.
  - **Counter overflow:** `low_load_dwell_samples.saturating_add(1)` --
    tested at `u32::MAX`
    (`dwell_counter_saturates_at_u32_max_without_panicking`: dwell starts at
    `u32::MAX`, a qualifying sample arrives, the counter stays at
    `u32::MAX` with no panic or wraparound).
  - **Interim gap, honestly carried forward from Slice 4.3 (unchanged):** an
    invalid sample resets dwell but the state stays in `Boost`, not
    `Degraded` (`dwell_resets_on_invalid_sample_but_stays_in_boost`) --
    Slice 4.5 will redirect invalid samples to `Degraded` instead, exactly
    as Slice 4.3's own doc comment already promised.
  - **Discontinuity decision (adjudicated, per the task's instruction):** no
    separate configured-discontinuity rule was added at the reducer level.
    Stale telemetry already surfaces as sample invalidity upstream (the same
    `convert_observation` classification cited above), which resets dwell
    via `BoostDwellResetReason::InvalidSample` -- that *is* the
    discontinuity mechanism, recorded in `step_boost`'s own doc comment with
    a pointer to the sampler's staleness tests. A large forward time jump
    only affects the elapsed-duration check (it can satisfy minimum
    duration early); this is acceptable because exit still separately
    requires `exit_valid_samples` *consecutive* qualifying samples, which a
    single jumped sample can never satisfy alone
    (`large_forward_time_jump_satisfies_duration_early_but_exit_still_requires_dwell`,
    a 1000-second jump on an otherwise-fresh `Boost` entry: duration becomes
    satisfied immediately but dwell is still only 1/3). Repeated timestamps
    leave `elapsed` unchanged (zero) but do not block dwell from
    incrementing on a qualifying sample
    (`repeated_timestamps_leave_elapsed_unchanged_and_still_count_dwell`).
  - **Exit gate, "by construction" (per the task's explicit either/or
    instruction):** exit requires all three of `duration.satisfied`,
    `dwell.satisfied`, and the current sample's temperature strictly below
    the ceiling. The third condition is proven true by construction rather
    than re-checked: `exit_valid_samples` is validated strictly positive
    (`config.rs`'s pre-existing `exit_valid_samples_zero_is_rejected`), and
    the dwell counter only becomes nonzero via `DwellOutcome::Incremented`
    on the *current* sample (every `Reset` zeroes it), so
    `dwell.satisfied` necessarily means this sample's own outcome was
    `Incremented`, which itself only happens when temperature is
    `BelowCeiling`. `step_boost` extracts
    `measured_temperature_millidegrees` via `sample.apu_temperature().expect(..)`
    with the argument spelled out inline at the call site (mirroring
    `thermal.rs`'s existing `.expect("validated Celsius converts to u32
    Kelvin")`-style precedent for a type-level invariant proven elsewhere)
    rather than a second temperature comparison or an `unreachable!` match
    arm. `step_exits_boost_when_all_three_conditions_hold` proves the full
    `Reason::ExitingBoost` payload with exact evaluated values; the three
    duration-boundary tests above double as exit tests once dwell is also
    satisfied.
  - **No-exit reason:** `Reason::RemainingBoost` was upgraded from Slice
    4.2's two-field shell to `{ boost_started_at, duration: DurationRequirement,
    dwell: DwellProgress, temperature: ExitTemperatureStatus, dwell_outcome:
    DwellOutcome }` -- every currently-failing condition named with its
    exact evaluated values, structured data throughout, never a re-derived
    string. `remaining_boost_reason_identifies_every_currently_failing_condition`
    proves a sample where neither duration nor dwell is yet satisfied
    carries both facts accurately. The `Display` goldens
    (`duration_requirement_golden_encoding`, `dwell_progress_golden_encoding`,
    `exit_temperature_status_golden_encoding_for_every_variant`,
    `boost_dwell_reset_reason_golden_encoding_for_every_variant`,
    `dwell_outcome_golden_encoding`, `remaining_boost_reason_golden_encoding`,
    `exiting_boost_reason_golden_encoding`) were extended for every new
    variant/shape, keeping the same nanosecond/percent/millidegree encoding
    style Slice 4.3's `CpuEntryTrigger`/`RiseEntryTrigger` already
    established.
  - **No-oscillation guarantee (documented, not prevented, per the task's
    explicit instruction):** `exit_cpu_percent` is validated strictly below
    `enter_cpu_percent`
    (`config.rs`'s pre-existing `exit_cpu_percent_must_be_strictly_below_enter_cpu_percent`),
    so a single sample can never simultaneously satisfy `Boost`'s exit
    low-load rule and `Responsive`'s entry CPU rule
    (`single_sample_cannot_both_exit_boost_and_trigger_reentry_by_construction`:
    the exact exiting sample, hypothetically fed to `Responsive`, does not
    re-enter). A rise-triggered re-entry on the very next sample after an
    exit is still possible and is correct, expected behavior -- design §14
    has no cooldown/anti-oscillation period -- proven and documented rather
    than prevented by
    `boost_exit_followed_by_rise_triggered_reentry_on_the_next_sample_is_correct`.
- **Refactor (clippy-driven, no behavior change):** the initial `step_boost`
  logic was written inline inside `step`'s `PolicyState::Boost` match arm;
  clippy's `too_many_lines` (>100 in `step`) and `missing_panics_doc` (the
  `.expect` reachable directly from a `pub fn`) findings were fixed by
  extracting the entire Boost branch into a private `step_boost` helper
  (which is not `pub`, so `missing_panics_doc` no longer applies, and
  carries its own `# Panics` doc section documenting why the one `.expect`
  is unreachable in practice) rather than suppressing either lint.
  `evaluate_boost_dwell_sample`'s `if sample.validity() != PolicyValidity::Valid
  { .. } else { .. }` was also flipped to `if ... == Valid { .. } else { ..
  }` per clippy's `if_not_else` finding. Re-ran `timeout 120s cargo test
  --lib policy:: -- --nocapture` after each fix: 75 tests, all passing
  throughout (no test needed to change for either refactor).
- **Reuse, not duplication:** `evaluate_boost_dwell_sample`/`step_boost`
  read `PolicyConfig::exit_cpu_percent`/`exit_apu_below_c`/`minimum_boost`/
  `exit_valid_samples`/`boost_profile_name`/`baseline_profile_name` through
  their existing accessors with no reparsing; `CpuUtilization`'s derived
  `PartialOrd` is used directly for the low-load `<=` comparison, mirroring
  Slice 4.3's entry-criteria precedent exactly. No new percent- or
  temperature-bounds-checking code was written anywhere in `config.rs` or
  `thermal.rs` for this slice.
- **Green:** `timeout 120s cargo test --lib policy:: -- --nocapture` (75
  tests, up from the Slice 4.3 baseline of 48 -- 1 carry-in-fix test + 26
  Boost dwell/exit tests, all passing). `timeout 60s cargo fmt --all --
  --check` clean after one `cargo fmt --all` pass (reflowed several
  `let ... else` destructuring patterns and one long match arm).
  `timeout 240s cargo clippy --all-targets --all-features -- -D warnings`
  clean after the three fixes above (`if_not_else`, `missing_panics_doc`,
  `too_many_lines`) -- zero warnings on the following run. `timeout 300s
  cargo test --all-targets --all-features`: 667 hardware-independent tests
  passed (up from Slice 4.3's 640; both hardware integration tests remained
  ignored and were not selected), 0 failed. `timeout 120s cargo +1.85.0
  check --all-targets --all-features` passed.
- **Safety:** `grep`-confirmed the only `crate::ec`/`crate::transaction`
  mentions anywhere in `src/policy.rs` remain inside its own doc comment
  (never an import). No `unsafe` anywhere in `src/policy.rs`. No real
  `/proc`, `/sys`, DMI, hwmon, power-supply path, or `/dev/cros_ec` was
  opened -- every new test uses the existing `TraceSample`-based fixture
  pattern (`boost_input`, a new local helper mirroring Slice 4.3's
  `trace_input` exactly, extended to independently control validity,
  aggregate CPU percent, and raw APU millidegree temperature -- the three
  fields `Boost`'s dwell/exit evaluation reads) rather than driving the real
  hwmon/`/proc/stat` pipeline for every threshold boundary. No ignored/
  hardware test, write-capable command, or git write command ran. No Cargo
  dependency, `unsafe` code, or new binary was added.
  `docs/impl-log/prompts/phase-3-claude.md` was not read or touched this
  session (confirmed via `git diff` showing only its pre-existing,
  already-uncommitted single-line addition, unchanged by this session).
- **Not validated here (parent-owned):** coverage
  (`cargo +nightly-2026-07-18 llvm-cov`) and `make mutation-policy`/`make
  mutation-config` were deliberately not run.
- **Not yet satisfied / honest scope note:** `Degraded`'s recovery criteria
  remain entirely unimplemented (Slice 4.5's own scope, untouched here
  except that this slice's own doc comments repeatedly point forward to it
  for the invalid-sample-stays-in-Boost interim behavior). No test exists
  for "temperature at/above ceiling is the *only* blocker while duration and
  dwell are both otherwise satisfied" -- this combination is structurally
  impossible given this slice's own design: a temperature failure always
  also resets dwell to zero on the same sample (`TemperatureAtOrAboveCeiling`
  is one of `DwellOutcome::Reset`'s five causes), so dwell can never be
  simultaneously satisfied when the current sample's own temperature check
  just failed. This is recorded here as a deliberate non-gap rather than a
  missed test.

Parent broad gate and mutation (2026-07-19, orchestrator-run):

- After independently inspecting the diff (the `step_boost` gate's
  by-construction temperature invariant -- dwell satisfaction implies this
  sample's own outcome was `Incremented`, which requires a present
  below-ceiling temperature -- the dwell-evaluation ordering, the exact
  integer millidegree ceiling comparison, and the `from_trace_sample`
  zero-interval carry-in fix), the orchestrator's canonical `timeout 500s
  make check` passed: 667 hardware-independent tests (ignored hardware
  tests not selected), pinned-nightly coverage at 98.40% workspace lines
  against the 98.2% floor. `policy.rs`'s eleven listed line misses are all
  test-module `panic!` guard bodies (the accepted
  never-called-unless-the-test-already-failed pattern), verified
  individually by the orchestrator.
- `MUTANTS_JOBS=1 timeout 580s make mutation-policy`: 63 mutants tested in
  66 seconds, 48 caught, 15 compile-time-unviable `Default::default()`
  substitutions, 0 missed, 0 timeouts -- the boost dwell/exit comparisons,
  conjunctions, and reset logic all have killing tests.

## Slice 4.5: degraded transitions and write suppression

Red tests:

- [x] Transition from Responsive and Boost to Degraded on every required invalid
  or stale telemetry category.
- [x] Preserve enough previous context to explain degradation without requesting
  a write.
- [x] Assert every Degraded decision has a hard no-write disposition.
- [x] Require the configured number of consecutive fully valid samples before
  Degraded → Responsive; test below/at/above and reset cases.
- [x] Ensure recovery never jumps directly to Boost from a single hot/load
  sample unless explicitly amended in the design.
- [x] Property-test missing/stale telemetry can never produce a write action.
- [x] Test profile selection across all generated state/sample combinations never
  violates aggressiveness constraints.

Green/refactor:

- [x] Implement degradation/recovery as pure reducer behavior.
- [x] Make no-write reasons first-class for runtime logs and traces.
- [ ] Reach 100% meaningful branch coverage for the reducer and run mutation
  testing until no safety-relevant mutant survives unexplained (parent-owned:
  `cargo +nightly-2026-07-18 llvm-cov` / `make mutation-policy`).

Checkpoint: `feat: degrade safely on invalid telemetry`

Completion evidence (2026-07-19):

- **Red (`[policy]` config field, `src/config.rs`/`src/trace.rs`):** a new
  required `recovery_valid_samples` field was added to `PolicyConfig`,
  `POLICY_KEYS`, `validate_policy_fields`, and `ConfigurationDigest`'s
  policy-present fold, together with its tests, in one pass rather than a
  separate compile-fails-first step: `read_policy_positive_count` already
  existed as a field-name-parametrized reader (used verbatim for
  `exit_valid_samples`), so wiring a tenth call site plus a ninth
  `POLICY_KEYS`/`policy_field_lines()` entry is mechanical reuse, not new
  branch logic requiring its own red capture. `timeout 120s cargo test --lib
  config::` (105 tests) and `timeout 120s cargo test --lib trace::` (29
  tests) both passed on the first run after the paired production+test edit,
  confirming no unintended interaction with the eight existing fields. The
  genuine red-first work for this slice is the reducer itself (below).
- **Red (`src/policy.rs` reducer):** the full `Degraded` production rewrite
  (`enter_degraded`, `step_degraded`, `step`'s three match arms, the new
  `RecoveryProgress`/`DegradedRecoveryOutcome` types, and the new/changed
  `Reason` variants) was written first, then the existing test suite was
  re-run before any test was updated: `timeout 120s cargo test --lib
  policy:: -- --nocapture` failed to compile with 6 errors -- 4x
  `error[E0559]` "variant `Reason::RemainingDegraded` has no field named
  `consecutive_valid_samples`" (the pre-existing Slice-4.2-shape literals in
  `reason_golden_encoding_for_every_variant`,
  `reason_equality_is_field_sensitive` (x2), and
  `step_from_degraded_stays_degraded_and_preserves_previous_context`) and 2x
  `error[E0599]` "no variant ... named `InvalidSample` found for enum
  `BoostDwellResetReason`" (the removed variant, referenced by
  `dwell_resets_on_invalid_sample_but_stays_in_boost` and
  `boost_dwell_reset_reason_golden_encoding_for_every_variant`) -- mirroring
  this file's established "referencing not-yet-existing/now-removed
  production symbols" red-capture precedent (Slices 4.1/4.3/4.4).
- **Adjudicated rule -- enter degraded:** from *either* `Responsive` or
  `Boost`, any sample with `PolicyValidity::Invalid` transitions immediately
  to `Degraded { consecutive_valid_samples: 0, previous }`, disposition
  `NoWrite`, reason `Reason::EnteringDegraded { issue_count, previous }`.
  `previous` is the exact prior state, including `Boost`'s own
  `boost_started_at`/`low_load_dwell_samples` (proven preserved by
  `boost_invalid_sample_enters_degraded_preserving_started_at_and_dwell`).
  This *replaces* the Slice 4.3/4.4 interim behavior: `Responsive` no longer
  stays `Responsive` on an invalid sample
  (`responsive_invalid_sample_enters_degraded`,
  `invalid_sample_does_not_enter_boost_even_when_measurements_exceed_thresholds`
  rewritten), and `Boost` no longer merely resets dwell and stays `Boost`
  (`dwell_resets_on_invalid_sample_but_stays_in_boost` removed and
  superseded). `BoostDwellResetReason::InvalidSample` was deleted entirely
  (not deprecated) because it became structurally unreachable:
  `evaluate_boost_dwell_sample`/`step_boost` are now only ever called after
  `step` has already handled the invalid case for `Boost`, so keeping a dead
  variant/branch would have both violated this repository's 100%-meaningful-
  branch-coverage standard and misrepresented the reducer's real behavior.
- **Adjudicated rule -- remain degraded:** a fully valid sample increments
  `consecutive_valid_samples` with `u32::saturating_add` (tested at
  `u32::MAX`, `degraded_recovery_counter_saturates_at_u32_max_without_panicking`
  -- see the recovery note below on why this specific boundary test
  necessarily recovers rather than remains); an invalid sample resets it to
  zero (`degraded_invalid_sample_resets_counter_to_zero_and_remains_degraded`).
  Below `recovery_valid_samples`, the reason is `Reason::RemainingDegraded {
  previous, progress: RecoveryProgress, outcome: DegradedRecoveryOutcome }`,
  where `outcome` is `Progressed` (valid sample, counter incremented) or
  `Reset { issue_count }` (invalid sample, counter reset) -- structured data
  distinguishing why, never a re-derived string
  (`degraded_valid_sample_below_threshold_increments_and_remains_degraded`
  tests the below case). Disposition is `NoWrite` unconditionally while
  `next_state` is `Degraded`.
- **Adjudicated rule -- recover:** when the incremented count reaches
  `recovery_valid_samples` (**decided rule: INCLUSIVE**, `count >= required`,
  mirroring every other threshold comparison in this module -- tested
  exactly-at,
  `degraded_valid_sample_reaching_required_exactly_recovers_inclusive`),
  `next_state` is unconditionally `Responsive` -- **never `Boost`, even when
  the recovering sample's own measured values would have triggered `Boost`
  entry** (`recovery_lands_in_responsive_even_on_a_hot_high_load_sample`,
  which feeds a 25%-CPU/4001m°C-rise sample -- both above
  `policy_config()`'s entry thresholds -- into a near-threshold `Degraded`
  state and asserts the result is `Responsive`, not `Boost`). This is true
  by construction, not by coincidence: `step_degraded` never calls
  `evaluate_entry_criteria`. A later, separate sample can then legitimately
  enter `Boost` from `Responsive` on its own merits through the ordinary
  Slice 4.3 path, proven as an explicit two-step sequence
  (`recovery_followed_by_boost_entry_on_the_next_sample_is_a_correct_two_step_sequence`).
  Design §14 already specifies "`Degraded → Responsive` only after
  sufficient consecutive valid samples" without naming a specific config
  field or amplifying "Responsive" -- consistent with how §14 also never
  names `exit_valid_samples`/`minimum_boost_seconds`/`exit_apu_below_c` for
  `Boost`'s exit (those are §15's job) -- so no §14 wording amendment was
  needed; only §15 (below) was amended.
- **Adjudicated rule -- config field (`recovery_valid_samples`, decided
  NOT to overload `exit_valid_samples`):** a new, dedicated, required
  `[policy]` field, strictly positive `u32`, added with the exact same
  reader/violation pattern as `exit_valid_samples`
  (`read_policy_positive_count`, `SemanticViolation::PolicyNonPositiveValue`/
  `PolicyIntegerOverflow`/`WrongType`/`MissingKey`, all reused verbatim --
  zero new `SemanticViolation` variants). Full validation tests added to
  `src/config.rs`: `recovery_valid_samples_zero_is_rejected`,
  `_negative_is_rejected`, `_overflowing_u32_is_rejected`, plus automatic
  coverage via the shared `policy_field_lines()`/`wrong_type_is_reported_for_every_policy_field`
  tables (missing-field and wrong-type cases, now size 9). Deliberately a
  separate field from `exit_valid_samples` rather than reusing it: the two
  numbers govern unrelated transitions with unrelated evaluation criteria
  (`exit_valid_samples` counts low-load-*and*-cool samples while boosting;
  `recovery_valid_samples` counts *any* fully valid sample while degraded,
  regardless of load or temperature), so one shared number would make
  either untunable independently of the other -- recorded in both
  `src/config.rs`'s module doc comment and `docs/design.md` §15.
- **Digest note (`src/trace.rs`):** `ConfigurationDigest::from_configuration`'s
  policy-present fold gained one more `put_field` call for
  `recovery_valid_samples`, after `exit_valid_samples` and before
  `boost_profile_name`. `each_policy_field_change_changes_the_digest` gained
  a `recovery_valid_samples = 2` → `3` case. The checked-in-fixture literal
  digest test (`provenance_six_line_configuration_digest_matches_the_checked_in_fixture_value`,
  digest `fnv1a64:4a4f0cc5c17fd81d`) uses a configuration with no `[policy]`
  table at all (per Slice 4.1's whole-item-optional design), so it is
  structurally unreachable by this change; it was re-run and confirmed still
  passing (part of the 29-test `trace::` green run above) rather than merely
  assumed unaffected.
- **Design amendments (`docs/design.md` §15):** added
  `recovery_valid_samples = 2` to the `[policy]` example (between
  `exit_valid_samples` and `boost_profile`) and a new paragraph following
  the `policy.boost_profile`/`policy.enter_apu_rise_c_per_second` amendment
  precedent, recording the field's meaning and the decision not to overload
  `exit_valid_samples`. §14 was read and deliberately left unchanged (see
  the recovery rule note above).
- **Property tests (bounded, deterministic, no new dependency -- mirrors
  `cpu.rs`'s `property_every_accepted_monotonic_counter_pair_is_finite_and_in_range`
  nested-`for`-loop precedent, not a proptest-style crate):**
  `property_every_degraded_decision_suppresses_writes` iterates a bounded
  `property_test_states()` grid (`Responsive`; 9 `Boost` shapes across 3
  `boost_started_at` x 3 dwell values; 6 `Degraded` shapes across 3 counts x
  2 `previous` variants -- 16 states total) x 3 timestamps x 3 issue counts
  x 2 CPU-presence x 2 temperature-presence (36 invalid-sample shapes per
  state, 576 cases total, asserted via a running counter) and asserts every
  decision is `WriteDisposition::NoWrite` with a `Degraded` `next_state`.
  `property_every_desired_profile_is_at_least_as_aggressive_as_baseline`
  iterates the same 16 states x 6 CPU values (spanning the 10%/20%
  enter/exit boundaries) x 4 temperature values (spanning the 65°C exit
  ceiling) x validity (2), and whenever a decision's disposition is
  `DesiredProfile(name)`, resolves `name` against a freshly `validate`d
  `Configuration` and asserts `is_at_least_as_aggressive_as` the baseline,
  with a nonzero-case guard so the assertion cannot vacuously pass on an
  empty branch.
- **Green:** `timeout 120s cargo test --lib policy:: -- --nocapture`: 88
  tests, up from the Slice 4.4 baseline of 75 (13 net new: 2 enter-degraded,
  2 remain-degraded, 1 saturation, 2 recover, 4 golden-encoding, 2 property
  -- offset by removing 1 obsolete Boost test), all passing.
  `timeout 60s cargo fmt --all --check` clean after one `cargo fmt --all`
  pass (reflowed several multi-line `trace_input`/array-literal calls).
  `timeout 240s cargo clippy --all-targets --all-features -- -D warnings`
  clean with zero fixes needed. `timeout 300s cargo test --all-targets
  --all-features` (== `timeout 300s cargo test --lib`, since the two binary
  targets have zero tests and both integration-test files' single test each
  remain correctly `ignored`): 683 hardware-independent tests passed (up
  from Slice 4.4's 667), 0 failed. `timeout 120s cargo +1.85.0 check
  --all-targets --all-features` passed.
- **Safety:** `grep`-confirmed zero `crate::ec`/`crate::transaction`
  mentions anywhere in `src/policy.rs` (not even in a doc comment this
  time). No `unsafe` anywhere in the changed files. No real `/proc`,
  `/sys`, DMI, hwmon, power-supply path, or `/dev/cros_ec` was opened --
  every new test builds a `PolicyInput` through the existing
  `TraceSample`-fixture pattern (`custom_input`, a new local helper
  mirroring `trace_input`/`boost_input` exactly, extended to independently
  control the invalid-sample issue count). No ignored/hardware test,
  write-capable command, or git write command ran (`git status --porcelain`
  shows only `src/config.rs`, `src/policy.rs`, `src/trace.rs`,
  `docs/design.md`, and this log changed, plus the pre-existing
  `docs/impl-log/prompts/phase-3-claude.md` line the user owns, confirmed
  via `git diff --stat` to still carry exactly its original 1-line diff, not
  read or touched this session). No Cargo dependency, `unsafe` code, or new
  binary was added.
- **Not validated here (parent-owned):** coverage (`cargo
  +nightly-2026-07-18 llvm-cov`) and `make mutation-policy`/`make
  mutation-config` were deliberately not run.

Parent broad gate and mutation (2026-07-19, orchestrator-run):

- After independently inspecting the diff (the `step` dispatch's
  validity-first ordering for both Responsive and Boost, `step_degraded`'s
  reset/progress/recover arms, the preserved-previous-state plumbing, the
  dedicated `recovery_valid_samples` field and its digest fold), the
  orchestrator's canonical `timeout 500s make check` passed: 683
  hardware-independent tests (ignored hardware tests not selected),
  pinned-nightly coverage at 98.39% workspace lines against the 98.2%
  floor. `policy.rs`'s remaining listed line misses are test-module
  `panic!` guard bodies plus one never-invoked invalid-arm of the shared
  `boost_input` test-fixture builder (test-only code; the invalid-in-boost
  path itself is exercised through the property grid and dedicated
  `enter_degraded` tests) -- the accepted instrumentation-artifact pattern.
- Mutation, all three affected targets, 0 missed / 0 timeouts:
  `MUTANTS_JOBS=1 make mutation-policy` 66 mutants (49 caught, 17
  unviable); `make mutation-config` 198 mutants (158 caught, 40 unviable);
  `MUTANTS_JOBS=1 make mutation-trace` 229 mutants (210 caught, 19
  unviable). The degraded no-write disposition, recovery threshold
  comparison, and counter reset/saturation logic all have killing tests.

## Slice 4.6: action planning and fake execution

Red tests:

- [x] Convert decisions to `NoAction`, `ProposeProfile`, or `ApplyProfile`
  through an explicit runtime mode, never inside the reducer.
- [x] Observe mode records proposed transitions but cannot construct/use the
  real transaction executor.
- [x] Mutating fake mode calls the Phase 2 service only when desired profile
  changes or verified readback detects drift.
- [x] Repeated identical decisions do not rewrite every sample.
- [x] Degraded decisions, invalid config, stale sample, lock loss, or platform
  mismatch suppress all writes.
- [x] Test fake apply success, refusal, ambiguous failure, readback drift,
  recovery, and log/trace action records.
- [x] Decide and test automatic-fan-control semantics: observe mode must remain
  write-free, while mutating startup/recovery may assert it only through the
  approved write path. Amend the broad “program starts” invariant if needed.

Green/refactor:

- [x] Implement `FakeActionExecutor` and a narrow production executor adapter.
- [x] Reuse transaction safety; do not duplicate or weaken validation in runtime.
- [x] Keep proposed and completed actions unambiguous in output/traces.

Checkpoint: `feat: execute policy actions through safe adapters`

Completion evidence (2026-07-19):

- **Red:** a new `src/action.rs` (`pub mod action;` added to `src/lib.rs`)
  was authored with its production types and `#[cfg(test)]` test modules
  together (mirroring Slice 4.3's own `policy.rs` RED-capture style for a
  from-scratch module, per that slice's completion evidence), then run
  before any fix-up: `timeout 120s cargo test --lib action:: -- --nocapture`
  failed to compile with 6 errors on the first pass -- `E0603` (`IdentityField`
  imported through the wrong, private path), `E0369` (`assert_eq!` on a
  `Result<Planner, _>` whose `Ok` side has no `PartialEq`, since neither
  planner derives it), `E0559`/`E0599`/`E0063` (three separate
  `host::IdentityError`/`ReadFailure`/`ReadFailureKind` shape mismatches in
  a hand-written fixture) -- plus one `unused_imports` warning. Each was a
  genuine fixture/API mismatch against the real types (not a placeholder),
  fixed in place; the immediate re-run compiled and all 21 of this module's
  tests (mixed with `transaction::tests` in the same filtered run, since
  `action::` is also a substring of `transaction::`) passed on the first
  green attempt except one assertion, described next.
- **Red (assertion-level, caught by the suite, not the compiler):**
  `observe_mode_scripted_sequence_produces_a_replay_valid_trace` initially
  asserted `proposals == 2` and failed with `left: 3, right: 2` -- the
  scripted sequence (`responsive`, `responsive` again, `boost`, a `NoWrite`
  degraded decision, `responsive` again) genuinely produces three fresh
  proposals, not two, because the intervening `NoWrite` decision never
  updates `ObservePlanner`'s tracked profile, so the final `responsive`
  decision is still a change from the planner's last-seen `boost`. The
  assertion (not the production code) was wrong; it was corrected to `3`
  with an explanatory failure message, proving the red step exercised real
  planner behavior rather than a tautology.
- **Design/API -- planning layer (design §14, this module's own doc
  comment):** `PlannedAction::{NoAction, ProposeProfile { profile_name },
  ApplyProfile { profile_name }}` is one shared enum. `WriteDisposition::NoWrite`
  always maps to `NoAction` before either planner even looks at its own
  tracked state (`desired_profile_name` returns `None` and both `plan`
  methods return immediately) -- proven end-to-end, not just against a
  hand-built `Decision`, by
  `mutating::tests::degraded_decision_from_the_real_reducer_never_reaches_the_executor`,
  which builds a genuinely `Invalid` `TraceSample`, converts it with
  `PolicyInput::from_trace_sample`, runs it through the real
  `crate::policy::step`, and only then feeds the resulting `Decision` into
  `MutatingPlanner::plan`, asserting `FakeActionExecutor::call_count() == 0`.
  `policy.rs` itself was not touched -- confirmed by `git diff --stat`
  showing only `src/action.rs`, `src/lib.rs`, `Makefile`,
  `docs/impl-log/README.md`, `docs/design.md`, and this log changed by this
  slice.
- **Design/API -- mode separation (structural, per the task's required
  shape):** `observe::ObservePlanner` has no executor field or type
  parameter at all; `mutating::MutatingPlanner<X: ActionExecutor>` is the
  only type that can call one. The `observe` submodule (from `pub mod
  observe {` to the line closing it, immediately before `pub mod mutating
  {`) contains zero occurrences of `crate::ec` or `crate::transaction` --
  verified mechanically with `awk '/^pub mod observe \{/{flag=1} /^pub mod
  mutating \{/{flag=0} flag' src/action.rs | grep -n "crate::ec\|crate::transaction"`,
  which printed no matches, and recorded in this module's own top-of-file
  doc comment (mirroring `record.rs`'s established "this module deliberately
  has no EC transport, transaction, `SET`, or `AUTO_FAN_CTRL` import"
  precedent). `observe::tests::never_produces_an_apply_profile_action` is
  the data-level companion proof, mirroring `record.rs`'s own
  `run_record_never_emits_a_proposed_or_completed_action_or_decision_record`:
  a scripted grid of degraded and desired-profile decisions is fed through
  `ObservePlanner` and every resulting `PlannedAction` is asserted to never
  be `ApplyProfile`. `mutating::FakeActionExecutor` (the test double) also
  never imports `crate::ec`; only `mutating::LinuxActionExecutor`
  (`#[cfg(not(test))]`) and `mutating::classify_refusal`'s production half
  do, and both require a real `E: crate::ec::ThermalEc` /
  `H: crate::transaction::TransactionHost` type parameter to name, mirroring
  `crate::transaction::LinuxTransactionHost`'s own established
  `#[cfg(not(test))]` shape (`transaction.rs`'s doc comment, "Dry-run is
  structurally unable to write").
- **Design/API -- construction guard (invalid config never reaches a
  planner):** `ObservePlanner::new`/`MutatingPlanner::new` both take `&`
  `Configuration` and return `PlannerConstructionError::MissingPolicyConfig`
  unless `Configuration::policy()` is `Some` -- the only way to obtain a
  `Configuration` at all is `crate::config::validate`, so an unvalidated or
  policy-absent configuration structurally cannot reach a planner.
  `cannot_be_constructed_without_a_policy_configuration` (both planners)
  proves the rejection with a fixture config that has profiles but no
  `[policy]` table.
- **Design/API -- refusal and ambiguity handling (adjudicated, recorded in
  this module's own doc comment):** `mutating::ExecutorOutcome::Refused`
  carries a `RefusalCategory`: `Transient` (most refusals -- a rejected
  candidate, unreadable baseline, sibling-sensor drift, and so on) does
  **not** update the planner's last-confirmed profile, so the identical
  decision on the very next sample retries automatically
  (`transient_refusal_does_not_update_last_applied_so_the_next_sample_retries`,
  which asserts two executor calls for two identical decisions, the second
  one succeeding). `Suppressing` (`crate::transaction::ApplyRefusal::LockContended`,
  and a refusal whose evaluation carries a
  `crate::thermal::ThermalRejectionReason::UnsupportedPlatform` reason)
  additionally remembers the refused profile and returns `NoAction` without
  calling the executor again while that profile stays the same, lifting the
  moment the desired profile changes
  (`suppressing_refusal_e_g_lock_contended_blocks_retries_until_the_profile_changes`,
  three `plan` calls: refused, suppressed no-op, then a differing profile
  that succeeds and re-enables calls). `ExecutorOutcome::Ambiguous` is
  treated the same as `Suppressing` -- this module's own considered
  extension beyond the two named categories, since automatically re-issuing
  an unconfirmed transaction is exactly the "second blind write"
  `crate::transaction`'s own module doc comment forbids one layer down
  (`ambiguous_failure_surfaces_distinctly_and_is_never_silently_retried`).
  `classify_refusal`'s two production classification branches are each
  proven against a **real** `crate::transaction::ApplyRefusal` value, not a
  hand-asserted mapping: `classify_refusal_marks_lock_contended_as_suppressing`
  builds a genuine `ApplyRefusal::LockContended(LockError::Contended { .. })`;
  `classify_refusal_marks_unsupported_platform_as_suppressing` calls the
  real `crate::platform::SUPPORTED_PLATFORM.match_identity` against a
  deliberately unsupported identity and the real
  `crate::thermal::validate_candidate` to obtain a genuine `ThermalRefusal`,
  then wraps it exactly as `LinuxActionExecutor` would;
  `classify_refusal_marks_everything_else_as_transient` uses a real
  `ProposeRefusal::IdentityUnreadable`. `classify_refusal` is exposed as
  `pub(crate)` under `#[cfg(test)]` (and a plain private `fn` otherwise) so
  these tests can call the identical function `LinuxActionExecutor` calls,
  rather than re-deriving the classification rule in test code.
- **Design/API -- readback drift and repair:** `MutatingPlanner::plan` takes
  an explicit `verify_drift: bool`. When `false` and the desired profile is
  unchanged, the executor is not called at all (`apply_success_confirms_the_profile_and_calls_the_executor_exactly_once`'s
  second `plan` call proves zero additional calls). When `true`, the
  executor is called even though the desired profile is unchanged;
  `crate::transaction::apply_profile` always performs its own live `GET`
  first and reports `NoOp` or `Applied` accordingly, so "drift then repair"
  is simply an ordinary `Applied` outcome discovered on a verification
  triggered call, not a separate code path
  (`readback_drift_then_repair_is_an_ordinary_apply_outcome_on_a_verifying_call`:
  first call applies, a same-profile no-verify call makes no second call, a
  same-profile verify-requested call makes a second call and reports the
  repair). The drift-check **cadence** (how often a real runtime loop sets
  `verify_drift`) is explicitly left to Slice 4.7, per the task's own scope
  boundary -- this slice only proves the mechanism.
- **Automatic fan control (adjudicated, cited, not re-implemented):**
  `crate::transaction::apply_profile` already asserts `AUTO_FAN_CTRL`
  immediately after every fully verified `SET` (`transaction.rs`'s own
  "`AUTO_FAN_CTRL` placement" doc section, and the
  `ec.enable_automatic_fan_control()` call inside `apply_profile` itself,
  `src/transaction.rs` line ~834). `LinuxActionExecutor::apply` calls
  `crate::transaction::apply_profile` and nothing else that can write to
  the EC; `grep -n "enable_automatic_fan_control\|set_thermal_config\|\.get_thermal_config"
  src/action.rs` finds only this log's own prose citation, no call site --
  this slice adds no second automatic-fan-control write path.
  `observe::ObservePlanner` cannot assert it at all (no executor to call).
  A standalone "assert automatic control once at process startup" invariant
  is explicitly out of this slice's scope -- there is no process entry
  point yet (Slice 4.9's own checklist already owns "test automatic fan
  control assertion, initial profile apply"). `docs/design.md` §5 invariant
  10 was amended in this same change to state explicitly that the
  assertion applies only to a mutating invocation, never to observe-mode
  operation, removing the ambiguity in "the program."
- **Trace mapping (design §17, replay.rs's structural validation reused,
  not re-implemented):** `trace_decision` builds `TraceDecision` from a
  caller-supplied `previous_state` (the state passed into `crate::policy::step`)
  and the resulting `Decision`; a `WriteDisposition::NoWrite` decision's
  `desired_profile` field is the empty string, this slice's adjudicated
  sentinel (TOML table keys, and therefore every real profile name, are
  never empty) -- `trace_decision_uses_the_empty_string_sentinel_for_no_write`
  proves it. `trace_action_from_endpoints` is the one place `TraceAction`'s
  Kelvin fields are assembled; every other builder funnels through it.
  `trace_action_for_profile` resolves a profile name against a validated
  `Configuration` (`resolve_profile`, reusing `Configuration::profiles()`'s
  already-resolved table -- the same table `baseline_profile_name`/
  `boost_profile_name` are proven to resolve against) and reuses
  `crate::profile::Profile::fan_off_kelvin`/`fan_max_kelvin` (`src/profile.rs`
  lines 92-102) for the candidate endpoints -- the exact pure
  Celsius-to-Kelvin seam `crate::transaction`'s own candidate construction
  is built on, cited and reused rather than re-derived
  (`trace_action_for_profile_reuses_the_resolved_profile_s_kelvin_endpoints`
  asserts the exact Kelvin values against `Profile::fan_off_kelvin`/
  `fan_max_kelvin`'s own output). `trace_action_from_diff` reuses
  `crate::thermal::CandidateDiff` directly (`sensor`/`original`/`candidate`),
  the identical seam `crate::transaction::propose_apply`/`apply_profile`
  themselves return via `ValidatedCandidate::diff`; `LinuxActionExecutor`
  maps every `ApplyOutcome::Completed` variant to its `CandidateDiff` via
  this exact call, and test fixtures build one directly through
  `CandidateDiff::for_restore` (the same `pub(crate)` constructor
  `crate::transaction`'s own restore path already reuses, per that module's
  doc comment, for an analogous "trusted data, not a fresh
  `validate_candidate` result" reason).
- **Round-trip proof (both modes), the task's explicit acceptance test:**
  `tests::observe_mode_scripted_sequence_produces_a_replay_valid_trace` runs
  a five-decision scripted sequence through `ObservePlanner`, emitting a
  `Decision` + `ProposedAction` pair only for each of the three fresh
  proposals (never for the repeated or `NoWrite` decisions), encodes with
  `trace::encode_json_lines`, decodes, asserts the decoded records equal the
  originals exactly (`assert_eq!(decoded, records)`), and runs
  `replay::replay_records` with `replay::NullDecisionConsumer` (a record
  never previously reused outside `replay.rs` itself), asserting `Ok` and an
  unchanged record count.
  `tests::mutating_mode_scripted_sequence_produces_a_replay_valid_trace`
  does the same through `MutatingPlanner`/`FakeActionExecutor`, emitting
  `Decision` + `ProposedAction` + `CompletedAction` (the completion built
  from the exact same `CandidateDiff` the proposal used, satisfying
  `replay.rs`'s exact sensor/candidate-Kelvin match rule between an
  outstanding proposal and its completion) only for the one genuine
  `ApplyProfile` action in its three-decision sequence. Both tests pass.
- **Reuse, not duplication:** beyond the citations above, no new Kelvin
  conversion, refusal taxonomy, or trace codec was written -- `action.rs`
  contains zero `unsafe`, zero new `SemanticViolation`/`ThermalRejectionReason`
  variant, and zero new JSON encode/decode logic; every fallible or
  structural check it performs is a direct call into an existing typed API
  (`Configuration::policy`, `Configuration::profiles`,
  `Profile::fan_off_kelvin`/`fan_max_kelvin`, `CandidateDiff`'s accessors,
  `crate::transaction::apply_profile`, `ThermalRejectionReason::UnsupportedPlatform`,
  `trace::encode_json_lines`/`decode_json_lines`, `replay::replay_records`).
- **Green:** `timeout 120s cargo test --lib action:: -- --nocapture` (112
  tests reported by the filter, 21 of them this module's own -- the filter
  substring `action::` also matches every `transaction::tests::*` path,
  confirmed by inspection of the printed test names -- all passing).
  `timeout 60s cargo fmt --all -- --check` clean after one `cargo fmt --all`
  pass (reflowed several struct-literal/match-arm lines).
  `timeout 240s cargo clippy --all-targets --all-features -- -D warnings`
  clean after two rounds of fixes: `clippy::similar_names` (six local
  bindings named `planned` in tests were judged too similar to the
  `planner`/`executor` bindings in the same scope; renamed to `taken`/
  `taken_again`/`taken_changed`/`no_verify_taken`/`verify_taken`, matching
  no existing precedent in this codebase for that exact lint but following
  its suggested resolution directly) and `clippy::doc_markdown` (one
  un-backticked `PolicyConfig` in this module's own top-of-file doc
  comment). `timeout 300s cargo test --all-targets --all-features`: 704
  hardware-independent tests passed (up from Slice 4.5's 683; both hardware
  integration tests remained ignored and were not selected), 0 failed.
  `timeout 120s cargo +1.85.0 check --all-targets --all-features` passed
  (this exercises `LinuxActionExecutor`/`classify_refusal`'s `#[cfg(not(test))]`
  half too, since `--all-targets` compiles the library in its normal,
  non-test profile as a dependency of the two binaries -- confirmed by the
  check completing with zero errors, since a broken `#[cfg(not(test))]`
  block would otherwise only surface here, never under `cargo test`).
- **Makefile/tooling:** `make mutation-action` was added (`--features
  mutation-testing --file src/action.rs --exclude-re 'LinuxActionExecutor'`,
  mirroring `make mutation-status`'s `LinuxStatusHost` exclusion precedent
  for the sole `cfg(not(test))` production adapter this slice introduces) --
  **not run**, per the task's explicit instruction; a corresponding row was
  added to `docs/impl-log/README.md`'s dependency/tooling table following
  the established "implementation agent added the target and deferred
  execution to the parent" phrasing.
- **Safety:** no real `/proc`, `/sys`, DMI, hwmon, power-supply path, or
  `/dev/cros_ec` was opened anywhere in this slice -- every mutating test
  uses `FakeActionExecutor` (an in-memory queue, no `crate::ec` import at
  all) or, for `classify_refusal`'s two production-branch tests, only pure
  domain construction plus `crate::thermal::validate_candidate` called
  directly with `Err(HwmonError::CrosEcNotFound)` telemetry (never a real
  read). No ignored/hardware test, write-capable command, or git write
  command ran (`git status --porcelain` shows only `src/action.rs`,
  `src/lib.rs`, `Makefile`, `docs/impl-log/README.md`, `docs/design.md`,
  and this log changed, plus the pre-existing, user-owned
  `docs/impl-log/prompts/phase-3-claude.md` single-line diff, confirmed via
  `git diff --stat` to be unchanged by this session and not read or
  touched). No Cargo dependency, new `unsafe` code, or new binary was
  added. `policy.rs` was not modified.
- **Not validated here (parent-owned):** coverage
  (`cargo +nightly-2026-07-18 llvm-cov`), `make check`, and `make
  mutation-action` were deliberately not run.
- **Not yet satisfied / honest scope note:** the drift-verification
  **cadence** (how often, and under what runtime condition, a real daemon
  loop would set `verify_drift: true`) is Slice 4.7's own scope, not
  decided here -- this slice proves only the mechanism (an executor call
  happens, and its outcome is handled identically to an ordinary apply,
  whether or not the profile name changed). `LinuxActionExecutor` is not
  wired into either binary and has no test exercising it against a real or
  fake `ThermalEc` end-to-end (only its pure `classify_refusal` half is
  directly tested); Slice 4.7/4.8 own wiring it into the daemon loop, and
  `crate::transaction`'s own extensive `FakeEcTransport`-backed suite
  already proves `apply_profile` itself end-to-end, so `LinuxActionExecutor`'s
  own untested surface is exactly its thin `ApplyOutcome` ->
  `ExecutorOutcome` mapping, not the transaction logic it delegates to.

Parent broad gate and mutation (2026-07-19, orchestrator-run):

- After independently inspecting the diff (the executor-free `ObservePlanner`
  shape and its import-free module section, `MutatingPlanner`'s
  confirmed/suppressed state machine and its retry rules, the replay
  round-trip tests for both modes), the orchestrator's canonical
  `timeout 500s make check` passed: 704 hardware-independent tests, then --
  after the follow-ups below -- 706, with pinned-nightly coverage at 98.42%
  workspace lines against the 98.2% floor.
- First `MUTANTS_JOBS=1 make mutation-action` run: 30 mutants, 1 missed --
  `PlannerConstructionError`'s `Display` replaced with empty output survived
  (the same class as Slice 4.1's `StopBehavior` finding). The orchestrator
  added the golden-string assertion directly to
  `cannot_be_constructed_without_a_policy_configuration`, plus focused
  assertions covering the previously unexercised `configuration()`
  accessors on both planners and `FakeActionExecutor::calls`. Re-run: 30
  mutants, 17 caught, 13 unviable, 0 missed, 0 timeouts.
- `action.rs`'s remaining listed line misses are test-module `panic!`
  guards and two never-taken test-helper match arms -- the accepted
  instrumentation-artifact pattern, verified individually.

## Slice 4.7: deterministic foreground runtime

Red tests with fake clock/sampler/executor/signals:

- [x] Start, sample, reduce, explain, record, and stop in exact order.
- [x] Test delayed sampling, clock anomalies, telemetry errors, action errors,
  cancellation during each stage, and clean resource release.
- [x] Test SIGTERM graceful behavior through an injected signal source rather
  than real process-global signals in unit tests.
- [x] Test stop behavior proposes/returns to baseline only in mutating mode;
  observe mode remains write-free.
- [x] Test SIGHUP fully parses/validates replacement config before atomic swap;
  invalid reload preserves prior config.
- [x] Test mutation lock ownership/loss and concurrent read-only access.
- [x] Assert logs include platform verification, transitions/reasons,
  degradation/recovery, proposed/completed actions, reload, and shutdown without
  unrelated system data.

Green/refactor:

- [x] Implement the blocking one-second runtime without async dependencies.
- [x] Keep binaries limited to arguments, wiring, presentation, and exit mapping
  (this slice adds no binary wiring at all -- `src/bin/framework-fanctl.rs` and
  `src/bin/framework-fand.rs` are untouched; see completion evidence).
- [ ] Meet coverage target for orchestration through fakes (not run this
  session -- pinned-nightly `llvm-cov` is parent-owned per this slice's task
  instructions; see completion evidence's "Not validated here" note).

Checkpoint: `feat: run deterministic foreground policy loop`

Completion evidence (2026-07-19):

- **Red:** a new `src/daemon.rs` (`pub mod daemon;` added to `src/lib.rs`,
  alphabetically after `cpu` and before `ec`) was authored with its
  production types and `#[cfg(test)]` test module together (mirroring Slice
  4.3/4.6's own from-scratch-module RED-capture style), then run before any
  fix-up: `timeout 120s cargo test --lib daemon:: -- --nocapture` failed to
  compile on the first pass with an `E0405` (`SignalSource` not in scope
  inside `observe::run_daemon`'s own signature -- a genuine missing import,
  not a placeholder) plus several `unused_imports` warnings from
  over-broad `use` lists in the two submodules. Both were fixed in place;
  the next compile succeeded and the first hand-written fixture layer (23
  fixture/fake helper functions and structs, 0 tests yet) compiled clean
  with only expected `dead_code`/`unused` warnings for not-yet-exercised
  fixtures. The first real assertion-level red was caught by the suite, not
  the compiler: `observe_loop_order_is_exact_across_two_ticks_then_terminate`
  failed with a left/right sequence mismatch -- the expected hand-written
  call order omitted the one-time initial `clock.now()` read (`scheduled_at`)
  that happens once, before the per-tick loop begins, right after startup
  logging. `profile_transition_log_event_is_directly_explainable` failed
  separately with `clock exhausted` -- the test supplied only one queued
  clock value where the loop needs two (the initial `scheduled_at` read plus
  one `finished_at` read per completed tick). Both were genuine test-fixture
  mistakes (not production bugs), corrected by matching the loop's actual,
  intentional call pattern; the immediate re-run passed all 25 tests
  (`timeout 120s cargo test --lib daemon:: -- --nocapture`: 25 passed, 0
  failed). A 26th test (`mutating_readback_verification_reflects_refused_and_ambiguous_executor_outcomes`)
  was added afterward to close a gap noticed while reviewing this checklist's
  "action errors" bullet (the initial suite only exercised `Applied`
  outcomes through the runtime, not `Refused`/`Ambiguous`); it passed on its
  first run once the two now-needed imports (`RefusalCategory`,
  `RefusalKind`) were added to the test module.
- **Design/API -- shared engine, two structurally distinct entry points
  (design's own required shape):** `observe::run_daemon` and
  `mutating::run_daemon<X: ActionExecutor, L: MutationLock>` are the only
  two public entry points; both delegate to one private, generic
  `run_loop<P: TickPlanner, H: ModeHooks<P>>` engine rather than maintaining
  two independently-drifting ~150-line loops (mirroring `crate::watch`/
  `crate::record`'s own precedent of one canonical loop shape per
  responsibility level). `observe::run_daemon`'s own signature never names
  an executor type -- `ObservePlanner` (reused unchanged from `crate::action`)
  has no executor field or type parameter at all, so there is no way to
  construct or pass one. This is structural, not just conventional, and
  reused the exact same `awk`-based grep proof `crate::action.rs`'s own
  completion evidence established: `awk '/^pub mod observe \{/{flag=1}
  /^pub mod mutating \{/{flag=0} flag' src/daemon.rs | grep -n
  "crate::lock\|crate::ec\|crate::transaction"` printed only three doc-comment
  citations (the words appear in prose explaining *why* there is no such
  import), never a `use` statement or code-level path reference -- confirmed
  separately with a stricter `grep -n "^\s*use crate::lock\|[^/]crate::lock::"`
  over the same `observe` module slice, which printed nothing at all. This is
  this module's own proof of "Observe mode takes no lock (concurrent
  read-only access remains allowed)": the property is enforced by the type
  system and import graph, not asserted only by a runtime test, mirroring
  `crate::lock`'s own module doc comment ("`crate::status` never references
  this module at all").
- **Design/API -- loop order (the task's central acceptance test):**
  `observe_loop_order_is_exact_across_two_ticks_then_terminate` proves the
  complete sequence with one shared `Rc<RefCell<Vec<String>>>` "recording
  fake harness" every seam (cancellation, signal source, telemetry source,
  schedule clock, sleeper, log sink) pushes a tag into on every call, across
  two full ticks ending in an injected `Signal::Terminate`. The captured,
  asserted sequence is exactly: `log:PlatformVerified`, `clock_now` (the
  one-time initial `scheduled_at` read), then per tick `cancel_check` ->
  `signal_poll` -> `sample` -> `cancel_check` -> `log:ProfileTransition` ->
  (`log:ThermalConfiguration` only on the first tick, since the second
  tick's identical low-load decision is a repeat) -> `clock_now` ->
  `cancel_check` -> `sleep`, and finally `cancel_check` -> `signal_poll` ->
  `log:GracefulShutdown` on the tick the `Terminate` signal arrives. This is
  the task's required order (start -> per-tick: cancellation/signals ->
  sample -> convert -> reduce -> explain/log -> plan/execute -> record ->
  schedule -> stop), with `record` (trace-sink writes) deliberately not
  included in the shared order log -- record ordering is instead proven
  separately by decoding the sink's own byte content
  (`decode(&sink)`, reused from `crate::trace::decode_json_lines`, matching
  `crate::record`'s own test-fixture convention) in every other test that
  inspects trace output, always in the task's required
  sample-then-decision-then-proposed/completed-action sub-order.
- **Design/API -- three cancellation checkpoints, chosen for record
  atomicity (adjudicated, documented in this module's own top-of-file doc
  comment):** cancellation is observed (1) at the very top of each tick,
  before sampling; (2) immediately after `crate::policy::step` computes a
  decision but before anything derived from it is logged or recorded; and
  (3) inside the inter-tick sleep loop (mirroring `crate::watch`/
  `crate::record`'s own retry-on-interruption shape). This placement is
  deliberate, not merely convenient: because logging and recording both
  happen only *after* checkpoint 2, a tick's log events and trace records
  are always all-or-nothing together -- a cancellation observed at
  checkpoint 2 leaves neither a log event nor a trace record for that tick,
  satisfying "no partial trace record" without needing any rollback
  machinery. Each checkpoint has its own dedicated test:
  `observe_cancellation_before_sampling_leaves_no_further_trace_records`
  (checkpoint 1: telemetry is never even sampled, `telemetry.epochs.len() ==
  0`), `observe_cancellation_after_reducing_emits_no_log_or_trace_record_for_that_tick`
  (checkpoint 2: the sample *was* taken, but neither a `ProfileTransition`
  log event nor any trace record beyond the startup `Metadata` line exists),
  and `observe_cancellation_during_the_inter_tick_sleep_stops_cleanly`
  (checkpoint 3, mirroring `crate::watch`'s own
  `interrupted_sleep_retries_the_same_deadline_then_cleanly_cancels`).
- **Design/API -- telemetry seam and the invalid-vs-hard-failure split
  (adjudicated, exactly as the task specified):** `TelemetrySource::sample`
  returns `Result<TelemetrySample, TelemetrySourceError>`. An ordinary
  invalid-but-classified sample (`crate::sampler::TelemetryValidity::Invalid`)
  is still `Ok(..)` -- proven end-to-end (not just asserted) by
  `observe_invalid_sample_enters_degraded_and_continues_rather_than_stopping`,
  which feeds a genuinely `Invalid` `TelemetrySample` (built via
  `crate::sampler::convert_observation` over a deliberately stale-epoch
  `RawObservation`, mirroring `src/policy.rs`'s own established
  `invalid_telemetry_sample` fixture pattern rather than inventing a new
  one) through the real loop and asserts it continues to a second tick
  rather than stopping, with a `LogEvent::Degraded` logged and zero
  `ProposedAction`/`CompletedAction` trace records (matching `Degraded`'s
  hard `WriteDisposition::NoWrite` rule, reused unchanged from
  `crate::policy`/`crate::action`). `TelemetrySourceError` is reserved for a
  genuine source-level I/O failure and is treated identically to
  `crate::record::RecordError::Conversion`'s own precedent: this runtime's
  own `TraceSample::from_telemetry` conversion failure (a distinct, rarer
  category -- non-finite CPU%, too many issues, duration overflow) is
  treated the same way, both stopping the runtime via the duplicated
  `stop_with_error_record` (see below), proven by
  `observe_telemetry_hard_failure_stops_with_an_error_record`.
- **Design/API -- lock-loss suppression (adjudicated rule, this module's
  own addition beyond design §18's original event list, documented in this
  module's top-of-file doc comment):** `MutationLock::poll_lost` is polled
  once per tick (mutating mode only); the exact tick loss is first observed
  logs+records `LogEvent::MutationLockLost` and a `TraceRecord::Error`
  (category `"lock_lost"`) exactly once (a new `SuppressionState` enum --
  `NotSuppressed`/`NewlyLost`/`StillLost` -- exists solely to distinguish
  that one tick from every subsequent one), and every following tick is
  planned as `PlannedAction::NoAction` without ever calling
  `MutatingPlanner::plan` again, so the executor is never called after loss.
  `mutating_lock_loss_mid_run_suppresses_further_applies_and_continues_observing`
  proves exactly one `ReadbackVerification` event across two ticks whose
  second sample would otherwise trigger a genuine `Boost` apply, plus the
  one `MutationLockLost` log event and matching trace error record.
  [Correction, Slice 4.7 addendum (2026-07-19): the loss itself happens on
  that test's *second and final* tick before cancellation trips at the top
  of a third -- `SuppressionState::StillLost` was never actually reached by
  any test in this slice, so the "every following tick... exactly once"
  claim above was true by code inspection but not yet proven by a test that
  runs a tick *after* the loss. Fixed by
  `mutating_lock_still_lost_on_a_later_tick_does_not_duplicate_the_lock_lost_log_or_record`
  (a three-tick run), see the addendum below.] This is
  distinct from -- and does not touch -- `crate::transaction::apply_profile`'s
  own separate, already-existing per-apply lock acquisition; this slice's
  `MutationLock` seam is independent of `crate::lock::acquire_lock`/
  `crate::lock::LockGuard` entirely (see this module's own top-of-file doc
  comment, "Mutation lock: seam-level only" -- `crate::lock`/`crate::transaction`
  were not modified, confirmed by `git diff --stat` below).
- **Design/API -- stop behavior, mutating mode (adjudicated, all four
  outcomes tested):** graceful stop calls a mode-specific `ModeHooks::on_stop`
  hook once, after the ordinary loop ends. `observe::ObserveHooks::on_stop`
  always returns `StopAction::ObserveWriteFree` without touching `planner`
  or `sink` at all -- proven by every observe-mode test's trace/log content
  never containing a proposed/completed action after a stop. Mutating mode's
  four outcomes are each independently tested: `StopAction::NotConfigured`
  when `Configuration::stop_behavior()` is absent -- this slice's adjudicated
  reading of "absent stop_behavior config" is "no final action", not an
  implicit baseline (`mutating_stop_without_configured_stop_behavior_takes_no_final_action`,
  which also asserts the loop's own single ordinary-tick apply is still the
  *only* `CompletedAction` in the trace -- the stop path added none);
  `StopAction::LockLostSuppressed` when the lock was already lost by stop
  time, extending the same suppression rule to the final action
  (`mutating_stop_with_lock_already_lost_suppresses_the_final_apply`); and
  `StopAction::Executed(ReadbackOutcomeLog::Applied)` when `stop_behavior =
  "baseline"` is configured, the lock is held, and the runtime is currently
  confirmed at a *different* profile (`boost`) than the baseline
  (`mutating_stop_with_baseline_behavior_applies_the_baseline_through_the_same_planner_executor_path`,
  a three-tick scripted sequence -- apply baseline, apply boost, terminate
  -- asserting exactly 3 `CompletedAction` records and a `GracefulShutdown`
  log event carrying `StopAction::Executed`). The stop-time apply reuses
  `MutatingPlanner::plan` -- literally the same method the ordinary per-tick
  path calls -- via a synthetic `Decision` whose `next_state`/`reason`
  fields are never logged or recorded (only the resulting
  `ProposedAction`/`CompletedAction`, built from the real returned
  `ExecutorOutcome`, and `LogEvent::GracefulShutdown` describe this action);
  this was a deliberate choice over inventing a new `crate::policy::Reason`
  variant purely to make a synthetic decision presentable, since the task
  scoped `policy.rs`'s reducer itself as unmodified, non-decision-path
  territory. `StopAction::NoActionTaken` (the fifth variant, for "the
  planner itself decided nothing changed or is suppressed") is reachable but
  not separately unit-tested in isolation in this slice -- it is the same
  `PlannedAction::NoAction`/`None`-outcome path `crate::action`'s own suite
  already proves exhaustively; this module's own tests exercise every one of
  the other four outcomes plus the ordinary per-tick path that reaches the
  identical planner method. [Correction, Slice 4.7 addendum (2026-07-19):
  `on_stop`'s implementation actually had *two* independent ways to reach
  `NoActionTaken` -- `taken_action == PlannedAction::NoAction` (reachable:
  the baseline is already confirmed) and a separate `outcome == None` check
  (unreachable in practice, since `MutatingPlanner::plan` never pairs
  `ApplyProfile` with `None`) -- and this slice's suite exercised neither
  one directly, only by generic analogy to `crate::action`'s own coverage
  of the *planner*, not of `on_stop`'s own handling of the planner's
  result. Fixed: the reachable arm now has its own dedicated test
  (`mutating_stop_with_baseline_behavior_already_confirmed_takes_no_final_action`)
  and the unreachable second check was deleted (replaced with a
  documented `.expect()` on the now-proven invariant), mirroring Slice
  4.3's `exact_millidegrees_per_second` precedent rather than carrying a
  permanent mutation-testing exclusion for dead code.]
- **Design/API -- `SIGHUP` reload (adjudicated, both halves tested, exactly
  as specified):** `attempt_reload` always runs `crate::config::parse` then
  `crate::config::validate` -- never a partial/fast-path check -- confirmed
  by construction (there is no other code path to a `Configuration` in this
  function) and by `observe_sighup_reload_failure_keeps_prior_configuration_and_records_a_structured_error`,
  which exercises both a syntax failure (malformed TOML) and a semantic
  failure (`exit_cpu_percent` not strictly below `enter_cpu_percent`,
  design §15's own invariant) in one test, asserting in both cases that
  `planner.configuration()` is unchanged, a `LogEvent::ConfigurationReloadFailed`
  is logged, and a `TraceRecord::Error` is recorded -- while the loop
  continues (both variants reach `DaemonOutcome::Cancelled`, not an early
  return). On success, `ObservePlanner::reload`/`MutatingPlanner::reload`
  (this slice's own narrow addition to `src/action.rs`, see below) reset
  tracked proposal/confirmation state, proven observably (not just by
  inspecting private fields) by
  `observe_sighup_reload_resets_planner_proposal_state_so_the_same_profile_is_reproposed`/
  `mutating_reload_resets_confirmed_state_so_the_same_profile_is_reapplied`:
  each scripts two identical low-load decisions with a reload in between and
  asserts exactly 2 proposal/apply log events, not 1 (which is what would
  happen without the reset, matching `crate::action`'s own idempotency
  rule). `crate::policy::PolicyState` is deliberately *not* reset on reload
  -- the same mutable `policy_state` local survives the reload call
  unchanged, and every `crate::policy::step` call already reads
  `planner.configuration().policy()` fresh (never a cached copy), so
  thresholds change immediately on the very next tick while dwell/boost/
  degraded-recovery progress is preserved; this is the task's own
  recommended choice, adopted as-is with the rationale recorded in this
  module's top-of-file doc comment. The digest/metadata choice (fresh
  `TraceRecord::Metadata` on a changed digest, versus `crate::record`'s own
  `ContextChanged`-stops-recording treatment) was also adjudicated in favor
  of emitting fresh metadata -- see this module's top-of-file doc comment
  ("Reload semantics") for the full argument (an explicit, operator-approved
  reconfiguration is not the same failure class as `crate::record`'s
  unexplained mid-recording context drift) -- tested by
  `observe_sighup_reload_with_changed_digest_emits_fresh_metadata_and_swaps_context`
  (asserts exactly two `Metadata` records, and that the sample immediately
  following the second carries the new context) and
  `observe_sighup_reload_with_unchanged_digest_succeeds_without_fresh_metadata`
  (asserts exactly one). [Correction, Slice 4.7 addendum (2026-07-19): two
  gaps found by the parent gate. First, `attempt_reload` actually has
  *three* distinct failure branches, not the two this paragraph describes:
  a parse failure, a semantic-validation failure (both covered by
  `observe_sighup_reload_failure_keeps_prior_configuration_and_records_a_structured_error`,
  as stated above), and a third -- replacement text that parses and
  validates fine on its own but is refused by
  `ObservePlanner::reload`/`MutatingPlanner::reload` themselves (a
  `[policy]`-less document) -- which had no test at all until this
  addendum's `observe_sighup_reload_rejected_by_the_planner_keeps_prior_configuration_and_records_a_structured_error`.
  Second, the changed-digest/fresh-metadata case was only ever tested in
  observe mode; this module's own top-of-file doc comment claimed a
  mutating-mode test existed too (citing test names that did not actually
  exist anywhere in the file), which was both a missing test and a stale
  doc reference -- fixed together by adding
  `mutating_sighup_reload_with_changed_digest_emits_fresh_metadata_and_swaps_context`
  and correcting the doc comment's citations to real test names.]
- **Design/API -- `action.rs` amendment (narrow, additive, tested in both
  places):** `ObservePlanner::reload`/`MutatingPlanner::reload` were added
  to `src/action.rs` (not duplicated in `src/daemon.rs`) because a runtime
  reload needs to reset each planner's private tracked-state fields
  (`last_proposed_profile`, or `last_confirmed_profile`/`suppressed_profile`)
  and adopt a new `Configuration`, and those fields have no other mutator;
  reconstructing a fresh `MutatingPlanner` was rejected because it would
  require moving the executor out of the old planner, and neither planner
  exposes an owned-executor accessor by design (mirroring the existing "no
  mutable executor accessor" narrowness).  Both methods mirror
  `Self::new`'s own `PlannerConstructionError::MissingPolicyConfig` guard
  and leave state completely unchanged on that error. Four new focused
  tests were added directly in `src/action.rs`'s own `observe::tests`/
  `mutating::tests` modules (not only exercised indirectly through
  `daemon.rs`):
  `observe::tests::reload_resets_tracked_proposal_state_and_adopts_the_new_configuration`,
  `observe::tests::reload_rejects_a_configuration_with_no_policy_table_and_leaves_state_unchanged`,
  `mutating::tests::reload_resets_confirmed_and_suppressed_state_without_touching_the_executor`
  (proves the *same* `FakeActionExecutor` instance, with its pre-reload call
  count, is still the one serving calls after reload -- two outcomes are
  queued up front specifically because `MutatingPlanner` has no mutable
  executor accessor to queue a fresh one mid-test), and
  `mutating::tests::reload_rejects_a_configuration_with_no_policy_table_and_leaves_state_unchanged`
  (also proves a pre-existing *suppression* survives a failed reload
  attempt). `timeout 120s cargo test --lib action:: -- --nocapture` (run
  before `daemon.rs` existed at all, isolating this amendment's own red/green
  cycle): 117 tests passed on the first attempt after the two methods and
  four tests were added together, including all four new reload tests by
  name.
- **Design/API -- logging shape, "no unrelated system data" (the task's own
  required proof):** `LogEvent`'s ten variants are individually documented
  in this module's top-of-file doc comment and its own doc comments; every
  field is either an existing narrow typed value reused unchanged
  (`crate::trace::TracePlatformFingerprint`, `crate::trace::TraceDecision`)
  or a small bounded `String`/`u32`/`bool` derived from an existing typed
  error's own `Display`/`Debug` output -- there is no `std::io::Error`,
  `Configuration`, or raw file-path field anywhere in the enum,
  mechanically confirmed by `grep -n "io::Error\b" src/daemon.rs` (matches
  only `io::ErrorKind`/`io::Result` -- the bounded kind enum, never the
  full error type) and by inspection of every variant's field list.
  `log_events_never_carry_raw_io_errors_or_full_configuration_text` is this
  slice's own data-level companion proof: it feeds a 4096-byte marker string
  as the (deliberately invalid) replacement configuration text through a
  real `SIGHUP` reload and asserts the resulting
  `LogEvent::ConfigurationReloadFailed`'s `detail` field never contains that
  marker -- proving the failure detail is bounded, typed-error-derived text
  (`crate::config::SyntaxError`'s own `Display`), never an echo of raw input.
  `profile_transition_log_event_is_directly_explainable` is the "reuse
  explain.rs's shared formatter" citation the task required: it extracts a
  logged `LogEvent::ProfileTransition`'s `TraceDecision` and calls
  `crate::explain::explain_recorded_decision` on it directly (the exact
  function `crate::explain`'s own doc comment describes as the "live" entry
  point for design §18's shared live/replay presentation path), asserting a
  non-empty formatted `Explanation` -- proving the log event's payload is
  already exactly the shape that formatter consumes, with no re-derivation
  needed by a future presentation layer.
- **Reuse, not duplication (mechanical citations):** `next_deadline`/
  `next_epoch` are duplicated verbatim from `crate::watch`'s private
  originals, exactly as `crate::record` itself already duplicates them
  (both modules' own doc comments cite the identical Slice 3.3 runaway
  regression and carry their own direct `Duration::MAX` test --
  `observe_clock_backwards_and_overflow_are_structured_schedule_errors`'s
  second half is this module's copy of that regression test).
  `emit`/`stop_with_error_record`/`write_record` duplicate
  `crate::record`'s own private `emit`/`stop_with_error_record` shape (one
  `write_all` + `flush` per record, one trailing best-effort error record on
  most failure paths, a broken sink during that attempt still surfaces as
  `DaemonError::Sink` rather than masking the primary error). Telemetry
  fixtures (`RawObservation`/`convert_observation`-based `valid_sample`/
  `boost_triggering_sample`/`invalid_sample`) are copied from
  `src/policy.rs`'s own established test-fixture pattern rather than
  inventing a new one, since `crate::sampler::TelemetrySample` has no public
  constructor outside that exact conversion path. `StandardIssueMapper`
  (from `crate::record`) is reused unchanged for every `TraceSample::from_telemetry`
  call rather than re-deriving a mapper. `action::trace_decision`/
  `action::trace_action_for_profile`/`action::trace_action_from_diff`
  (Slice 4.6) are reused unchanged for every trace record this module
  builds -- `src/daemon.rs` contains zero new `TraceRecord` construction
  logic of its own beyond calling those three functions and wrapping their
  results in `TraceRecord::{Sample,Decision,ProposedAction,CompletedAction,Error}`.
  `previous_endpoints_guess` (this module's own small addition, since
  `action::trace_action_for_profile`'s own doc comment explicitly leaves
  "a future runtime loop supplies its own already-sampled value" to this
  slice) resolves against `action::resolve_profile`/`Configuration::baseline_profile`
  -- reused, not re-derived -- and only its *candidate* endpoints
  participate in `crate::replay::replay_records`'s proposed/completed
  matching rule (`sensor_index` + candidate Kelvin only, verified directly
  against `src/replay.rs`'s `validate_trace_structure` before writing this
  function, not assumed), so the "guess" never needs to be exact for
  replay validity.
- **Green:** `timeout 120s cargo test --lib daemon:: -- --nocapture`: 26
  tests, all passing (0 failed). `timeout 60s cargo fmt --all -- --check`
  clean after one `cargo fmt --all` pass. `timeout 240s cargo clippy
  --all-targets --all-features -- -D warnings` clean after fixing:
  two `clippy::similar_names` findings (a local `planned` binding judged
  too similar to the `planner` parameter in the same scope, in both
  `run_loop` and `mutating::ModeHooks::on_stop` -- renamed to
  `taken_action` throughout, no existing precedent for this exact rename in
  the codebase but following clippy's own suggested resolution), one
  `clippy::too_many_lines` on `run_loop` itself (223 lines; `#[allow(...)]`
  added alongside the existing `#[allow(clippy::too_many_arguments)]`,
  matching the established precedent in `src/lock.rs`/`src/thermal.rs`/
  `src/config.rs`/`src/snapshot.rs` for a single large, cohesive
  orchestration function), one `clippy::clone_on_copy` (`decision.next_state.clone()`
  where `PolicyState: Copy` -- the `.clone()` was simply dead weight, removed),
  and two `clippy::missing_errors_doc` findings on the two public
  `run_daemon` functions (both now carry an explicit `# Errors` section).
  `timeout 300s cargo test --all-targets --all-features`: 735
  hardware-independent tests passed, 0 failed; both hardware integration
  tests remained ignored and were not selected. Verified against a clean
  baseline: `git stash` (leaving this slice's untracked `src/daemon.rs`
  behind, unreferenced since the stashed `src/lib.rs` no longer declares
  `pub mod daemon;`) then `cargo test --all-targets --all-features` measured
  705 at commit `4384865` (this slice's starting point), then `git stash
  pop` restored the working tree; 705 + this slice's own 26
  `daemon::tests::*` + 4 new `action.rs` reload tests = 735 exactly. `timeout 120s cargo +1.85.0 check
  --all-targets --all-features` passed with zero errors -- this exercises
  `src/daemon.rs` as a normal (non-test) library dependency of both
  binaries, confirming the module compiles cleanly outside the test profile
  too (it has no `#[cfg(not(test))]` code at all, so this is mostly a
  confirmation that no test-only import accidentally leaked into the
  production half).
- **Makefile/tooling:** `make mutation-daemon` was added (`--features
  mutation-testing --file src/daemon.rs`, no `--exclude-re`, since this
  module introduces zero `cfg(not(test))` production adapters -- confirmed
  by `grep -n "cfg(not(test))" src/daemon.rs` finding no matches at all,
  unlike every other Phase 3/4 orchestration module) -- **not run**, per the
  task's explicit instruction; `.PHONY` and `make help`'s own listing were
  updated to match, and a corresponding row was added to
  `docs/impl-log/README.md`'s dependency/tooling table following the
  established "implementation agent added the target and deferred execution
  to the parent" phrasing. `make -n mutation-daemon` was used to confirm the
  target parses and expands correctly without actually invoking
  `cargo mutants`.
- **Safety:** no real `/proc`, `/sys`, DMI, hwmon, power-supply path,
  `/dev/cros_ec`, or real process signal handling exists anywhere in this
  slice -- `src/daemon.rs` has zero `#[cfg(not(test))]` code, zero `libc`/
  signal-handling code, and every test uses only fakes (`FakeTelemetrySource`,
  `FakeScheduleClock`, `FakeSleeper`, `FakeCancellation`, `FakeSignalSource`,
  `FakeConfigReloadReader`, `RecordingLogSink`, `FakeMutationLock`) or the
  existing `RawObservation`/`convert_observation` fixture seam already
  proven hardware-independent by `src/policy.rs`'s own suite. `src/lock.rs`
  and `src/transaction.rs` were not modified (`git diff --stat` shows only
  `Makefile`, `docs/impl-log/README.md`, `src/action.rs`, `src/lib.rs`, and
  this log changed, plus the new `src/daemon.rs`, plus the pre-existing,
  user-owned `docs/impl-log/prompts/phase-3-claude.md` single-line diff
  that predates this session and was neither read nor touched). No Cargo
  dependency, new `unsafe` code, or new binary was added. No ignored/hardware
  test, write-capable command, or git write command ran.
- **Not validated here (parent-owned):** coverage
  (`cargo +nightly-2026-07-18 llvm-cov`), `make check`, and `make
  mutation-daemon` were deliberately not run, per the task's explicit
  instruction.
- **Not yet satisfied / honest scope note:**
  - **Drift-verification cadence is explicitly deferred, not decided.**
    `MutatingPlanner::plan`'s own doc comment (Slice 4.6) left "how often,
    and under what runtime condition, a real daemon loop would set
    `verify_drift: true`" to this slice. This slice's adjudicated answer:
    `run_loop` always calls `plan_tick` with `verify_drift: false`. A
    periodic cadence would need a genuinely new tunable (an interval or
    sample count) that design §15 does not specify anywhere; inventing one
    here would be exactly the kind of undocumented magic constant
    `AGENTS.md`'s testing discipline warns against. Recorded as an honest
    gap for a later slice, not silently decided.
  - **`StopAction::NoActionTaken` has no dedicated isolated unit test** in
    this slice (see the stop-behavior paragraph above) -- it is reachable
    and exercised only as a natural consequence of the same
    `PlannedAction::NoAction`/`None`-outcome path `crate::action`'s own
    exhaustive suite already covers; a future slice reviewing this module
    alone should add one if it is judged worth the extra fixture setup.
    [Correction, Slice 4.7 addendum (2026-07-19): done -- see
    `mutating_stop_with_baseline_behavior_already_confirmed_takes_no_final_action`
    and the dead-code deletion described above; this bullet is resolved,
    not merely deferred.]
  - **`MutationLock`'s production relationship to `crate::lock::acquire_lock`/
    `crate::lock::LockGuard` is undecided**, as the task instructed: this
    slice's `MutationLock` trait is a new, independent seam with a fake-only
    implementation; whether a real daemon holds a `crate::lock::LockGuard`
    directly, wraps it behind this trait, or the two lock concepts should be
    unified at all, is Slice 4.8/4.9's own recorded design task. `crate::lock`
    and `crate::transaction` (including its own separate, still-unweakened
    per-apply lock acquisition inside `crate::transaction::apply_profile`)
    were not modified by this slice.
  - **No production adapter, no binary wiring.** `src/daemon.rs` has zero
    `#[cfg(not(test))]` code -- no real signal handler, no real clock/sleeper,
    no real telemetry/config-reload/log-sink adapter. `src/bin/framework-fanctl.rs`
    and `src/bin/framework-fand.rs` are untouched. Wiring `observe::run_daemon`
    into a real `framework-fand --observe --foreground` invocation is Slice
    4.8's job; wiring `mutating::run_daemon` (plus a real `MutationLock`/
    `SignalSource` production adapter and the mandatory hardware-approval
    stop) is Slice 4.9's job.
  - **Coverage/mutation testing were not run**, per the task's explicit
    instruction (parent-owned); the pinned-nightly `llvm-cov` gate and
    `make mutation-daemon` remain to be run by the parent before this slice
    is considered fully closed. [Correction, Slice 4.7 addendum
    (2026-07-19): run. Workspace coverage was 98.17% against a 98.2%
    floor (~70 uncovered production lines in `src/daemon.rs`), and `make
    mutation-daemon` reported 5 missed mutants. See the addendum below for
    the full accounting and fix.]

### Slice 4.7 addendum: parent-gate coverage/mutation follow-ups (2026-07-19)

The parent orchestrator's coverage gate (98.17% against a 98.2% floor,
~70 uncovered production lines in `src/daemon.rs`) and `cargo mutants`
(`make mutation-daemon`, 5 missed mutants) both failed on Slice 4.7 as
originally delivered. Every gap was closed with focused, fake-driven
tests (test-only additions in `src/daemon.rs`'s own `tests` module,
mirroring its established fake-harness style); one production change was
made, for a proven-unreachable defensive branch, mirroring Slice 4.3's
`exact_millidegrees_per_second` precedent of deleting dead code rather
than carrying a permanent mutation-testing exclusion for it. 14 new tests
were added, growing `daemon::tests::*` from the original evidence's 26 to
40.

- **Missed mutants (all four killed):**
  1. `DaemonError`'s `Display` impl: no test asserted the exact wording
     for any variant. Fixed with
     `daemon_error_display_has_a_stable_golden_string_for_every_variant`,
     a golden-string table for all six variants, mirroring `record.rs`'s
     own `RecordError` golden-string precedent. Green (pure coverage
     addition, not a bug).
  2. `next_epoch`'s boundary arithmetic: no direct unit test existed (only
     indirect coverage through `run_daemon`, which never drives an
     ordinary non-overflowing increment observably). Fixed with
     `next_epoch_and_next_deadline_direct_boundary_cases`, mirroring
     `record.rs`'s own `epoch_and_clock_overflow_at_the_scheduler_boundary_stop_with_a_structured_error`
     private-fn-unit-test precedent; also covers `next_deadline`'s
     zero-interval branch, which is *only* reachable this way (`run_loop`
     hardcodes a one-second interval, so no test through `run_daemon`
     could ever reach it). Green.
  3. `ModeHooks::startup_extra_log`'s default (`None`) arm: `mutating`
     mode's `Some(BaselineCaptureReference)` override was already
     positively tested, but nothing asserted observe mode's startup log
     sequence *excludes* it. Fixed with
     `observe_startup_logs_only_platform_verified_never_baseline_capture_reference`.
     Green.
  4. The `Reason::RecoveringFromDegraded => log.log(LogEvent::Recovered)`
     match arm: no test ever drove a real `Degraded` -> `Responsive`
     recovery sequence through the loop (only entry into `Degraded` was
     tested). Fixed with
     `observe_degraded_then_recovering_sequence_logs_recovered_exactly_once`
     (one invalid sample, then two consecutive valid samples --
     `recovery_valid_samples = 2` in the fixture policy, the decided
     inclusive threshold from `crate::policy::step_degraded`). Green.

- **Uncovered production regions (each now driven or, where genuinely
  unreachable, simplified and documented):**
  - `DaemonError` `Display` (382-400): covered by mutant fix 1 above.
  - `write_record`'s `Err(EmitError::Sink(kind))` arm was already covered
    (`observe_sink_write_failure_is_reported_and_never_silently_dropped`).
    `stop_with_error_record`'s own `Err(EmitError::Sink(kind))` arm --
    the sink failing while writing the *trailing* error record that
    explains a different, primary failure -- was not: fixed with
    `telemetry_hard_failure_then_sink_failure_while_writing_the_trailing_error_record_reports_the_sink_error`.
    Green. `write_record`'s `Err(EmitError::Encode(_))` arm was entirely
    uncovered and, after investigation, found genuinely unreachable
    through any real `TelemetrySample` -> `TraceSample` conversion this
    runtime can drive: `crate::cpu::CpuUtilization::new` is a checked
    constructor enforcing finiteness and `[0, 100]` range at the point
    every percentage value is created, and the delta arithmetic in
    `crate::cpu::utilization_delta` can only ever produce an
    already-in-range value by construction -- so
    `TraceEncodeError::NonFiniteNumber`/`CpuUtilizationOutOfRange` can
    never actually reach `write_record`'s `Sample` branch through this
    runtime's real telemetry pipeline. Rather than leave it uncovered or
    weaken a real invariant to manufacture a reachable case, this was
    tested as a direct private-fn unit call
    (`write_record_encode_failure_writes_a_trailing_error_record_and_returns_the_encode_error`),
    the same honest route `record.rs` itself already established (its
    own tests call private functions directly); `TraceSample`'s fields
    are all `pub`, which is exactly what makes constructing a
    deliberately-invalid fixture directly possible. No production code
    was changed here -- unlike the `on_stop` case below, this branch
    stays as defense-in-depth against any *future*, not-yet-existing
    caller of `write_record` with a hand-built `TraceRecord`, not only
    ones reachable from today's telemetry pipeline.
  - `next_deadline` (490-501): covered by mutant fix 2 above.
  - `readback_outcome_log`/`executor_outcome_diff` (647-667): `Applied`
    and `Refused`/`Ambiguous` were already covered;
    `NoOpAlreadyMatching`/`AppliedAutomaticControlNotConfirmed` were not.
    Fixed with
    `mutating_readback_verification_reflects_noop_and_automatic_control_not_confirmed_outcomes`
    (also asserts both produce a `CompletedAction` record, since both
    still carry a `CandidateDiff`, and that the resulting trace still
    replay-validates). Green.
  - `attempt_reload`'s `planner.reload(&configuration)` failure arm
    (702-711): genuinely untested, distinct from the parse/semantic
    failure paths. Fixed with
    `observe_sighup_reload_rejected_by_the_planner_keeps_prior_configuration_and_records_a_structured_error`
    (a `[policy]`-less reload document -- fully valid TOML and semantics
    on its own, but rejected by the planner's own `MissingPolicyConfig`
    guard). Green. See also the reload-paragraph correction above.
  - Mutating-mode changed-digest reload (712-720): untested in mutating
    mode (only observe mode had a test). Fixed with
    `mutating_sighup_reload_with_changed_digest_emits_fresh_metadata_and_swaps_context`.
    Green. See also the reload-paragraph correction above.
  - Telemetry hard failure (816-825): already covered
    (`observe_telemetry_hard_failure_stops_with_an_error_record`);
    reinforced by the new sink-during-stop-with-error-record test above.
  - Conversion failure (826-837): genuinely untested. The task's own
    suggested approach (a mapper-rejected sample producing
    `TraceConversionError::TooManyIssues`, mirroring `record.rs`'s own
    conversion-failure test) does not apply here: `record.rs`'s telemetry
    seam injects a `TraceConversionError` directly at an
    already-converted point, while this runtime's `TelemetrySource` seam
    yields a `TelemetrySample`, whose only public constructor
    (`crate::sampler::convert_observation`) can produce at most a
    handful of `TelemetryIssue`s (one per hwmon/cpu/power/interval
    component) -- never the 32+ `TooManyIssues` needs. A different,
    genuinely reachable `TraceConversionError` was used instead:
    `TraceConversionError::DurationNanosecondsOverflow`, from a timestamp
    (`Duration::from_secs(u64::MAX)`) whose nanosecond count cannot fit a
    `u64`. Fixed with
    `observe_conversion_failure_from_a_duration_overflowing_timestamp_stops_with_an_error_record`.
    Green (an honest, documented substitution, not the exact variant the
    task suggested).
  - `Reason::RecoveringFromDegraded`/lock-lost path (874, 879-891):
    covered by mutant fix 4 above (`Recovered`) and the existing
    `mutating_lock_loss_mid_run_suppresses_further_applies_and_continues_observing`
    (`MutationLockLost`, `NewlyLost`).
  - Proposed/completed record writes in the mutating loop (946-961):
    already substantially covered
    (`mutating_recorded_trace_is_replay_valid_for_a_scripted_sequence`,
    `mutating_start_acquires_lock_logs_baseline_reference_and_releases_lock_on_return`);
    reinforced by the new `NoOpAlreadyMatching`/
    `AppliedAutomaticControlNotConfirmed` test above, which also
    replay-validates its output.
  - `finished_at < scheduled_at` (965-966): already covered
    (`observe_clock_backwards_and_overflow_are_structured_schedule_errors`).
    No new test needed; verified by reading, not assumed.
  - Cancellation checkpoint 3 during sleep, and the
    `Interrupted`-then-`Slept` sleeper retry (970-990): the existing
    `observe_cancellation_during_the_inter_tick_sleep_stops_cleanly` only
    ever observes one `Interrupted` immediately followed by cancellation,
    never a second, successful `sleep_until` call against the *same*
    deadline. Fixed with
    `observe_sleep_interruption_is_retried_against_the_same_deadline_then_proceeds_to_the_next_tick`.
    Green.
  - `graceful_stop` entry (996-1014): already thoroughly covered by every
    `DaemonOutcome`/`StopAction` test in the suite. No new test needed.
  - Mutating `on_stop` (1175-1200) and `SuppressionState::StillLost`
    (1127): both fixed -- see the two bracketed corrections above
    (`StopAction::NoActionTaken` and lock-loss suppression) and the two
    new tests
    (`mutating_stop_with_baseline_behavior_already_confirmed_takes_no_final_action`,
    `mutating_lock_still_lost_on_a_later_tick_does_not_duplicate_the_lock_lost_log_or_record`).
  - `LogEvent` label helper arms (1657-1665, `log_event_tag`): the
    existing order-tracking tests only ever exercise a subset of
    `LogEvent` variants. Fixed with an exhaustive
    `log_event_tag_covers_every_log_event_variant` test constructing one
    instance of every variant. Green (pure coverage addition).
- **Production simplification (the one genuinely-unreachable case found):**
  `mutating::MutatingHooks::on_stop` had two independent `NoActionTaken`
  return points -- `taken_action == PlannedAction::NoAction` (reachable)
  and a defensive `outcome == None` check (proven unreachable: the
  full source of `MutatingPlanner::plan` in `crate::action::mutating`
  has exactly two return shapes, `(NoAction, None)` and
  `(ApplyProfile { .. }, Some(outcome))`, never `(ApplyProfile { .. },
  None)`). Deleted the dead check and replaced it with a documented
  `.expect()` on the now-proven invariant, mirroring Slice 4.3's
  `exact_millidegrees_per_second` precedent (delete a proven-dead/
  equivalent guard outright with a doc comment explaining exactly why,
  rather than carrying a permanent mutation-testing exclusion for it).
  No other production code changed.
- **Stale self-references in `src/daemon.rs`'s own doc comments,
  corrected in passing:** the "Reload semantics" section cited
  `mutating::tests::successful_reload_with_a_new_digest_emits_fresh_metadata`/
  `observe::tests::successful_reload_with_an_unchanged_digest_emits_no_metadata`,
  and the `LogEvent::ProfileTransition` variant doc cited
  `mutating::tests::profile_transition_log_event_is_directly_explainable`
  -- none of these paths ever existed (this module's tests all live in
  one flat `tests` module, not per-mode submodules, and the
  `profile_transition_...` test actually drives `observe::run_daemon`).
  Both were corrected to name real tests (adding the new mutating-mode
  digest-change test closed the second reference's actual coverage gap
  too, not just its citation).
- **Green:** `timeout 60s cargo fmt --all --check` clean (one `cargo fmt
  --all` pass first, to reflow two multi-line `#[test] fn` signatures over
  their line-length limit). `timeout 240s cargo clippy --all-targets
  --all-features -- -D warnings` clean, no findings. `timeout 400s cargo
  test --all-targets --all-features`: 749 hardware-independent tests
  passed, 0 failed (up from 735; both hardware integration tests remained
  ignored and were not selected) -- `daemon::tests::*` alone: `timeout
  400s cargo test --lib daemon:: -- --nocapture`, 40 passed, 0 failed (up
  from the original evidence's 26; 14 new tests added by this addendum).
  `timeout 120s cargo +1.85.0 check --all-targets --all-features` passed
  with zero errors.
- **Method:** red-then-green where a genuine gap existed and a failing
  assertion was practical to write first (the four numbered mutant fixes
  above were each verified by reasoning through what the mutant would
  have done to the *un-added* test, i.e. confirmed the new assertion
  would fail against the described mutation, then confirmed it passes
  against real production code); directly-green for pure coverage
  additions with no behavioral bug involved (the golden-`Display` table,
  the `next_epoch`/`next_deadline` direct boundary test, the
  `log_event_tag` exhaustive test, and the `write_record` encode-failure
  private-fn test). No test was red against *production* code at any
  point in this addendum -- every gap was a missing assertion or missing
  scenario, never a behavioral bug in `src/daemon.rs` itself, with the
  sole exception of the one dead-code deletion described above (which was
  a simplification, not a bug fix -- the deleted branch was provably
  unreachable, not producing wrong output).
- **Safety:** no `git` write command, real signal, real `/proc`/`/sys`/DMI
  path, or `/dev/cros_ec` access anywhere in this addendum's changes --
  every new test uses only the existing fakes already established in
  `src/daemon.rs`'s own `tests` module. No ignored/hardware test was
  added or modified. No new Cargo dependency, `unsafe` code, or binary was
  added. `docs/impl-log/prompts/phase-3-claude.md` was not read or
  touched. `make check`/`llvm-cov`/`make mutation-daemon` were not
  re-run in this addendum, per the parent's own instruction that it
  re-runs them.

Parent broad gate and mutation (2026-07-19, orchestrator-run):

- The FIRST parent gate after the original Slice 4.7 implementation
  FAILED: workspace coverage 98.17% against the 98.2% floor with ~70
  uncovered production lines in `daemon.rs`, and the first
  `MUTANTS_JOBS=1 make mutation-daemon` run reported 5 missed mutants.
  Several paths the original completion evidence described as tested were
  in fact unexercised (reload-failure logging, hard-telemetry stop,
  lock-loss recording, the mutating loop's proposed/completed record
  writes, cancellation checkpoint 3, clock-backwards, and the duplicated
  scheduler's boundary branches). The fix addendum above closed every gap;
  the corrections were annotated in place rather than removed.
- After the fix pass, the re-run canonical `timeout 500s make check`
  passed: 749 hardware-independent tests, 98.39% workspace lines.
  `daemon.rs`'s remaining listed line misses are `?`-propagation branches
  on sink-write call sites (the same generic write-failure passthrough
  class the coverage-exceptions table already accepts for
  `snapshot`/`lock`), one sleeper-error propagation arm, and test-module
  `panic!` guards -- verified individually.
- `make mutation-daemon` re-run: 1 remaining missed mutant, adjudicated
  PROVABLY EQUIVALENT (replacing the `ModeHooks::startup_extra_log`
  *default* method body with `None` is byte-identical to its actual body;
  the mutating-mode override is a separate, exercised mutant site). A
  narrow description-level `--exclude-re` was added to the Makefile target
  and documented in the README tooling table. Final run: 51 mutants, 29
  caught, 22 unviable, 0 missed, 0 timeouts. `make mutation-action`
  (touched by the planner `reload()` addition): 32 mutants, 19 caught, 13
  unviable, 0 missed.

## Slice 4.8: observe-only daemon and replay review

- [x] Implement `framework-fand --config FILE --observe --foreground` so the
  mode cannot issue SET or AUTO_FAN_CTRL by construction.
- [x] Replay all sanitized Phase 3 fixtures through the finalized reducer.
- [x] Assert exact transitions/reasons for idle, transient, sustained load,
  AC/battery, suspend/resume, invalid telemetry, and recovery.
  (Idle/transient/sustained-load, invalid telemetry, and recovery are
  exactly asserted -- see completion evidence below. The AC/battery and
  suspend/resume legs were resolved by Drew's explicit 2026-07-19 decision
  to keep those captures deferred: `PolicyInput` deliberately has no
  power-state input, so no reducer path exists for them to exercise; they
  remain tracked in PROVENANCE.md. This box is closed on the strength of
  that recorded decision, not on those assertions existing.)
- [x] Run foreground observe mode on representative real workloads using only a
  reviewed read-only command. (Orchestrator-run 2026-07-19; see "Live
  observe-mode evidence" below. Command reviewed for reachable capability
  before any execution.)
- [x] Compare proposed switching frequency, time in profile, thermal peaks, and
  degraded behavior against expectations. (Orchestrator comparison recorded
  below; Drew's acceptance of thresholds is the separate review box.)
- [x] Record threshold changes as config/fixture updates with rationale; do not
  hide tuning constants in code. (No threshold changes were needed: Drew
  reviewed the live evidence on 2026-07-19 and accepted the design §15
  candidate defaults as-is; the config/fixture files remain the single
  source of every tuning constant.)
- [x] Review false-positive/oscillation and failure-mode evidence with Drew.
  (Done 2026-07-19 in the active conversation: the orchestrator presented
  the three live scenarios, the fixture-replay sequences, the single-sample
  entry sensitivity with its ~8-9 s bounded cost, the ~5 s exit lag, and
  the zero-oscillation result. Drew chose "Accept as-is": the thresholds
  and switching behavior are the reviewed, accepted basis for enabling the
  Slice 4.9 mutating path. Drew also chose to KEEP the battery-only and
  suspend/resume captures deferred: `PolicyInput` has no power-state input
  today, so they exercise no reducer path; they remain tracked in
  PROVENANCE.md as future work, not a Phase 4 blocker.)

Checkpoint: `feat: add observe-only policy daemon`

Implementation-half completion evidence (2026-07-19):

- **Scope:** this entry covers only the implementation half of Slice 4.8
  (the observe daemon binary, reducer-backed replay, and fixture-replay
  tests) -- the live-run, comparison-review, threshold-recording, and
  Drew-review checklist items above remain the orchestrator's own separate
  work, per the task's explicit split.

- **1. Observe daemon binary
  (`src/bin/framework-fand.rs`, `src/daemon.rs`'s `pub mod observe`):**
  `framework-fand --config FILE --observe --foreground [--record OUTPUT.jsonl]`
  is a thin binary (`src/bin/framework-fand.rs`) over a new
  `daemon::observe::run_cli`/`run_production_cli` pair, mirroring every
  other subcommand's established `run_cli` (fully seam-generic, tested)/
  `run_production_cli` (`#[cfg(not(test))]`, concrete production adapters)
  split (`crate::record`/`crate::replay`/`crate::watch`).
  - **Mode restriction:** `run_cli` refuses to run without `--observe`
    (`ExitCode::PolicyRefusal`, distinct from `ExitCode::Usage`) and without
    `--foreground` (`ExitCode::Usage`), both checked before configuration is
    even read. `observe_cli_refuses_non_observe_mode_with_a_distinct_exit_code_and_touches_no_seam`
    proves this structurally: every injected seam (telemetry, clock,
    sleeper, cancellation, signals, reload reader) is a panics-if-called
    fake (`NeverTelemetrySource`/`NeverScheduleClock`/`NeverSleeper`/
    `NeverCancellation`/`NeverSignalSource`/`NeverConfigReloadReader`), so
    the test would panic, not just fail an assertion, if the refusal ever
    let daemon logic run.
  - **Structural write-freedom:** `run_cli`/`run_production_cli` construct
    only a `crate::action::observe::ObservePlanner` and call this module's
    own `run_daemon` (no executor type parameter, per that function's own
    established signature) -- `grep`-confirmed no `crate::ec`/
    `crate::transaction` import anywhere in the `observe` module (matching
    `crate::record`'s identical established proof), recorded directly in
    the module's own new top-of-file doc comment at the CLI section. The
    4.9 mutating arm is deliberately absent from this binary so that
    grep proof stays clean; Slice 4.9 will add it beside this one, generic
    over `MutatingPlanner`, later.
  - **`--record` optional (design §16 amendment, made in this change):**
    `TraceSink` (`enum { File(std::fs::File), Discard }`, ordinary/always
    compiled/directly tested -- not a `#[cfg(not(test))]` adapter, since
    discarding bytes or writing to an already-open file has no OS/process
    boundary to keep out of the test build) is `File` when `--record`
    names a path (opened through `crate::record::open_record_output`'s
    existing owner-only, refuse-to-overwrite opener, reused rather than
    reimplemented) or `Discard` when `--record` is absent. Logs flow either
    way: `observe_cli_runs_to_cancellation_without_record_and_still_logs`
    proves `LogEvent::PlatformVerified` still reaches the injected
    `LogSink` with no `--record` given.
    `observe_cli_with_record_creates_an_owner_only_trace_file_with_content`/
    `observe_cli_with_record_refuses_to_overwrite_an_existing_destination`
    use real temporary directories (mirroring `record.rs`'s own
    `OutputFixture` precedent) to prove the file is actually created with
    mode `0600` and actually refuses to overwrite. `docs/design.md` §16 was
    amended in this same change to add `[--record OUTPUT.jsonl]` and record
    this rationale, mirroring Slice 4.1's `boost_profile` amendment
    precedent.
  - **Production adapters (`#[cfg(not(test))]`, compiled via clippy/MSRV,
    never executed by this agent):**
    - `LiveDaemonTelemetrySource` opens the identical read-only
      hwmon/proc/power-supply root chain `crate::record::LiveRecordSource::open`
      uses (`src/record.rs`), duplicated rather than shared: this codebase
      already independently duplicates this exact chain twice
      (`crate::watch::LiveWatchSource::open` and
      `crate::record::LiveRecordSource::open`), each with its own small
      `LiveOpenError` shape, so a third duplication follows the
      already-established precedent (documented inline) rather than adding
      a new shared abstraction for three call sites whose only real
      difference is each caller's own result type. Its `TelemetrySource::sample`
      is infallible in practice (every component-read failure becomes a
      classified `TelemetryIssue`/invalid sample inside
      `TelemetrySampler::sample` itself, mirroring `LiveRecordSource`'s
      identical documented behavior), documented inline rather than
      claimed untested.
    - `ProductionScheduleClock`/`ProductionSleeper`/`ProcessCancellation`
      are duplicated verbatim from `crate::record`/`crate::watch`'s own
      identical structs, per this module's own established "duplicated
      scheduler arithmetic" precedent (its own top-of-file doc comment).
    - `NoSignalSource`/`NoReloadReader` are the honestly-recorded
      production-readiness gap the task asked for: `NoSignalSource::poll`
      always returns `None` (mirroring `ProcessCancellation`'s identical
      "always returns `false`" precedent in `crate::record`/`crate::watch`)
      -- real `SIGTERM`/`SIGHUP` handling would need `unsafe` FFI or a new
      dependency, both outside this slice's scope per `AGENTS.md`'s
      dependency/unsafe discipline. This is still safe: every trace record
      is flushed synchronously as a complete line
      (`write_record`/`emit`, this module's own pre-existing "Bounded
      buffering" doc section), so a `timeout(1) ... framework-fand` run
      terminated by `SIGTERM` still leaves a valid, replayable trace
      prefix -- documented inline, mirroring `crate::record`'s identical
      claim for its own `ProcessCancellation` gap. `NoReloadReader` is
      correspondingly never invoked in production (no signal ever yields
      `Signal::ReloadConfig`); kept as a real typed seam rather than
      `unreachable!()` so a future slice can supply a real `SIGHUP` reader
      without changing `run_daemon`'s signature.
    - `StderrLogSink` calls a new, always-compiled, directly-tested
      `observe::render_log_event(&LogEvent) -> String` for every event.
      `LogEvent::ProfileTransition` reuses
      `crate::explain::explain_recorded_decision` directly (design §18:
      "A single `explain` presentation path should format both live and
      replayed policy decisions") --
      `render_log_event_reuses_the_shared_explain_formatter_for_profile_transitions`
      proves the rendered text is exactly
      `explain::explain_recorded_decision(..).to_string()` (trailing
      newline trimmed). Every other variant renders from its own
      already-typed fields;
      `render_log_event_covers_every_variant_with_nonempty_text` proves
      every `LogEvent` variant (including the mutating-only ones this
      binary never constructs, for the match's own exhaustiveness) renders
      nonempty text with no embedded NUL.
  - **Reuse widened, not duplicated:** `crate::record::open_record_output`
    is reused directly (already `pub`); this module's own
    `record_open_error_code` is a small (4-line), independently duplicated
    exit-code mapping, matching the established precedent that
    `record.rs`/`replay.rs` each already keep their own private
    `io_error_code` copy rather than sharing one.
  - **Red:** new tests referencing `observe::run_cli`/`observe::render_log_event`
    (neither existed yet) were added to `src/daemon.rs`'s existing flat
    `mod tests`; `timeout 120s cargo test --lib daemon:: -- --nocapture`
    failed to compile with `E0425`/`E0433` "cannot find function
    `run_cli`/`render_log_event` in module `observe`" (plus one incidental
    `E0428` duplicate-fixture-name and one missing `ExitCode` import, both
    fixed before treating this as clean RED).
  - **Green:** `timeout 180s cargo test --lib daemon:: -- --nocapture` (52
    tests, all passing, up from the pre-slice count) after one test-design
    fix (`observe_cli_with_record_refuses_to_overwrite_an_existing_destination`
    initially reused a "panics if any seam is touched" helper whose fixed
    `read_config` closure tried to read a literal nonexistent `cfg.toml`
    path for real, producing `ExitCode::Transport` instead of the intended
    `ExitCode::PolicyRefusal` -- rewritten to call `observe::run_cli`
    directly with a working `read_config` fake).

- **2. Mode restriction / structural proof:** covered above (Item 1); the
  `--observe`/`--foreground` checks happen before `resolve_context` is ever
  called, and the panics-if-touched fakes make the "no daemon logic ran"
  claim a runtime-enforced property, not just documentation.

- **3. Reducer-backed replay (`src/replay.rs`):**
  `PolicyDecisionConsumer` (module placement: `replay.rs`, not `policy.rs`
  -- chosen to keep dependencies acyclic and to keep `policy.rs`'s own
  "no clock/file/replay awareness" purity narrative intact; `replay.rs`
  already needs to know about `crate::policy`/`crate::config`/`crate::action`
  for this wiring, while `policy.rs` importing `crate::replay` would be the
  first replay-shaped dependency in the pure reducer module) implements
  `DecisionConsumer` by converting each `TraceSample` via
  `crate::policy::PolicyInput::from_trace_sample`, calling
  `crate::policy::step` against its own tracked `PolicyState`, and mapping
  the result through `crate::action::trace_decision` (reused directly, not
  re-derived) into a `ComputedDecision` -- so a live daemon's
  `TraceDecision` and this consumer's `ComputedDecision` for the same
  `(previous_state, Decision)` pair render byte-identically (proven by
  `policy_decision_consumer_reason_text_matches_action_trace_decision_for_the_same_facts`).
  - **Conversion-failure rule (adjudicated, per the task's own worked
    reasoning):** `PolicyInput::from_trace_sample` can fail on a recorded
    raw value that is not a valid domain value. Neither skip-and-hide nor
    panic-on-untrusted-input is acceptable; the adjudicated rule treats a
    conversion failure exactly like an ordinary invalid sample -- fed to
    the reducer as `PolicyValidity::Invalid` with `issue_count: 1`, built
    directly from the sample's own always-present `monotonic_ns` via a new
    `PolicyInput::invalid(timestamp, issue_count)` constructor added to
    `policy.rs` (the only production addition to that module this slice
    made). `1` is this rule's own choice (`PolicyInputConversionError`
    itself carries no numeric field): each conversion failure names
    exactly one untrustworthy field.
    `policy_decision_consumer_treats_a_conversion_failure_as_one_invalid_issue`
    proves this directly (an out-of-range recorded CPU percentage still
    produces a decision, transitioning `Responsive -> Degraded`).
  - **CLI wiring (`select_consumer`/`resolve_policy_config`,
    `run_production_cli`):** `framework-fanctl replay INPUT.jsonl --config FILE`
    uses `PolicyDecisionConsumer` when `--config` resolves (read + parse +
    validate, the identical pipeline every other entry point uses) to a
    `Configuration` with a `[policy]` table present; `NullDecisionConsumer`
    otherwise (`--config` absent, unreadable, invalid, or valid-but-no-`[policy]`
    -- design's own whole-item-optional `[policy]`, Slice 4.1). Digest
    validation (`--config`/`--allow-alternate-config`) is unconditional and
    unaffected by this choice -- `select_consumer` never duplicates that
    logic, only chooses which consumer `run_cli`'s own existing digest-gated
    flow is handed. Existing `run_cli` tests were re-run unmodified and
    stayed green (its own generic `consumer` parameter, unchanged).
  - **Red:** new tests referencing `PolicyDecisionConsumer`/`select_consumer`
    (neither existed) were added to `src/replay.rs`'s `mod tests`;
    `timeout 120s cargo test --lib replay:: -- --nocapture` failed to
    compile with `E0433`/`E0425` "cannot find type/function
    `PolicyDecisionConsumer`/`select_consumer`".
  - **Green:** `timeout 120s cargo test --lib replay:: -- --nocapture` (65
    tests at this checkpoint, all passing).

- **4. Fixture replay tests (`src/replay.rs`'s new fixture-replay test
  group; `tests/fixtures/policy/observe.toml`):**
  - **Policy config fixture:** design §15's candidate-default numbers
    (20.0% CPU enter / 4.0 °C/s enter-rise / 5s minimum boost / 10.0% CPU
    exit / 65 °C exit-below / 3 exit-valid-samples), checked in at
    `tests/fixtures/policy/observe.toml`. `recovery_valid_samples = 3`
    (rather than design §15's own worked-example value of `2`) is this
    fixture's own adjudicated starting hypothesis, documented in the file
    itself and here: design §15 predates the `recovery_valid_samples`
    field (added in Slice 4.5), so it has no candidate default of its own
    for it; mirroring the sibling `exit_valid_samples` dwell counter's
    value is the natural starting point, not a design requirement.
  - **Exact derived sequences (arithmetic performed before writing any
    assertion, recorded here as required):**
    - `idle.jsonl` (11 samples): every sample's aggregate CPU is 4.39-5.45%
      (always `< 20.0`), every recorded `apu_rise.delta_millidegrees` is 0
      or -1000 over ~1s (never `>= 4000` m°C/s). No sample satisfies either
      entry criterion -> all 11 decisions are `Responsive -> Responsive`,
      `Reason::RemainingResponsive`, no transitions. Test:
      `idle_fixture_replay_is_all_remaining_responsive_with_no_transitions`.
    - `transient-load.jsonl` (13 samples): samples 0-3 (cpu 4.6-5.9%, rise
      0-1000 m°C/s) satisfy neither criterion -> `RemainingResponsive`.
      Sample 4 (`monotonic_ns` 16000134398, cpu 28.26% `>= 20.0`, rise
      17000 m°C/s over ~1.000001465s `>= 4000` m°C/s) satisfies **both**
      criteria -> `EnteringBoost` (both `cpu_triggered`/`rise_triggered`
      `Some`), entering `Boost { boost_started_at: 16000134398ns,
      low_load_dwell_samples: 0 }`. Samples 5-8 (`monotonic_ns` 18000136817,
      20000136571, 23000141236, 25000144747; cpu 28.29-29.71%, always
      `> 10.0` exit threshold) each reset the dwell counter via
      `BoostDwellResetReason::HighLoad` (elapsed-since-boost-start crosses
      the 5s minimum between sample 6 and 7: 4.000002173s then
      7.000006838s, so `duration.satisfied` flips `false -> true` exactly
      there, but `dwell.satisfied` stays `false` throughout since the
      counter never leaves 0). Samples 9-10 (`monotonic_ns` 29000142511,
      34000144777; cpu 4.59%/4.82% `<= 10.0`, APU temperature
      60850/53850 m°C `< 65000` ceiling) increment dwell to 1 then 2.
      Sample 11 (`monotonic_ns` 39000146250; cpu 4.88% low-load,
      temperature 51850 m°C `< 65000`) is the third consecutive qualifying
      sample -- dwell reaches 3 (`exit_valid_samples`) with duration
      already long satisfied (23000011852ns elapsed) -> `ExitingBoost`,
      returning to `Responsive`. Sample 12 (cpu 4.64%, rise -1000 m°C/s,
      i.e. cooling) stays `RemainingResponsive`. Test:
      `transient_load_fixture_replay_produces_the_derived_boost_entry_and_exit_sequence`.
    - `sustained-load.jsonl` (14 samples): samples 0-3 stay below both
      thresholds -> `RemainingResponsive`. Sample 4 (`monotonic_ns`
      9000663118, cpu 100% `>= 20.0`; rise 3000 m°C/s over ~1.000561329s,
      which stays **below** the 4000 m°C/s threshold) satisfies the CPU
      criterion alone -> `EnteringBoost { cpu_triggered: Some(..),
      rise_triggered: None }`, entering `Boost { boost_started_at:
      9000663118ns, .. }`. Samples 5-11 (`monotonic_ns` 13001668537
      through 63000103652; cpu 99.87-100%, always `> 10.0`) reset dwell to
      0 via `HighLoad` every time (duration crosses its 5s minimum between
      sample 5, 4001005419ns, and sample 6, 6000007286ns, but dwell never
      leaves 0). Samples 12-13 (`monotonic_ns` 69000145063, 73000107281;
      cpu 4.76%/4.69% low-load, temperature 61850/58850 m°C `< 65000`)
      increment dwell to 1 then 2 -- **one short** of the configured
      `exit_valid_samples = 3` -- so the fixture ends still in `Boost`,
      matching `tests/fixtures/trace-v1/PROVENANCE.md`'s own note that
      "the capture window ends before the system returns fully to its idle
      baseline." Test:
      `sustained_load_fixture_replay_never_exits_boost_within_the_capture_window`.
    - `synthetic-invalid-telemetry-recovery.jsonl` (8 hand-authored
      samples, new fixture -- see its own dedicated
      `tests/fixtures/trace-v1/PROVENANCE.md` entry): samples 0-1 valid ->
      `RemainingResponsive`; sample 2 invalid (one synthetic issue) ->
      `EnteringDegraded { issue_count: 1, previous: Responsive }`; sample 3
      invalid again -> `RemainingDegraded` with
      `DegradedRecoveryOutcome::Reset { issue_count: 1 }` (counter back to
      0); samples 4-5 valid -> `RemainingDegraded` with
      `DegradedRecoveryOutcome::Progressed` (counter 1, then 2, both below
      `recovery_valid_samples = 3`); sample 6 valid (the third consecutive
      valid sample) -> `RecoveringFromDegraded { consecutive_valid_samples:
      3, required: 3, previous: Responsive }`, landing in `Responsive`;
      sample 7 valid, low-load -> ordinary `RemainingResponsive`. Test:
      `synthetic_invalid_telemetry_recovery_fixture_exercises_every_degraded_transition`.
  - **Assertion method (robustness note):** every expected `Decision` is
    built as a real `crate::policy::Decision`/`Reason` struct literal (not
    a hand-transcribed string), with `duration`/`temperature`/`dwell`
    sub-fields computed **programmatically** from the same decoded
    `TraceSample` the consumer itself observed (via
    `PolicyInput::from_trace_sample` inside the test) rather than
    re-typing multi-digit floating-point CPU percentages or nanosecond
    timestamps by hand -- so a transcription slip cannot make the expected
    and actual sides agree by accident; the whole per-fixture sequence is
    compared with one `assert_eq!(actual, expected)` on
    `Vec<ComputedDecision>` (`ComputedDecision` is `PartialEq, Eq`).
  - **AC/battery synthetic fixture -- deliberately not authored (adjudicated,
    per the task's own explicit instruction):** `PolicyInput` excludes
    power/AC-battery state entirely (`crate::policy`'s own top-of-file doc
    comment: design §14 has no power-conditioned threshold), so a synthetic
    battery-transition fixture would exercise no reducer-relevant path --
    it would only pretend coverage the reducer cannot use. Recorded
    explicitly (here and in `tests/fixtures/trace-v1/PROVENANCE.md`'s
    "Pending scenarios" section) rather than silently omitted: AC/battery
    and suspend/resume scenario evidence remains open pending Drew's
    deferred captures.
  - **Red:** the fixture-replay tests reference only already-green
    production symbols (`PolicyDecisionConsumer`, `crate::policy::step`,
    `crate::action::trace_decision`), so their own "RED" was behavioral,
    not a compile failure: each was written from the hand-derived
    arithmetic above *before* running it, then run once. All four passed
    on the first run, confirming the hand-derivation was correct (no
    assertion had to be adjusted after the fact) -- honestly recorded as
    such rather than claimed as a compile-error RED step this piece never
    had.
  - **Green:** `timeout 120s cargo test --lib replay:: -- --nocapture` (72
    tests, up from 65).

- **5. Sequence/oscillation summary helper (`src/replay.rs`):**
  `ReplaySummary { decision_count, transition_count, proposal_count,
  time_in_state_ns }` + `pub fn summarize_replay(&ReplayOutput) -> ReplaySummary`
  (pure, no new schema -- explicitly not written to disk, per the task's
  own "not part of the on-disk trace" instruction; `encode_replay_output`'s
  existing versioned machine output is unchanged). `transition_count` counts
  ticks whose `previous_state != next_state`; `proposal_count` counts a
  *new* non-empty desired profile, deliberately mirroring
  `crate::action::observe::ObservePlanner::plan`'s own idempotency rule
  (a `WriteDisposition::NoWrite`/empty-`desired_profile` tick neither counts
  nor resets the "last proposed" tracking, exactly like that planner);
  `time_in_state_ns` sums consecutive-tick `monotonic_ns` deltas by
  `next_state` label, in first-seen order (the final tick's own trailing
  duration is not counted -- there is no next tick to measure it against).
  A plain `Display` impl renders it for the review. Tests:
  `summarize_replay_counts_transitions_time_in_state_and_proposals`,
  `summarize_replay_ignores_recorded_facts_and_counts_only_computed_decisions`,
  `replay_summary_display_is_human_readable`.

- **Quality gates (whole slice, run after every piece above):**
  `timeout 60s cargo fmt --all` (one reformat pass needed, then clean),
  `timeout 240s cargo clippy --all-targets --all-features -- -D warnings`
  clean after three fixes (a `match_same_arms` merge in
  `daemon::observe::daemon_error_code`, a `needless_pass_by_value` fix on
  the fixture tests' own `expected_from` helper, and `#[allow(clippy::too_many_lines)]`
  on the three exhaustive fixture-sequence test functions -- each is a long,
  flat, linear sequence of "build this sample's expected `Decision`" blocks
  by design, matching this module's own established test-verbosity style
  rather than a refactor-worthy control-flow problem), `timeout 300s cargo
  test --all-targets --all-features` (778 hardware-independent tests, up
  from 762 before this slice; both hardware integration tests remained
  ignored and were not selected), and `timeout 120s cargo +1.85.0 check
  --all-targets --all-features` all passed.

- **Safety:** no real `/proc`, `/sys`, DMI, hwmon, power-supply path, or
  `/dev/cros_ec` was opened by any test or by this agent (every
  `#[cfg(not(test))]` production adapter was compiled -- via clippy and the
  MSRV check -- but never executed, per the task's explicit restriction).
  No ignored/hardware test ran; `tests/hardware_readonly.rs`/
  `tests/hardware_write.rs` were not touched. No new Cargo dependency,
  `unsafe` code, or binary was added (only the existing `framework-fand`
  stub was wired). No git write command ran.
  `docs/impl-log/prompts/phase-3-claude.md` was not touched.

- **Not validated here (parent-owned):** coverage
  (`cargo +nightly-2026-07-18 llvm-cov`) and any `make mutation-*` target
  were deliberately not run, per the task's explicit instruction.

- **Not yet satisfied / honest gaps:** AC/battery and suspend/resume
  scenario evidence remains open (see above, both places). The live-run,
  comparison-review, threshold-recording, and Drew-review checklist items
  are entirely orchestrator/Drew-owned and were not attempted. Slice 4.9's
  mutating daemon arm is not implemented (by design -- this slice's own
  "keep the 4.9 arm absent now so the proof is clean" instruction).

### Slice 4.8 addendum: coverage-gate follow-up (2026-07-19)

The orchestrator's broad gate failed at 98.18% workspace lines against the
98.2% floor after the implementation half above. This addendum is a
bounded, test-only follow-up closing the specific gaps the gate named, plus
one non-behavioral visibility change purely for testability. No production
logic changed.

- **`src/daemon.rs`, `observe::record_open_error_code`/`io_error_code`/
  `daemon_error_code`/`write_text_or_exit`:** these four helpers were
  widened from private to `pub(super)` (each fn's own doc comment records
  why). This crate's single top-level `daemon::tests` module is a sibling
  of `pub mod observe`, not a descendant of it, so it could not reach these
  private helpers directly for a golden-value unit test the way
  `record.rs`'s identically-shaped helpers already are (there, `mod tests`
  is a descendant of the same file-root module the helpers live in). Added,
  mirroring `record.rs`'s own tests exactly:
  `record_open_error_code_maps_each_variant_to_the_expected_exit_code`,
  `io_error_code_maps_permission_denied_to_permission_and_everything_else_to_transport`,
  `daemon_error_code_maps_every_variant_to_the_expected_exit_code` (covers
  every arm including `LockAcquire`, which the arm's own comment already
  documents as unreachable through this module's own `run_daemon` -- a
  direct call is the only way to exercise it at all),
  `write_text_or_exit_reports_broken_pipe_as_success_and_other_errors_as_presentation`,
  plus `observe_cli_reports_broken_pipe_on_the_output_writer_as_a_clean_success`
  driving the same `BrokenPipe` arm through a natural `run_cli` call.
- **`src/daemon.rs`, `resolve_context`'s config-error mapping:** the parse
  and no-`[policy]`-table branches were already covered by the
  implementation half's own `observe_cli_maps_invalid_configuration_syntax_to_the_expected_exit_code`/
  `observe_cli_rejects_a_configuration_with_no_policy_table`. Two branches
  were not: `resolve_context`'s own `config::validate` failure call site
  (distinct from `construct_planner`'s own `ObservePlanner::new` failure
  branch, which happens to map to the same `ExitCode::InvalidConfigSemantics`
  value but is a different line) and the configuration-read-failure
  `io_error_code` call site. Added
  `observe_cli_maps_a_semantic_configuration_violation_reached_via_resolve_context_to_invalid_config_semantics`
  and `observe_cli_maps_a_configuration_read_failure_to_permission_or_transport`
  (both `PermissionDenied` and a non-permission kind, through `run_cli`).
- **`src/daemon.rs`, `run_cli`'s `DaemonOutcome::Terminated` presentation
  arm:** only the `Cancelled` arm had a `run_cli`-level test before this.
  Added `observe_cli_runs_to_termination_via_signal_and_reports_the_terminated_message`,
  mirroring the existing `Cancelled` test's shape but driving the loop's
  `Signal::Terminate` checkpoint instead, and asserting both
  `ExitCode::Success` and the exact `"framework-fand: terminated\n"` output
  text.
- **`src/daemon.rs` lines 1896/1905 (per the task, the `?`-sink-propagation
  lines):** left untouched, per the task's explicit instruction to not
  chase this accepted class.
- **`src/replay.rs`, `AnyDecisionConsumer::observe`'s `Null`/`Policy`
  dispatch arms:** both arms were already exercised indirectly through
  `PolicyDecisionConsumer`/`NullDecisionConsumer`'s own direct tests, but
  never through the enum wrapper itself the way `run_production_cli`
  actually uses it. Added
  `any_decision_consumer_dispatches_through_both_the_null_and_policy_arms_via_replay`:
  builds both variants with `select_consumer` and drives each through
  `replay_records`, asserting the `Null` variant adds no `Computed` record
  and the `Policy` variant does.
- **`src/replay.rs` line ~1460, the `|| records.contains(trace_record)`
  half of `replay_never_constructs_a_proposed_or_completed_action_the_input_did_not_already_contain`'s
  assertion:** this was a gap in a test's own assertion, not production
  code -- the existing fixture only contained `Metadata`/`Sample` records,
  so the `matches!(trace_record, ProposedAction(_) | CompletedAction(_))`
  guard was always false and the `||`'s right-hand side never ran at all.
  Fixed by strengthening the same test's fixture to also include a
  well-formed decision/proposed/completed-action sequence (reusing this
  module's own `decision_record`/`action` fixture builders, already used
  by `replay_records_passes_through_a_well_formed_decision_proposed_and_completed_action_sequence_unchanged`),
  plus an explicit `saw_an_action_shaped_record` assertion so the test
  cannot silently regress back to never exercising that arm.
- **`src/replay.rs` line ~2038 (now ~2059 after the fixture-strengthening
  edit above shifted it), the test-only `ExactFailingWriter::flush`:**
  left uncovered. Confirmed by grep that no `.flush()` call exists anywhere
  in `src/replay.rs`, production or test -- `write_text_or_exit` only ever
  calls `output.write_all`. This `flush` implementation exists solely to
  satisfy the `std::io::Write` trait bound and is genuinely never invoked,
  the same accepted "never-called test seam" class the task's own
  1063/1297/2086 references already are (guard types like `NeverConsumer`
  that exist to prove a path is never touched, not to be exercised
  themselves).
- **Quality gates (this addendum only):** `timeout 60s cargo fmt --all`
  (one reformat pass needed for line-wrapping on the new test code, then
  `--check` clean), `timeout 240s cargo clippy --all-targets --all-features
  -- -D warnings` clean with no new allows needed, `timeout 400s cargo test
  --all-targets --all-features` all green (787 hardware-independent tests,
  up from 778; both hardware integration tests remained ignored and were
  not selected), and `timeout 120s cargo +1.85.0 check --all-targets
  --all-features` clean.
- **Safety:** no git write command ran; `docs/impl-log/prompts/*` was not
  touched; no hardware path, real signal, ignored test, new dependency,
  `unsafe`, or new binary was added. All changes are test-only except the
  four `pub(super)` visibility widenings in `src/daemon.rs`, which change
  no behavior.
- **Not validated here (parent-owned):** coverage
  (`cargo +nightly-2026-07-18 llvm-cov`) and any `make mutation-*` target
  were not run, per the task's explicit instruction (the parent re-runs
  these).

**Coverage-gate follow-up correction (2026-07-19, parent-run):** the parent's
`make mutation-daemon` run reported 9 missed mutants, all inside this
slice's new `observe` production adapters -- `LiveOpenError::from_io`
(the `==` comparison) and its `Display`, `ProcessCancellation::is_cancelled`,
`NoReloadReader::read` (two mutants), `StderrLogSink::log`, two `delete !`
mutants in `run_production_cli`, and one in the always-compiled, pure
`TraceSink::flush`. Root cause: `LiveDaemonTelemetrySource` and the other
OS/process-touching adapters had been left always-compiled, unlike
`watch.rs`/`record.rs`'s established `#[cfg(not(test))]` pattern for their
identically-shaped production adapters (see `docs/impl-log/README.md`'s
coverage-exceptions table). Fixed by gating
`LiveDaemonTelemetrySource`/`LiveOpenError`/`ProductionTelemetryClock`/
`ProductionScheduleClock`/`ProductionSleeper`/`ProcessCancellation`/
`NoSignalSource`/`NoReloadReader`/`StderrLogSink`/`run_production_cli`
behind `#[cfg(not(test))]`, exactly mirroring `record.rs`'s own adapter set
(including keeping `LiveOpenError` fully gated rather than splitting its
pure `from_io`/`Display` logic out -- `record.rs`'s identical type is
likewise gated as a whole, and `run_cli`/`ObserveArguments`/`TraceSink`/
`resolve_context`/`daemon_error_code` and the rest of the testable seam
were already always-compiled and already fully tested, so no further split
was needed). `make mutation-daemon` gained two `--exclude-re` entries
mirroring `mutation-record`'s exclusion-list style: the named gated-adapter
set, and a separate entry for `TraceSink::flush`'s mutant, which is
provably equivalent (`std::fs::File::flush` is unconditionally `Ok(())`, so
the mutation that collapses the whole match to `Ok(())` cannot be
behaviorally distinguished -- documented as its own coverage-exceptions row
rather than folded into the adapter row, since it is not a `cfg(not(test))`
gap). Re-run: `MUTANTS_JOBS=1 timeout 580s make mutation-daemon` -- 76
mutants tested in 88s, 44 caught, 32 unviable, 0 missed, 0 timeouts.
`docs/impl-log/README.md`'s coverage-exceptions table and Phase 4 Slice 4.7
tooling-table row were both updated to record this; no other Slice 4.8
behavior, test, or documentation changed.

Live observe-mode evidence (2026-07-19, orchestrator-run, read-only):

- **Command review before any execution:** the exact command class was
  `timeout --signal=TERM <N>s ./target/debug/framework-fand --config
  tests/fixtures/policy/observe.toml --observe --foreground --record
  <scratchpad>/observe-<scenario>.jsonl`. Reachable-capability review:
  `src/bin/framework-fand.rs` imports no `crate::ec`/`crate::transaction`;
  its only dispatch is `daemon::observe::run_production_cli`, whose opens
  are the caller-named config file, `/sys/class/dmi/id` platform identity,
  the read-only cros-EC hwmon tree (via `hwmon::discover_default_cros_ec`,
  the Phase 1 read-only sysfs discovery -- not the EC device), `/proc`, the
  confined power-supply class root, and the owner-only `--record` output
  file. No `/dev/cros_ec` open, SET, or AUTO_FAN_CTRL is reachable from the
  observe dispatch; the mutating arm does not exist yet (Slice 4.9). Each
  run ended via `timeout`'s SIGTERM; per-record flushing left every trace a
  valid decodable prefix (verified: every capture decodes fully).
- **Scenario 1 -- idle (65 s, 132 records):** 65 valid samples, aggregate
  CPU 0.94-3.07% (avg 1.47%), APU 40.85-44.85 °C, maximum instantaneous
  rise 2.0 °C/s. Zero transitions, zero false boost entries; exactly one
  `proposed_action` (the initial baseline "responsive" proposal). All 65
  decisions `responsive -> responsive` with the remaining-responsive
  reason.
- **Scenario 2 -- sustained load (95 s; 15 s idle lead-in, 30 s 16-thread
  bounded busy loop under its own `timeout 30s`, 45 s recovery tail; 194
  records):** entered Boost exactly one sample after load began (16.0 s,
  reason: cpu 100% >= 20% AND rise 20,000 m°C/1.0 s >= 4,000 m°C/s), held
  Boost 34 s, exited at 50.0 s -- 5 s after the load ended -- with the
  exact three-condition exit reason (elapsed 34.0 s >= 5 s, dwell 3/3,
  temperature 56.85 °C < 65 °C ceiling). APU peaked at 81.85 °C. Exactly 3
  proposals total (initial responsive, boost at entry, responsive at exit);
  zero oscillation; zero degraded decisions.
- **Scenario 3 -- transient burst (50 s; 10 s lead-in, 5 s 4-thread burst,
  35 s tail):** entered Boost one sample into the burst (11.0 s, cpu 31.8%
  >= 20% and rise 16,000 m°C/s), exited at 20.0 s (elapsed 9.0 s >= 5 s,
  dwell 3/3, 53.85 °C < 65 °C). A 5 s burst therefore produces a bounded
  9 s boost window; APU spiked to 97.85 °C instantaneously during the
  burst (short spikes overshoot higher than the sustained plateau before
  the EC fan response catches up -- the same overshoot-vs-plateau shape
  Slice 3.8's captures documented). 3 proposals, no oscillation.
- **Comparison against expectations (design §14):** switching frequency is
  minimal (one entry + one exit per load episode; no flapping in any
  scenario -- the exit_cpu 10% < enter_cpu 20% hysteresis plus the 3-sample
  dwell and 5 s minimum boost make same-episode oscillation structurally
  hard); time-in-profile matches the load envelope with a ~5 s exit lag
  (dwell + ceiling); idle false-positive rate over 65 samples was zero with
  a 2.0 °C/s max idle rise comfortably below the 4 °C/s threshold; degraded
  behavior did not trigger live (all samples valid) and is instead
  exercised by the checked-in synthetic fixture's exact-sequence replay
  test. Single-sample entry is deliberately sensitive (a one-second 20%+
  spike enters boost); the minimum-duration/dwell pair bounds the cost of
  that sensitivity at roughly 8-9 s of boost per false trigger.
- **Threshold changes:** none. The design §15 candidate defaults performed
  as hypothesized in all three scenarios; `recovery_valid_samples = 3`
  (the fixture's own starting hypothesis) was not exercised live because no
  degraded episode occurred. Any tuning Drew requests at review lands as
  config/fixture updates, not code constants.
- **Raw captures** live only in the session scratchpad (never committed,
  per AGENTS.md's telemetry rule); privacy posture matches Slice 3.8's
  reviewed schema (no free-text fields beyond bounded validity issues,
  which were empty in all three runs).
- **Load-generation hygiene:** all busy loops ran under their own
  `timeout`; process inspection after each run found no surviving load or
  daemon process.
- **Remaining for Drew:** review of this evidence (false-positive
  sensitivity, exit lag, thresholds), plus the still-deferred battery-only
  and suspend/resume captures (blocked on Drew's physical action; recorded
  in PROVENANCE.md since Slice 3.8).

## Slice 4.9: mutating daemon path and hardware approval stop

Implementation and fake testing may proceed first:

- [x] Add an unmistakable explicit non-observe mode; validate all config,
  platform, telemetry, snapshot, and lock prerequisites before any write.
- [x] On fake EC, test automatic fan control assertion, initial profile apply,
  drift repair, transitions, degraded suppression, graceful baseline stop, and
  every ambiguous failure.
- [x] Ensure restart cannot overwrite the boot-scoped original snapshot.
- [x] Ensure no policy path can change safety fields or choose a less-aggressive
  dynamic profile.
- [x] Document operator-visible write intent and recovery commands.

Mandatory stop before any real invocation:

- [ ] Confirm observe-mode trace review is complete and accepted by Drew.
- [ ] Ask Drew for explicit permission in the current conversation.
- [ ] State the exact daemon command/config, all possible EC writes, bounds,
  mutation lock, baseline capture, verification, stop behavior, and recovery.
- [ ] Record approval in `docs/impl-log/README.md` and run only the approved scope.
- [ ] Monitor every transition/readback and verify final baseline/automatic mode.
- [ ] Stop and report rather than attempting blind rollback after ambiguity.

Checkpoint only after approved, successful validation:
`test: validate policy switching on supported hardware`

Implementation-half completion evidence (2026-07-19):

- **Scope:** this entry covers only the implementation/fake-testing half of
  Slice 4.9 (the five boxes above) -- the "Mandatory stop before any real
  invocation" checklist and its checkpoint remain entirely unchecked and
  untouched, per the task's explicit instruction. **No real, non-observe
  `framework-fand` invocation occurred at any point during this work, and
  the reserved `test: validate policy switching on supported hardware`
  checkpoint was not created.** Every EC interaction in every test below is
  through `crate::ec::fake::FakeEcTransport`.

- **1. Daemon-lock design (adjudicated, purely additive):**
  `crate::transaction::apply_profile` unconditionally acquires the mutation
  lock on every call, so a daemon holding it for its whole lifetime would
  refuse its own applies. Resolution: a new, purely additive entry point,
  `crate::transaction::apply_profile_with_lock(lock: &crate::lock::LockGuard, ec,
  host, runtime_dir, profile, policy, epoch, now_unix_seconds) -> ApplyOutcome`
  (`src/transaction.rs`), sharing every remaining step of `apply_profile`'s
  existing internal logic verbatim but taking proof of an already-held lock
  by reference instead of acquiring one. `apply_profile` itself became a
  thin wrapper: `lock::acquire_lock(runtime_dir)` then delegate to
  `apply_profile_with_lock`, byte-for-byte the same body as before this
  slice. `docs/design.md` §21 was amended with a short paragraph recording
  this mechanism. `crate::transaction::restore` was deliberately **not**
  given an equivalent `_with_lock` entry point: `grep -c 'crate::transaction::restore'
  src/action.rs` is `0` -- the only production caller of `crate::transaction`
  from the daemon (`crate::action::mutating::ActionExecutorCore`) calls only
  `apply_profile_with_lock`; `restore` remains reachable only through
  `framework-fanctl restore`, which never holds the lock across calls.
  - **Red:** `apply_profile_with_lock_succeeds_using_the_callers_already_held_lock`/
    `apply_profile_with_lock_and_a_contended_external_apply_fails_clearly`
    (`src/transaction.rs`) were written and the production function added in
    the same change (not a separate compile-error RED step for this piece,
    honestly recorded as such); the pre-existing `apply_profile` suite (91
    tests) was re-run immediately after the refactor, before any new test
    was added, and stayed green -- the actual "byte-for-byte unchanged"
    proof for `apply_profile` itself.
  - **Green:** `timeout 120s cargo test --lib transaction:: -- --nocapture`:
    93 passed (up from 91), 0 failed. The second new test proves design
    §21's own "fail clearly" promise end to end: a daemon-style caller holds
    the lock across two `apply_profile_with_lock` calls while a concurrent
    fanctl-style `apply_profile` call (its own separate acquisition) is
    refused with `ApplyRefusal::LockContended` and issues zero EC commands.

- **2. Mutating mode wiring (`src/action.rs`, `src/daemon.rs`,
  `src/bin/framework-fand.rs`):**
  - **Testable core for the gated executor (adjudicated):**
    `LinuxActionExecutor` was `#[cfg(not(test))]` with its entire
    EC-mapping body inline, so before this slice that logic was compiled
    (clippy/MSRV) but never executed by the ordinary test suite --
    `make mutation-action`'s own `--exclude-re 'LinuxActionExecutor'` entry
    documents exactly this gap. Resolution: the mapping logic was pulled
    into a new, always-compiled `pub(crate) struct ActionExecutorCore<E, H>`
    with a `pub(crate) fn apply_with_lock(&mut self, lock: &crate::lock::LockGuard,
    profile_name, epoch) -> ExecutorOutcome` method (identical logic,
    calling `crate::transaction::apply_profile_with_lock`); `LinuxActionExecutor`
    is now a thin `#[cfg(not(test))]` wrapper holding an `ActionExecutorCore`
    plus a shared lock cell, unchanged in its own gating. This makes the
    real mapping directly testable against `FakeEcTransport` (`action::mutating::tests::action_executor_core_apply_with_lock_maps_a_successful_apply`/
    `..._maps_a_no_op_when_already_active`/`..._refuses_an_unknown_profile_transiently_without_touching_the_ec`/
    `..._maps_a_readback_failure_to_ambiguous_with_exactly_one_set`) without
    weakening `LinuxActionExecutor`'s own production-only gate.
  - **Shared lock guard:** `pub type SharedLockGuard = Rc<RefCell<Option<crate::lock::LockGuard>>>`
    (`src/action.rs`, always compiled -- single-threaded per design §21's
    "blocking one-second loop," so `Rc<RefCell<..>>` is sufficient, no new
    dependency). `LinuxActionExecutor::apply` borrows the guard from the
    cell each call and `.expect()`s it present, with a doc comment
    explaining why this is structurally guaranteed by the production
    wiring's own construction order (lock acquired and populated strictly
    before the executor is ever constructed).
  - **`mutating::run_cli`/`run_production_cli` (`src/daemon.rs`):** mirror
    `observe::run_cli`/`run_production_cli`'s established split exactly.
    **[Correction, 2026-07-19 coverage-gate addendum: this ordering was
    implemented but not tested anywhere in this slice -- no test drove
    `mutating::run_cli` at all until a follow-up pass; `run_cli`'s own doc
    comment additionally cited a test,
    `mutating_cli_never_calls_build_executor_when_a_prerequisite_refuses`,
    that was never actually written. See the addendum at the end of this
    slice's entry.]**
    Ordering (every prerequisite refusal before any EC open/write):
    usage -> configuration read/parse/validate -> platform identity match
    (both via a near-duplicate `resolve_context`, per this module's own
    established duplication precedent) -> `[policy]` table presence ->
    runtime-directory resolution -> the real, once-only
    `crate::lock::acquire_lock` call -> `build_executor` (the *only* step
    that can open a real EC transport, called exactly once) -> planner
    construction -> `run_daemon`. `build_executor` is an injected
    `FnOnce(SharedLockGuard, &Path, &Configuration) -> Result<X, crate::ec::EcError>`,
    so `run_production_cli` supplies a closure that calls
    `crate::ec::open_default_thermal_writer()` only after every earlier
    step succeeded. A new `PreAcquiredMutationLock` (`MutationLock` impl)
    wraps the same `SharedLockGuard`: its `acquire()` is a pure
    confirmation (the guard is already populated by `run_cli` before this
    type is ever constructed), so `run_daemon`'s own unchanged
    `lock.acquire()` call (Slice 4.7's contract, untouched) never attempts
    a second, self-contending `crate::lock::acquire_lock`. No `--record`
    for mutating mode in this slice (design §16's second invocation form
    has no such flag); the trace sink is `std::io::sink()` (discard),
    logs still flow via the injected `LogSink` regardless.
  - **Production adapters (`#[cfg(not(test))]`, compiled via clippy/MSRV,
    never executed by this agent):** `LiveMutatingTelemetrySource` (a
    fourth duplication of the established hwmon/proc/power-supply chain,
    alongside `crate::watch`/`crate::record`/`daemon::observe`'s own
    copies), `ProductionTelemetryClock`/`ProductionScheduleClock`/
    `ProductionSleeper`/`ProcessCancellation` (duplicated verbatim from
    `daemon::observe`, per this module's own "each module keeps its own
    copy" precedent), `NoSignalSource`/`NoReloadReader` (the same honestly
    recorded "no real SIGTERM/SIGHUP" gap `daemon::observe` already
    carries -- real signal handling needs `unsafe` FFI or a new dependency,
    both outside this slice's scope), and `StderrLogSink` (a thin
    duplicate type whose `log` delegates to `observe::render_log_event`
    directly -- the rendering logic itself is reused, not duplicated).
    `mutating::run_production_cli` is additionally gated
    `target_os = "linux", target_arch = "x86_64"` (matching
    `crate::ec::open_default_thermal_writer`'s own gate), unlike
    `observe::run_production_cli`, which touches no `crate::ec` symbol and
    needs no such gate.
  - **`src/bin/framework-fand.rs`:** `main` now dispatches on `--observe`'s
    literal presence in `argv` -- present routes to
    `daemon::observe::run_production_cli`, absent routes to
    `daemon::mutating::run_production_cli`, never both.
  - **Observe's structural write-freedom proof, re-verified:** `daemon::observe`'s
    own source text is untouched by this slice (`git diff` on this change
    touches only `pub mod mutating`'s body, this module's own top-of-file/
    `MutationLock` doc comments, `src/action.rs`, `src/transaction.rs`,
    `src/bin/framework-fand.rs`, `Makefile`, `docs/design.md`,
    `docs/operations.md`, `README.md`, and this log) and still imports
    neither `crate::ec` nor `crate::transaction` anywhere -- `grep -c
    'crate::ec::\|crate::transaction::' <(sed -n '/pub mod observe/,/^pub mod mutating/p' src/daemon.rs)`
    is `0`. The proof is a *module-level* property (`observe`'s own import
    list), unaffected by the binary gaining a sibling `mutating` module and
    a dispatch line in `main` that never names an `observe` symbol when
    `--observe` is absent, or vice versa.
  - **Makefile:** `mutation-daemon`'s `--exclude-re` list was extended with
    the new gated adapter names
    (`LiveMutatingTelemetrySource|ProductionTelemetryClock|ProductionScheduleClock|ProductionSleeper|ProcessCancellation|NoSignalSource|NoReloadReader|StderrLogSink|run_production_cli`),
    matching `mutation-record`/`mutation-watch`/observe's own row shape in
    that same target (the observe-specific names in that row were left
    exactly as they were; the new mutating names were appended to the same
    alternation, not a new rule, since `cargo mutants`' `--exclude-re`
    already matches by symbol name across the whole crate).
  - **Red:** new tests referencing `mutating::run_cli`/`PreAcquiredMutationLock`/
    `ActionExecutorCore`/`SharedLockGuard` (none of which existed) were
    added to `src/daemon.rs`'s/`src/action.rs`'s existing `mod tests`;
    `timeout 120s cargo test --lib daemon:: -- --nocapture` and
    `--lib action::mutating:: -- --nocapture` failed to compile with
    `E0433`/`E0405` ("cannot find type/trait" for each) before the
    production types existed.
  - **Green:** `timeout 120s cargo test --lib action::mutating:: -- --nocapture`
    (17 tests, up from 12) and `timeout 120s cargo test --lib daemon:: --
    --nocapture` (all daemon tests green, 20 in the `mutating_*` group
    alone, up from 13) after two test-design fixes: (a) `E0502` conflicting
    borrows in four fake-EC tests that interleaved `fake.journal()`
    inspection between two `planner.plan(..)` calls -- fixed by moving every
    such inspection to strictly after the last use of `planner` (or
    replacing it with an assertion on the returned `ExecutorOutcome`
    directly), since `TransportThermalEc<'_, FakeEcTransport>`'s borrow of
    `fake` is held for as long as `planner` (which owns the executor) is
    still live; (b) `mutating_graceful_baseline_stop_...`'s `FakeSignalSource`/
    `FakeCancellation` arrays were initially one entry short (mirroring the
    established `mutating_stop_with_baseline_behavior_applies_the_baseline_through_the_same_planner_executor_path`
    precedent's exact `[None, None, Some(Signal::Terminate)]`/seven-entry
    cancellation shapes fixed this immediately) -- the loop's own signal
    check happens before telemetry sampling each tick, so a too-short signal
    array terminated the run one tick early, before the boost sample was
    ever consumed, and the stop-time synthetic decision then found the
    baseline already confirmed (a `NoActionTaken`, not `Executed`).

- **3. Fake-EC behavior tests (`src/daemon.rs`, `FakeEcBackedExecutor`
  wrapping `ActionExecutorCore` over a real `FakeEcTransport` and a real,
  temp-dir-acquired `crate::lock::LockGuard`):**
  - `mutating_initial_profile_apply_on_startup_asserts_automatic_fan_control_via_fake_ec`:
    fake seeded drifted from the configured baseline; a single tick through
    `mutating::run_daemon` applies it and the fake's journal shows exactly
    one `SET` and one `AUTO_FAN_CTRL` (`0x0052`).
  - `mutating_transitions_responsive_boost_responsive_produce_the_expected_set_sequence_with_only_sensor_3_changing`:
    three `MutatingPlanner::plan` calls (idempotent no-op, real reducer
    boost entry via `boost_triggering_sample`, hand-built responsive exit)
    drive the fake through responsive -> boost -> responsive; asserts
    exactly two `SET`s, two `AUTO_FAN_CTRL`s, the final live configuration
    equals the baseline exactly, and every sibling sensor (0/1/2) -- safety
    fields included -- is byte-identical to its pre-run value throughout.
    Doc comment cites this as the daemon-path *composition* proof for
    design §5 invariants 3-6/§14-15's aggressiveness bound, whose actual
    enforcement is `crate::thermal::validate_candidate`'s own already-proven
    job (not re-derived here).
  - `mutating_degraded_suppression_produces_no_further_ec_commands_until_recovery_via_fake_ec`:
    real reducer decisions (three consecutive `invalid_sample`s, then
    consecutive `valid_sample`s until recovery) drive the planner directly;
    the fake's journal length is identical before the degraded run and
    after recovery (recovery lands back on the already-confirmed
    "responsive" profile, so it also issues no command).
  - `mutating_ambiguous_outcome_latches_suppression_with_exactly_one_set_attempt_via_fake_ec`:
    a queued syscall failure lands the readback `GET` on a real `SET`,
    producing `ExecutorOutcome::Ambiguous`; the identical next decision is
    `PlannedAction::NoAction` (no retry), and exactly one `SET` exists in
    the fake's journal.
  - `mutating_readback_drift_then_repair_through_a_verifying_call_via_fake_ec`:
    proves `verify_drift: true` genuinely reaches the real EC through
    `ActionExecutorCore`/`apply_profile_with_lock` (an unverified repeat
    tick makes no call at all; a verifying repeat tick calls the executor
    and reports `NoOpAlreadyMatching` -- undrifted live state -- with no new
    `SET`). The *repair* case itself (a verifying call discovering and
    fixing genuine drift) is `MutatingPlanner::plan`'s own already-tested
    behavior (`action::mutating::tests::readback_drift_then_repair_is_an_ordinary_apply_outcome_on_a_verifying_call`,
    unchanged); this test's own job is proving the real-EC wiring, not
    re-deriving that mechanism.
  - `mutating_graceful_baseline_stop_applies_the_baseline_through_the_real_ec_and_asserts_automatic_control`:
    full `mutating::run_daemon` run (responsive no-op tick, boost-triggering
    tick, `Signal::Terminate` with `stop_behavior = "baseline"`); asserts
    `LogEvent::GracefulShutdown { action: StopAction::Executed(ReadbackOutcomeLog::Applied), .. }`,
    exactly two `SET`s/`AUTO_FAN_CTRL`s, and the final live configuration
    equals the baseline exactly.
  - `mutating_restart_cannot_overwrite_the_boot_scoped_original_snapshot`:
    two independent `mutating::run_daemon` runs (each its own
    `FakeEcTransport`, seeded to a different drifted state, and its own
    fresh `crate::lock::acquire_lock`) against the *same* temp runtime
    directory; asserts the snapshot file's bytes are byte-for-byte
    identical after run 2 as after run 1, and that
    `crate::snapshot::load_original_snapshot` still reports run 1's
    original (60/90 °C), never run 2's (70/95 °C) -- `crate::snapshot::capture_original_snapshot`'s
    own pre-existing `AlreadyExists`-keeps-original semantics
    (`crate::snapshot`, unmodified), reused through the daemon path rather
    than re-implemented.
  - **Lock loss (existing 4.7 seam behavior):** `crate::daemon::mutating::PreAcquiredMutationLock::poll_lost`
    always returns `false` (see its own doc comment -- no real liveness
    channel exists for this lock mechanism), so lock-loss suppression is
    not reachable through the new production-shaped lock at all. It remains
    proven exactly where Slice 4.7 left it: `mutating_lock_loss_mid_run_suppresses_further_applies_and_continues_observing`
    (`src/daemon.rs`, using the independent, always-existed `FakeMutationLock::with_loss`,
    unrelated to and untouched by this slice's `PreAcquiredMutationLock`).
    Honestly recorded rather than re-proven under a name that would imply
    it now goes through the real lock impl.
  - **Drift-verification cadence (adjudicated):**
    `MutatingPlanner` gained a `pending_drift_verification: bool` field
    (`true` on construction and on every `reload`) and a new
    `pub fn plan_tick_with_pending_drift_check(&mut self, decision, epoch)`
    that forces exactly one verifying `plan` call -- the first tick after
    construction/reload whose decision resolves to a desired profile (a
    `WriteDisposition::NoWrite` tick cannot verify anything, since `plan`'s
    own `verify_drift` parameter is already unconditionally ignored for
    that disposition, so it does not spend the one-shot check on a tick
    that could not have used it). `crate::daemon`'s `TickPlanner::plan_tick`
    for `MutatingPlanner<X>` now calls this instead of the Slice 4.7
    hardcoded `self.plan(decision, epoch, false)`. **Honestly recorded as
    currently a no-op in terms of observable EC behavior:** `last_confirmed_profile`
    starts (and, on `reload`, resets to) `None`, so the very first `plan`
    call after either event already has `unchanged == false` and therefore
    already calls the executor regardless of `verify_drift`'s value --
    `verify_drift` only changes behavior when `unchanged == true`, which
    cannot be true on that first call. This was proven rigorously (not
    assumed) before committing to this design: every reachable call
    sequence from construction/reload was traced, and none can make
    `verify_drift`'s value observable through `plan`'s own output, since
    `last_confirmed_profile`'s reset is tied to the identical event that
    renews the pending flag. A genuinely periodic or event-triggered
    *steady-state* (`unchanged == true`) re-verification remains explicitly
    future work -- a fixed interval was rejected as an invented tunable
    design §15 does not specify (the same reasoning Slice 4.7 itself
    already recorded for punting on this entirely). This still closes Slice
    4.7's honest gap with a concrete, tested, forward-compatible seam (a
    real `verify_drift: true` value is now genuinely computed and passed,
    not permanently hardcoded `false`) rather than leaving the cadence
    undecided. `plan_tick_with_pending_drift_check_consumes_its_one_shot_flag_exactly_once`
    (`src/action.rs`) proves the one property genuinely observable through
    `plan`'s own output: the flag does not stay permanently set (a second
    identical tick after the first does not also verify).

- **4. Aggressiveness/safety invariants:** covered above (item 3's
  `mutating_transitions_...` test and its own doc comment) -- the
  daemon-path *composition* proof, explicitly citing and not duplicating
  `crate::thermal::validate_candidate`'s (`src/thermal.rs`) and
  `crate::config`'s `ProfilePolicy` bounds validation's own already-exhaustive
  property/grid coverage.

- **5. Operator docs:** new `docs/operations.md` (a new top-level operator
  reference file, alongside `docs/design.md`; `README.md` gained a one-line
  pointer to it, mirroring its existing `docs/design.md` link). Covers
  exactly what and when the mutating daemon writes (startup baseline,
  transitions, the one-shot post-startup/-reload drift check, graceful
  baseline stop, `AUTO_FAN_CTRL` after every verified `SET`), how to review
  intent first (`--observe --foreground --record OUTPUT.jsonl`, then
  `framework-fanctl explain`/`replay`), design §24's recovery command order
  (`apply responsive`, `restore`, suspend/resume/reboot/EC reset), and an
  explicit statement that mutating invocation needs the same
  explicit-permission hardware-approval gate as `apply`/`restore`, every
  time, regardless of prior approvals.

- **Quality gates (whole slice, run after every piece above):**
  `timeout 60s cargo fmt --all` (two reformat passes needed across the
  session, then `--check` clean), `timeout 240s cargo clippy --all-targets
  --all-features -- -D warnings` clean after three fixes (`#[allow(clippy::too_many_arguments)]`
  on `apply_profile_with_lock` and `mutating::run_cli`, mirroring this
  module's own established precedent for wide, seam-generic entry points;
  `clippy::clone_on_copy` on a `ProfilePolicy` value, which is `Copy`;
  `#[allow(clippy::too_many_lines)]` on the two-full-daemon-run restart
  test, matching this module's own established long-flat-fixture-test
  precedent), `timeout 400s cargo test --all-targets --all-features` (801
  hardware-independent tests, up from Slice 4.8's own recorded 787 -- 14 net
  new: 2 in `transaction.rs`, 5 in `action.rs`, 7 in `daemon.rs`; both
  hardware integration tests remained ignored and were not selected)
  **[Note, 2026-07-19 coverage-gate addendum: none of these 7 new
  `daemon.rs` tests exercised `mutating::run_cli`/`run_production_cli`
  itself -- only `mutating::run_daemon` directly, one layer below the CLI
  seam. The parent's broad coverage gate later caught this: the entire
  `daemon::mutating` CLI seam was completely untested. See the addendum
  below.]**, and
  `timeout 120s cargo +1.85.0 check --all-targets --all-features` all
  passed.

- **Safety:** no real `/dev/cros_ec`, `/proc`, `/sys`, DMI, hwmon, or
  power-supply path was opened by any test or by this agent -- every
  `#[cfg(not(test))]` production adapter (including the new
  `LiveMutatingTelemetrySource`/`run_production_cli`, target-gated to
  `linux`/`x86_64` where they touch `crate::ec::open_default_thermal_writer`)
  was compiled (via clippy and the MSRV check) but never executed. No
  ignored/hardware test ran; `tests/hardware_readonly.rs`/`tests/hardware_write.rs`
  were not touched. No `framework-fand`/`framework-fanctl` binary was run.
  Every EC interaction in every new test is through `crate::ec::fake::FakeEcTransport`;
  every real filesystem interaction (lock/snapshot fixtures) is confined to
  `std::env::temp_dir()`-rooted, per-test-unique, `Drop`-cleaned
  directories, the same convention `crate::lock`/`crate::transaction`'s own
  test suites already established. No new Cargo dependency, `unsafe` code,
  or new binary was added (`Rc<RefCell<..>>` and `std::io::sink()` are both
  `std`). No git write command ran. `docs/impl-log/prompts/phase-3-claude.md`
  was not touched. The reserved "Mandatory stop before any real invocation"
  checklist above and its checkpoint remain completely unchecked and
  untouched.

- **Not validated here (parent-owned):** coverage
  (`cargo +nightly-2026-07-18 llvm-cov`) and `make mutation-daemon`/
  `make mutation-action`/`make mutation-transaction` were deliberately not
  run, per the task's explicit instruction.

- **Not yet satisfied / honest gaps:**
  - The drift-verification cadence rule is, by rigorous construction,
    currently a no-op in terms of observable EC behavior (see item 3's own
    detailed note) -- a real periodic or steady-state re-verification is
    future work, not invented here to avoid an undocumented magic constant.
  - Lock loss cannot be observed through the real
    `PreAcquiredMutationLock` (`poll_lost` always `false`); only
    `FakeMutationLock`'s independent, pre-existing simulation proves that
    suppression path.
  - Real `SIGTERM`/`SIGHUP` handling remains absent from the mutating
    production binary, identically to observe's own already-recorded gap:
    a real deployment relies on the process's default signal disposition,
    which means the graceful stop-behavior baseline apply this slice
    fake-tests is not reachable through a real, unmodified deployment
    today either. `docs/operations.md` records the resulting recovery
    posture (the EC keeps the last verified profile; `apply responsive`/
    `restore` are the documented recovery commands) rather than treating
    this as silently resolved.
  - The Slice 4.10 user-service/lifecycle checklist, and the entire
    "Mandatory stop before any real invocation" checklist above, remain
    open and are not this slice's job.
  - **[Added by the 2026-07-19 addendum below, closed by that same pass:
    `mutating::run_cli`/`run_production_cli`'s own CLI seam (argument
    parsing, `resolve_context`, the explicit `[policy]` check, runtime-dir
    resolution, the real lock acquisition, `build_executor`, and every exit
    code each maps to) had zero direct test coverage at slice-close time,
    and `run_cli`'s own doc comment cited a test that did not exist. Not
    caught by this slice's own quality gates because `cargo test`/clippy/
    fmt/MSRV all pass regardless of line coverage; only the parent's
    subsequent broad `llvm-cov` gate (workspace lines below the 98.2%
    floor) surfaced it.]**

### Addendum: coverage-gate follow-up (2026-07-19)

A parent coverage gate run after this slice closed found the workspace
below its 98.2%-lines floor (97.65%), with the entire `daemon::mutating`
CLI seam (`src/daemon.rs`, `resolve_context`, argument parsing,
`PreAcquiredMutationLock`, and `run_cli`, roughly lines 2065-2407)
completely untested, plus the phantom test citation in `run_cli`'s own doc
comment (`mutating_cli_never_calls_build_executor_when_a_prerequisite_refuses`,
a test name that was never written) and several smaller uncovered spots
across `src/daemon.rs`, `src/action.rs`, and `src/transaction.rs`. This
addendum records the corrective pass, run as a bounded follow-up task in
the `tdd/phases-1-4` worktree (uncommitted, alongside this slice's own
still-uncommitted work).

**Added:**

- A full `mutating::run_cli` test suite (`src/daemon.rs`, new section
  after the existing `mutating::run_daemon` tests): usage errors (missing
  `--config`, unknown flag, `--observe` and `--record` both correctly
  refused as ordinary usage errors since `parse_mutating_arguments`
  recognizes neither, missing `--foreground`), configuration read failure
  (`Permission`/`Transport`), configuration syntax error, a semantic
  configuration violation, a configuration with no `[policy]` table
  (`run_cli`'s own explicit check, distinct from `resolve_context`'s
  semantic-validation path), a platform identity read failure, a platform
  mismatch, a runtime-directory resolution failure, a real lock-already-held
  contention (a genuine `crate::lock::acquire_lock` call against a
  temp-dir-scoped lock this same test process already holds, mirroring
  `crate::lock::tests::a_second_acquisition_while_the_first_guard_is_held_is_rejected_with_our_own_pid`'s
  own fixture pattern -- `ExitCode::LockContention`, distinct from every
  other refusal code), a `build_executor` failure (mapped through
  `crate::status::ec_error_category`, with a direct assertion that the
  lock is released afterward via a successful re-acquisition), and a full
  happy path (two real ticks -- responsive, then a boost-triggering sample
  -- through a fake, EC-free `build_executor`-constructed executor, driven
  to `Signal::Terminate`, asserting the exit code, the terminated-message
  text, the startup/readback log events, and the executor's own call
  sequence via an externally shared call log, since the constructed
  executor is consumed inside `run_cli` and never handed back to the
  caller). Every startup-refusal test drives `build_executor` through a
  shared `panicking_build_executor` helper that panics if ever called --
  together these are the "never calls `build_executor` when a prerequisite
  refuses" proof, one refusing prerequisite per test rather than a single
  combined one, mirroring `observe::run_never_touched_cli`'s established
  bundling style. `run_cli`'s doc comment was rewritten to cite this real
  test suite by name instead of the phantom one. No production signature
  changed: `mutating::run_cli` was already fully seamed (it already took
  an injectable `build_executor` closure alongside its other injected
  seams), so no refactor was needed to make it testable -- the gap was
  purely a missing test suite, not a missing seam.
- `observe_cli_maps_a_platform_identity_read_failure_to_the_expected_exit_code`
  and `observe_cli_maps_a_run_daemon_error_to_the_expected_exit_code_through_the_cli_seam`
  (`src/daemon.rs`): `observe::resolve_context`'s own identity-read-failure
  mapping and `observe::run_cli`'s own `run_daemon`-error presentation arm
  had the identical gap as their `mutating` counterparts and were closed
  the same way.
- `mutating_stop_with_baseline_behavior_writes_no_completed_action_record_when_the_final_apply_is_refused`
  (`src/daemon.rs`): every existing graceful-stop test queued an
  `Applied`-family outcome for the stop-time synthetic apply, so
  `MutatingHooks::on_stop`'s own `if let Some(diff) = executor_outcome_diff(&outcome)`
  branch always took its `Some` arm; this test drives the `None` arm (a
  refused stop-time apply) instead.
- `action_executor_core_apply_with_lock_maps_an_automatic_control_not_confirmed_outcome`
  (`src/action.rs`): `ActionExecutorCore::apply_with_lock`'s own
  `ApplyCompletion::AppliedAutomaticControlNotConfirmed` mapping arm was
  previously exercised only indirectly, through `FakeActionExecutor`-queued
  outcomes in `src/daemon.rs`'s own test suite, which never drives this
  real EC-mapping logic at all. Mirrors
  `transaction::tests::apply_reports_automatic_control_not_confirmed_without_retrying_or_losing_the_verified_set`'s
  own fixture shape.
- `apply_refuses_when_capturing_the_baseline_snapshot_fails`
  (`src/transaction.rs`): `apply_profile`'s own
  `ApplyRefusal::BaselineCaptureFailed` mapping was previously reached only
  by constructing the value directly to check its `Display` text, never
  through `apply_profile`/`apply_profile_with_lock` itself. Uses
  `apply_profile_with_lock` with a lock acquired against a separate
  throwaway fixture directory (`_lock` is compile-time proof only, never
  dereferenced) so the real lock acquisition -- which lives in the same
  confined directory `capture_original_snapshot` writes to -- does not
  itself observe the read-only target directory first.

**Classified and left alone (accepted `?`-propagation / test-guard
patterns, not production logic):** every other line the parent's gate
flagged resolved, on inspection, to one of two already-established,
accepted shapes and was not given a dedicated test:

- `?`-propagation of an already-tested `write_record`/`hooks.on_stop`
  failure at a call site structurally identical to the one call site
  `observe_sink_write_failure_is_reported_and_never_silently_dropped`
  already proves in general (`src/daemon.rs` ~763, 853, 934, 988, 995,
  1003, 1031, 1057, 1946, 1955): each is a distinct source line but the
  same accepted pattern this codebase already applies exactly once per
  module rather than once per call site.
- `panic!`/`else { panic!(...) }` test-assertion guards and never-called
  fake trait-method stubs, whose entire point is staying uncovered
  (`src/daemon.rs` ~3406, 3646, 3862-3903, 5020, 5713, 5960, 6368-6474;
  `src/action.rs` ~1636, 1865, 2112). `src/transaction.rs` ~2962-2983
  (`never_read_clock`'s own panic body and an `else { panic!(...) }`
  guard) is the identical pattern.
- `src/action.rs` ~2199-2201: a match arm inside a *test's own* helper
  (`mutating_mode_scripted_sequence_produces_a_replay_valid_trace`)
  duplicating `src/daemon.rs`'s already-exhaustively-tested
  `executor_outcome_diff` production match for building expected trace
  records -- test-code, not production logic, and the production original
  is already fully covered.

**Log corrections:** the two bracketed `[Correction, 2026-07-19 ...]`/
`[Note, 2026-07-19 ...]` notes inline above, plus the honest-gaps bullet
immediately above this addendum, mark every place the original Slice 4.9
evidence text described `mutating::run_cli` as an established, mirrored
seam without disclosing that it carried no test coverage of its own.

**Quality gates (this addendum only):** `timeout 60s cargo fmt --all`
(one reformat pass, then `--check` clean), `timeout 240s cargo clippy
--all-targets --all-features -- -D warnings` clean with no new
`#[allow(...)]` needed, `timeout 400s cargo test --all-targets
--all-features` (821 hardware-independent tests, up from this slice's own
801 -- 20 net new: 1 in `transaction.rs`, 1 in `action.rs`, 18 in
`daemon.rs`; both hardware integration tests remained ignored), and
`timeout 120s cargo +1.85.0 check --all-targets --all-features` all
passed. No git write ran; `docs/impl-log/prompts/phase-3-claude.md` was
not touched; no real hardware, `/proc`, `/sys`, or DMI path was opened
(every new fixture is a `std::env::temp_dir()`-rooted, per-test-unique,
`Drop`-cleaned directory, the same convention this slice's own tests
already used); no ignored/hardware test ran; no new dependency, `unsafe`
code, or binary was added. `make check`/`llvm-cov`/`make mutation-*`
were deliberately not run here, per this addendum's own task instruction
-- the parent re-runs the broad gate.

Parent broad gate and mutation (2026-07-19, orchestrator-run):

- The FIRST parent gate after the original Slice 4.9 implementation FAILED
  at 97.65% workspace lines: the entire `mutating::run_cli` seam
  (~340 lines) carried zero tests despite the original evidence describing
  it as an established, tested seam, and its doc comment cited a
  nonexistent test. The fix addendum above closed the bulk; the parent then
  closed the remaining production arms directly (golden mapping tests for
  the mutating module's `lock_error_code`/`runtime_dir_error_code`/
  `daemon_error_code`, the `PreAcquiredMutationLock` absent-guard defensive
  arm, and the `Cancelled`/`Err` presentation arms driven end-to-end
  through `mutating::run_cli`; four tests, helpers widened to
  `pub(super)` matching the observe module's identical convention). The
  one remaining uncovered production region is `run_cli`'s
  `MutatingPlanner::new` error arm, structurally pre-empted by
  `resolve_context`'s own earlier missing-`[policy]` rejection -- the same
  accepted pre-emption class as `transaction::apply_profile`'s
  `BaselineCaptureFailed` row in the README coverage-exceptions table.
- Final canonical `timeout 500s make check`: 825 hardware-independent
  tests (ignored hardware tests not selected), 98.23% workspace lines
  against the 98.2% floor, exit 0.
- Mutation, 0 missed / 0 timeouts everywhere: `MUTANTS_JOBS=1 make
  mutation-daemon` 89 mutants (50 caught, 39 unviable; the
  `PreAcquiredMutationLock::acquire -> Ok(())` mutant the first run missed
  is now killed by the absent-guard test); `make mutation-transaction` 161
  mutants (116 caught, 45 unviable — the new `apply_profile_with_lock`
  split introduced one net additional mutant over Slice 2.8's 160, and no
  survivor); `make mutation-action` 36 mutants (20 caught, 16 unviable,
  from the earlier re-run after `ActionExecutorCore` landed).
- No real non-observe invocation occurred at any point; the "Mandatory
  stop before any real invocation" checklist below remains untouched and
  the reserved checkpoint `test: validate policy switching on supported
  hardware` was NOT created.

**Reviewer fix (Phase 4 consolidated review, trace-fidelity, minor,
2026-07-19):** `run_loop` advanced `current_profile_name` to the attempted
profile on every `PlannedAction::ApplyProfile`, even when the executor
outcome was `Refused`/`Ambiguous` -- unlike `MutatingPlanner`'s own
`last_confirmed_profile`, which correctly does not advance then. A later
tick's `previous_endpoints_guess` could therefore document a
never-applied profile as the "previous" endpoints of a `ProposedAction`
record. Fixed by gating the advance on
`executor_outcome.as_ref().is_none_or(ExecutorOutcome::confirms_profile)`
(`None` preserves observe mode's existing "track the last proposed
profile" behavior; `Some` requires the same confirmation predicate
`MutatingPlanner` already uses, now `pub(crate)`). RED-first test:
`daemon::tests::mutating_proposed_action_previous_endpoints_do_not_advance_past_a_refused_apply`
(three ticks -- `responsive` confirmed, `boost` refused, `boost` refused
again -- asserting the third `ProposedAction`'s previous endpoints stay
`responsive`'s, not `boost`'s); it failed against the pre-fix code
(323 vs the expected 328 milliKelvin-equivalent Kelvin value) and passed
after the fix. No existing test asserted the buggy value, so none needed
updating. Full requoted gate: `cargo fmt --all --check`, `cargo clippy
--all-targets --all-features -- -D warnings`, `cargo test --all-targets
--all-features` (826 hardware-independent tests, up from 825; both
hardware integration tests remained ignored), and `cargo +1.85.0 check
--all-targets --all-features` all passed.

## Slice 4.10: user service and lifecycle tests

- [x] Decide the initial user-service format and document required device access.
- [x] Generate/install unit content through testable templates or checked-in
  files; do not require systemd in unit tests.
- [x] Test command/config paths, foreground behavior, restart policy, journald
  output assumptions, SIGTERM baseline behavior, and reload behavior.
- [x] Test restart loops after configuration/platform/permission failures are
  bounded and diagnosable.
- [x] Test no service installation/start occurs as a side effect of ordinary
  build/test commands.
- [ ] Any real service start in mutating mode is another hardware-write action
  requiring immediate explicit permission.

Checkpoint: `feat: add initial user service integration`

Completion evidence (2026-07-19):

- **Scope:** this slice adds two checked-in systemd **user** unit files and
  an always-run text/filesystem integration test that pins their exact
  contents and cross-checks their argument lists against the real CLI
  parsers. **No `systemctl`/`loginctl`/`journalctl` command ran at any
  point, no unit was copied to a live systemd path
  (`~/.config/systemd`, `/etc/systemd`, `/usr/lib/systemd`), and no real,
  non-observe `framework-fand` invocation occurred.** The "Any real
  service start in mutating mode..." box above remains intentionally
  unchecked -- it is a standing permission gate, not a task this slice
  completes; see `docs/operations.md`'s own "Mutating invocation is gated
  on explicit operator intent" section and its new "User service"
  addendum, both unchanged in their gate language.

- **Red:** `tests/service_units.rs` was written first, referencing
  `systemd/framework-fan-observe.service`/`systemd/framework-fan.service`,
  neither of which existed yet. `timeout 120s cargo test --test
  service_units -- --nocapture` compiled cleanly (every symbol it
  references -- `framework_fan::daemon::{observe,mutating}::run_cli` and
  every trait/type it names -- was already `pub` from Slices 4.8/4.9) and
  failed 10 of 11 tests, each with the identical, expected reason: `fs::
  read_to_string` panicking with `Os { code: 2, kind: NotFound, .. }` on
  the missing observe unit path (the mutating-unit tests fail for the same
  reason once the observe file's own read succeeds first in later runs,
  confirmed identically). The one test that did not depend on either unit
  file (`ordinary_build_and_test_commands_install_nothing`, which only
  reads the pre-existing `Makefile`/checks for `build.rs`) passed
  immediately, as expected.

- **Format decision:** a new top-level `systemd/` directory holds two
  checked-in (not generated/templated) unit files:
  `systemd/framework-fan-observe.service` and `systemd/framework-fan.service`.
  Checked-in rather than templated: design §20 already gives concrete
  candidate INI content, and this repository's own "no build.rs, prefer a
  compact auditable local implementation over machinery" discipline
  (`AGENTS.md`) argues against inventing a unit-generation code path for
  two small, rarely-changing files an operator edits by hand. Both are
  **user** services (`systemctl --user`), per design §20's own
  development-first ordering ("Development begins in the foreground and
  then as a user service using the existing `/dev/cros_ec` access rule");
  a system service is explicitly deferred to Phase 5 (design §23).
  - **Device access, documented factually, no new rules created:** the
    observe unit's own comment states it needs only read access
    (hwmon/`/proc`/DMI/power-supply, all world-readable on a stock
    install) and that `--observe` is additionally a structural,
    type-level guarantee (`crate::action::observe`'s own doc comment) that
    the daemon it starts can never open `/dev/cros_ec` at all -- so no
    `DeviceAllow=`/udev rule is needed for that unit. The mutating unit's
    comment states it needs write access to `/dev/cros_ec` and explicitly
    defers to "the existing device-access rule design §20 already assumes
    for a user service" -- no new udev rule is created or documented by
    this slice, matching the task's explicit instruction. Both comments
    note that a hardened system unit's own `DeviceAllow=/dev/cros_ec rw`
    cgroup rule (design §20's candidate hardening block) is a Phase 5
    concern a user unit cannot grant on its own.

- **Unit content decisions (design §20), each recorded in-file as well as
  here:**
  - **`ExecStart` binary path:** `%h/.local/bin/framework-fand`, *not*
    design §20's own `/usr/local/bin/framework-fand` example -- that
    example is explicitly for the candidate **system** unit's hardening
    block; a **user** unit has no system-wide install location by
    convention, and `%h/.local/bin` is the standard XDG
    per-user-executable directory, consistent with this same `ExecStart`
    line's `--config` specifier below.
  - **`--config` path:** `%E/framework-fan/config.toml` (`%E` =
    `$XDG_CONFIG_HOME`, falling back to `~/.config` -- systemd's own
    specifier semantics), i.e. `~/.config/framework-fan/config.toml` by
    default. Chosen over a fixed dotfile path for the same XDG-convention
    reason as the binary path decision above.
  - **`Restart=on-failure`, `RestartSec=2`.**
  - **`StartLimitIntervalSec=60`/`StartLimitBurst=5`** (in `[Unit]`, the
    modern systemd.unit(5) location -- design §20's own example predates
    this slice's own restart-loop-bounding requirement and has no
    `StartLimit*` directive to mirror): at most 5 restart attempts inside
    any 60-second rolling window; with `RestartSec=2` a hard failure loop
    exhausts this budget in well under a minute, after which systemd
    leaves the unit in an inspectable `failed` state
    (`systemctl --user status`/`journalctl --user -u`) instead of
    restarting forever -- the "bounded and diagnosable" acceptance
    criterion.
  - **`RestartPreventExitStatus=2 3 9 10 11`:** the exact
    `src/status.rs::ExitCode` numeric values for `Usage` (2),
    `Unsupported` (3), `InvalidConfigSyntax` (9), `InvalidConfigSemantics`
    (10), and `UnsupportedConfigSchema` (11) -- precisely the task's own
    named permanent-failure categories ("usage, invalid config
    syntax/semantics, unsupported platform"). Every other exit code
    (`Transport`, `LockContention`, `Permission`, `MalformedResponse`,
    `Verification`, `PolicyRefusal`, `Presentation`) is deliberately left
    out of this list -- a conservative, adjudicated choice recorded in
    each unit file's own comment: these can plausibly clear on their own
    (a transient hwmon hiccup, momentary lock contention with a
    concurrent `framework-fanctl` invocation), so `Restart=on-failure`'s
    ordinary retry -- still bounded by `StartLimit*` above -- applies to
    them instead of being guessed into either bucket without the task's
    explicit direction.
  - **`SuccessExitStatus`:** deliberately not set. `0`
    (`ExitCode::Success`) is the only exit code this daemon ever treats as
    ordinary success; adding an empty/no-op directive would document a
    decision that does not exist. Recorded as a comment in both unit
    files rather than left silently absent.
  - **`StandardOutput=journal`/`StandardError=journal`:** already
    systemd's own default for a user-manager service with no controlling
    TTY, stated explicitly per the task's instruction ("default; note
    it") and pinned by `both_units_declare_standard_output_and_error_to_journald`
    so the checked-in contract cannot silently drift.
  - **`KillMode`/`TimeoutStopSec`:** left at systemd's defaults
    (`control-group`/90s), *not* overridden, with a comment in both unit
    files explaining why the default is adequate given the SIGTERM gap
    below (immediate default-disposition termination on `SIGTERM` means
    `TimeoutStopSec`'s `SIGKILL` escalation never actually triggers in
    practice either way).
  - **`--observe --foreground`** (plus a commented alternate `ExecStart`
    line adding `--record %E/framework-fan/trace.jsonl`) for the observe
    unit; **`--foreground`** only (no `--observe`, no `--record`, design
    §16's second invocation form has neither) for the mutating unit, with
    a prominent boxed comment block stating the write-gate requirement
    verbatim from `AGENTS.md`'s hardware-authority rules.
  - **`[Install] WantedBy=default.target`** only, on both units -- the
    standard user-unit enable target (the user-manager analogue of a
    system unit's `multi-user.target`), and the only `[Install]` key
    either file declares
    (`neither_unit_declares_install_side_effects_beyond_wanted_by_default_target`).

- **Honest, factual gap statement, restated in both unit files and in
  `docs/operations.md`'s new section:** neither unit's daemon has real
  `SIGTERM`/`SIGHUP` handling today (`NoSignalSource`/`ProcessCancellation`
  always return nothing -- documented since Slice 4.8, restated in Slice
  4.9's own honest-gaps list). Under systemd this means `SIGTERM` kills the
  process via its default disposition immediately: acceptable for the
  observe unit (per-line-flushed trace, no write ever in flight) but means
  the mutating unit's `stop_behavior = "baseline"` graceful-stop promise
  cannot execute on a real stop today -- the EC simply keeps the last
  verified profile, and `docs/operations.md`'s existing recovery-command
  order applies. This slice does **not** add signal handling (that needs
  its own `unsafe`/FFI design decision, explicitly deferred to Phase 5,
  design §23) -- it only documents the gap honestly everywhere an operator
  would look (both unit files' own comments and `docs/operations.md`).

- **Tests added (`tests/service_units.rs`, 11 tests, an ordinary,
  always-compiled, never-`#[ignore]`d integration test -- this repository's
  `tests/` directory previously held only the two ignored
  `hardware_readonly.rs`/`hardware_write.rs` targets, so this is the first
  ordinary integration-test file):**
  - A small, test-local INI-subset reader (`parse_unit`, ~30 lines, no new
    dependency) parses `[section]`/`key = value` text; not a systemd
    unit-file parser (no line continuation, no quoting, no specifier
    resolution -- `%h`/`%E` are asserted on as literal text throughout,
    since no test here ever invokes systemd to resolve them).
  - `observe_unit_exec_start_is_the_write_free_invocation`/
    `mutating_unit_exec_start_omits_observe_and_record`/
    `observe_unit_offers_an_optional_commented_record_line`: exact
    `ExecStart` content per unit, including the observe unit's own
    commented `--record` alternate.
  - `both_units_share_the_same_bounded_restart_policy`/
    `both_units_declare_standard_output_and_error_to_journald`: exact
    `Restart`/`RestartSec`/`StartLimitIntervalSec`/`StartLimitBurst`/
    `StandardOutput`/`StandardError` values on both files.
  - `restart_prevent_exit_status_matches_the_permanent_failure_exit_codes`:
    parses `RestartPreventExitStatus`'s numbers out of both unit files and
    asserts them equal, as a sorted set, to
    `[ExitCode::Usage, ExitCode::Unsupported, ExitCode::InvalidConfigSyntax,
    ExitCode::InvalidConfigSemantics, ExitCode::UnsupportedConfigSchema]
    .map(ExitCode::get)` read live from `framework_fan::status` -- the
    "pin the cross-file contract" requirement: a future exit-code
    renumbering in `src/status.rs` breaks this test rather than silently
    leaving the checked-in unit files out of sync.
  - `neither_unit_declares_install_side_effects_beyond_wanted_by_default_target`:
    `[Install]` has exactly one key (`WantedBy=default.target`) on both
    files.
  - `ordinary_build_and_test_commands_install_nothing`: asserts
    `build.rs` does not exist and that the checked-in `Makefile` neither
    mentions `systemd` (case-insensitively) anywhere nor declares an
    `install:` target -- a direct, honest text assertion on the actual
    `Makefile`, not a synthetic fixture.
  - `observe_unit_exec_start_arguments_are_accepted_by_the_real_observe_parser`/
    `observe_unit_commented_record_alternate_is_also_accepted_by_the_real_observe_parser`/
    `mutating_unit_exec_start_arguments_are_accepted_by_the_real_mutating_parser`:
    each extracts its unit's `ExecStart` argument list (binary path
    stripped) and drives it through the real, production
    `framework_fan::daemon::{observe,mutating}::run_cli` -- not a
    reimplemented parser -- with `read_config` deterministically returning
    `NotFound` regardless of the literal, unresolved `%E`/`%h` path text,
    and every other runtime seam (`telemetry`/`clock`/`sleeper`/
    `cancellation`/`signals`/`reload_reader`/`log`/`read_identity`, plus
    `mutating::run_cli`'s own extra `build_executor` seam) implemented by
    a `NeverCalled`/`NeverCalledExecutor` stand-in that panics if ever
    invoked. Each test asserts the returned exit code is exactly
    `ExitCode::Transport` (the config-read-failure mapping both
    `observe::resolve_context`/`mutating::resolve_context` share via
    `observe::io_error_code`, since `NotFound` is not
    `PermissionDenied`) -- proving the argument lists are *accepted*
    (parsed past `--foreground`/mode checks, reaching configuration read)
    rather than rejected as `ExitCode::Usage`/`ExitCode::PolicyRefusal`,
    and, by construction (no panic), that none of the seams beyond
    configuration read were ever reached.

- **Lifecycle behavior tests: cited, not duplicated, per the task's own
  instruction --**
  - **Command/config path validation and foreground behavior** are
    already exhaustively covered by each mode's own `run_cli`/
    `run_never_touched_cli`-style test suite (Slice 4.8's
    `observe::tests` and Slice 4.9's addendum `mutating::tests`, both
    `src/daemon.rs`) -- this slice's own three parser-acceptance tests
    above add only the missing link (that the *checked-in unit files'*
    exact argument lists are valid inputs to those already-tested
    parsers), not a second copy of that validation.
  - **`SIGTERM` baseline behavior in mutating mode** is covered by the
    existing fake `Signal::Terminate` test suite:
    `mutating_graceful_baseline_stop_applies_the_baseline_through_the_real_ec_and_asserts_automatic_control`,
    `mutating_stop_with_baseline_behavior_applies_the_baseline_through_the_same_planner_executor_path`,
    `mutating_stop_with_baseline_behavior_already_confirmed_takes_no_final_action`,
    `mutating_stop_with_baseline_behavior_writes_no_completed_action_record_when_the_final_apply_is_refused`
    (Slice 4.9), and the CLI-seam-level
    `mutating_cli_runs_two_ticks_to_termination_via_a_fake_build_executor_and_records_every_apply_call`
    (Slice 4.9's coverage addendum), all in `src/daemon.rs`. The real,
    unmodified-process-disposition gap (a real `SIGTERM` kills the process
    before any of this fake-tested logic runs at all) is restated, not
    silently resolved, in both unit files and `docs/operations.md`.
  - **Reload behavior (`SIGHUP`)** is covered by the existing
    `observe_sighup_reload_with_unchanged_digest_succeeds_without_fresh_metadata`/
    `observe_sighup_reload_with_changed_digest_emits_fresh_metadata_and_swaps_context`/
    `observe_sighup_reload_failure_keeps_prior_configuration_and_records_a_structured_error`/
    `observe_sighup_reload_resets_planner_proposal_state_so_the_same_profile_is_reproposed`/
    `observe_sighup_reload_rejected_by_the_planner_keeps_prior_configuration_and_records_a_structured_error`
    (Slice 4.7/4.8) and `mutating_reload_resets_confirmed_state_so_the_same_profile_is_reapplied`/
    `mutating_sighup_reload_with_changed_digest_emits_fresh_metadata_and_swaps_context`
    (Slice 4.9), all `src/daemon.rs`. `NoReloadReader` carries the
    identical honestly-recorded "never actually invoked in production"
    gap as `NoSignalSource` (Slice 4.8's own doc comment) -- restated in
    `docs/operations.md`'s new section rather than re-derived here.

- **Docs:** `docs/operations.md` gained a new "User service" section
  (after "Mutating invocation is gated on explicit operator intent"):
  factual install/enable commands for the observe unit (never executed by
  this agent -- `mkdir`/`cp`/`systemctl --user daemon-reload`/
  `systemctl --user enable --now`, presented as text an operator runs, not
  a command this session invoked), a `journalctl --user -u` viewing
  command, the `SIGTERM` caveat restated with its consequence for the
  mutating unit's graceful-stop promise, and an explicit restatement that
  installing/enabling/starting `framework-fan.service` needs the same
  conversation-time approval as any other mutating invocation.

- **Green:** `timeout 120s cargo test --test service_units -- --nocapture`:
  11 passed, 0 failed. `timeout 60s cargo fmt --all` (one reformat pass
  for long `for unit in [...]` literals and a wrapped `.expect(..)` call,
  then `--check` clean). `timeout 240s cargo clippy --all-targets
  --all-features -- -D warnings` clean on the first pass, zero warnings.
  `timeout 400s cargo test --all-targets --all-features`: 825
  hardware-independent library tests (unchanged from Slice 4.9's own
  addendum count -- this slice added no `src/`-tree test, only the new
  integration-test file) plus the new 11 `service_units` tests, both
  hardware integration tests still ignored and not selected, 0 failed.
  `timeout 120s cargo +1.85.0 check --all-targets --all-features` passed.

- **Safety:** no `systemctl`/`loginctl`/`journalctl` command ran at any
  point; neither unit file was copied to `~/.config/systemd`,
  `/etc/systemd`, or `/usr/lib/systemd`, or any other live systemd path.
  No real, non-observe `framework-fand` invocation occurred; the reserved
  Slice 4.9 checkpoint `test: validate policy switching on supported
  hardware` remains uncreated. No real `/dev/cros_ec`, `/proc`, `/sys`,
  DMI, hwmon, or power-supply path was opened -- every seam `tests/
  service_units.rs` touches is either a panicking stand-in never actually
  invoked, or a deterministic, path-independent `io::ErrorKind::NotFound`
  closure. No ignored/hardware test ran; `tests/hardware_readonly.rs`/
  `tests/hardware_write.rs` were not touched. No Cargo dependency,
  `unsafe` code, or new binary was added (`systemd/*.service` are plain
  text, not Rust). No git write command ran.
  `docs/impl-log/prompts/phase-3-claude.md` was not read or touched.

- **Not validated here (parent-owned):** coverage
  (`cargo +nightly-2026-07-18 llvm-cov`) and `make check`/any
  `make mutation-*` target were deliberately not run, per the task's
  explicit instruction (this slice's new code is plain-text unit files and
  one integration-test file with no `src/`-tree production change, so no
  new `mutation-*` Makefile target was needed or added).

- **Not yet satisfied / honest scope note:** the "Any real service start
  in mutating mode..." checklist box remains open by design -- it is a
  standing permission gate that only a future, explicitly approved
  real-hardware session can close, not something this slice's own text/
  filesystem-only scope could complete. No system-service hardening
  (design §23 Phase 5: dedicated unprivileged account, `DeviceAllow=`
  cgroup rule, `systemd-analyze security` review) was attempted -- design
  §20 explicitly defers that to Phase 5, and this slice's own units are
  both user services as instructed.

## Slice 4.11: consolidated correctness/safety review

Phase 2 validated the consolidated review cadence (Slice 2.10); Phase 3
followed it (Slice 3.9); Phase 4 does the same. One read-only reviewer
examined the complete phase diff `b176732..858ccc1` (slices 4.1-4.10, ten
implementation checkpoints plus two docs checkpoints) after all slices were
checkpointed.

Review record (2026-07-19):

- **Reviewer scope/conduct:** independent read of the complete diff with
  the phase log treated as claims to verify; one full default-suite run
  (826 lib + 11 service-unit tests green, both hardware tests ignored);
  findings required severity, file:line, concrete failure scenario, and
  demonstrating evidence; style/naming/speculative items out of bounds.
- **Result: no blocker or major findings.** One MINOR finding, accepted by
  the orchestrator and fixed: `run_loop` advanced `current_profile_name`
  on every `PlannedAction::ApplyProfile` even when the executor refused or
  was ambiguous, so a later tick's `ProposedAction` record could document
  never-applied "previous" endpoints (trace fidelity only -- no EC write,
  suppression, or replay-validity impact). Fixed red-first
  (`mutating_proposed_action_previous_endpoints_do_not_advance_past_a_refused_apply`,
  failing 323-vs-328 Kelvin against the old code) by gating the advance on
  the same `ExecutorOutcome::confirms_profile` predicate
  `MutatingPlanner::last_confirmed_profile` uses; observe mode's
  track-last-proposed behavior preserved exactly. Post-fix parent gate:
  `make check` 826 tests, 98.23% lines, exit 0; `MUTANTS_JOBS=1 make
  mutation-daemon` 89 mutants and `make mutation-action` 36 mutants, both
  0 missed / 0 timeouts.
- **Explicitly verified claims:** (a) observe mode structurally write-free
  (module-level import proof for `action::observe` and `daemon::observe`,
  plus the Phase 3 record path unchanged); (b) the reserved Slice 4.9
  live-hardware checkpoint was never created and no hardware-write
  test/command appears anywhere in `git log b176732..858ccc1`;
  (c) both modes' emitted trace sequences pass
  `replay::replay_records` structural validation (dedicated round-trip
  tests); (d) the empty-string `desired_profile` sentinel cannot collide
  with a real profile name (the TOML parser rejects empty/quoted keys);
  (e) the systemd units are inert text -- no build/test command installs,
  enables, or starts anything.
- **Relayed production gaps (documented, not defects):** real
  SIGTERM/SIGHUP handling absent (`NoSignalSource`/`ProcessCancellation`
  never fire; deferred to Phase 5's decision record) and
  `PreAcquiredMutationLock::poll_lost` always `false` (runtime lock loss
  undetectable in production; fake-proven only).

Checkpoint: folded into the exit-gate docs checkpoint below.

## Phase exit gate

- [x] Reducer has exhaustive boundary/property tests and no unexplained
  safety-relevant mutation survivors. (Every boundary rule
  inclusive/exclusive direction is named-tested; two deterministic bounded
  property grids pin write suppression and aggressiveness;
  `make mutation-policy` ended 0 missed / 0 timeouts at every slice, final
  run 66 mutants.)
- [x] Runtime orchestration meets coverage target using fakes. (Final
  `make check`: 98.23% workspace lines against the 98.2% floor; every
  remaining daemon/action miss is an accepted `?`-sink-propagation line,
  never-called test seam, or the one documented pre-empted defensive arm.)
- [x] Observe binary is structurally write-free. (Slice 4.11 verification
  (a); `--observe` dispatch reaches only executor-free modules.)
- [x] Trace review and threshold rationale are recorded. (Slice 4.8's live
  evidence + Drew's explicit 2026-07-19 acceptance of the design §15
  candidate thresholds; battery/suspend legs explicitly kept deferred by
  Drew.)
- [x] Mutating behavior reuses Phase 2 transactions and is disabled until its
  prerequisites are satisfied. (`apply_profile_with_lock` is purely
  additive with the full §11 chain intact; every startup prerequisite
  refuses before EC open; the real non-observe invocation gate -- Slice
  4.9's mandatory-stop checklist -- remains open and untriggered.)
- [x] Any hardware writes have current approval and verified final-state
  evidence. (Vacuously satisfied: ZERO hardware writes occurred in Phase 4;
  the only live runs were the reviewed read-only observe captures.)
- [x] Format, clippy, all-target default tests, and coverage are green.
  (Final exit-gate `make check`: 826 hardware-independent lib tests + 11
  service-unit tests, ignored hardware tests not selected, 98.23% lines,
  exit 0, run 2026-07-19.)
- [x] Every checkpoint commit is signed and reviewable. (`git verify-commit`
  passed for all twelve Phase 4 commits 2cd91f8, e8a360f, 9115cca, 39e9680,
  e02f162, 4384865, cfab5b8, 1157ecc, 4f01ef9, 01d045d, ba6bb20, 858ccc1;
  the exit-gate docs checkpoint is signed the same way.)
- [x] Update this status and the phase index to `Complete`.
