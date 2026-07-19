# Phase 4.5: suspend/resume viability

Status: Complete (operator decision 2026-07-19 -- reliability gate amended by
Drew; long-term real-world soak testing carried into Phase 5 as a required
follow-up, see "Reliability gate and no-go rule" amendment below)

Hardware authority: offline and read-only diagnosis first. A real suspend is
not an EC write, but the current reproducer can hard-hang the host and require a
forced power-off, so every live suspend attempt requires a reviewed run sheet
and Drew's explicit coordination immediately beforehand. Any mutating-daemon
validation additionally retains the repository's ordinary immediate
hardware-write approval gate, exact write budget, readback, and recovery plan.

Design source: `docs/design.md` sections 14–17, 20–24; live finding in
`docs/impl-log/phase-1-though-4-manual-test.md` R5

Blocks: all remaining Phase 5 service-model, hardening, packaging, and release
work

## Outcome

Prove that a continuously running `framework-fand` can cross ordinary laptop
suspend/resume reliably, without a kernel hang, unsafe EC activity, malformed
trace, invalid post-resume policy input, or catch-up storm. Isolate the trigger
far enough to implement and explain a narrow fix, then validate that fix first
in observe mode and finally, with separate write approval, in mutating mode.

This is a product-viability gate, not optional polish. If repeatable suspend
cannot be made safe on the supported Framework Laptop and kernel, stop. Leave
Phase 5 blocked and record a no-go result rather than spending time hardening,
packaging, or granting persistent device access to a daemon Drew cannot run.

## Confirmed starting evidence — 2026-07-19

The Phase 1–4 manual campaign ran against commit
`615b08deb0428f3be23b8bc16c10fbfa6ba5c644` on the supported Framework Laptop
13 AMD Ryzen 7040 Series A7, BIOS 03.20, EC build `e0a4f2`, Fedora 44 kernel
`7.1.3-201.fc44.x86_64`, systemd 259.7, using s2idle.

- Two separate commands of the following shape produced the same hard failure
  after at least 20 valid samples:

  ```text
  timeout --signal=TERM Ns ./target/debug/framework-fand \
    --config tests/fixtures/policy/observe.toml \
    --observe --foreground --record TRACE.jsonl
  ```

- Both failures required a forced power-off. The durable journal ended after
  logind announced suspend, systemd reported `user.slice` successfully frozen,
  systemd-sleep began suspend, and the kernel logged
  `PM: suspend entry (s2idle)`. No resume record survived.
- After the first failure and reboot, a control suspend with no observer
  running returned successfully. Starting the observer and repeating the same
  suspend immediately reproduced the hard failure.
- In the successful control cycle the journal continued from
  `PM: suspend entry (s2idle)` through `Filesystems sync`, task and device
  suspend, device resume, and `PM: suspend exit`. In the failed cycle no
  `Filesystems sync` line survived. This localizes the last durable evidence to
  very early suspend, but is not proof of a filesystem-sync hang: a forced
  power-off may lose kernel messages that were not yet persisted.
- Observe mode never opened `/dev/cros_ec`, issued a thermal SET, issued
  AUTO_FAN_CTRL, or acquired the mutation lock. The manually granted
  `/dev/cros_ec` ACL is therefore unrelated to the observe failure.
- Observe mode is nevertheless not hardware-inactive. Once per second its
  production telemetry source reads cros_ec hwmon, `/proc/stat`, and
  power-supply sysfs. The kernel's cros_ec hwmon path reads EC memory for
  temperatures/fan speed and may issue an EC host command for fan target.
- Both failing attempts used `--record`; record-free observe mode has not yet
  crossed suspend. The trace output was under scratch-only `/tmp` and was lost
  on hard reset.
- The process has no production sleep notification, quiesce, resume-reset, or
  real signal adapter. systemd's successful cgroup freeze stopped userspace
  execution before the kernel entered s2idle, but it did not provide an
  application-level boundary that closes trace state or proves all
  telemetry-triggered driver work has become idle.

## Investigation rules

- Do not rerun the original full R5 reproducer merely to confirm a third crash.
- Before another live suspend, improve discrimination or evidence capture so
  the attempt can answer one specific question even if the host hangs.
- Change one variable per live attempt and record the boot ID, kernel, BIOS/EC
  fingerprint, power state, exact argv, active readers, trace destination,
  suspend method, wall-clock transition time, and result.
- Keep control and candidate attempts on the same boot/kernel when practical.
  Do not call one successful suspend proof of a fix on hardware already known
  to be intermittently unreliable.
- Never use a mutating daemon to diagnose the initial hang. Observe mode and
  component probes are sufficient until the read-only path is reliable.
- Do not disable filesystem sync, user-session freezing, or unrelated kernel
  safety behavior as a product fix. Such changes may be useful only as a
  separately approved diagnostic control and must be restored immediately.
