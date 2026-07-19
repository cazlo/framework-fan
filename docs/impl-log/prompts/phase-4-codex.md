Work in this existing worktree:

/home/drew/src/cazlo-ak-forks/.worktrees/framework-fan-tdd

Phase 3 is complete. Read the applicable AGENTS.md files, the completed Phase 3
implementation log, docs/impl-log/README.md, and:

docs/impl-log/phase-4-policy-daemon.md

Your primary role is orchestration. Complete Phase 4 only. Do not begin Phase 5.

MODEL ROUTING — HARD REQUIREMENT

For every implementation or fix sub-agent, call spawn_agent with exactly:

- model: "gpt-5.6-terra"
- reasoning_effort: "high"
- fork_turns: "none"

For every correctness/safety review sub-agent, call spawn_agent with exactly:

- model: "gpt-5.6-sol"
- reasoning_effort: "high"
- fork_turns: "none"

Never omit model, reasoning_effort, or fork_turns. Do not use fork_turns="all"
and do not omit fork_turns, because that inherits the parent model and defeats
the model routing above.

Each sub-agent prompt must be standalone because fork_turns is "none". Include:

- the worktree path;
- the applicable AGENTS.md and implementation-log paths;
- the exact slice and acceptance criteria;
- the current checkpoint or diff being reviewed;
- relevant commands and safety restrictions;
- what evidence the agent must return.

If either requested model is unavailable or the override is rejected, stop and
tell me. Do not silently fall back to an inherited model. Do not allow
sub-agents to spawn further sub-agents.

REVIEW CADENCE (adjusted after Phase 2)

Phase 2 validated a consolidated review cadence; it supersedes the per-slice
review steps below. Do not spawn a review sub-agent after each slice. Instead:
implement all slices sequentially (the orchestrator still inspects each diff
itself, runs the broad gate, and creates each signed slice checkpoint), then
run ONE consolidated correctness/safety review sub-agent over the complete
phase diff as a final numbered slice of the phase (Phase 2 recorded this as
"Slice 2.10" in its implementation log). The reviewer-conduct and finding
rules below apply unchanged to that consolidated review; accepted findings go
to a fresh fix sub-agent, are re-verified, and are recorded in the phase log
before the exit gate.

Phase 2's gated hardware-write test (tests/hardware_write.rs) was prepared but
NEVER executed; its "Mandatory stop before execution" checklist, reserved
checkpoint, and Drew's approval remain open. Executing it is out of scope for
this phase and must never be triggered by any sub-agent.

ORCHESTRATION

First inspect the worktree, Phase 3 completion state, current branch, and Phase 4
log. Derive the ordered Phase 4 slices from the implementation log and show me
the resulting plan.

Process the slices sequentially. Only one write-capable agent may operate in the
shared worktree at a time.

For each slice:

1. Define its bounded acceptance criteria and relevant tests.
2. Spawn a fresh Terra/high implementation agent.
3. The implementation agent must use TDD:
   - capture a focused failing test or compile failure;
   - make the smallest implementation that turns it green;
   - refactor only as needed;
   - run focused tests and checks;
   - update the implementation log with honest evidence;
   - return changed files, red/green evidence, commands run, and anything not
     validated.
4. Sub-agents must not commit.
5. When the implementation agent finishes, inspect the actual diff yourself.
   Do not accept its summary as proof.
6. Spawn a fresh Sol/high review agent. The reviewer is read-only and must focus
   on:
   - correctness and safety;
   - reducer determinism and exhaustive boundary behavior;
   - write suppression and mode separation;
   - lifecycle, signal, reload, lock, and failure ordering;
   - Phase 2 transaction reuse without weakened prerequisites;
   - behavioral regressions and missing high-value negative tests;
   - accidental hardware-write capability.
7. The reviewer must not produce style nits, naming preferences, speculative
   redesigns, or requests unsupported by a concrete failure mode.
8. Review findings must include severity, file/line references, the concrete
   failure or risk, and the test or evidence that would demonstrate it. If
   there are no substantive findings, say so explicitly.
