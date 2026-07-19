# Harness timing analysis: Codex vs Claude Code orchestration (Phases 1–4)

Comparison of the two agentic dev loops used to implement Phases 1–4, reconstructed
from on-disk session logs and the git checkpoint history. Companion doc:
`harness-accuracy-analysis.md` (corrections needed per model).

Data sources:

- Codex rollouts: `~/.codex/sessions/2026/07/{18,19}/*.jsonl` (event timestamps,
  `token_count` events including the weekly rate-limit gauge, `spawn_agent` /
  `wait_agent` / `send_message` call records).
- Claude Code sessions: `~/.claude/projects/-home-drew-src-cazlo-ak-forks/*.jsonl`
  (per-message token usage, `Task` tool calls with per-sub-agent duration, token,
  and tool-call totals).
- Git: signed slice checkpoints in this worktree (`git log`), used as the
  authoritative per-slice wall clock.

All times below are local (America/Los_Angeles), 2026-07-18 → 2026-07-19.
Caveat on cross-phase comparisons: slice size grows phase over phase, so
minutes-per-slice is only cleanly comparable inside Phase 3, which both
harnesses worked on the same day under the same review cadence.

## 1. Who ran what

| Window (local) | Harness / orchestrator | Sub-agent models | Work |
|---|---|---|---|
| Jul 18 11:54–13:27 | Codex, Sol (xhigh/high) | — | Design doc, AGENTS.md, impl-log setup (repo `init` 13:01, plan commit 13:12) |
| Jul 18 13:39–16:51 | Codex, Sol high | Sol (inherited via `fork_turns="all"`) | Phase 1 slices 1.1–1.7 (commits 13:23–15:25), then prompt drafts + Q&A |
| Jul 18 15:26–21:29 | Claude Code, Fable 5 | Sonnet 5 impl, Opus 4.8 review | Phase 2 slices 2.1–2.10 (exit gate 21:18–21:28) |
| Jul 18 21:30–23:07 | Codex, Sol high | Terra high (forced, `fork_turns="none"`) | Phase 3 slices 3.1–3.4 (commits 21:40–23:06), abandoned |
| Jul 18 23:08–Jul 19 01:12 | Claude Code, Fable 5 | Sonnet 5 impl, Opus 4.8 review | Phase 3 slices 3.5–3.8 + consolidated review + exit gate |
| Jul 19 01:18–09:51 | Claude Code, Fable 5 | Sonnet 5 impl, Opus 4.8 review | Phase 4 slices 4.1–4.10 + exit gate (incl. ~90 m pause awaiting Drew's threshold approval, 06:18–07:48) |

The handoff moments are visible in the logs: at 15:16 the user diagnosed in-session
that Codex sub-agents were running Sol ("pretty sure you are using sol for
sub-agent"), and at 15:21 the Claude Phase 2 session started while the Codex
Phase 1 session was still open. The Phase 3 Codex attempt ended at 23:07; the
Claude continuation session's first event is 23:08.

## 2. Wall-clock throughput

Per-slice pace from kickoff prompt to phase exit-gate commit:

| Phase | Harness (impl model) | Slices | Working wall clock | Min/slice |
|---|---|---|---|---|
| 1 | Codex (Sol subagents) | 7 | ~2 h 0 m (13:23–15:25) | ~17 |
| 2 | Claude (Sonnet) | 10 | 6 h 2 m (15:26–21:28) | ~36 |
| 3a | Codex (Terra subagents) | 4 | 1 h 37 m (21:30–23:07) | ~24 |
| 3b | Claude (Sonnet) | 4 (+fixtures, consolidated review, exit gate) | 2 h 4 m (23:08–01:12) | ~31 |
| 4 | Claude (Sonnet) | 10 | ~6 h 56 m (8 h 26 m minus ~90 m approval wait) | ~42 |

Reading:

- Codex was consistently **faster per slice** (17–24 m vs 31–42 m). The
  Phase 3 A/B is the fair one: ~24 m/slice (Terra) vs ~31 m/slice (Sonnet,
  including the phase exit work Codex never reached).
- The Claude gap is mostly sub-agent time, not orchestrator time. In the Phase 2
  session, sub-agents ran 334 of the 368 wall minutes (~91%); each fresh Sonnet
  sub-agent spends its first minutes re-reading context (75 K–600 K tokens read
  per sub-agent) because prompts are standalone by design.
- Correction overhead of the cheaper impl model is measurable: 9 dedicated fix
  sub-agents across the Claude phases (coverage gaps, surviving mutants, review
  findings) totalling ~86 m, ~13% of all sub-agent time.

## 3. Budget

### Codex — weekly rate-limit gauge (from `token_count.rate_limits`, 10 080-min window)

| Segment | Gauge | Burn |
|---|---|---|
| Design/setup (11:54–13:27) | 0% → 9% | 9 pts |
| Phase 1 + prompt drafting (13:39–16:51) | 9% → 42% | 33 pts (41% already at the 15:25 Phase 1 exit commit) |
| Phase 3 attempt (21:30–23:07) | 42% → 70% | **28 pts in 97 minutes** |
| Jul 19 morning Q&A | 70% → 72% | 2 pts |

Burn while orchestrating was almost perfectly linear at **~1 weekly-% every
3–4 minutes**, regardless of whether sub-agents were Sol (Phase 1) or Terra
(Phase 3). Forcing Terra did not fix the budget because roughly half the
Phase 3 volume was the Sol orchestrator itself: it processed 48.1 M input
tokens (98.4% cached) + 62 K output in 97 minutes, vs ~43.7 M total across the
ten Terra children.

### Claude — token volumes (no rate-limit gauge in local logs)

| Phase | Orchestrator (Fable) output | Orchestrator cache writes | Orchestrator cache reads | Sub-agents: n / minutes / total tokens / tool calls |
|---|---|---|---|---|
| 2 | 190 K | 483 K | 29.6 M | 13 / 334 m / 3.91 M / 1 529 |
| 3b | 154 K | 523 K | 23.9 M | 8 / 97 m / 1.50 M / 488 |
| 4 | 357 K | 1.87 M | 103.1 M | 18 / 330 m / 4.48 M / 1 780 |

Total for Phases 2–4: ~0.70 M output tokens, ~2.9 M cache writes, ~157 M cache
reads on the orchestrator, plus ~9.9 M sub-agent tokens (sub-agent totals
include their own cache reads). The volume is overwhelmingly cache reads —
the cheap path — which matches the observed experience of leaving ample
headroom in the 5-hour session windows, while Codex's gauge counts the
orchestrator's enormous cached-input turnover against the weekly cap.

## 4. Why the Codex loop burns: mechanics

**Polling vs blocking.** The Codex orchestrator supervises sub-agents by
polling: the Phase 1/2 session made 115 `wait_agent` + 26 `send_message` +
6 `list_agents` + 1 `interrupt_agent` calls for 9 spawns; the Phase 3 session
130 + 27 + 7 + 1 for 10 spawns — **~16 management calls per sub-agent**, i.e. a
full-context orchestrator turn roughly every minute of sub-agent runtime. This
is the "constant poking." Claude Code's `Task` call blocks until the sub-agent
returns: exactly 1 call per sub-agent, 0 polls.

**The `fork_turns="all"` trap (Phase 1).** Default forking made every sub-agent
inherit the orchestrator's model (Sol, defeating the routing intent) *and* its
entire accumulated context — forked children show 2.4 M–48 M cumulative token
histories, some compacting mid-run. The Phase 3 prompt's `fork_turns="none"` +
Terra routing fixed the model but standalone prompts still re-transmit context,
and the orchestrator's polling burn was untouched.

**Shadow reviewers.** Codex attached a `codex-auto-review` (low effort) child
session to nearly every user session (approvals reviewer), adding 0.05 M–4 M
tokens each on top of the visible work.

**Context ceiling.** Codex orchestrators compacted 2× (Phase 1/2) and 3×
(Phase 3) against a ~258 K window, and compaction had to be user-managed
("pause before 3.4, I want to compact your context"). The three Claude
orchestrator sessions show **0 compactions**; the Fable orchestrator stayed
lean by keeping implementation detail in sub-agent transcripts.

## 5. Hands-on load

User messages after the kickoff prompt, during orchestration:

| Session | Mid-run interventions |
|---|---|
| Codex Phase 1/2 | 8 (perf tuning, cost alarm, model forensics, wrap-early decision) |
| Codex Phase 3 | 4 (compaction management, CPU-load worry, per-slice pause requests) |
| Claude Phase 2 | 1 (opting into the hardware read test at the very end) |
| Claude Phase 3b | 0 |
| Claude Phase 4 | 0 typed messages over 8.5 h overnight (one out-of-band approval: the threshold review, ~90 m wait) |

## 6. Bottom line

- **Wall clock:** Codex orchestration was ~1.3–2× faster per slice (Phase 3
  A/B: ~24 vs ~31 min/slice). The Claude tax is sub-agent context re-reads and
  explicit fix sub-agents for the cheaper impl model.
- **Budget:** Codex consumed **70% of a weekly quota in one day** (28% of it in
  the 97-minute Phase 3 attempt) with burn dominated by the always-hot Sol
  orchestrator and its ~1-poll-per-minute supervision loop. Claude ran Phases
  2–4 (24 slices + exit gates) in cache-read-dominated volume with zero
  compactions and near-zero supervision.
- **Autonomy:** the Claude loop ran a full phase overnight on a single prompt;
  the Codex loop needed manual compaction and cost triage mid-phase.
- The one structural lever that mattered on the Codex side (`fork_turns`,
  model routing) reduced per-sub-agent cost but could not fix the loop shape:
  the poll-based orchestrator turn cadence is the dominant cost term.

## 7. What it would have cost at advertised API rates

Both harnesses actually ran on subscriptions. This section reprices every
token in the logs at the **advertised pay-per-token API list rates** as of
2026-07-19, to see what the same work would have cost à la carte.

### Method

- **Claude side:** per-message `usage` from the orchestrator sessions and all
  sub-agent transcripts, **deduplicated by API message ID** (Claude Code logs
  repeat the same usage once per content block — naive summation double-counts
  by ~2×; ~3,500 duplicate rows suppressed). Cache-write TTLs read from
  `usage.cache_creation`: the Fable orchestrator writes 1-hour-TTL cache
  (billed 2×), Sonnet/Opus sub-agents write 5-minute-TTL (1.25×).
- **Codex side:** per-session `token_count` totals, with **fork-replay
  exclusion**: `fork_turns="all"` children copy the parent's entire
  token-count history into their rollout in a same-second burst at file open,
  so a naive sum double-counts ~115M inherited tokens. Detected via the burst
  (≥5 events in the first 5 s) and subtracted; the five forked Phase 1
  children's own usage is 0.6–4.1M tokens each, not the 38–48M their files
  report cumulatively.
- Reasoning/thinking tokens are billed as output on both sides and are
  included.

### Rates used ($/MTok)

| Model | Input | Output | Cache read | Cache write |
|---|---|---|---|---|
| Claude Fable 5 | 10.00 | 50.00 | 1.00 | 20.00 (1 h TTL, as used) |
| Claude Opus 4.8 | 5.00 | 25.00 | 0.50 | 6.25 (5 m) |
| Claude Sonnet 5 | 3.00 (intro 2.00) | 15.00 (intro 10.00) | 0.30 (intro 0.20) | 3.75 (intro 2.50) |
| GPT-5.6 Sol | 5.00 | 30.00 | 0.50 | (n/a — no cache-write tokens reported) |
| GPT-5.6 Terra | 2.50 | 15.00 | 0.25 | (n/a) |

Anthropic rates per the platform docs (Sonnet 5 introductory pricing runs
through 2026-08-31; cache read = 0.1× input, cache write = 1.25×/2× for
5 m/1 h TTL). OpenAI GPT-5.6 tier rates per the published July 2026 pricing
pages. `codex-auto-review` (the shadow approvals reviewer attached to every
Codex session) has no published rate and is **excluded** from priced totals;
its volume (0.85M fresh + 7.8M cached in, 13K out) would be ≈ $8.50 at Sol
rates.

### Cost by phase

| Phase | Harness | Priced cost | Slices | $/slice |
|---|---|---|---|---|
| Setup (design, AGENTS.md) | Codex Sol | $18.76 | — | — |
| Setup (prompt drafting) | Claude Opus chat | $0.85 | — | — |
| 1 | Codex (Sol orch $40.22 + Sol children $30.41) | **$70.63** | 7 | ~$10 |
| 2 | Claude (Fable $23.93 + Sonnet $155.65 + Opus $8.05) | **$187.63** | 10 | ~$19 |
| 3a (slices 3.1–3.4) | Codex (Sol orch $29.14 + Terra children $16.93) | **$46.07** | 4 | ~$11.50 |
| 3b (3.5–3.8 + review + exit) | Claude (Fable $18.39 + Sonnet $34.88 + Opus $2.55) | **$55.82** | 4 | ~$14 |
| 4 | Claude (Fable $82.64 + Sonnet $138.54 + Opus $4.71) | **$225.88** | 10 | ~$23 |
| **Codex total** | | **$135.46** (+ ≈$8.50 auto-review) | | |
| **Claude total** | | **$470.17** std / **$360.49** at intro Sonnet pricing | | |
| **Whole project (Phases 1–4 + setup)** | | **≈ $606 std / ≈ $496 intro** | 31 slices | ~$18 avg |

### Per-agent slice costs (standard rates)

- **Sonnet implementation sub-agents:** $1–$42 per slice, median ≈ $7. The
  expensive ones are the long transaction/daemon slices (2.8 CLI surfaces
  $41.51, 4.9 mutating path $23.88, 2.4 baseline snapshot $25.17); gate-fix
  agents run $0.60–$8.
- **Opus reviews:** per-slice reviews $1.59–$2.26; consolidated phase reviews
  $2.55–$4.71. The entire Opus review budget for Phases 2–4 was **$15.31** —
  it found the project's only MUST-FIX bug, comfortably the best
  cost-per-defect line item in the project.
- **Fable orchestrator:** $23.93 (P2), $18.39 (P3b), $82.64 (P4 — the
  overnight phase with 18 spawns and 103M cache reads). Orchestration is 27%
  of the Claude total.
- **Codex Sol orchestrators:** $40.22 (P1) + $29.14 (P3a) = 51% of the Codex
  total — the polling loop is half the bill even at list rates.
- **Terra implementation children (P3a):** $0.35–$4.60 each, ten children
  totalling $16.93 — per-token the cheapest implementer in the project, but
  see the accuracy doc for what the Sol orchestrator spent catching its bugs.

### Reading

- **The subscription picture inverts at list rates.** On subscriptions, Codex
  burned 70% of a weekly quota in a day while Claude barely dented its
  limits. At advertised API rates the same work reprices to **$135 (Codex)
  vs $470 (Claude)** — the Claude runs would have cost ~2.5× more à la
  carte (~$360, or ~1.9×, at Sonnet intro pricing). Subscription quota
  accounting and marginal API price are simply different currencies; neither
  harness is "cheaper" in the abstract.
- **The Phase 3 A/B is nearly a wash at list rates:** $46.07 (Codex, 4
  slices) vs $55.82 (Claude, 4 slices plus fixtures, consolidated review, and
  the exit gate). The compute cost of the two loop designs on identical work
  is within ~20%; the dramatic difference the user experienced was quota
  policy, not tokens.
- **Both loops are ~¾ cache reads.** Cache reads are 73% of the Claude bill
  (929M tokens, dominated by Sonnet sub-agents re-reading their own growing
  transcripts across 3,800 tool calls) and 71% of the Codex bill (214M
  tokens, dominated by the Sol orchestrator's poll-per-minute turns). Claude
  turned over 4.3× the cached volume but pays less per cached token at the
  Sonnet tier ($0.30 vs Sol's $0.50).
- **Where the Claude premium comes from:** Sonnet sub-agents ($329 of $470)
  — the standalone-prompt design means every sub-agent rebuilds and then
  re-reads a large context for its whole life; and the Fable orchestrator's
  1-hour-TTL cache writes at $20/MTok plus $50/MTok output. The Opus review
  layer is a rounding error.
- **Cheapest-per-slice configuration observed:** Codex Sol orchestrator +
  short-lived Terra children (P3a, ~$11.50/slice) — but Phase 4's `~$23/slice`
  bought materially bigger slices, an overnight autonomous run, and zero
  compactions, so `$/slice` comparisons across phases carry the usual
  slice-size caveat from §2.

## Appendix: session inventory

| Session | Harness | Role | Start–end (local) | Wall | Notes |
|---|---|---|---|---|---|
| `rollout-…T11-54-15` | Codex Sol xhigh | Design chat | 11:54–12:54 | 56 m | 15.2 M tokens, gauge 0→6% |
| `rollout-…T13-03-21` | Codex Sol high | AGENTS.md setup | 13:03–13:27 | 24 m | 8.1 M tokens, 6→9% |
| `rollout-…T13-38-27` | Codex Sol high | **P1 orchestrator** | 13:39–16:51 | 191 m (120 m active) | 65.2 M in / 109 K out, 2 compactions, 9 spawns, 115 waits, 9→42% |
| `f4d78971` | Claude Fable 5 | **P2 orchestrator** | 15:21–21:29 | 368 m | 13 sub-agents (334 m, 3.91 M tok), 0 compactions |
| `rollout-…T21-30-26` | Codex Sol high | **P3a orchestrator** | 21:30–23:07 | 97 m | 48.1 M in / 62 K out, 3 compactions, 10 spawns, 130 waits, 42→70%; Terra children ~43.7 M |
| `a39c698a` | Claude Fable 5 | **P3b orchestrator** | 23:08–01:12 | 124 m | 8 sub-agents (97 m, 1.50 M tok), 0 interventions |
| `106042e1` | Claude Fable 5 | **P4 orchestrator** | 01:18–09:51 | 513 m | 18 sub-agents (330 m, 4.48 M tok), ~90 m approval wait, 0 compactions |
