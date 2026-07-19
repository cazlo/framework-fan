# Phases 1–4 manual test plan

Status: read-only and write campaigns complete; R0–R4, R6–R7, and W1–W3
passed, R5 reproducibly failed, and R8 was resolved from the operator-owned
manual ACL contract

Date prepared: 2026-07-19

Scope: production-boundary and operator-workflow validation for the completed
Phase 1–4 implementation, before deciding the long-term deployment model in
Phase 5

The filename intentionally retains `though`, matching the requested artifact
name. The title uses the intended “through.”

## Campaign execution log — 2026-07-19

The read-only campaign ran against commit
`615b08deb0428f3be23b8bc16c10fbfa6ba5c644` on the documented Framework
Laptop 13 AMD Ryzen 7040 Series A7 / BIOS 03.20 / EC `e0a4f2` platform.
No command in R0–R5 invoked EC SET, AUTO_FAN_CTRL, `apply`, `restore`, or a
non-observe daemon path.

| Test | Result | Material evidence or finding |
|---|---|---|
| R0 | Pass | Binaries matched the current source, both user units were absent/inactive, and the pre-reboot boot-scoped snapshot was owner-only and preserved. |
| R1 | Pass with presentation finding | Both status formats returned the supported four-sensor layout and responsive 328/358 K sensor-3 endpoints. Sensor 2 had the documented disabled signature (`fan_off == fan_max == 401 K`), but neither format explicitly labeled it disabled. |
| R2 | Pass | Human and JSON watch modes each produced 15 valid samples at one-second cadence, with stable ordering and no catch-up burst. |
| R3 | Pass | The 20-second owner-only trace replayed and explained successfully; a second record attempt refused to overwrite it and preserved its checksum. |
| R4 | Pass with split-trace coordination note | More than 30 seconds on AC, 96 consecutive valid battery-only samples, and more than 30 seconds after reconnect were captured. Battery remained present, cadence stayed normal, and no policy transition coincided with either power transition. |
| R5 | **Fail — reproducible hard crash; do not retry in this campaign** | Two `framework-fand --observe --foreground --record` attempts caused the host not to return from s2idle and required hard resets. See the detailed finding below. |
| R6 | Pass; documented limitation confirmed | Exact-PID `SIGTERM` terminated the observe process with exit 143 and exact-PID `SIGHUP` terminated it with exit 129. Neither signal reached a graceful-stop/reload hook. Both owner-only trace prefixes ended on complete newline boundaries, replayed and explained successfully, and contained only responsive decisions. |
| R7 | Pass | The checked-in observe unit installed at the documented modes, started and journaled responsive decisions, exposed the exact `--observe --foreground` argv, and had no `/dev/cros_ec` descriptor. Restart replaced the original PID with exactly one new PID; stop left no daemon. Cleanup removed only the three files, enablement symlink, and empty directory proven absent before the test. |
| R8 | Resolved — manual and intentionally nonpersistent | Drew explicitly establishes access with `sudo setfacl -m u:drew:rw /dev/cros_ec` before hardware work. `/dev/cros_ec` is recreated at boot, so that ACL is expected to disappear; no udev/logind rule automatically restores it. Another logout/reboot test would add no evidence. Observe mode is unaffected because it never opens the device; supervised mutating CLI use works after the manual grant; an automatically starting mutating user service is not deployable until Phase 5 provides a durable device-access mechanism. |
| W1 | Pass; zero writes | Responsive human/JSON dry-runs reported a no-op and boost human/JSON dry-runs proposed only sensor 3 from 328/358 K to 323/353 K while preserving every safety field. With no snapshot this boot, both restore dry-runs refused before any EC command with the documented exit 13. Post-status was byte-identical for all thermal fields; no runtime directory, snapshot, lock, daemon, or service was created. Observed SET and AUTO_FAN_CTRL counts were both zero. |
| W2 | Pass with presentation finding | The first production apply captured a new owner-only boot snapshot, issued one sensor-3 SET from 328/358 K to 323/353 K, verified exact readback, and confirmed AUTO_FAN_CTRL. The second apply was a verified no-op with no SET. Restore found sensors 0–2 already matching, restored only sensor 3 to 328/358 K, verified every captured sensor, and confirmed AUTO_FAN_CTRL. Final thermal fields matched the pre-test baseline byte-for-byte; the snapshot checksum and mtime were unchanged and no lock remained. Normal write count was exactly two SETs and two AUTO_FAN_CTRL commands. The mutating apply's human sensor-detail line incorrectly said `dry-run: no EC write performed` despite the surrounding `mode: write`, `result: completed`, verified live readback, and independent post-status; this is a presentation bug. |
| W3 | Pass with stale-lock lifecycle finding | The foreground mutating daemon reused the W2 snapshot and started with a verified responsive no-op. After a 19-second idle lead-in, the bounded 16-worker/30-second load produced exactly one responsive-to-boost transition at 40% aggregate CPU. The daemon applied and verified 323/353 K, automatic fan control raised the live fan to 6383 RPM against a 6610 RPM target, and APU temperature peaked briefly at 86.85 °C before falling. Six seconds after the load ended it satisfied minimum duration, 3/3 exit dwell, and the 65 °C ceiling, then applied and verified responsive 328/358 K. Final independent status matched every baseline thermal field; snapshot checksum `0c32b579bb208a98933ae631660a8cfa9f7454c1dbf92f466085645b01875908` was unchanged; no daemon or load worker survived. Write count was exactly two SETs and two AUTO_FAN_CTRL commands. Exact-PID SIGTERM exited 143 as expected, but because OS-default termination bypasses cleanup it left an owner-only stale `lock` file containing the dead daemon PID. The file was documented and deliberately not deleted or manually reclaimed. |

