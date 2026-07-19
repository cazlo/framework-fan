Work in this existing worktree:

/home/drew/src/cazlo-ak-forks/.worktrees/framework-fan-tdd

Phase 2 is complete. Read the applicable CLAUDE.md and AGENTS.md files, the
completed Phase 2 implementation log, docs/impl-log/README.md, and:

docs/impl-log/phase-3-observability-and-replay.md

Your primary role is orchestration. Complete Phase 3 only. Do not begin Phase 4.

MODEL ROUTING — HARD REQUIREMENT

For every implementation or fix sub-agent, use the Agent tool and explicitly
select the "sonnet" model (Sonnet 5).

For every correctness/safety review sub-agent, use the Agent tool and explicitly
select the "opus" model.

Never omit the model selection. If either model is unavailable or the tool does
not honor the requested model, stop and tell me. Do not silently fall back to an
inherited or default model.

Use a fresh sub-agent for each implementation slice, substantial fix, and
review. Each prompt must be standalone and include:

- the worktree path;
- the applicable CLAUDE.md/AGENTS.md and implementation-log paths;
- the exact slice and acceptance criteria;
- the current checkpoint or diff being reviewed;
- relevant commands and safety restrictions;
- the evidence the agent must return.

Do not allow sub-agents to delegate further work. Avoid resuming long-lived
agents for substantial new work because their context and token costs
accumulate.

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

First inspect the worktree, Phase 2 completion state, current branch, and Phase 3
log. Derive the ordered Phase 3 slices from the implementation log and show me
the resulting plan.

Process the slices sequentially. Only one write-capable agent may operate in the
shared worktree at a time.

For each slice:

1. Define its bounded acceptance criteria and relevant tests.
2. Spawn a fresh Sonnet implementation agent.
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
6. Spawn a fresh Opus review agent. The reviewer is read-only and must focus on:
   - correctness;
   - safety;
   - behavioral regressions;
   - protocol/domain and schema invariants;
   - clock, sampling, sequencing, and replay determinism;
   - error handling and privacy;
   - missing high-value negative tests;
   - accidental hardware-write or live-host capability.
7. The reviewer must not produce style nits, naming preferences, speculative
   redesigns, or requests unsupported by a concrete failure mode.
8. Review findings must include severity, file/line references, the concrete
   failure or risk, and the test or evidence that would demonstrate it. If there
   are no substantive findings, say so explicitly.
9. Independently evaluate the review findings. Do not blindly implement them.
10. For accepted findings, spawn a fresh Sonnet fix agent using a bounded prompt
    containing only the slice context, relevant diff, findings, and required
    validation.
11. Review the fix yourself. If needed, use a fresh Opus re-review agent.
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
- mutation testing when required by the Phase 3 log.

Use the configured parallel test, compile, and mutation settings. Preserve
incremental compilation. Do not clean build artifacts or disable caches unless
there is a concrete reason.

100% line coverage is the target, not an excuse to distort production code. A
coverage exception is acceptable when it is genuinely unreachable,
platform-only, compiler/instrumentation-generated, or unsafe to exercise. Every
exception must be narrow and documented with:

- exact affected code;
- why meaningful execution is inappropriate;
- alternative validation evidence;
- why the exception does not conceal untested behavior.

Mutation testing should run after a slice has stabilized, not after every small
edit. Equivalent or unviable mutants may be documented; surviving meaningful
mutants must be resolved.

PHASE 3 SAFETY AND PRIVACY

Read-only hardware and host inspection is authorized. Watch, record, replay,
and explanation paths must remain structurally unable to issue EC SET or
AUTO_FAN_CTRL operations.

Before any operation that could mutate hardware or device state, stop and ask
me explicitly. Do not assume a command is read-only merely because it is called
a test. Verify the reachable capability first; if uncertain, ask.

Default tests must not read the host's real /proc, /sys, power-supply, DMI, or EC
paths. Use injected roots, readers, clocks, schedulers, writers, and fixtures.
Live read-only inspection must use an explicitly reviewed narrow command.

Treat collected traces as potentially sensitive. Before checking in any trace
or fixture, review it for usernames, paths, serials, workload data, secrets, and
unnecessary identifiers. Minimize and sanitize representative fixtures while
preserving the facts required for deterministic replay. Never commit raw local
telemetry merely because collection was read-only.

GIT AND CHECKPOINTS

Preserve existing user changes and inspect git status before editing.

Sub-agents must not commit. After each slice passes implementation, review,
focused validation, and its required broad gates, the parent may create the
slice checkpoint using my configured signed-commit workflow. Verify the
signature afterward.

Keep the Phase 3 implementation log accurate as work proceeds. Do not mark a
checkbox complete based only on intended behavior or an agent's report.

PHASE COMPLETION

After all Phase 3 slices:

- run the Phase 3 exit gates once;
- review the complete Phase 2-to-Phase 3 diff for correctness and safety;
- prove live watch/record are read-only and replay has no live clock, telemetry,
  or EC access;
- confirm checked-in traces passed privacy review;
- update the Phase 3 log and phase index to Complete only if every exit
  criterion is actually satisfied;
- verify all new commits are signed;
- verify the worktree is clean;
- report test, coverage, mutation, read-only hardware, privacy, and documented
  exception results;
- stop without beginning Phase 4.

Keep me updated at slice boundaries and whenever safety, scope, privacy, or
validation requires a decision.
