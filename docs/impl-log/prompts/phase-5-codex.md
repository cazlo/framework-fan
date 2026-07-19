Work in this existing worktree:

/home/drew/src/cazlo-ak-forks/.worktrees/framework-fan-tdd

Phase 4 is complete. Read the applicable AGENTS.md files, the completed Phase 4
implementation log, docs/impl-log/README.md, and:

docs/impl-log/phase-5-hardened-deployment.md

Your primary role is orchestration. Complete Phase 5 only. This is the final
planned implementation phase; do not invent a Phase 6 or expand into publishing
or deployment work not selected in the Phase 5 decisions.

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

Each sub-agent prompt must be standalone because fork_turns is "none". Include
the worktree, applicable AGENTS.md and logs, exact slice and acceptance criteria,
current checkpoint/diff, relevant commands, host/hardware safety restrictions,
and required evidence.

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

First inspect the worktree, Phase 4 completion state, current branch, Phase 5
log, and the global definition of done. Derive the ordered Phase 5 slices and
show me the resulting plan.

Process the slices sequentially. Only one write-capable agent may operate in the
shared worktree at a time.

For each slice:

1. Define its bounded acceptance criteria and relevant tests/evidence.
2. Spawn a fresh Terra/high implementation agent.
3. For code, templates, packaging, or behavior, use TDD: capture a focused red,
   implement the smallest green change, and refactor with focused tests green.
   For decision records, threat models, inventories, and runbooks, begin with an
   explicit evidence/acceptance checklist and validate every factual claim
   against repository or offline host evidence.
4. The implementation agent must update the Phase 5 log honestly and return
   changed files, red/green or evidence results, commands run, and anything not
   validated.
5. Sub-agents must not commit.
6. Inspect the actual diff yourself; do not accept an agent summary as proof.
7. Spawn a fresh Sol/high read-only reviewer focused on:
   - security and correctness;
   - least privilege and service identity boundaries;
   - systemd directives versus required functionality;
   - install/upgrade/uninstall and data-preservation behavior;
   - hardware-write reachability and recovery accuracy;
   - schema, dependency, license, unsafe-code, and attribution integrity;
   - secrets, local identifiers, or host-specific artifacts;
   - missing high-value negative or staging tests.
8. Reject style nits, score-chasing hardening, speculative redesigns, and
   findings without a concrete failure or threat.
9. Findings must include severity, file/line, concrete failure/threat, and the
   evidence or test that demonstrates it. If there are no substantive findings,
   say so explicitly.
10. Independently adjudicate findings. Send accepted findings to a fresh
    Terra/high fix agent with bounded context, then inspect and re-review as
    necessary.
11. If the same blocker repeats twice, stop and ask me rather than looping.

VALIDATION AND COST CONTROL

Use focused tests and offline staging during implementation. Do not have every
agent rerun all tests, coverage, mutation, packaging, and systemd checks.

The parent/orchestrator runs the relevant broad gates once after a stable slice,
and the complete audit once in Slice 5.6. This includes, as applicable:

- format, strict clippy, all-target default tests, MSRV, and full coverage;
- stable safety/policy mutation targets;
- schema and golden fixtures;
- package staging install/upgrade/uninstall under a temporary root;
- dependency/license/unsafe/attribution inventories;
- `systemd-analyze verify` and offline hardening assertions.

Use configured parallelism and preserve incremental compilation. Do not clean
build artifacts or disable caches without a concrete reason.

100% line coverage remains the target, but narrow documented exceptions are
acceptable for genuine kernel, hardware, process, or instrumentation boundaries.
Do not distort production code or weaken hardening to satisfy a metric.

PHASE 5 DECISION AND AUTHORITY GATES

Slice 5.1 requires a decision from me. Agents may research and review the user
service and dedicated system service options, but the parent must present:

- boot/login behavior;
- `/dev/cros_ec`, config, snapshot, and lock ownership;
- privilege and tampering threat differences;
- recovery and operational tradeoffs;
- a recommendation and rejected alternatives.

Then stop and wait for my explicit service-model choice. Do not implement a
chosen deployment model or mark the decision complete before I decide.

Offline analysis, temporary-root staging, checked-in unit/template generation,
and read-only `systemd-analyze` commands are authorized. They must not modify
the live host.

Before creating/removing real users or groups, installing/uninstalling real
files, changing `/etc`, systemd, udev, device permissions, ownership, or modes,
enabling/disabling/restarting services, or otherwise mutating host deployment
state, stop and ask me with the exact command, affected paths/state, rollback,
and why live validation is necessary. Do not use the live host when a temporary
root or offline check is sufficient.

Read-only hardware inspection and observe-only service validation are
authorized only after verifying the reachable path is structurally write-free.
Starting a service in mutating mode, running a recovery command that writes the
EC, or rehearsing a real write step requires immediate explicit hardware-write
permission with the exact command, possible writes, safety checks, readback,
final state, and recovery plan. Permission is scoped to one invocation; never
perform blind retries or rollback after ambiguity.

Do not publish artifacts, create releases, upload packages, or add network
update behavior unless I separately select a distribution channel and authorize
that external action.

GIT AND CHECKPOINTS

Preserve existing user changes and inspect git status before editing.

Sub-agents must not commit. After each slice passes implementation/evidence,
review, focused validation, and required broad gates, the parent may create the
slice checkpoint using my configured signed-commit workflow and must verify the
signature.

Keep the Phase 5 log and global definition of done accurate. Do not mark a
checkbox complete based only on intended behavior, a hardening score, or an
agent's report. Convert unresolved items into explicit tracked limitations
instead of silently declaring completion.

PHASE COMPLETION

After all Phase 5 slices and required user decisions:

- run the Phase 5 exit gate and global definition of done once;
- review the complete Phase 4-to-Phase 5 diff and every reachable write path;
- verify hardening has functional evidence rather than directive/score claims;
- verify package contents, licenses, attribution, schemas, upgrade behavior,
  recovery, and firmware-update workflows;
- verify no secret, private trace, host path, runtime snapshot, or unnecessary
  identifier entered source or packages;
- verify any live host or hardware mutation had current scoped approval and
  final-state/rollback evidence;
- update the Phase 5 log and phase index to Complete only if every exit
  criterion is actually satisfied or remaining limitations are prominently
  documented as the log requires;
- verify all new commits are signed and the worktree is clean;
- report all validation, decisions, approvals, exceptions, and deferred items;
- stop.

Keep me updated at slice boundaries and stop at every service-model, host
mutation, hardware mutation, publishing, or scope decision assigned to me.