### R5 blocking finding — observe daemon correlated with repeatable s2idle failure

Both failed attempts used the same structurally read-only production command,
with only the timeout and fresh trace path differing:

```text
timeout --signal=TERM 180s ./target/debug/framework-fand \
  --config tests/fixtures/policy/observe.toml \
  --observe --foreground --record TRACE.jsonl

timeout --signal=TERM 240s ./target/debug/framework-fand \
  --config tests/fixtures/policy/observe.toml \
  --observe --foreground --record TRACE.jsonl
```

Each attempt captured at least 20 valid responsive samples before Drew
suspended normally. On both attempts, the previous-boot journal showed this
same terminal sequence:

1. systemd-logind announced suspend;
2. systemd successfully froze `user.slice`, including the observe daemon;
3. systemd-sleep began the s2idle operation;
4. the kernel recorded `PM: suspend entry (s2idle)`;
5. no resume event followed, and a hard reset was required.

The second attempt was especially discriminating: after the first crash and
reboot, Drew performed a normal suspend/resume successfully with no
framework-fan observer running. Starting the observe daemon again and repeating
the same physical suspend immediately reproduced the hard failure.

This is a strong, reproducible correlation and blocks treating observe-mode
suspend/resume as safe. It is not yet a root-cause proof: systemd froze the
daemon before entering s2idle, no panic/pstore record was available, and this
hardware/kernel combination has an independent history of unreliable suspend.
Isolation should happen in a separate investigation using simpler controls
(for example record-only versus observe without `--record`, then individual
host telemetry readers), not by retrying the full R5 scenario in this campaign.

Both hard resets cleared the scratch-only `/tmp` traces. The journal evidence
above survived; raw local telemetry was never committed. Post-reset checks
found no surviving daemon or service, no unexpected boot-scoped snapshot, and
normal hwmon fan operation.

## Conclusion and recommended order

The automated suite is not the main uncertainty. It already exhaustively covers
the hardware-independent protocol, parser, safety, transaction, trace, policy,
and daemon behavior. Live work has also already proven the EC read ABI, one
bounded SET/readback/restore transaction, live AC-powered telemetry, and the
observe policy under idle, transient, and sustained load.

The useful manual work now falls into three distinct campaigns:

1. **Run now, no EC-write approval needed:** operator-facing read-only CLI
   smoke tests, trace round-trip, battery-only and suspend/resume captures,
   real-process signal behavior, and the observe user-service lifecycle.
2. **Run only after fresh, exact approval:** the real `apply`/`restore` CLI
   surfaces and a bounded mutating-daemon exercise. These are the largest
   remaining functional gaps because the underlying transaction has run on
   hardware, but these production entrypoints have not.
3. **Do not test yet:** a mutating systemd service or a dedicated system
   service. The former inherits the known real-signal gap; the latter does not
   exist and needs Phase 5 runtime-directory, identity, device-rule, lock, and
   recovery design first.

For the deployment-model decision, complete the no-write campaign first. The
highest-value deployment evidence is the observe user-service lifecycle plus
the login/session persistence of `/dev/cros_ec` access. The mutating CLI/daemon
campaign informs whether the application is ready for operator-controlled use,
but it does not by itself choose user service versus system service.

## Authority boundaries

| Class | Included tests | Authority |
|---|---|---|
| `R` — read-only | `R0`–`R8` below | May run without EC-write approval. No command may invoke `framework-fanctl apply`, `framework-fanctl restore`, or `framework-fand` without `--observe`. |
| `W` — write-capable | `W0`–`W3` below | Stop first. State the exact command(s), possible GET/SET/AUTO_FAN_CTRL sequence, bounds, snapshot/lock behavior, monitoring, and recovery, then obtain Drew's fresh approval in the current conversation. Prior Phase 2 approval does not carry forward. |
| `D` — deferred | `D1`–`D3` below | Do not run as part of this campaign. These need Phase 5 implementation or a separate design decision. |

Repository policy conservatively treats manual `apply` and `restore`
invocations as write-gated even when `--dry-run` is supplied. A dry run is
structurally write-free, but that fact does not waive the procedural approval
gate.

Never run a broad `cargo test -- --ignored`. The only allowed ignored targets
remain the separately named `make hardware-readonly` and, after fresh approval,
`make hardware-write`.

## What is already proven

| Area | Existing evidence | What remains worth testing manually |
|---|---|---|
| Phase 1 EC read path | `make hardware-readonly` passed on the exact supported platform; all four thermal GETs decoded; `framework-fanctl status` also passed after the Phase 2 write test. | Current operator-facing human/JSON output and a short live watch smoke test. Do not repeat the ignored hardware target merely for repetition. |
| Phase 2 transaction | The approved ignored hardware-write test applied boost 50/80 °C to sensor 3, verified readback and unchanged safety fields, restored 55/85 °C, and reasserted automatic control. | The actual CLI dry-run/apply/no-op/restore presentation, exit codes, snapshot reuse, and lock behavior have not been exercised on hardware. |
| Phase 3 telemetry/trace | Live idle, transient-load, and sustained-load AC-powered traces were captured, privacy-reviewed, minimized, and replay-tested. | Battery-only and suspend/resume were explicitly deferred. The complete production CLI chain should be exercised as an operator would use it. |
| Phase 4 policy | Real observe runs covered idle, transient, and sustained load with one clean entry/exit per load episode and no oscillation. Fake EC tests cover startup, transitions, degraded suppression, ambiguity, drift checks, and graceful stop. | The mutating daemon has never run on real hardware. Real `SIGTERM`/`SIGHUP` handling does not exist. The checked-in user units have only offline tests and have never been installed or started. |

The following are known limitations, not manual-test mysteries:

- Production `SIGTERM`/`SIGHUP` sources are stubs. A real signal terminates the
  process by the OS default disposition; `SIGHUP` does not reload config, and
  `stop_behavior = "baseline"` cannot run on real `SIGTERM`.
- `PreAcquiredMutationLock::poll_lost` cannot detect runtime lock loss in
  production; that path is fake-proven only.
- The drift check occurs once at startup/reload, not periodically in steady
  state.
- A system service has no supported `/run`-rooted snapshot/lock resolution or
  interactive recovery path yet.

Manual tests may confirm the observable consequences, but they cannot turn
these implementation gaps into passing features.