9. Independently evaluate the review findings. Do not blindly implement them.
10. For accepted findings, spawn a fresh Terra/high fix agent using a bounded
    prompt containing only the slice context, relevant diff, findings, and
    required validation.
11. Review the fix yourself. If needed, use a fresh Sol/high re-review agent.
    Avoid repeatedly retasking long-lived agents because their context and token
    costs accumulate.
12. If the same blocker repeats twice, stop and ask me rather than looping.

VALIDATION AND COST CONTROL

During implementation, use focused tests. Do not have every implementation,
review, and fix agent independently run the entire test, coverage, and mutation
suite.

The parent/orchestrator should run broad validation once after the slice is
stable:

- formatting and strict linting;
- focused and relevant integration tests;
- the repository's full required check target;
- coverage;
- mutation testing when required by the Phase 4 log.

Use the configured parallel test, compile, and mutation settings. Preserve
incremental compilation. Do not clean build artifacts or disable caches unless
there is a concrete reason.

100% line coverage is the target, not an excuse to distort production code. A
coverage exception is acceptable when it is genuinely unreachable,
platform-only, compiler/instrumentation-generated, or unsafe to exercise. Every
exception must be narrow and documented with exact affected code, why execution
is inappropriate, alternative evidence, and why it hides no untested behavior.

Run mutation testing after a slice has stabilized, not after every small edit.
The pure reducer's threshold comparisons, boolean conditions, dwell/reset
logic, degraded no-write behavior, and aggressiveness invariants require strong
mutation evidence. Equivalent or unviable mutants may be documented; surviving
meaningful mutants must be resolved.

PHASE 4 SAFETY AND DECISION GATES

Read-only hardware inspection and structurally observe-only execution are
authorized. Observe mode must be unable to construct or call the real
write-capable transaction executor.

Implementation and fake testing of the mutating daemon path may proceed without
hardware permission. Use fake EC, clock, sampler, executor, signals, locks, and
filesystem seams for that work.

At Slice 4.8, present the observe-mode trace and replay evidence to me. Do not
claim I accepted its thresholds, switching behavior, false-positive behavior,
or failure modes until I explicitly do so.

Before any real non-observe daemon invocation or other operation that could
mutate hardware, stop and ask me explicitly in the current conversation. State:

- the exact command and configuration;
- every possible EC write;
- profile/safety bounds and platform checks;
- baseline capture and mutation-lock behavior;
- readback verification;
- stop/final-state behavior;
- recovery behavior for clear and ambiguous failures.

Permission is scoped to that exact invocation. Record granted permission in the
implementation log before running it. A real service start in mutating mode is
a separate hardware-write action requiring fresh immediate permission. Never
attempt blind rollback after an ambiguous write/readback result.

Do not assume a command is read-only merely because it is called a test. Verify
the reachable capability first; if uncertain, ask.

GIT AND CHECKPOINTS

Preserve existing user changes and inspect git status before editing.

Sub-agents must not commit. After each slice passes implementation, review,
focused validation, and its required broad gates, the parent may create the
slice checkpoint using my configured signed-commit workflow. Verify the
signature afterward.

Do not create Slice 4.9's live-hardware checkpoint unless its exact approved
validation succeeded with verified final-state evidence. Keep the Phase 4 log
accurate; do not mark a checkbox complete based only on intended behavior or an
agent's report.

PHASE COMPLETION

After all Phase 4 slices and required user decisions:

- run the Phase 4 exit gates once;
- review the complete Phase 3-to-Phase 4 diff for correctness and safety;
- confirm the reducer's boundary/property and mutation evidence;
- prove observe mode is structurally write-free;
- verify trace-review decisions and threshold rationale are recorded;
- verify any hardware write had current approval and final-state evidence;
- update the Phase 4 log and phase index to Complete only if every exit
  criterion is actually satisfied;
- verify all new commits are signed and the worktree is clean;
- report tests, coverage, mutation, observe-mode evidence, hardware authority,
  approvals, and documented exceptions;
- stop without beginning Phase 5.

Keep me updated at slice boundaries and stop at every review, approval, safety,
or scope decision assigned to me by the Phase 4 log.
