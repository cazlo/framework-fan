Work in this existing worktree:

/home/drew/src/cazlo-ak-forks/.worktrees/framework-fan-tdd

Phase 4 is complete. Read the applicable CLAUDE.md and AGENTS.md files, the
completed Phase 4 implementation log, docs/impl-log/README.md, and:

docs/impl-log/phase-5-hardened-deployment.md

Your primary role is orchestration. Complete Phase 5 only. This is the final
planned implementation phase; do not invent a Phase 6 or expand into publishing
or deployment work not selected in the Phase 5 decisions.

MODEL ROUTING — HARD REQUIREMENT

For every implementation or fix sub-agent, use the Agent tool and explicitly
select the "sonnet" model (Sonnet 5).

For every correctness/safety review sub-agent, use the Agent tool and explicitly
select the "opus" model.

Never omit the model selection. If either model is unavailable or the tool does
not honor the requested model, stop and tell me. Do not silently fall back to an
inherited or default model.

Use a fresh sub-agent for every implementation slice, substantial fix, and
review. Each prompt must be standalone and include the worktree, applicable
instructions/logs, exact slice and acceptance criteria, current checkpoint or
diff, relevant commands, host/hardware safety restrictions, and required
evidence. Do not allow nested delegation or reuse long-lived agents for
substantial new work.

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
log, and global definition of done. Derive the ordered Phase 5 slices and show
me the resulting plan.

Process slices sequentially with only one write-capable agent in the shared
worktree.

For each slice:

1. Define bounded acceptance criteria and relevant tests/evidence.
2. Spawn a fresh Sonnet implementation agent.
3. For code/templates/packaging, establish a focused red, make the smallest
   green change, and refactor with focused tests green. For decisions, threat
   models, inventories, and runbooks, start with an evidence checklist and
   validate factual claims against repository or offline host evidence.
4. Require honest implementation-log updates and a return containing changed
   files, red/green or evidence results, commands run, and unvalidated items.
5. Sub-agents must not commit.
6. Inspect the actual diff yourself rather than trusting the summary.
7. Spawn a fresh read-only Opus reviewer focused on:
   - security and correctness;
   - least privilege and service identity boundaries;
   - systemd directives versus required functionality;
   - install/upgrade/uninstall and data preservation;
   - hardware-write reachability and recovery accuracy;
   - schemas, dependencies, licenses, unsafe code, and attribution;
   - secrets, local identifiers, and host-specific artifacts;
   - missing high-value negative or staging tests.
8. Reject style nits, hardening score-chasing, speculative redesigns, and
   findings without a concrete failure or threat.
9. Findings must state severity, file/line, failure/threat, and demonstrating
   evidence. If none exist, say so explicitly.
10. Independently adjudicate findings and send accepted ones to a fresh Sonnet
    fix agent with bounded context. Inspect and re-review only as necessary.
11. If the same blocker repeats twice, stop and ask me rather than looping.

VALIDATION AND COST CONTROL

Use focused tests and offline staging during implementation. Do not have every
agent rerun the full test, coverage, mutation, packaging, and systemd suites.

The parent runs relevant broad gates once per stable slice and the complete
audit once in Slice 5.6. As applicable, include:

- format, strict clippy, all-target default tests, MSRV, and coverage;
- stable safety/policy mutation targets;
- schema and golden fixtures;
- temporary-root package install/upgrade/uninstall tests;
- dependency/license/unsafe/attribution inventories;
- `systemd-analyze verify` and offline hardening assertions.

Use configured parallelism and preserve incremental compilation. Do not clean
or disable caches without a concrete reason. Target 100% line coverage without
distorting production code; narrowly document genuine kernel, hardware,
process, or instrumentation exceptions.

PHASE 5 DECISION AND AUTHORITY GATES

Slice 5.1 requires my decision. Agents may research and review user versus
dedicated system service, but the parent must present boot/login behavior,
device/config/snapshot/lock ownership, privilege/tampering threats, recovery
tradeoffs, a recommendation, and rejected alternatives. Then stop and wait for
my explicit choice. Do not implement or mark the decision complete beforehand.

Offline analysis, temporary-root staging, checked-in template generation, and
read-only `systemd-analyze` commands are authorized and must not modify the live
host.

Before real user/group changes, installation/removal, `/etc`/systemd/udev/device
permission changes, ownership/mode changes, or service enable/disable/start/
restart, stop and ask me with the exact command, affected state, rollback, and
why offline validation is insufficient.

Read-only hardware inspection and observe-only service validation are
authorized only after proving the path is structurally write-free. A mutating
service start, real EC recovery command, or real write rehearsal requires
immediate explicit permission with exact command, possible writes, safety
checks, readback, final state, and recovery. Permission is scoped to one
invocation. Never blind-retry or roll back after ambiguity.

Do not publish artifacts, create releases, upload packages, or add network
update behavior unless I select a distribution channel and separately authorize
the external action.

GIT AND CHECKPOINTS

Preserve existing user changes and inspect git status before editing.

Sub-agents must not commit. After a slice passes implementation/evidence,
review, focused validation, and broad gates, the parent may create its checkpoint
using my configured signed-commit workflow and must verify the signature.

Keep the Phase 5 log and global definition of done accurate. Do not mark work
complete based only on intent, a hardening score, or an agent report. Track and
prominently document unresolved limitations.

PHASE COMPLETION

After all Phase 5 slices and required decisions:

- run the Phase 5 exit gate and global definition of done once;
- review the complete Phase 4-to-Phase 5 diff and every reachable write path;
- verify hardening has functional evidence rather than score/directive claims;
- verify package contents, licenses, attribution, schemas, upgrade behavior,
  recovery, and firmware-update workflows;
- verify no secret, private trace, host path, runtime snapshot, or unnecessary
  identifier entered source or packages;
- verify any live host/hardware mutation had current scoped approval and
  final-state/rollback evidence;
- update the Phase 5 log and index to Complete only when its exit criteria and
  documented-limitation rules are satisfied;
- verify all new commits are signed and the worktree is clean;
- report validation, decisions, approvals, exceptions, and deferred items;
- stop.

Keep me updated at slice boundaries and stop at every service-model, host
mutation, hardware mutation, publishing, or scope decision assigned to me.