## Current host baseline

Read-only host inspection during preparation found:

- `target/debug/framework-fanctl` and `target/debug/framework-fand` exist.
- `$XDG_RUNTIME_DIR` is `/run/user/1000`.
- `/dev/cros_ec` is `root:root`, mode `0660`. Before hardware work Drew
  manually grants the login user access with
  `sudo setfacl -m u:drew:rw /dev/cros_ec`.
- The ACL is intentionally boot-local: `/dev/cros_ec` is recreated on reboot
  and the manual grant disappears. No udev/logind rule automatically restores
  it; the absence of an explicit `cros_ec`/`chromeos` rule is expected.
- Drew's user manager is running, `Linger=no`, and neither checked-in
  framework-fan user unit is installed or active.
- `/run/user/1000/framework-fan/original-v1.json` exists from the approved
  Phase 2 transaction, owned by `drew:drew`, mode `0600`. Preserve it. A later
  apply in this boot must not overwrite it.

These are observations from this boot, not durable deployment assumptions.
Re-check them at the beginning of a test session.

## Evidence handling

Create a session-specific scratch directory outside the repository and record
its path in the test notes:

```text
fan_test_dir=$(mktemp -d /tmp/framework-fan-manual.XXXXXX)
```

For each test record:

- date/time, git commit, kernel, BIOS version, EC build, and configuration
  digest;
- exact command and exit status;
- expected and observed state/transition;
- before/after `framework-fanctl status --json` for any approved write test;
- before/after snapshot path, mode, owner, size, and checksum;
- whether any SET or AUTO_FAN_CTRL was possible and, if so, the observed count;
- cleanup/recovery result and final thermal status.

Raw live traces stay in the scratch directory. Review them for paths,
usernames, hostnames, serials, and workload details before considering any
minimized fixture. Do not commit raw local telemetry.

## Read-only campaign

### R0 — preflight and immutable baseline

Goal: establish that the session starts from the expected commit, platform,
runtime state, and inactive-service state.

1. Inspect `git status --short --branch`. Preserve the existing user edit to
   `docs/impl-log/prompts/phase-3-claude.md` and any other unrelated work.
2. Run `cargo build --bins` or use the already-built binaries after confirming
   they correspond to `git rev-parse HEAD`.
3. Record `getfacl -p /dev/cros_ec`, `loginctl show-user drew -p Linger -p
   State -p Sessions`, and the two user-unit enabled/active states.
4. Record snapshot metadata and checksum without changing the file:

   ```text
   stat /run/user/1000/framework-fan/original-v1.json
   sha256sum /run/user/1000/framework-fan/original-v1.json
   ```

Pass: the platform prerequisites are visible, the units are inactive before
the campaign, and the existing snapshot is owner-only. A missing snapshot
after a reboot is expected; do not manufacture or restore one by hand.

### R1 — status CLI, human and JSON

Commands:

```text
./target/debug/framework-fanctl status
./target/debug/framework-fanctl status --json
```

Check:

- supported public platform fingerprint;
- exactly four sensors with the expected names/order;
- human Celsius and raw Kelvin agree;
- sensor 3 is the direct APU sensor;
- the disabled DDR sensor is reported as disabled rather than malformed;
- JSON is one valid schema-versioned document;
- no file under `$XDG_RUNTIME_DIR/framework-fan` changes.

Pass: both commands exit 0, agree on every thermal value, and perform no write.

### R2 — live watch smoke test

Run human and JSON watch modes for a short bounded interval:

```text
timeout --signal=TERM 15s ./target/debug/framework-fanctl watch
timeout --signal=TERM 15s ./target/debug/framework-fanctl watch --json
```

`timeout` normally returns 124; that is not a framework-fan failure. Check for
approximately one sample per second, sensible CPU/APU/fan changes, stable
sensor ordering, valid JSON Lines in JSON mode, and no burst of catch-up
samples after scheduler delay.

### R3 — record, replay, and explain closed loop

Use `tests/fixtures/policy/observe.toml` so record, replay, and explanation all
share one validated configuration and digest.

