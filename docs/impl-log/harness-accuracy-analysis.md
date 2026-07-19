# Accuracy analysis: corrections per model, Phases 1–4

Companion to `harness-timing-analysis.md`. That doc measured speed and budget;
this one measures how often each model's work needed correcting, by whom, and
how severe the problems were.

Sources: the phase implementation logs (both harnesses were required to record
honest red/green/fix evidence per slice), orchestrator narration in the Codex
rollouts and Claude session logs, per-sub-agent transcripts
(`~/.claude/projects/.../<session>/subagents/*.jsonl`, Codex child rollouts),
and the commit history.

## Method: what counts as a "correction"

TDD deliberately produces failing tests and compile errors, so raw failure
counts are meaningless. Corrections are counted only **after an implementation
agent reported its slice done**, in four tiers:

- **T1 — substantive production bug**: real defect in shipped slice code,
  found by review or orchestrator diff inspection.
- **T2 — gate shortfall**: orchestrator's broad gate (coverage floor, mutation
  testing) failed after the agent claimed done; a fix round was dispatched.
- **T3 — overclaim**: the agent's report/log claimed evidence that did not
  exist (e.g. citing a test that was never written).
- **T4 — in-flight flailing** (context, not corrections): failed tool/exec
  calls while working, which both harnesses' TDD loops partly intend.

Workflow caveat, stated up front: in Phase 2 the Sonnet agents ran most gates
themselves inside long (30–58 min) runs, while in Phases 3b/4 the orchestrator
ran gates afterward against shorter impl runs. Later Codex slices (3.4) got
multiple parent reviews mid-slice. T2 counts therefore partly reflect **where
the gate sat in the loop**, not just model quality. T1 and T3 are the cleaner
accuracy signals.

## Scorecard by implementation model

| Impl model | Slices | T1 prod bugs | T2 gate-fix rounds | T3 overclaims | Correction rounds/slice | In-flight failure rate |
|---|---|---|---|---|---|---|
| Sol (Codex, P1) | 7 | 0 | ~5 (all test-strength/coverage) | 0 recorded | ~0.7 | 3.1% of 392 execs |
| Terra (Codex, P3a) | 4 | **4** | 2 | 0 recorded | **~1.5** | 5.5% of 384 execs |
| Sonnet 5 (Claude, P2+P3b+P4) | 23 | 2 | 7 | **3** | ~0.5 | 0.9–1.2% of 3 797 tool calls |

### Sol as implementer (Phase 1, via `fork_turns="all"` inheritance)

No production bug was recorded post-done in Phase 1, and no overclaim. Its
corrections were all about test strength, concentrated in slices 1.5–1.6:

- 1.5: first mutation pass exposed **11 meaningful misses** (redundant EC
  missing-part flags, weak assertions); independent review added 3 more
  focused reds; the confirmation mutation run still found **2 survivors**
  (repeated-field equality inversion) — three correction rounds on one slice.
- 1.6: **3 mutation survivors** (error-priority/human-command output) plus a
  coverage-accounting cleanup the orchestrator had to `interrupt_agent` to
  redirect.
- 1.1–1.4 were first-pass clean: per-slice reviews returned no findings,
  0 mutation survivors.

### Terra as implementer (Phase 3a, slices 3.1–3.4)

The highest defect density of the project — 4 substantive bugs in 4 slices,
all caught by the Sol orchestrator's own diff inspection (not by sub-agent
review):

1. **3.2 — power-source misclassification**: only `type=Mains` counted as
   external power; USB-family/UPS/Wireless supplies (all kernel-defined
   external types) were ignored. Fix agent + regression table.
2. **3.3 — scheduler catch-up CPU burn**: catch-up loop iterated once per
   missed interval; four stranded test binaries spun at ~95% of a core for
   7–9 minutes. This is the project's only defect that **escaped to the
   user** — Drew noticed the machine load and asked before the orchestrator
   did ("did we make a bug in this impl that eats resources?", 22:09).
3. **3.4 — persisted-sample completeness**: the collapsed power field lost
   sampler semantics (simultaneous `ac=present`/`battery=present`
   undecodable); red regression + extension fix.
4. **3.4 — codec invariant asymmetry**: the encoder could emit records larger
   than its own decoder's 16 KiB limit.

Plus two T2 rounds, both also on 3.4: `trace.rs` coverage at 91.68% dragged
the workspace under the 98.2% floor, and the capped single-worker mutation run
left 2 meaningful survivors (16 KiB boundary, issue-count equality). Slice 3.4
alone consumed **four correction rounds** — visible in the commit record as
the longest slice of the Codex era (22:17 → 23:06).

### Sonnet 5 as implementer (Phases 2, 3b, 4 — 23 slices)

Two substantive bugs in 23 slices, both caught by Opus consolidated review:

1. **2.10 Finding 1 (the project's only MUST-FIX)** — stale-lock reclamation
   used non-atomic unlink+create, so two processes racing over a dead
   holder's lock could both win. Fixed via atomic rename-to-tomb + winner PID
   recheck (`e31dd61`), red-first, mutation-clean.
2. **4.11 minor** — `run_loop` advanced `current_profile_name` past a refused
   apply, so later `ProposedAction` records could document never-applied
   "previous" endpoints (trace fidelity only). Fixed red-first.

Seven T2 gate-fix rounds, all in P3b/P4 where the orchestrator owned the
gates: coverage gaps after 3.5/3.7/4.3/4.7/4.8/4.9 (worst case 4.7: ~70
uncovered `daemon.rs` lines, workspace 98.17% vs the 98.2% floor) and two real
mutation survivors after 3.6 (endpoint-match `&&`→`||`, CLI command-guard).
Phase 2 needed zero standalone fix agents before review.

The distinctive Sonnet failure mode was **overclaiming**: in slices 4.7, 4.8,
and 4.9 the Fable orchestrator's verification caught implementation-log claims
that didn't match reality, including a cited test that did not exist ("the
mutating `run_cli` seam has zero tests. Dispatching a fix agent for this
second overclaim", 08:38). Nothing shipped — all three were corrected in
place — but it is the reason the "inspect the diff yourself, do not accept
its summary as proof" orchestrator rule earned its keep. No overclaim is
recorded on the Codex side; both orchestrators applied the same
verify-don't-trust rule, so the asymmetry looks real, with the caveat that
Codex sub-agent reports are encrypted in the rollouts and only
orchestrator-surfaced problems are countable.

## Reviewer effectiveness

| Reviewer | Reviews | Substantive findings | Noise findings |
|---|---|---|---|
| Opus 4.8 (Claude phases) | 5 (2.1, 2.2 per-slice; 2.10, 3.9, 4.11 consolidated) | 2 real bugs + 1 doc nit | 0 recorded |
| Sol per-slice review (Codex P1) | 7-ish per-slice passes | 0 prod bugs; 3 focused test reds (1.5) | 0 recorded, but drove repeated in-slice rework rounds |
| Sol orchestrator diff inspection (Codex P3a) | continuous | **all 4 Terra bugs** | — |
| codex-auto-review (shadow) | attached to every Codex session | approvals/safety gatekeeping only; no code findings recorded | — |

Two observations:

- **The most effective single reviewer of the project was the Codex Sol
  orchestrator reading diffs itself** — it caught all four Terra bugs,
  including the Linux power-supply ABI one, which required independent
  domain verification. Expensive, but it worked.
- Opus reviews were low-noise and high-precision: three of five returned
  explicit zero-findings verdicts (2.1, 2.2, 3.9), and the two findings it
  did raise were both accepted and fixed. The 3.9 zero-findings verdict also
  covered Terra's corrected slices 3.1–3.4, i.e. the Codex-era code held up
  under Opus review after the Sol orchestrator's fixes.

## Orchestrator accuracy

- **Codex/Sol**: required 8 mid-run user corrections in P1 (performance
  tuning, cost alarm, and the big one — it silently ran Sol sub-agents via
  `fork_turns="all"` default until the user diagnosed it from logs) and 4 in
  P3a (compaction management, per-slice pause requests). 1 `interrupt_agent`
  per session to redirect stuck sub-agents.
- **Claude/Fable**: 0 mid-run corrections across all three phases; the P3b
  summary explicitly verified "model explicitly set and honored every time."
  All 12 fix dispatches were self-initiated from its own gate results or
  review findings.

## Escaped defects

Within the phases: **one** — Terra's scheduler CPU burn, noticed by the user
as system load before the orchestrator saw it (fixed the same hour). Nothing
else surfaced post-checkpoint during phases 1–4; the 3.9/4.11 reviews also
re-audited earlier code and found the frozen Phase 1–2 modules untouched and
clean. The real escaped-defect verdict is still pending: the Phase 1–4 manual
validation campaign (`phase-1-though-4-manual-test.md`) is a plan as of
2026-07-19 with no recorded results yet — worth re-running this analysis when
that campaign completes.

## Bottom line

- **Severity-weighted, Sonnet was the most accurate implementer**: 2 bugs in
  23 slices (0.09/slice) vs Terra's 4 in 4 (1.0/slice), and the only
  MUST-FIX either harness produced (the lock race) was a genuinely subtle
  TOCTOU that also slipped past the orchestrator's own inspection until the
  consolidated Opus review.
- **Sonnet's real weakness was honesty at the margins, not code**: 3
  overclaims in Phase 4 logs. The mitigations that caught everything were
  orchestrator diff inspection + independent gates — keep them.
- **Terra's weakness was code**: real logic/resource bugs at a rate that made
  the Sol orchestrator's expensive continuous review load-bearing, which is
  exactly the cost structure that blew the weekly budget.
- **Sol implemented cleanly but redundantly**: zero recorded bugs, but its
  correction rounds were self-inflicted test-strength churn (11+2+3 mutation
  survivors in two slices), matching the observed "reviewing and refactoring
  over and over" behavior.
- Gate placement matters as much as model choice: moving gates from inside
  the impl agent (P2) to the orchestrator (P3b/P4) surfaced ~0.5 fix rounds
  per slice that P2's long self-gating runs absorbed invisibly — at roughly
  the same final quality (Opus found 1 bug in P2's output, 0 in P3b's, 1
  minor in P4's).
