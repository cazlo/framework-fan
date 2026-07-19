# framework-fan operations

This is the short, factual operator reference for running `framework-fand`
and recovering from it. See [`docs/design.md`](design.md) for the full
architecture and safety model; this file only summarizes what an operator
needs to decide before enabling the mutating daemon and how to recover if
something looks wrong.

## What the mutating daemon writes, and when

`framework-fand --config FILE --foreground` (design §16's second invocation
form, with no `--observe`) is the only program path in this project capable
of writing to the embedded controller. Every write goes through the same
verified transaction Phase 2 built (`crate::transaction::apply_profile`/
`apply_profile_with_lock`): live read, platform/safety verification, `SET`,
readback, and an `AUTO_FAN_CTRL` (`0x0052`) reassertion -- never a blind
write, never more than one `SET` per verified change.

Concretely, the mutating daemon issues a thermal `SET` only:

- **On startup**, applying the configured baseline profile as its first
  decision.
- **On a profile transition** the policy reducer proposes (for example,
  entering or exiting the boost profile under design §14's thresholds).
- **On the first tick after startup, or after a `SIGHUP` configuration
  reload**, if that tick's decision resolves to a desired profile at all --
  a one-shot drift-verification check (Phase 4 Slice 4.9's adjudicated
  cadence; see `crate::action::mutating::MutatingPlanner::plan_tick_with_pending_drift_check`'s
  own doc comment for the exact rule and its current scope). This is *not* a
  periodic re-check of every steady-state tick -- design §15 has no such
  tunable, and inventing one was deliberately avoided.
- **On a graceful stop** (`stop_behavior = "baseline"` in the configuration),
  applying the configured baseline profile one last time before exiting.

`AUTO_FAN_CTRL` is reasserted immediately after every one of those verified
`SET`s, and only then. A refused or ambiguous outcome never triggers a
second, blind write (design §11) -- an ambiguous apply latches suppression
for that desired profile until the reducer proposes a different one.

The daemon holds the advisory mutation lock (design §21) for its entire
runtime, acquired once at startup before any EC transport is even opened; a
concurrent mutating `framework-fanctl apply`/`restore` invocation fails
clearly with a lock-contention exit code rather than racing it.

## Observe intent before enabling mutation

Run the write-free form first and review its trace before ever running the
mutating form:

```text
framework-fand --config FILE --observe --foreground --record OUTPUT.jsonl
```

`--observe` mode cannot construct a write-capable EC transport at all (a
structural, type-level guarantee -- see `crate::action::observe`'s own doc
comment), so this is safe to run without any hardware-write approval.
`--record OUTPUT.jsonl` is optional but recommended: it captures every
sampled tick and proposed transition to a trace file you can review with
`framework-fanctl explain` or replay with `framework-fanctl replay`, so you
can see exactly what the daemon *would* have applied -- switching frequency,
time in each profile, and any degraded/invalid-telemetry episodes -- before
it can write anything for real.

Trace capture is intentionally lossless and therefore not size-bounded or
rotated. Use it for a planned, time-bounded review, then stop the capture and
archive or remove it deliberately. Neither checked-in service unit enables or
even suggests `--record` in `ExecStart`.

Only move to the mutating form after that review gives you confidence in the
configured thresholds, and only with the same explicit-permission hardware
gate `docs/impl-log/`'s checklists already require for `apply`/`restore`:
actually invoking `framework-fand` without `--observe` reaches a real EC
write path and requires the same conversational approval, exact-command
review, and verified-outcome monitoring as any other hardware-write action.

## Recovery commands

If a mutating daemon run leaves the system in an unexpected state, design
§24's recovery order applies, in order of preference:

1. `framework-fanctl apply responsive --config FILE` -- leaves a known,
   EC-managed profile without needing a captured snapshot.
2. `framework-fanctl restore` -- restores the exact firmware configuration
   captured on this boot's first mutating operation
   (`$XDG_RUNTIME_DIR/framework-fan/original-v1.json`); refuses if the
   platform fingerprint no longer matches.
3. Both `apply` and `restore` reassert automatic fan control as part of a
   successful run.
4. If neither is reachable (for example, no runtime access), suspend/resume
   or a reboot resets the EC's fan-control mode; a full EC reset restores
   firmware threshold defaults.

If the daemon is killed abruptly and cannot execute its graceful `SIGTERM`
path, the EC continues automatic control using the last profile it verified --
safe, though potentially noisier than the baseline until you run one of the
recovery commands above. This is design §5's documented tradeoff.

## Mutating invocation is gated on explicit operator intent

Nothing in `framework-fand`'s own argument parsing prevents starting the
mutating form; the gate is procedural, not technical. Per `AGENTS.md`'s
hardware-authority rules, running `framework-fand` without `--observe` --
like running `framework-fanctl apply`/`restore` -- requires stating the
exact command, expected writes, and recovery plan and getting explicit
permission first, every time, regardless of prior approvals or the mere
existence of a passing test suite.

## Service model and log volume

The checked-in write-free `framework-fan-observe.service` remains a systemd
**user** unit for interactive review. The long-term mutating
`framework-fan.service` is a system unit running as the dedicated,
unprivileged `framework-fan` account. It uses:

- `/usr/local/bin/framework-fand`;
- root-owned `/etc/framework-fan/config.toml`;
- `/run/framework-fan` as the systemd-created `0700` runtime root;
- the `framework-fan` device group from `udev/70-framework-fan.rules`; and
- both Unix node permission and `DevicePolicy=closed` /
  `DeviceAllow=/dev/cros_ec rw` (neither mechanism substitutes for the other).

Neither unit is installed, enabled, or started by repository build/test
commands. Both use `--log-level info`, which logs actual state changes and
important lifecycle/safety/action events but suppresses the per-second
steady-state decision. `--log-level debug` restores every tick and is only for
short diagnosis. Both units additionally set `LogRateLimitIntervalSec=30s`
and `LogRateLimitBurst=60`; this bounds bursts from a regression but does not
replace the host-wide journald storage limit. Operators can inspect that
separate global budget with `journalctl --disk-usage`.

Both units are `Type=exec` with `Restart=on-failure`, `RestartSec=2`, and a
bounded restart budget (`StartLimitIntervalSec=60`,
`StartLimitBurst=5`) so a persistently failing unit fails loudly instead of
looping forever. `RestartPreventExitStatus=2 3 9 10 11` excludes exactly the
permanent-failure `src/status.rs::ExitCode` values (`Usage`, `Unsupported`,
`InvalidConfigSyntax`, `InvalidConfigSemantics`, `UnsupportedConfigSchema`)
from that retry budget: no restart can fix a bad `ExecStart` argument, an
invalid configuration file, or running on unsupported hardware, so systemd
stops immediately on any of those instead of spending the restart budget
repeating an identical failure.

To install and enable the write-free observe unit yourself (never run by
this repository's own tooling):

```text
mkdir -p ~/.config/systemd/user
cp systemd/framework-fan-observe.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now framework-fan-observe.service
```

To view its journal:

```text
journalctl --user -u framework-fan-observe.service -f
```

**Signal handling (since Phase 4.5 Slice 4.5.3):** both production
invocations install real handlers via `src/signal.rs` (one hand-declared
`signal(2)` symbol, atomic-flag handlers). `SIGTERM` is a graceful stop
observed at the next tick boundary (worst case ~1 s): the observe daemon
closes its trace cleanly, and the mutating daemon honors a configured
`stop_behavior = "baseline"` apply before exiting. `SIGHUP` performs the
full-validate configuration reload. `SIGUSR1`/`SIGUSR2` drive the sleep
quiesce/resume protocol: on `SIGUSR1` the daemon stops sampling, syncs its
trace to disk, rotates nothing yet, and signals readiness by writing
`$XDG_RUNTIME_DIR/framework-fand.quiesced`; on `SIGUSR2` it reinitializes
telemetry, clears the marker, rotates an active `--record` output to an
owner-only `OUTPUT.jsonl.resume-N` segment, and restarts policy from the
degraded recovery gate. A sleep hook should send `SIGUSR1`, wait a bounded
interval (at least 3 s) for the marker, and proceed regardless -- a dead
daemon can delay sleep only until that timeout, never block it. An abrupt,
non-graceful kill remains safe: the EC keeps the last verified profile and
the "Recovery commands" section above applies exactly as after a crash.

Installing, enabling, or starting `framework-fan.service` (the mutating
system unit) is a hardware-write action and requires the same explicit,
conversation-time approval as any other mutating invocation described
above -- the unit file's mere existence on disk is not that approval.

During migration, disable the old mutating user unit and verify no named-user
ACL still grants a second identity `/dev/cros_ec` write access before enabling
the system unit. The two identities resolve different runtime roots and must
not run competing mutating daemons. If recovery is needed after the system
daemon has stopped, run `framework-fanctl` as the service identity with
`XDG_RUNTIME_DIR=/run/framework-fan` so it sees the same snapshot and lock;
the Phase 5 recovery runbook will pin the exact privileged command before the
unit is installed on a live host.