```text
timeout --signal=TERM 20s ./target/debug/framework-fanctl record TRACE.jsonl --config tests/fixtures/policy/observe.toml
./target/debug/framework-fanctl replay TRACE.jsonl --config tests/fixtures/policy/observe.toml
./target/debug/framework-fanctl explain TRACE.jsonl --config tests/fixtures/policy/observe.toml
./target/debug/framework-fanctl explain TRACE.jsonl --config tests/fixtures/policy/observe.toml --json
```

Replace `TRACE.jsonl` with a path in the session scratch directory. Check that
the file is mode `0600`, begins with metadata, contains complete newline-ended
records even though `timeout` stopped the recorder, and replays/explains
without hardware access. Record the trace checksum, attempt a second `record`
to the same path, and verify it refuses without changing that checksum.

Pass: the full operator chain is coherent and deterministic, the existing file
is never overwritten, and all outputs use the recorded configuration digest.

### R4 — battery-only capture

This closes one explicitly deferred Phase 3/4 scenario and requires Drew to
physically unplug AC. It is still read-only.

1. Start a bounded `record` or observe command with `--record` using the policy
   fixture.
2. Capture at least 30 seconds on AC, unplug AC, capture at least 60 seconds on
   battery, reconnect AC, and capture at least 30 seconds afterward.
3. Keep workload otherwise idle and note the physical transition times.
4. Replay and explain the trace.

Pass: AC availability changes in the trace, battery remains available, sampling
continues at the normal cadence, samples remain valid or carry a precise power
issue, and policy decisions remain unchanged solely because of power state.
The last point is expected: `PolicyInput` intentionally has no power field.

This test informs whether power state is useful telemetry and whether a future
power-conditioned policy is warranted; it does not validate such a policy.

### R5 — suspend/resume capture

This closes the second explicitly deferred scenario and requires Drew's
physical session control.

1. Start observe mode with a fresh trace path.
2. Capture at least 20 seconds before suspend.
3. Suspend normally, wait long enough to distinguish the gap, resume, and
   capture at least 45 seconds afterward.
4. Stop the process, replay, and explain the trace.

Check the timestamp gap, first post-resume CPU delta, hwmon/power availability,
sample validity/issues, scheduler behavior, and any Degraded transition and
three-valid-sample recovery. Confirm there is no post-resume busy loop or rapid
catch-up burst.

Pass: the process either resumes cleanly or records a precise invalid sample
and deterministic recovery. A crash, malformed trace suffix, permanent invalid
state, or catch-up storm is a finding.

### R6 — real-process TERM/HUP behavior in observe mode

Goal: verify the known production signal limitation at zero EC-write risk.

Run two separate observe processes with separate trace files. After several
samples, send `SIGTERM` to one exact PID and `SIGHUP` to the other exact PID.
Do not use a name-wide signal command.

Expected current behavior:

- each signal terminates the process through the OS default disposition;
- `SIGTERM` does not run a framework-fan graceful-stop hook;
- `SIGHUP` does not reload configuration;
- each flushed trace prefix still decodes, replays, and explains.

The test passes if reality matches that documented limitation. The deployment
disposition remains **unattended mutating service blocked on real signal
handling**; observing the limitation does not close it.

### R7 — observe user-service lifecycle

Goal: test the checked-in user unit, journald, restart/status visibility, and
path assumptions without permitting any EC write.

Preflight all three destination paths. If any already exists, stop rather than
overwrite it:

- `~/.local/bin/framework-fand`
- `~/.config/framework-fan/config.toml`
- `~/.config/systemd/user/framework-fan-observe.service`

Install the current binary, policy fixture, and observe unit to those exact
paths with modes `0755`, `0600`, and `0644`, respectively. Then:

```text
systemctl --user daemon-reload
systemctl --user enable --now framework-fan-observe.service
systemctl --user status framework-fan-observe.service
journalctl --user -u framework-fan-observe.service
systemctl --user restart framework-fan-observe.service
systemctl --user stop framework-fan-observe.service
```