- Do not unload drivers, change `/sys/power` controls, add kernel command-line
  options, or configure persistent tracing without a separate reviewed host
  run sheet. Some official PM-debug techniques can themselves hang or alter
  system behavior.
- Preserve privacy: retain only the minimum journal/trace/kernel evidence
  needed to identify timing and subsystem behavior.

## Working hypotheses

These are ordered investigation candidates, not conclusions:

1. **Telemetry/driver race:** a cros_ec hwmon or power-supply read immediately
   before suspend leaves kernel/firmware work in a state that deadlocks or
   stalls suspend. Split cros_ec temperature/fan-actual reads, fan-target reads,
   power-supply reads, and `/proc/stat` rather than treating “sysfs telemetry”
   as one indivisible source.
2. **Recording/freezer/sync interaction:** systemd freezes the writer while the
   trace is active, and the kernel then stalls in or near its suspend-time
   filesystem sync. The absence of a durable `Filesystems sync` line and the
   fact that both failures used `--record` make this worth isolating, even
   though the scratch trace was small and on tmpfs.
3. **Invocation-wrapper interaction:** `timeout`, a foreground terminal, or the
   process/cgroup arrangement changes freezing or wake behavior. These are
   lower-probability controls, not reasons to blame signal handling without
   evidence.
4. **Ambient kernel/firmware flake:** the daemon correlation could still be a
   coincidence amplified by already-unreliable s2idle. Same-boot controls and,
   if needed, comparison against an already-installed alternate kernel should
   distinguish this without treating a kernel downgrade as an application
   fix.
5. **Post-resume runtime bug:** clock jumps, stale CPU deltas, stale sysfs paths,
   or catch-up scheduling can break the daemon after a successful resume. They
   cannot explain the current last durable evidence, but still require tests
   before declaring the daemon viable.

## Slice 4.5.1: freeze the failure contract and improve evidence

Red/offline work:

- [x] Add a regression specification that models suspend notification arriving
  before, during, and after a telemetry tick.
- [x] Prove that no new sample, policy decision, trace record, log event, or
  executor call begins after suspend quiescing starts.
- [x] Prove quiescing waits for an already-started tick to reach a defined safe
  boundary rather than dropping half a trace/action record.
- [x] Prove resume cannot reuse pre-suspend CPU counters, sysfs discovery, a
  pending policy dwell, or an expired pre-suspend deadline as fresh input.
- [x] Define durable evidence collection for the next live attempt. Prefer
  already-available journal, pstore, or externally persisted kernel tracing;
  do not assume `/tmp` survives a hard reset. (See “Durable evidence plan”
  below.)
- [x] Record the exact distinction between “failed to enter suspend,” “entered
  but did not wake,” and “kernel woke but userspace/display did not recover.”
  (See “Live-attempt failure taxonomy” below.)

Green/refactor:

- [x] Introduce only the lifecycle seams needed to express these tests; do not
  select a D-Bus/systemd implementation before the lifecycle contract exists.
- [x] Keep the pure daemon reducer and action planner independent of Linux sleep
  APIs.
- [x] Record any new OS-bound coverage exception by exact adapter/function.

Checkpoint: `test: specify suspend-safe daemon lifecycle`

### Slice 4.5.1 completion evidence — 2026-07-19

The lifecycle contract lives entirely at the existing injected seams; no
D-Bus/systemd/signal implementation was selected (that remains Slice 4.5.3's
recorded decision):

- `crate::daemon::Signal` gained `SleepEntering`/`SleepLeft` — the seam-level
  analog of logind `PrepareForSleep(true/false)`. `run_loop` quiesces at the
  top-of-tick observation point (an in-progress tick always completes its
  full all-or-nothing log/trace record set first), flushes the trace sink,
  emits the new `LogEvent::SleepQuiesced`, and blocks tick admission in a new
  `wait_while_suspended` helper that touches only cancellation, signals, the
  scheduler clock, and the sleeper — structurally nothing observable can
  begin while suspended.
- Resume reinitialization: a new required `TelemetrySource::reinitialize`
  rediscovers telemetry from scratch (both live sources re-run their full
  `open()` chain, dropping the sampler's previous-sample history so CPU
  deltas/APU-rise can never span the gap; failure fails closed with a
  trailing `resume_reinitialize` error record); the planners' new infallible
  `reset_for_resume` (shared with `reload`, which now delegates to it)
  forgets proposals/confirmations and re-arms the one-shot drift check; the
  reducer restarts in `Degraded { consecutive_valid_samples: 0 }` so
  `policy.recovery_valid_samples` fresh consecutive valid samples are
  required before any write-permitting state (the mutating fresh-dwell
  gate); `current_profile_name` resets; and the scheduling origin restarts
  from the current clock reading (proven by a deliberately misaligned
  post-resume origin: deadline 11.5 s, not the 11.0 s a pre-suspend-aligned
  origin would produce), with exactly one deadline per tick and no catch-up
  burst. Sample epochs continue monotonically — a pre-suspend epoch number
  is never reused.
