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

## Manual system-service installation

The Phase 5 soak deployment is intentionally a local, operator-run install,
not an RPM or a GitHub release. From a clean checkout, install the checked-in
`config/framework-fan.toml` soak policy with:

```text
make install-systemd
```

To select a different policy, override the source explicitly:

```text
make install-systemd SYSTEM_CONFIG=/absolute/path/to/config.toml
```

The target builds release versions of both binaries, validates the selected
configuration (the shipped soak policy by default), and then asks for `sudo`
before changing the host. The root
installer:

- creates the dedicated `framework-fan` account through `systemd-sysusers`;
- installs `framework-fand` and the recovery CLI under `/usr/local/bin`;
- installs the system unit, udev rule, and suspend/resume hook under `/usr/lib`;
- installs a new config as `root:framework-fan` mode `0640`, but preserves an
  existing `/etc/framework-fan/config.toml` on reinstall; and
- reloads systemd and the udev rule, then verifies `/dev/cros_ec` is group
  `framework-fan` and mode `0660`.

It refuses to update while any `framework-fand` process is running. It never
enables or starts the service, so completing this command does not authorize or
perform an EC write. Its udev reload can change the device node's Unix
permissions, but not the embedded controller's configuration.

The host prerequisites are a Rust toolchain, GNU Make, bash, sudo, systemd
(`systemd-sysusers`, `systemd-analyze`, and `systemctl`), udevadm, procps
(`pgrep`), and ordinary core utilities. `getfacl` from the ACL utilities is
strongly recommended; without it the installer cannot report secondary
named-user grants.

After installation, review the staged state before any activation:

```text
systemctl cat framework-fan.service
systemd-analyze verify /usr/lib/systemd/system/framework-fan.service
stat -c '%U:%G %a %n' /etc/framework-fan/config.toml /dev/cros_ec
getfacl /dev/cros_ec
sudo -u framework-fan test -r /etc/framework-fan/config.toml
sudo -u framework-fan test ! -w /etc/framework-fan/config.toml
```

This laptop had a pre-existing named `drew:rw-` ACL on `/dev/cros_ec` during
the 2026-07-19 read-only inventory. The group rule does not necessarily remove
that ACL. Remove the named-user grant separately and re-run `getfacl` before
activation so only the dedicated identity retains routine write access. Do not
enable the service while the old user service or any foreground daemon is
running.

The installed `/usr/lib/systemd/system-sleep/framework-fan` hook sends
`SIGUSR1` before sleep and waits up to four seconds for
`/run/framework-fan/framework-fand.quiesced`; timeout is logged and sleep still
proceeds. After resume it sends `SIGUSR2`, causing telemetry rediscovery and a
fresh policy epoch. The hook only signals an already-active service and never
starts one.

Activation is a separate, hardware-writing step. Immediately before it, review
the exact command, expected startup `SET`/readback/`AUTO_FAN_CTRL` transaction,
and recovery plan under the current-conversation hardware gate. For this Phase
5 trial, run normal event-only logging with no `--record`; the unit emits an
info record only for decisions that change and applies a per-unit journal burst
limit. Use `journalctl --disk-usage` to monitor the separate host-wide journal
budget.

The soak clock starts only after that reviewed activation. Accumulate seven
full days of ordinary laptop use, including routine suspend/resume, and inspect
the service journal and device state daily. Any recurrence of the prior s2idle
hard hang stops the soak, re-blocks Phase 5, and reopens the suspend
investigation. RPM packaging, a publishing GitHub Action, and a public GitHub
Release remain deferred until the full week is clean.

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