Check that the main process's argv includes `--observe --foreground`, the unit
never opens `/dev/cros_ec` (resolve `MainPID` with `systemctl --user show` and
inspect that exact process's `/proc/PID/fd` set while it is running), the journal
contains platform verification and decisions, restart produces exactly one
replacement process, and stop leaves the unit inactive with no child process.
Confirm the runtime snapshot checksum is unchanged.

Cleanup only the exact files/symlinks created by this test, after recording
that they did not pre-exist. Run `systemctl --user disable --now`, remove the
test-created unit/binary/config, and `daemon-reload`. Leave any pre-existing
user data untouched. R8's device-access question is already resolved by the
manual, boot-local ACL contract, so do not retain this test unit across a
logout or reboot merely to retest ACL persistence.

### R8 — session/ACL persistence discriminator (resolved from operator contract)

The original goal was to discover whether an unidentified udev/logind rule
restored Drew's named `/dev/cros_ec` ACL across login or reboot. Drew supplied
the authoritative missing fact during the campaign:

- before hardware work, he explicitly runs
  `sudo setfacl -m u:drew:rw /dev/cros_ec`;
- the grant is deliberately temporary;
- reboot recreates the device node and wipes the ACL;
- no automatic mechanism is expected to restore it.

No further persistence test is useful. `Linger=no` remains the current user
manager fact, but it is not the cause of device access: the manual ACL is.

Deployment consequences:

- observe mode and the observe user service need no `/dev/cros_ec` access;
- supervised mutating CLI/daemon work is viable after Drew applies the manual
  ACL for that boot;
- a mutating user service cannot be treated as automatically deployable,
  because it may start before the operator applies the ACL and the grant never
  survives reboot;
- Phase 5 must add and review a durable device-access mechanism before any
  automatically starting mutating service, regardless of whether the service
  ultimately runs as a user or system unit.

## Fresh-approval write campaign

Do not infer approval from this plan or the successful 2026-07-18 hardware
test. Prepare an exact run sheet from the live R0/R1 baseline, present it to
Drew, and wait for fresh approval before any `W` command.

### W0 — write-session preflight and abort conditions

Before asking for approval:

- R1 must show the exact supported platform and expected four-sensor layout.
- Telemetry must be valid and current.
- Record current thermal configurations in human and JSON form.
- Record the existing snapshot checksum, or record that no snapshot exists
  after a reboot.
- Confirm no mutating daemon/service is running and no lock is held.
- Confirm the responsive and boost profiles validate.
- State that only sensor 3 fan endpoints may change: responsive 328/358 K
  (55/85 °C), boost 323/353 K (50/80 °C). The six safety fields must remain
  byte-identical.
- Have `framework-fanctl apply responsive --config
  tests/fixtures/policy/observe.toml` and `framework-fanctl restore` ready as
  the recovery order, followed by suspend/reboot/full EC reset if neither is
  reachable.

Abort on platform/layout mismatch, invalid/stale telemetry, unexpected live
endpoints, changed safety fields, snapshot ownership/mode failure, unexplained
lock contention, or any ambiguous EC result.

### W1 — production CLI dry-run surface

After fresh approval, run apply dry-run in human and JSON mode for both
profiles, followed by restore dry-run in human and JSON mode. Use only the
documented fixed argument ordering, for example:

```text
./target/debug/framework-fanctl apply boost --config tests/fixtures/policy/observe.toml --dry-run
./target/debug/framework-fanctl apply boost --config tests/fixtures/policy/observe.toml --dry-run --json
./target/debug/framework-fanctl restore --dry-run
./target/debug/framework-fanctl restore --dry-run --json
```

Pass: proposed/no-op results match live state, raw Kelvin and Celsius agree,
the write-capable opener is not reached, status is unchanged, and the snapshot
checksum is unchanged.

### W2 — production CLI apply/no-op/restore

This is more valuable than repeating `make hardware-write`: it exercises the
real binary dispatch, config read, presentation, exit codes, runtime-directory
resolution, snapshot reuse, and transaction service together.

Assuming R1 shows responsive 55/85 °C:

1. Apply boost once. Expect one sensor-3 SET to 323/353 K, exact readback, and
   one AUTO_FAN_CTRL.
2. Read status independently and verify all six safety fields and siblings are
   unchanged.
3. Apply boost again. Expect a verified no-op with no SET.
4. Restore. Expect GETs for all four sensors, a SET/readback only for any sensor
   differing from the boot baseline, and a final AUTO_FAN_CTRL.
5. Read status independently and compare byte-for-byte with the R1 baseline.
6. Verify the existing boot-scoped snapshot was reused, not overwritten.

Any ambiguous result ends the campaign immediately. Do not issue a blind retry;
inspect current status and follow the approved recovery plan.

### W3 — direct foreground mutating daemon

This is the largest remaining Phase 4 functional gap. It should be a separate
approval from W2, with its own exact duration/load/write budget.

Suggested bounded scenario:

1. Start `framework-fand --config tests/fixtures/policy/observe.toml
   --foreground` directly, never as a service.
2. Verify the startup responsive decision. It may be a no-op if W2 ended at the
   responsive baseline.
3. Generate a bounded CPU load like the reviewed Phase 4 observe scenario.
4. Expect one transition SET to boost 323/353 K, readback, and AUTO_FAN_CTRL.
5. End the load and wait for the observed three-sample/temperature/minimum-time
   exit to responsive.
6. Independently verify responsive 328/358 K before terminating the daemon.
7. Send `SIGTERM` only after responsive is confirmed. Because real graceful
   signal handling is absent, do not rely on `stop_behavior = "baseline"`.
8. Verify final status, automatic control, snapshot checksum, and no surviving
   daemon/load process.

While the daemon holds its lifetime lock, one separately approved mutating
`framework-fanctl apply responsive ...` invocation may be used to confirm real
lock contention and zero EC commands from the rejected contender. Do not test
lock loss by deleting or replacing the live lock file; production lock-loss
detection is absent and such a test would create an artificial concurrency
hazard.

An optional later campaign may deliberately terminate while boost is active to
prove the documented “last verified profile persists” behavior and manual
recovery. That is not part of the first daemon run: it adds an avoidable
recovery write and needs its own explicit approval and exact recovery budget.

## Deferred tests

### D1 — repeat ignored hardware-write integration test

Do not repeat it in the first campaign. The exact transaction already passed
with verified restoration. Repeat only after a BIOS/EC change, relevant code
change, reboot-scoped baseline concern, or a concrete regression hypothesis.

### D2 — mutating user service

Do not start `systemd/framework-fan.service` yet. Direct W3 provides the same
EC-path evidence with tighter supervision and without restart policy. A
mutating service is especially poor as a first live daemon test because real
SIGTERM/SIGHUP handling is absent and `Restart=on-failure` can add process
lifecycle complexity during an ambiguous result.

### D3 — dedicated system service and hardening

No system unit, service identity, persistent device rule, `/run`-rooted
snapshot/lock contract, or cross-identity recovery command exists. Testing
those now would test an invented deployment rather than Phases 1–4. Resume
only after the Phase 5 decision and implementation.

## Decision evidence to carry into Phase 5

After the campaign, summarize these facts in the deployment decision record:

- Does the observe user unit start, journal, restart, and stop cleanly?
- Does `/dev/cros_ec` access reliably reappear after the real session/reboot
  boundary, and what grants it?
- Is login-delayed startup acceptable on this single-user laptop, or is
  pre-login policy a real requirement?
- Do battery-only or suspend/resume traces reveal any telemetry/policy issue?
- Does the operator-facing CLI complete a verified apply/no-op/restore cycle?
- Does the direct mutating daemon complete exactly one boost/exit episode and
  return to responsive before termination?
- Are the known signal and lock-loss gaps acceptable only for supervised use,
  or must they be fixed before any service deployment?

The service-model choice should remain separate from application correctness:
a system service buys pre-login coverage, not a broader EC safety boundary.
Regardless of model, real signal handling should be resolved before unattended
mutating operation.