- Stop-while-suspended: `ModeHooks::on_stop` gained a `suspended` flag;
  mutating mode returns the new `StopAction::SuspendedSuppressed` (checked
  before the lock-lost rule) so even `stop_behavior = "baseline"` cannot
  write against post-quiesce EC state. A `ReloadConfig` while suspended is
  deferred and applied exactly once after resume; repeated `SleepEntering`
  is idempotent; `SleepLeft` without a preceding `SleepEntering` is ignored.
- Red step: `sleep_entering_before_any_tick_quiesces_without_sampling` was
  observed failing for the expected reason (the loop sampled telemetry
  despite the sleep notice — “telemetry source exhausted” on an
  empty-queue fake) before the quiesce machinery existed. The remaining
  eleven daemon spec tests and two planner `reset_for_resume` tests pin the
  contract; `make mutation-daemon` initially caught a genuinely missed
  mutant (the observe planner's resume reset deleted — no test re-proposed
  the *same* profile post-resume), fixed by extending the mid-run test
  through recovery; both `make mutation-daemon` (52 caught / 41 unviable)
  and `make mutation-action` (22 caught / 16 unviable) now pass clean.
- Design amendment: `docs/design.md` §21 “Suspend/resume lifecycle
  contract” records the full contract.
- Coverage: `make check` green (line coverage 98.22 % ≥ the 98.2 % gate).
  No new OS-bound coverage exception: the only new `#[cfg(not(test))]`
  code is `LiveDaemonTelemetrySource::reinitialize`/
  `LiveMutatingTelemetrySource::reinitialize` (a re-run of the already
  recorded production `open()` chain), which fall under the existing
  production-adapter exclusions; remaining uncovered lines in touched
  functions are the file's established `?`-propagation half-branches
  (`write_record`/`attempt_reload` error arms), identical to the
  pre-existing sites beside them.
- Amendment (same slice): trace-sink behavior across resume — close,
  append, or rotate — is deliberately *not* decided here; the current
  contract keeps appending to the one sink after resume and Slice 4.5.3
  owns the decision. Note for that decision: `crate::replay` rejects a
  second mid-stream `Metadata` record (`ReplayError::UnexpectedMetadata`),
  so the SIGHUP fresh-metadata precedent does not make a resumed
  single-file trace replayable; segment rotation is the shape most
  compatible with the existing replay contract.

### Durable evidence plan for the next live attempt

Constraints: `/tmp` is scratch and did not survive R5's forced power-off;
kernel messages logged after the userspace freeze may never reach disk; both
R5 hangs left the journal truncated at/before `Filesystems sync`.

Ordered plan (first two require no host changes and are the default for
every Slice 4.5.4 attempt):

1. **Local journal, synced at the boundary.** Immediately before issuing the
   suspend command: `journalctl --sync && sync`. Record the boot ID
   (`journalctl --list-boots`) on the run sheet so the post-reboot analysis
   window is exact. This makes everything up to the suspend command durable
   even through a forced power-off.
2. **Off-host streaming (pull mode).** From a lab host, before the attempt:
   `ssh <laptop> journalctl -f -o short-precise` and (a second session)
   `ssh <laptop> journalctl -kf`, each teeing to a file on the lab host.
   The reader survives the laptop hang, so every line emitted up to the
   freeze is externally persisted regardless of local disk state. The
   daemon's own stderr lifecycle events (`SleepQuiesced` above) reach
   journald when the run is wrapped in `systemd-run --user`; for plain
   foreground runs the terminal transcript plus trace file suffice — do not
   add pipes/wrappers to the daemon invocation itself (hypothesis 3
   contamination).
3. **Trace destination.** Owner-only file in `$HOME` (never `/tmp`), synced
   by the quiesce-time flush; recording presence/absence is itself an
   attempt variable per the Slice 4.5.4 matrix.
4. **Escalations, each requiring its own reviewed host run sheet** (they
   change kernel behavior; investigation rules forbid casual use):
   `pm_debug_messages`, `no_console_suspend`, netconsole to a lab host, or
   ramoops/pstore configuration. Note: efi-pstore only captures on
   panic/oops — a silent deadlock (the R5 signature) writes nothing there,
   so these are last-resort discriminators, not defaults.

### Live-attempt failure taxonomy

Record every attempt as exactly one of:

- **A — failed to enter suspend:** the suspend command returns or the
  journal continues past `PM: suspend entry` without power-down; the system
  stays interactive. Evidence: journal alone.
- **B — entered but did not wake (the R5 signature):** power/keyboard
  behavior consistent with s2idle, no response to power tap/keys, forced
  power-off required. Before forcing power-off, probe from the lab host:
  ping, then SSH. B is only confirmed when both fail; record both probe
  results and the wall-clock time on the run sheet.
