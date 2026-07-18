# Phase 4: policy daemon

Status: Not started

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

- [ ] Extend versioned config parsing for sample interval, enter CPU threshold,
  enter APU rise, minimum boost duration, exit CPU threshold, exit APU ceiling,
  valid-sample dwell, baseline profile, and stop behavior.
- [ ] Test every missing, duplicate, unknown, malformed, overflowed, zero, and
  unsupported value.
- [ ] Reject NaN/infinite/out-of-range percentages even if a parser accepts their
  spelling.
- [ ] Test duration conversion overflow and relationship to sampling interval.
- [ ] Test named profiles exist and satisfy baseline/aggressiveness constraints.
- [ ] Test cross-field semantic contradictions with field-specific diagnostics.
- [ ] Test documented defaults as hypotheses, not hidden compiled constants.

Green/refactor:

- [ ] Keep syntax parsing separate from complete semantic validation.
- [ ] Produce one immutable validated policy configuration consumed by reducer
  and runtime.
- [ ] Update `framework-fanctl validate` fixtures and exit mappings.

Checkpoint: `feat: validate complete policy configuration`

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
