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

- [ ] Define initial `Responsive`, `Boost`, and `Degraded` states with all dwell
  counters/timestamps represented explicitly.
- [ ] Define `Decision` as next state, desired profile/no-write disposition, and
  structured reason containing evaluated values.
- [ ] Assert `step` takes only validated config, prior state, and sample; it must
  not read clocks/files, sleep, log, or execute actions.
- [ ] Test deterministic equality/serialization of every state and reason variant.

Green/refactor:

- [ ] Implement state types and a no-I/O reducer shell.
- [ ] Avoid global mutable state and hidden current time.

Checkpoint: `feat: establish pure policy reducer`

## Slice 4.3: Responsive → Boost transitions

Red tests:

- [ ] Enter on CPU utilization below/at/above the configured threshold.
- [ ] Enter on APU rise below/at/above the configured threshold.
- [ ] Define and test OR behavior when either/both entry signals trigger.
- [ ] Test temperature-rise calculation across valid intervals and reject stale,
  zero-interval, or missing-prior-temperature inputs.
- [ ] Test entry retains/sets exact boost-start time from sample monotonic time.
- [ ] Test an already-responsive sample below thresholds remains idempotent.
- [ ] Assert chosen boost profile is never less aggressive than baseline.

Green/refactor:

- [ ] Implement only Responsive behavior and structured entry reasons.
- [ ] Mutation-test comparison operators at every threshold boundary.

Checkpoint: `feat: enter boost from measured load`

## Slice 4.4: Boost dwell and exit transitions

Red tests:

- [ ] Remain in Boost immediately before/at/after minimum boost duration.
- [ ] Count low-load samples below/at/above exit CPU threshold according to the
  documented inclusive/exclusive rule.
- [ ] Require APU temperature below/at/above the configured exit ceiling.
- [ ] Reset dwell on intervening high load, high temperature, invalid sample, or
  configured discontinuity.
- [ ] Exit only when minimum duration, consecutive low-load dwell, and maximum
  exit temperature conditions all hold.
- [ ] Test large time jumps, repeated timestamps, and counter overflow behavior.
- [ ] Emit structured reasons identifying every condition preventing exit.

Green/refactor:

- [ ] Implement Boost evolution with explicit state rather than runtime timers.
- [ ] Mutation-test boolean conjunctions, comparisons, and dwell reset logic.

Checkpoint: `feat: leave boost after safe dwell`

## Slice 4.5: degraded transitions and write suppression

Red tests:

- [ ] Transition from Responsive and Boost to Degraded on every required invalid
  or stale telemetry category.
- [ ] Preserve enough previous context to explain degradation without requesting
  a write.
- [ ] Assert every Degraded decision has a hard no-write disposition.
- [ ] Require the configured number of consecutive fully valid samples before
  Degraded → Responsive; test below/at/above and reset cases.
- [ ] Ensure recovery never jumps directly to Boost from a single hot/load
  sample unless explicitly amended in the design.
- [ ] Property-test missing/stale telemetry can never produce a write action.
- [ ] Test profile selection across all generated state/sample combinations never
  violates aggressiveness constraints.

Green/refactor:

- [ ] Implement degradation/recovery as pure reducer behavior.
- [ ] Make no-write reasons first-class for runtime logs and traces.
- [ ] Reach 100% meaningful branch coverage for the reducer and run mutation
  testing until no safety-relevant mutant survives unexplained.

Checkpoint: `feat: degrade safely on invalid telemetry`

## Slice 4.6: action planning and fake execution

Red tests:

- [ ] Convert decisions to `NoAction`, `ProposeProfile`, or `ApplyProfile`
  through an explicit runtime mode, never inside the reducer.
- [ ] Observe mode records proposed transitions but cannot construct/use the
  real transaction executor.
- [ ] Mutating fake mode calls the Phase 2 service only when desired profile
  changes or verified readback detects drift.
- [ ] Repeated identical decisions do not rewrite every sample.
- [ ] Degraded decisions, invalid config, stale sample, lock loss, or platform
  mismatch suppress all writes.
- [ ] Test fake apply success, refusal, ambiguous failure, readback drift,
  recovery, and log/trace action records.
- [ ] Decide and test automatic-fan-control semantics: observe mode must remain
  write-free, while mutating startup/recovery may assert it only through the
  approved write path. Amend the broad “program starts” invariant if needed.

Green/refactor:

- [ ] Implement `FakeActionExecutor` and a narrow production executor adapter.
- [ ] Reuse transaction safety; do not duplicate or weaken validation in runtime.
- [ ] Keep proposed and completed actions unambiguous in output/traces.

Checkpoint: `feat: execute policy actions through safe adapters`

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