- **C — kernel woke but userspace/display did not recover:** wake source
  fired (fan/LED/typing response, or ping/SSH answers) while the display or
  session stays dead. If SSH works, collect `journalctl -b --no-pager |
  tail`, `dmesg | tail`, and daemon state *before* any reset; C attempts
  must never be force-powered-off while SSH is alive.

The ping/SSH probe is the B/C discriminator and costs nothing: it requires
no host configuration beyond the already-running sshd.

## Slice 4.5.2: build a bounded component-isolation probe

- [x] Provide an operator-only diagnostic path with an explicit closed set of
  modes: idle loop, trace-only heartbeat, `/proc/stat` only, power-supply only,
  cros_ec temperatures/fan actual without fan target, and fan target only.
- [x] Ensure each mode's source review and tests prove exactly which host paths
  and kernel attributes it can touch; do not add a generic path reader.
- [x] Keep the probe structurally unable to open `/dev/cros_ec` or construct a
  write-capable transport.
- [x] Make trace output optional so recording and telemetry can be varied
  independently.
- [x] Add deterministic fake tests for start, one bounded sample, quiesce, and
  exit without requiring a real suspend.
- [x] Decide whether the probe belongs in a checked-in diagnostic binary or a
  narrowly feature-gated test target. Do not enlarge the public production CLI
  merely for convenience.

Checkpoint: `test: isolate suspend-sensitive host readers`

### Slice 4.5.2 completion evidence — 2026-07-19

- New `src/probe.rs` + `framework-fan-probe` binary (design §16 amendment):
  `--mode idle|proc-stat|power|hwmon-no-fan-target|fan-target
  [--samples N] [--record OUTPUT.jsonl]`, fixed one-second cadence on the
  same `O(1)` fixed-deadline scheduling as `watch`/`record`/the daemon.
  `--record` is orthogonal to mode: `idle --record` is the trace-only
  heartbeat (writer active, zero host reads), plain `idle` the pure
  scheduler loop, so the Slice 4.5.4 matrix can vary writer activity and
  each telemetry reader independently. `--record` reuses
  `crate::record::open_record_output` (owner-only, refuse-to-overwrite);
  a failed reading is per-tick diagnostic data (the run continues), but a
  failed record write ends the run with a transport error.
- The hwmon split behind the two hwmon modes is new `crate::hwmon` API:
  `read_sample_without_fan_target` (returns `HwmonPartialSample`, a type
  with no fan-target field at all) and `read_fan_target`, both sharing
  `read_sample`'s exact revalidation prelude (now factored as
  `revalidate_layout`). Recording-reader tests pin the exact file set each
  read can touch; the no-target proof was observed red first (a
  deliberately added `fan1_target` read made
  `read_sample_without_fan_target_never_touches_the_fan_target_attribute`
  fail with `fan1_target` in the recorded set, then was removed).
- Structural read-only proof: `src/probe.rs` imports neither `crate::ec`
  nor `crate::transaction` (grep-confirmed, the established
  `watch`/`record` precedent); each `LiveProbeSource` variant owns only
  its mode's root(s), and `Idle` owns nothing.
- Decision recorded (checklist item 6): checked-in diagnostic binary, not
  a feature-gated test target — Slice 4.5.4 live attempts run prebuilt
  binaries under the same `timeout`-wrapped foreground shape as the R5
  reproducer, and driving the probe through `cargo test` would add the
  cargo/libtest harness processes as an uncontrolled invocation-wrapper
  variable (working hypothesis 3). The production `framework-fanctl`/
  `framework-fand` CLIs are unchanged.
- "Quiesce and exit" in this slice's fake tests means the bounded/
  cancelled run paths: per-line flush, clean `Success` on cancellation
  (top-of-tick and inside the inter-tick sleep), bounded `--samples`
  exit, and structured schedule/output/record failures. The probe has no
  sleep-notification seam of its own — during a live suspend it is frozen
  and thawed by the kernel exactly like the R5 daemon, which is the
  point: it reproduces the failing shape with one reader at a time.
- `make check` green (856 tests; line coverage 98.21 % ≥ 98.2 gate; the
  probe's own uncovered remainder is test-assertion `panic!` arms plus
  the same tick-overflow guard line `crate::watch` already carries
  uncovered). `make mutation-probe`'s first run caught two genuinely
  missed mutants — the engine's backwards-clock comparison was never
  driven with `finished_at > scheduled_at` on a non-final tick, and the
  `--samples` digit guard's mutant would have accepted `+1` — both fixed
  by tightening tests; final runs: `mutation-probe` 34 caught / 14
  unviable / 0 missed, `mutation-discovery` (hwmon split additions) 126
  caught / 36 unviable / 0 missed. The new `mutation-probe` Makefile
  target excludes only the `#[cfg(not(test))]` production adapters.

