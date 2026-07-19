# Phase 4: policy daemon

Status: In progress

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

- [ ] Start, sample, reduce, explain, record, and stop in exact order.
- [ ] Test delayed sampling, clock anomalies, telemetry errors, action errors,
  cancellation during each stage, and clean resource release.
- [ ] Test SIGTERM graceful behavior through an injected signal source rather
  than real process-global signals in unit tests.
- [ ] Test stop behavior proposes/returns to baseline only in mutating mode;
  observe mode remains write-free.
- [ ] Test SIGHUP fully parses/validates replacement config before atomic swap;
  invalid reload preserves prior config.
- [ ] Test mutation lock ownership/loss and concurrent read-only access.
- [ ] Assert logs include platform verification, transitions/reasons,
  degradation/recovery, proposed/completed actions, reload, and shutdown without
  unrelated system data.

Green/refactor:

- [ ] Implement the blocking one-second runtime without async dependencies.
- [ ] Keep binaries limited to arguments, wiring, presentation, and exit mapping.
- [ ] Meet coverage target for orchestration through fakes.

Checkpoint: `feat: run deterministic foreground policy loop`

## Slice 4.8: observe-only daemon and replay review

- [ ] Implement `framework-fand --config FILE --observe --foreground` so the
  mode cannot issue SET or AUTO_FAN_CTRL by construction.
- [ ] Replay all sanitized Phase 3 fixtures through the finalized reducer.
- [ ] Assert exact transitions/reasons for idle, transient, sustained load,
  AC/battery, suspend/resume, invalid telemetry, and recovery.
- [ ] Run foreground observe mode on representative real workloads using only a
  reviewed read-only command.
- [ ] Compare proposed switching frequency, time in profile, thermal peaks, and
  degraded behavior against expectations.
- [ ] Record threshold changes as config/fixture updates with rationale; do not
  hide tuning constants in code.
- [ ] Review false-positive/oscillation and failure-mode evidence with Drew.

Checkpoint: `feat: add observe-only policy daemon`

## Slice 4.9: mutating daemon path and hardware approval stop

Implementation and fake testing may proceed first:

- [ ] Add an unmistakable explicit non-observe mode; validate all config,
  platform, telemetry, snapshot, and lock prerequisites before any write.
- [ ] On fake EC, test automatic fan control assertion, initial profile apply,
  drift repair, transitions, degraded suppression, graceful baseline stop, and
  every ambiguous failure.
- [ ] Ensure restart cannot overwrite the boot-scoped original snapshot.
- [ ] Ensure no policy path can change safety fields or choose a less-aggressive
  dynamic profile.
- [ ] Document operator-visible write intent and recovery commands.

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

## Slice 4.10: user service and lifecycle tests

- [ ] Decide the initial user-service format and document required device access.
- [ ] Generate/install unit content through testable templates or checked-in
  files; do not require systemd in unit tests.
- [ ] Test command/config paths, foreground behavior, restart policy, journald
  output assumptions, SIGTERM baseline behavior, and reload behavior.
- [ ] Test restart loops after configuration/platform/permission failures are
  bounded and diagnosable.
- [ ] Test no service installation/start occurs as a side effect of ordinary
  build/test commands.
- [ ] Any real service start in mutating mode is another hardware-write action
  requiring immediate explicit permission.

Checkpoint: `feat: add initial user service integration`

## Phase exit gate

- [ ] Reducer has exhaustive boundary/property tests and no unexplained
  safety-relevant mutation survivors.
- [ ] Runtime orchestration meets coverage target using fakes.
- [ ] Observe binary is structurally write-free.
- [ ] Trace review and threshold rationale are recorded.
- [ ] Mutating behavior reuses Phase 2 transactions and is disabled until its
  prerequisites are satisfied.
- [ ] Any hardware writes have current approval and verified final-state evidence.
- [ ] Format, clippy, all-target default tests, and coverage are green.
- [ ] Every checkpoint commit is signed and reviewable.
- [ ] Update this status and the phase index to `Complete`.
