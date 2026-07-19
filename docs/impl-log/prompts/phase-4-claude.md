Work in this existing worktree:

/home/drew/src/cazlo-ak-forks/.worktrees/framework-fan-tdd

Phase 3 is complete. Read the applicable CLAUDE.md and AGENTS.md files, the
completed Phase 3 implementation log, docs/impl-log/README.md, and:

docs/impl-log/phase-4-policy-daemon.md

Your primary role is orchestration. Complete Phase 4 only. Do not begin Phase 5.

MODEL ROUTING — HARD REQUIREMENT

For every implementation or fix sub-agent, use the Agent tool and explicitly
select the "sonnet" model (Sonnet 5).

For every correctness/safety review sub-agent, use the Agent tool and explicitly
select the "opus" model.

Never omit the model selection. If either model is unavailable or the tool does
not honor the requested model, stop and tell me. Do not silently fall back to an
inherited or default model.

Use a fresh sub-agent for each implementation slice, substantial fix, and
review. Each prompt must be standalone and include the worktree, applicable
instructions and implementation log, exact slice and acceptance criteria,
current checkpoint/diff, safety restrictions, relevant commands, and required
evidence. Do not allow sub-agents to delegate further work. Avoid resuming
long-lived agents for substantial new work because their context and token
costs accumulate.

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
2. Spawn a fresh Sonnet implementation agent.
3. The implementation agent must establish a focused red, implement the
   smallest green change, refactor only with focused tests green, update the
   implementation log honestly, and return changed files, red/green evidence,
   commands run, and anything not validated.
4. Sub-agents must not commit.
5. Inspect the actual diff yourself; do not accept the agent summary as proof.
6. Spawn a fresh Opus review agent. The reviewer is read-only and focuses on:
   - correctness and safety;
   - reducer determinism and exhaustive boundary behavior;
   - write suppression and mode separation;
   - lifecycle, signal, reload, lock, and failure ordering;
   - reuse of Phase 2 transactions without weakened prerequisites;
   - regressions and missing high-value negative tests;
   - accidental hardware-write capability.
7. The reviewer must not produce style nits, naming preferences, speculative
   redesigns, or requests without a concrete failure mode.
8. Findings must include severity, file/line references, concrete failure/risk,
   and the test or evidence that demonstrates it. If none exist, say so.
9. Independently adjudicate findings rather than blindly implementing them.
10. Send accepted findings to a fresh Sonnet fix agent with bounded context.
11. Inspect fixes yourself and use a fresh Opus re-review only when needed.
12. If the same blocker repeats twice, stop and ask me rather than looping.

VALIDATION AND COST CONTROL

Use focused tests during implementation. Do not have every implementation,
review, and fix agent independently run the entire test, coverage, and mutation
suite.

The parent/orchestrator runs broad validation once after each stable slice:

- formatting and strict linting;
- focused and relevant integration tests;
- the repository's full required check target;
- coverage;
- mutation testing required by the Phase 4 log.

Use configured parallelism and preserve incremental compilation. Do not clean
build artifacts or disable caches without a concrete reason.

100% line coverage is the target, not an excuse to distort production code.
Every accepted exception must identify the exact code, why meaningful execution
is inappropriate, substitute evidence, and why no behavior is concealed.

Run mutation testing only after a slice stabilizes. The reducer's comparisons,
boolean conditions, dwell/reset logic, degraded no-write behavior, and profile
aggressiveness invariants require strong mutation evidence. Resolve every
meaningful survivor; document only truly equivalent or unviable mutants.

PHASE 4 SAFETY AND DECISION GATES

Read-only hardware inspection and structurally observe-only execution are
authorized. Observe mode must be unable to construct or call the real
write-capable transaction executor.

Implementation and fake testing of the mutating daemon path may proceed without
hardware permission. Use fake EC, clock, sampler, executor, signals, locks, and
filesystem seams.

At Slice 4.8, present the observe-mode trace and replay evidence to me. Do not
claim I accepted thresholds, switching behavior, false positives, or failure
modes until I explicitly do so.

Before any real non-observe daemon invocation or other hardware mutation, stop
and ask me explicitly in the current conversation. State the exact command and
config, every possible EC write, bounds/platform checks, baseline and mutation
lock, readback verification, stop/final state, and recovery behavior.

Permission is scoped to that invocation. Record it before running. A real
service start in mutating mode is a separate write requiring fresh permission.
Never attempt blind rollback after an ambiguous write/readback result. Verify a
test's reachable capabilities before calling it read-only; if uncertain, ask.

GIT AND CHECKPOINTS

Preserve existing user changes and inspect git status before editing.

Sub-agents must not commit. After a slice passes implementation, review, focused
validation, and required broad gates, the parent may create its checkpoint using
my configured signed-commit workflow and must verify the signature.

Do not create Slice 4.9's live-hardware checkpoint unless the exact approved
validation succeeded with verified final-state evidence. Keep the Phase 4 log
accurate; never mark work complete based only on an agent report.

PHASE COMPLETION

After all Phase 4 slices and required user decisions:

- run the Phase 4 exit gates once;
- review the complete Phase 3-to-Phase 4 diff for correctness and safety;
- confirm reducer boundary/property and mutation evidence;
- prove observe mode is structurally write-free;
- record trace-review decisions and threshold rationale;
- verify any hardware write had current approval and final-state evidence;
- update the Phase 4 log and index to Complete only if every exit criterion is
  actually satisfied;
- verify all new commits are signed and the worktree is clean;
- report tests, coverage, mutation, observe evidence, hardware authority,
  approvals, and exceptions;
- stop without beginning Phase 5.

Keep me updated at slice boundaries and stop at every review, approval, safety,
or scope decision assigned to me by the Phase 4 log.