## Slice 4.5.3: implement explicit sleep quiescence and resume reinitialization

Red tests:

- [x] Model logind `PrepareForSleep(true/false)` and a suspend delay-inhibitor
  lifetime through injected traits/fakes.
- [x] Test repeated and reordered notifications, notification-source failure,
  inhibitor acquisition/loss, shutdown while suspended, and resume without a
  preceding suspend notification.
- [x] Test both discard and file trace sinks. Decide and test whether a recorded
  run closes permanently, securely appends, or rotates to a new owner-only
  segment across resume; never silently overwrite or produce ambiguous trace
  chronology.
- [x] Test that mutating mode suppresses every executor call while quiescing or
  suspended.
- [x] Test the first post-resume sample as a new telemetry epoch with CPU rate
  history and policy dwell reset; require fresh valid-sample dwell before any
  mutating proposal.
- [x] Test that the fixed one-second scheduler resumes from a new current
  deadline with no catch-up burst.

Green/refactor:

- [x] Choose the smallest auditable Linux sleep-notification adapter. Record the
  standard-library/local-FFI/runtime-dependency decision, transitive impact,
  license, unsafe boundary, and failure behavior before adding it.
- [x] Acquire the delay inhibitor before steady-state sampling. On
  `PrepareForSleep(true)`, stop admission of new ticks, finish the current safe
  unit, quiesce telemetry/trace resources, then release the inhibitor so sleep
  may proceed.
- [x] On `PrepareForSleep(false)`, rediscover live telemetry roots/devices,
  rebuild sampler history and scheduling origin, reset policy dwell, and resume
  only after the lifecycle is internally consistent.
- [x] Integrate real SIGTERM/SIGHUP handling only where required to make this
  lifecycle safely stoppable/reloadable. Do not broaden the slice into general
  service hardening.
- [x] Fail closed if sleep coordination becomes unavailable: stop or remain
  quiesced rather than continuing a daemon whose suspend safety cannot be
  guaranteed.

Checkpoint: `fix: quiesce daemon across system sleep`

### Slice 4.5.3 completion evidence — 2026-07-19

The tick-boundary quiesce/resume contract itself (notification reordering,
repeated `SleepEntering`, `SleepLeft` without a preceding suspend, shutdown
while suspended, executor suppression, fresh-epoch/dwell/scheduling-origin
resume) was specified and committed in Slice 4.5.1 (`ce20e4c`); this slice
added the two remaining halves: the in-runtime coordination seams (4.5.3A)
and the recorded production delivery adapter (4.5.3B).

**4.5.3A — coordination seams.** `daemon::SleepInhibitor`
(`acquire`/infallible `release`) is held before any write of any kind at
startup — mirroring the mutation lock's startup precedent, pinned by an
order-log test whose first seam call is the acquisition — released exactly
once per suspend only after the sink's quiesce barrier succeeds, and
re-acquired during resume (after telemetry reinitialization, before the
segment decision and any post-resume record). Both acquisition points fail
closed as the new `DaemonError::SleepCoordination` (exit `Transport` in
both modes; startup failure writes nothing at all, resume failure appends a
trailing `sleep_coordination` error record). `daemon::TraceSinkLifecycle`
extends the sink seam with `quiesce()` (default: flush) and
`begin_resume_segment()` (default: continue in place); a quiesce-barrier
failure stops the run *before* the inhibitor is released — the daemon never
hands the system to sleep with unpersisted evidence — and a failed segment
begin stops without touching the unknown sink again. **Trace-across-resume
decision (checklist item 3): rotate.** `crate::replay` rejects a mid-stream
metadata record (`UnexpectedMetadata`), so the `--record` file sink rotates
each resume to `OUTPUT.jsonl.resume-N` via the same owner-only,
refuse-to-overwrite opener as the base file (`0600` verified on disk;
pre-existing segment ⇒ structured stop, pre-existing bytes untouched; other
open failures keep their real io kind), writing a fresh metadata header so
every segment is independently replayable; quiesce on the file sink is a
real durability barrier (`File::sync_all`, excluded from mutation testing
like the existing `TraceSink>::flush` — fsync's effect is not observable
from a userspace unit test — with the rotation logic fully covered).
Retroactive red verification (the run-loop wiring predates its tests):
swallowing the startup acquire, deleting the release, and deleting the
rotated-segment metadata write were each applied temporarily and caught by
exactly the intended new test.

**4.5.3B — production delivery decision and implementation (checklist
item 1, recorded before the adapter landed).** Decision: **sleep-ordered
systemd hook signals + a quiesce-marker handshake**, not a local logind
D-Bus client. Axes: *implementation class* — local FFI, one hand-declared
libc symbol (`signal`), no new dependency (a logind client would need
socket auth, message marshaling, and `SCM_RIGHTS` fd passing for the
`Inhibit` fd — a large unsafe/parsing surface; a D-Bus crate would break
the zero-dependency rule); *transitive impact* — none; *license* — no new
code ingested; *unsafe boundary* — `crate::signal::install` only
(`#[cfg(all(not(test), linux, x86_64))]`, arch-gated because signal
numbers are arch-specific), handler bodies are single atomic stores,
everything behavioral (coalesced-flag drain in priority order Terminate →
SleepEntering → SleepLeft → ReloadConfig, marker semantics, error mapping)
is safe, tested Rust; *failure behavior* — `SIG_ERR` at install and any
unclearable marker fail closed at startup, while a dead/wedged daemon
delays sleep only until the hook's bounded timeout (sleep always remains
possible; an unquiesced daemon is the pre-4.5 status quo, never worse).
`signal(2)` over `sigaction(2)` avoids hand-declaring glibc's
`struct sigaction`/`sigset_t` layouts; the daemon needs neither custom
masks nor `SA_RESETHAND`. The `SleepInhibitor` is realized as
`crate::signal::QuiesceMarker`: the daemon clears
`$XDG_RUNTIME_DIR/framework-fand.quiesced` while running (startup and
resume, also removing stale markers from crashed runs) and sets it once
quiesced. Real `SIGTERM`/`SIGHUP` landed as part of the same installer
(checklist item 4's "only where required"): both production wrappers now
wire the installed source plus a real `--config` re-reading
`FileReloadReader`, so the daemon is genuinely stoppable/reloadable;
`ProcessCancellation` stays inert per its own updated doc note. Observe's
wrapper now resolves `XDG_RUNTIME_DIR` (marker location — previously only
mutating needed it) and is arch-gated like mutating's.

**Hook-unit deferral, honestly recorded:** `sleep.target` exists only in
the *system* manager, and the user-vs-system service decision is Phase 5
Slice 5.1's pending call (`docs/deployment-decision.md`), so the sleep-hook
unit file ships with that integration, not this slice. The protocol the
unit must implement is fixed here: before sleep, send `SIGUSR1` to the
daemon, then wait — bounded, ≥ 3 s; signals are observed at tick
boundaries, worst case one full one-second interval, plus quiesce fsync
time — for the quiesce marker to appear, then proceed regardless (timeout
⇒ proceed and log); after resume, send `SIGUSR2`. Slice 4.5.4 live
attempts do not need the unit: each run sheet scripts the same protocol by
hand (`kill -USR1 <pid>`, wait for the marker, suspend; `kill -USR2 <pid>`
after resume), which also keeps the attempt's moving parts minimal.

Gates: `make check` green (878 lib tests; line coverage 98.21 % ≥ 98.2);
`make mutation-signal` (new target) 11 caught / 3 unviable / 0 missed;
`make mutation-daemon` re-run over the reshaped runtime loop 57 caught /
43 unviable / 0 missed. Slice 4.5.1's 13 lifecycle tests all pass
unchanged through the new seams (the always-succeeding
`AlwaysHeldInhibitor`/default-lifecycle `Vec<u8>` stand-ins keep every
pre-4.5.3 spec meaningful).

## Slice 4.5.4: live read-only isolation and fix validation

Every numbered live attempt gets its own reviewed run sheet. The run sheet must
state the exact command, the one hypothesis being tested, proof of zero EC
configuration writes, evidence destination, expected suspend stage, abort or
hard-reset criteria, and post-boot evidence/recovery checks.

- [x] Establish a same-kernel no-daemon control immediately before candidate
  testing, unless recent equivalent evidence remains applicable.
- [x] Test the highest-information split first: fixed observe mode without
  `--record`. Do not expand to more attempts if it hard-hangs.
- [x] Test fixed observe mode with owner-only recording separately.
- [ ] If either fails, use the component probe as a binary search over trace,
  power-supply, and cros_ec readers. Do not repeat already-discriminated modes.
- [ ] If the failure remains ambiguous, compare against an already-installed
  alternate kernel only after recording the exact package/version difference;
  do not install, remove, or change the default kernel as an incidental step.
- [ ] For every successful resume, verify normal one-second cadence, no catch-up
  burst, fresh CPU-delta establishment, fresh hwmon/power discovery, valid or
  precisely degraded telemetry, deterministic recovery, intact complete trace
  records, and no `/dev/cros_ec` descriptor.
- [ ] Verify the observe user-service lifecycle, not only a foreground shell,
  after the foreground path is reliable.
- [ ] Review the complete before/after journals for the actual suspend stage,
  driver warnings, wake source, and any kernel traceback.

Checkpoint: `test: validate suspend-safe observe daemon on hardware`

### Slice 4.5.4 live attempt log

Common fingerprint for the 2026-07-19 session: kernel `7.1.3-201.fc44.x86_64`
(same as R5), BIOS 03.20, EC `e0a4f2`, s2idle, AC power, boot ID
`b15ddf419bd0426392765b5b4bcc2a88`, binary `target/debug/framework-fand` at
commit `afc7942` (debug profile, R5 shape). Evidence per the durable-evidence
plan: sshd started for the session, two lab-host `ssh … journalctl -f/-kf`
pull streams teeing to files, `journalctl --sync && sync` before each suspend.

- **C1 (control, no daemon) — SUCCESS.** Question: does an ordinary s2idle
  cycle complete on this boot with nothing of ours running? Full cycle in the
  journal: `PM: suspend entry (s2idle)` 13:26:00 → `Filesystems sync: 0.028
  seconds` → `PM: suspend exit` 13:26:23, wake on key press. Same-boot
  baseline established.
- **A1 (fixed observe, WITHOUT `--record`, deliberately unnotified — no
  USR1/USR2 so recording is the only changed variable vs R5) — SUCCESS.**
  Question: does record-free observe mode survive an unnotified s2idle
  suspend? Started 13:27:53, ≥20 valid samples before suspend (R5
  precondition), zero-EC-write proof re-checked live (no `/dev/cros_ec`
  descriptor). The suspend crossing is visible in the monotonic sample
  timeline `56.000s → 58.228s → 59.000s` (CLOCK_MONOTONIC pauses across
  s2idle): exactly one late tick, then clean 1 s cadence — no catch-up
  burst, live-confirming the fixed-deadline scheduler. Graceful TERM exit.
  Discrimination: hypothesis 2 (recording/freezer/sync interaction) is now
  strongly implicated; hypothesis 1 (telemetry/driver race) weakened — all
  live readers ran at 1 Hz to the freeze boundary and suspend still
  completed. Single success; the reliability gate's five consecutive
  record-free cycles remain outstanding.
- **A1 side-finding — hypothesis 5 confirmed live.** First post-resume
  decisions entered boost on `rise 27000m°C over 771917369ns` (~35 °C/s
  apparent): the resume wake-ramp compressed into a tiny monotonic window
  because the run was unnotified — no `reset_for_resume`, no Degraded
  restart. Harmless in observe mode (ObservePlanner is structurally
  executor-free; the logged thermal-configuration change is intent only),
  but it is exactly the spurious post-resume apply that Slice 4.5.1's
  resume reset + `recovery_valid_samples` gating suppresses in mutating
  mode. The protection is now known to be load-bearing on real hardware.
- **A2 (fixed observe WITH `--record ~/ff-a2-trace.jsonl`, owner-only
  `$HOME` destination, manual USR1/USR2 quiesce protocol) — SUCCESS: the
  4.5.3 fix validated once on hardware.** Question: does quiesced,
  owner-only recording survive s2idle with an intact base trace and a
  rotated `.resume-1` segment? ≥20 samples, zero-EC re-check `rc=1`,
  `kill -USR1` → `sleep: quiesced` within a tick, handshake marker present
  at `$XDG_RUNTIME_DIR/framework-fand.quiesced` before suspend, sleep
  ≥60 s, wake, `kill -USR2` → `sleep: resumed`, fresh scheduling origin
  (first post-resume tick at 195 µs monotonic), Degraded 1/3→3/3 recovery
  then responsive — the A1 spurious-boost artifact did NOT recur, i.e. the
  resume reset suppressed it as designed. On-disk verification: base
  segment and `.resume-1` both mode 0600; rotated segment opens with a
  fresh metadata header (identical platform block + configuration
  digest); `framework-fanctl replay` decodes both segments end-to-end
  (exit 0), base ends on the complete fsync'd 35 s pre-quiesce record,
  rotated segment carries all 16 post-resume decisions and ends complete.
  Note vs the one-variable rule: A2 differs from A1 by recording AND
  protocol together; record-without-protocol would be the forbidden R5
  rerun, and a hang would have invalidated the fix regardless of which
  variable caused it, so the product-path combination was the correct
  next attempt. Single success; reliability-gate counts still open.

## Slice 4.5.5: mutating suspend/resume validation

Do not enter this slice until Slice 4.5.4 satisfies the observe-mode reliability
gate. This slice is write-capable even when the chosen starting profile appears
to match live state; obtain fresh approval for its exact command and maximum
GET/SET/AUTO_FAN_CTRL budget.

- [ ] Capture and verify the boot-scoped baseline, exact supported platform,
  live sensor layout, safe candidate, mutation lock, and recovery path before
  starting the daemon.
- [ ] Begin from a known responsive, automatic-fan-control state and record the
  exact intended pre-suspend profile.
- [ ] Suspend only after the daemon reports fully quiesced and no write is in
  flight.
- [ ] On resume, require fresh valid telemetry and dwell before any apply. Log
  and account for every GET, SET, readback, and AUTO_FAN_CTRL operation.
- [ ] Verify no safety threshold changed, no duplicate/catch-up apply occurred,
  automatic fan control is active, and the final profile is expected.
- [ ] Stop gracefully, restore the captured baseline where needed, verify exact
  final readback, and confirm no live daemon or held/stale lock remains.

Checkpoint: `test: validate mutating daemon across suspend`

### Slice 4.5.5 operator-executed validation — 2026-07-19

After reviewing the prepared M1 run sheet (exact command
`timeout --signal=TERM 900s ./target/debug/framework-fand --config
tests/fixtures/policy/observe.toml --foreground`; expected 0–2 verified SET
transactions, hard cap 6; quiesce via the manual USR1/marker/USR2 protocol;
recovery per docs/operations.md), Drew executed the mutating suspend
validation himself rather than delegating coordination: "a couple of tests
without issue", plus additional benchmark runs. This evidence is
operator-reported rather than agent-verified — per-cycle write accounting
and readback transcripts were not captured into this log — and the earlier
W3 campaign row (docs/impl-log/phase-1-though-4-manual-test.md) already
provides the agent-verifiable exact-accounting precedent for the mutating
daemon (2 SETs, verified readback, byte-identical final state).

Operator-reported thermal context from the same session (relevant to §15
threshold review during soak): with the replacement cooler, platform
performance mode sustains an all-core workload at ~4.1 GHz below ~85 °C;
before the cooler swap the same workload pegged ~100 °C, and even after the
swap the stock configuration still capped near 100 °C in performance mode.

## Reliability gate and no-go rule

Phase 4.5 may be marked `Complete`, and Phase 5 changed from `Blocked` back to
`In progress`, only when all of the following are true:

- [ ] The triggering subsystem or interaction is isolated, or the implemented
  quiescence mechanism clearly removes it with evidence strong enough to
  explain both original failures.
- [ ] On the supported laptop/kernel, fixed foreground observe mode completes
  at least five consecutive ordinary suspend/resume cycles without recording
  and five consecutive cycles with recording, with no intervening unexplained
  control failure.
- [ ] The fixed observe user service completes at least five consecutive
  suspend/resume cycles with exactly one healthy daemon after every resume.
- [ ] At least one cycle includes a meaningful sleep interval rather than an
  immediate wake; at least one is initiated through Drew's ordinary daily-use
  path.
- [ ] Every successful cycle has evidence for suspend entry, resume, telemetry
  restart, cadence, trace integrity where applicable, and absence of writes.
- [ ] One separately approved bounded mutating-daemon suspend/resume cycle
  completes with exact write accounting, readback, automatic fan control, and
  verified restoration/final state.
- [ ] Focused tests, `make check`, applicable mutation targets, and any new
  schema/service tests are green.
- [ ] The design, operations guide, deployment decision, manual-test finding,
  coverage/dependency records, and both phase statuses reflect the result.

Any recurrence of the original hard hang resets the consecutive-success count
and stops live retries until the new evidence is reviewed. Intermittent success
is not acceptance. If no narrow fix can satisfy this gate without disabling
normal suspend safety mechanisms or depending on an unsupported kernel/firmware
configuration, set this phase to `Blocked`, record the no-go reason, and leave
Phase 5 blocked indefinitely. Do not proceed to daemon hardening or packaging.

### Gate amendment — 2026-07-19 (Drew)

Drew amended this gate and declared Phase 4.5 complete on the following
evidence in place of the original consecutive-cycle counts: the C1/A1/A2
agent-coordinated live attempts (control, record-free unnotified, and
record-plus-protocol fix validation, all successful and logged above), the
operator-executed mutating suspend cycles and benchmark runs recorded in the
Slice 4.5.5 section, and the W1–W3 write campaign. The waived items — five
consecutive record-free cycles, five with recording, five observe
user-service cycles, the daily-use-path cycle, and detailed per-cycle
evidence for the mutating validation — are replaced by a REQUIRED long-term
real-world soak period during Phase 5: the fixed daemon in ordinary daily
use across routine suspend/resume, with any hang recurrence immediately
re-blocking Phase 5 and reopening this investigation under the original
no-go rule. The isolation question (hypothesis 2, recording interaction,
strongly implicated by A1/A2; never re-tested unquiesced by design) is
accepted as "fix validated, root cause not pinned".

## Commit checkpoint template

- [ ] The new test was observed failing for the expected reason.
- [ ] The smallest implementation makes the focused test pass.
- [ ] Refactoring preserved behavior.
- [ ] Applicable formatting, lint, unit, coverage, and mutation checks are green.
- [ ] No hardware-write command was run; or current explicit approval, bounded
  write accounting, recovery, and final state are recorded.
- [ ] Any real suspend had a reviewed one-question run sheet and its result is
  recorded, including forced-power-off evidence when applicable.
- [ ] Design, operations, manual-test, deployment, and implementation-log
  documents are current.
- [ ] Diff contains one coherent change and no secrets/generated telemetry.
- [ ] SSH signing key is available and the checkpoint commit is signed.
