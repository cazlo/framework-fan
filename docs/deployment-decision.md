# framework-fan deployment decision record

Status: draft analysis for Drew's decision (Phase 5 Slice 5.1)

This document compares the two service models design §20/§23 anticipate
(continue as a **user** systemd service, or promote to a dedicated **system**
service), threat-models the current single-user-laptop deployment, and lays
out the Phase 5 slice-content options that follow from each choice. It is an
analysis, not the decision -- see "Decision: PENDING Drew's decision" below.

Sources read: `docs/design.md` §5, §20, §21, §24; `docs/operations.md`;
`systemd/framework-fan.service`; `systemd/framework-fan-observe.service`;
`src/snapshot.rs`; `src/lock.rs`; `src/thermal.rs`;
`docs/impl-log/phase-4-policy-daemon.md` Slice 4.10; `docs/impl-log/
phase-5-hardened-deployment.md`.

## 1. Comparison: user service vs. dedicated system service

### 1.1 Boot coverage

- **User service (current):** both checked-in units
  (`systemd/framework-fan-observe.service`, `systemd/framework-fan.service`)
  are `systemctl --user` units with `WantedBy=default.target`. A user unit's
  `default.target` is only reached when the user's systemd instance starts,
  which normally requires either an interactive login or `loginctl
  enable-linger <user>` ("lingering") to start the user manager at boot
  without a session. Without lingering, the daemon does not run until the
  user logs in (console or a display manager session).
- **System service:** a `system` unit reaches `multi-user.target`/
  `graphical.target` at boot independent of any login. This is the only way
  to get fan-policy coverage before first login or across logout, at the
  cost of the added identity/permission work in §1.3-§1.6 below.

### 1.2 Login dependence

- **User service:** the daemon's lifetime is tied to the user manager's
  lifetime. Without lingering, logout can stop the user manager (and this
  unit with it) depending on session configuration; with lingering enabled
  it persists across logout the same way a system service would, but
  lingering is itself an operator action outside this repository's own
  install steps (`docs/operations.md`'s "User service" section does not
  currently mention it).
- **System service:** no login dependence by construction.

### 1.3 `/dev/cros_ec` permissions

- **Design's stated assumption (§20):** "Development begins in the
  foreground and then as a user service using the **existing** `/dev/cros_ec`
  access rule." Phase 4 Slice 4.10's completion evidence (`docs/impl-log/
  phase-4-policy-daemon.md` line ~3592) is explicit that **no udev rule is
  created or documented by this repository** for the user-service path --
  it defers entirely to whatever access rule already exists on this host.
  Grep across the repository confirms this: there is no udev `.rules` file,
  no group-membership check, and no permission-granting code anywhere in
  the tree. In other words, the project has never independently verified
  *what* grants the current login user write access to `/dev/cros_ec` (a
  distro default device-node group, a manual `chmod`/`chgrp`, a `udev`
  `TAG+="uaccess"` rule tied to the active logind session, or something
  else) -- **this is an open question about the host's actual current
  state, not a fact this repository's own code or tests establish.**
  `systemd-logind`'s `uaccess`/uaccess ACL model is a common source of
  exactly this kind of session-scoped device access on many distributions,
  and if that is what is granting access today, it would mean the write
  right is tied to the logind seat/session, not merely to the Unix
  UID -- which would matter for a system-service identity that has no
  logind session at all.
- **System service:** would need an explicit `udev` rule (e.g. `SUBSYSTEM=="
  chromeos", KERNEL=="cros_ec", GROUP="framework-fan", MODE="0660"` or
  similar) or systemd's `DeviceAllow=/dev/cros_ec rw` cgroup directive
  (already sketched as "candidate hardening" in design §20) bound to a
  dedicated unprivileged system account. Design §20's own hardening block
  already assumes this. This is real, net-new work (Slice 5.2 in the phase
  log) that does not exist today in any form -- not even a documented
  starting point, since the user-service path never needed to name the
  mechanism.

### 1.4 Runtime snapshot location

- `src/snapshot.rs` resolves the boot-scoped baseline snapshot strictly from
  `$XDG_RUNTIME_DIR` (`resolve_runtime_dir`/`default_runtime_dir`,
  `snapshot.rs:89-111`): absent is `RuntimeDirNotSet`, non-absolute is
  `RuntimeDirNotAbsolute`; there is no fallback to a fixed path. On a
  systemd-managed login session this is normally `/run/user/<uid>`, a
  per-user tmpfs created and destroyed by `pam_systemd`/`logind` around the
  session lifecycle, cleared at reboot by design (`snapshot.rs`'s own module
  doc: "Because `XDG_RUNTIME_DIR` is cleared at reboot, the file's mere
  existence within a boot is the 'already captured this boot' signal").
- **A system service normally has no `XDG_RUNTIME_DIR` at all** unless
  systemd is explicitly told to synthesize one (`RuntimeDirectory=` in the
  unit, which populates `/run/<name>` and *exports* `RUNTIME_DIRECTORY`, not
  `XDG_RUNTIME_DIR`, to the unit's environment -- the two are different
  systemd mechanisms). `capture_original_snapshot`/`load_original_snapshot`
  as written today would simply fail with `RuntimeDirNotSet` under a system
  unit unless either the code is changed to also accept
  `RUNTIME_DIRECTORY`/an explicit `--runtime-dir` override, or the unit sets
  `Environment=XDG_RUNTIME_DIR=/run/framework-fan` alongside
  `RuntimeDirectory=framework-fan`. **This is a real code/design gap, not
  just a deployment detail**: nothing in `src/snapshot.rs` or `src/lock.rs`
  today resolves a `/run`-rooted path, so system-service promotion cannot
  be a unit-file-only change under the current runtime-dir seam.
- `open_confined_dir` (`snapshot.rs:501-553`) additionally requires the
  resolved directory to be canonical, non-symlink, and owned by (and
  `0700` for) the resolved runtime root's own owner uid -- whatever
  identity ends up owning the runtime directory becomes the trust anchor
  for both the snapshot and the lock file it shares the directory with (§1.5
  below).

### 1.5 Mutation lock ownership

- `src/lock.rs` deliberately reuses `snapshot::open_confined_dir` (module
  doc: "The lock file lives inside the exact same confined
  `$XDG_RUNTIME_DIR/framework-fan/` directory `crate::snapshot` uses...
  alongside (never instead of) `original-v1.json`"). This means the lock's
  location tracks the snapshot's location one-for-one: whatever identity's
  runtime directory is resolved is the only identity whose lock file that
  directory's confinement checks will accept.
- **Same-directory implication for a mixed deployment:** because both the
  snapshot and the lock resolve from the *same* `runtime_dir` input, a
  user-service instance (resolving `/run/user/<uid>`) and a hypothetical
  system-service instance (resolving something under `/run`, owned by a
  dedicated system account) would **not** contend the same lock file at
  all -- they point at two entirely different, owner-confined directories.
  Two `framework-fand` processes running simultaneously under different
  identities would each successfully acquire *their own* lock and could
  each independently issue verified SET/AUTO_FAN_CTRL transactions against
  the same physical EC, unaware of each other. Design §21's "only one
  mutating process may operate at a time" promise is enforced *within* one
  identity's runtime directory, not across identities. This is a real
  coexistence hazard that only appears if a system-service migration is
  ever run *alongside* (rather than as a clean replacement for) the user
  service -- see §2.5's daemon-coexistence entry.
- **`/proc`-liveness cross-user visibility, thought through:** `lock.rs`'s
  staleness reclaim (`acquire_after_contention`) treats a lock file whose
  recorded PID has no `/proc/<pid>` entry as dead and reclaims it
  (`PROC_ROOT = "/proc"`, a plain filesystem read, never a signal). Under
  the *current* single-identity model this is unconditionally safe: the
  only processes that can ever see or write a given lock file are ones that
  resolved the same `$XDG_RUNTIME_DIR`, which is already scoped to one uid
  by the kernel/session manager, so the reader and the recorded PID's
  process always share a uid and `/proc/<pid>` visibility is never in
  question. **This stops being automatically true only in the mixed-
  identity scenario above** (two different runtime directories, so it does
  not actually arise under the confinement rule as written -- each identity
  only ever reads its own lock file). If a future design change ever made
  one identity read *another* identity's lock file directly (for example, a
  control socket or a shared `/run/framework-fan` path used by both a
  system service and an interactive `framework-fanctl` run as the login
  user), `/proc/<pid>` visibility across UIDs depends on the host's procfs
  `hidepid=` mount option: at `hidepid=0` (many distributions' default) any
  local user can see any PID's directory entry (though not necessarily its
  contents); at `hidepid=2`/`invisible`, a process cannot see another user's
  `/proc/<pid>` entry at all, which would make the liveness probe treat a
  live cross-user holder as dead and reclaim its lock -- a genuine
  correctness break, not merely a permissions error. **This host's current
  `hidepid=` setting is unknown to this analysis** (checking it was out of
  scope for this offline draft) and is an open question for Drew if a
  shared-directory design is ever considered; it does not affect the
  as-designed, per-identity-confined mechanism described above.

### 1.6 Configuration ownership

- **User service:** `~/.config/framework-fan/config.toml` (systemd's `%E`
  specifier), owned by the login user. The same user who can edit their own
  fan policy can also read/apply it -- no ownership boundary exists between
  "the person who can change the config" and "the identity that runs the
  daemon reading it." Tamper blast radius is bounded not by file ownership
  but by `crate::config`'s semantic validator and, downstream, `thermal::
  validate_candidate`'s safety invariants (§2.2 below) -- a malicious or
  malformed config still cannot exceed platform policy bounds or touch the
  six preserved safety fields.
- **System service:** `/etc/framework-fan.toml` (design §20's candidate
  `ExecStart` example), conventionally root-owned and not writable by the
  unprivileged login user (or by the dedicated service account, if that
  account is also unprivileged). This adds a real privilege boundary: an
  ordinary local-user compromise can no longer rewrite the file the daemon
  trusts merely by having filesystem write access to it. That said, the
  safety-invariant validator already bounds the blast radius of a
  *successfully* rewritten config either way (§2.2) -- root ownership adds
  defense against *casual* tampering, not against a validator gap, since
  root can rewrite either location regardless.

### 1.7 Recovery ergonomics

- `docs/operations.md`'s recovery order (`framework-fanctl apply
  responsive`, then `restore`) assumes the operator invoking `fanctl` can
  (a) resolve the same runtime directory the daemon used, to read
  `original-v1.json`/contend the same lock, and (b) has whatever
  `/dev/cros_ec` access the daemon has.
- **User service:** the same login user runs both the daemon and any
  recovery `fanctl` command by construction -- runtime dir, device access,
  and config are all already aligned. Recovery "just works" from an
  ordinary shell.
- **System service:** an operator's interactive `fanctl apply`/`restore`
  runs as *their own* login uid, not the service account's uid. Per §1.4/
  §1.5, that means the operator's `fanctl` would resolve a *different*
  `$XDG_RUNTIME_DIR` than the one the system daemon used (unless `fanctl`
  gains an explicit `--runtime-dir` override, which does not exist today),
  so it could not see the daemon's snapshot or contend its lock at all --
  `restore` would report `SnapshotMissing` even though a real baseline
  exists under the service's own runtime root. The operator would also need
  whatever `/dev/cros_ec` access the system service's dedicated group
  grants, which their interactive login does not have by default under a
  system-service device rule scoped to that group. **Recovery ergonomics
  are strictly worse under a system service without additional work**:
  either `fanctl` needs a way to target the daemon's runtime directory and
  the operator needs group membership for `/dev/cros_ec`, or recovery must
  happen through a privileged path (e.g. `sudo -u framework-fan fanctl
  ...`) that does not exist in this repository today.

## 2. Threat model (single-user laptop, current deployment)

### 2.1 Local privilege boundaries

What a non-root compromise of the daemon's identity (today: the login
user's own process) can do is, by construction, **exactly the EC thermal
allowlist and nothing else**: design §5/§6's allowlist restricts the
program's entire EC API surface to `0x0050` (SET one complete thermal
config), `0x0051` (GET), and `0x0052` (enable automatic fan control) --
manual RPM (`0x0021`), manual duty (`0x0024`), flash, GPIO, reboot, and
generic raw-command paths are structurally absent from the codebase (no
public `raw_command`, confirmed by design §9.3's typed transport API and
AGENTS.md's "do not add manual RPM, manual PWM/duty, generic raw-command,
flash, GPIO, reboot, or unrelated EC operations"). A compromised daemon
process can therefore only ever set `temp_fan_off`/`temp_fan_max` within
`thermal::validate_candidate`'s enforced bounds (§2.2) and re-assert
automatic fan control -- it cannot flash firmware, read/write arbitrary EC
memory, or issue any command outside that three-entry allowlist, because
the `ThermalEc` trait (design §9.3) is the only interface any caller in this
codebase has to `/dev/cros_ec`. Whatever *other* privileges that uid
otherwise holds on the host (its own files, other device access) are
unaffected by this project one way or the other -- this is scoped
narrowly to "what can compromising *this daemon* additionally do to the
machine via the EC," and the answer is: nothing beyond the allowlist.

### 2.2 Config tampering

Whoever can write the configuration file the daemon reads (today: the
login user themself, or anyone/anything with that user's write access) can
propose any values, but `crate::config`'s semantic validator and
`thermal::validate_candidate` (`src/thermal.rs:721-...`) jointly bound what
a tampered config can actually cause:

- `validate_candidate` re-derives `live_fan_off`/`live_fan_max`/
  `live_host_warning` from a **live GET read immediately before write**
  (design §11 step 2) and rejects (collecting every violated reason rather
  than stopping at the first, `src/thermal.rs:730` `let mut reasons =
  Vec::new()`): a disabled live sensor (`fan_off == fan_max`), inverted live
  endpoints, a platform mismatch, stale/untrusted telemetry, and a
  live-sensor/profile-sensor mismatch.
- Design §5's ten invariants -- independent of and layered on top of the
  per-call check above -- additionally require `temp_fan_off <
  temp_fan_max < temp_host_warn`, that the configured endpoints stay inside
  platform-specific policy bounds (`platform::EndpointBounds`/
  `ProfilePolicy`, enforced by `profile::validate_against_policy`), that
  all three host thresholds and all three release thresholds are preserved
  byte-for-byte, and that only `temp_fan_off`/`temp_fan_max` may ever
  change. A tampered config that tries to set an out-of-policy or
  invariant-violating endpoint pair is refused before any SET is issued,
  not merely warned about after the fact.
- A tampered config *within* those bounds can only make the fan curve more
  or less aggressive inside the platform's own policy envelope -- it cannot
  disable the EC's thermal shutdown protections (§5 invariant 3: throttle/
  warning/high/halt/release thresholds are never touched), cannot select a
  sensor outside the four defined in design §2, and cannot escape the
  allowlist in §2.1.

### 2.3 Device access breadth

Today's read paths (`hwmon`, `/proc/stat`, power-supply sysfs, DMI identity
fields) are, per `systemd/framework-fan-observe.service`'s own comment,
"world-readable on a stock Framework Laptop 13 install" -- observe mode
needs no elevated access at all, and `--observe` is additionally a
structural, type-level guarantee (`crate::action::observe`'s own doc
comment, design §5 invariant 10) that the observe daemon can never
construct a write-capable EC transport, so it cannot open `/dev/cros_ec`
even under a misconfigured unit. The mutating daemon's write breadth is
exactly `/dev/cros_ec`, opened read-write with close-on-exec (design §9.1);
no other device path is ever opened by any code this project ships.

### 2.4 Snapshot tampering

`src/snapshot.rs`'s `open_confined_dir` (`snapshot.rs:501-553`) is the
enforcement point: the resolved `framework-fan` directory must be
canonical (no symlink component followed), must not itself be a symlink or
non-directory entry (`RuntimeDirEscape` otherwise), and must be owned by
and exactly mode `0700` for the runtime root's own owner uid
(`RuntimeDirWrongOwnerOrMode` otherwise). The snapshot file itself is
additionally checked for symlink/non-regular-file/wrong-owner-or-mode
(`0600`) and size-capped at `MAX_SNAPSHOT_BYTES` (16 KiB) before any decode
is attempted (`snapshot.rs:64-73`). Combined with `XDG_RUNTIME_DIR` being a
kernel/session-manager-created, per-uid tmpfs, this means only the same uid
that created the runtime directory (i.e., the same identity running the
daemon) can produce a snapshot these checks will accept; a different local
user cannot plant or substitute a forged snapshot the loader will trust,
and `require_matching_fingerprint` additionally refuses to restore a
snapshot whose captured platform fingerprint does not match the live
platform (design §12/§24), so a stale or cross-boot snapshot cannot be
replayed onto a changed BIOS/EC.

### 2.5 Daemon coexistence

Design §21's advisory lock (`src/lock.rs`) enforces "only one mutating
process at a time" **within one identity's confined runtime directory**: a
second `framework-fand` or mutating `fanctl apply`/`restore` invocation
under the *same* uid fails clearly with a lock-contention exit code
(`LockError::Contended`) rather than racing the first. `crate::transaction::
apply_profile_with_lock` (design §21's Slice 4.9 addendum) lets a
long-running daemon hold the lock for its entire runtime while still
applying through the same verified-transaction logic, without needing to
re-acquire on every tick. As established in §1.5 above, this guarantee does
**not** extend across two different identities resolving two different
runtime directories -- that is a hazard only if a system-service migration
is ever run concurrently with, rather than instead of, the user service.

### 2.6 Compromised-process impact

Restated from §2.1 for completeness in threat-model form: because the only
EC-facing capability any code path in this repository exposes is the
three-command allowlist (design §5/§6), a compromised `framework-fand` or
`framework-fanctl` process -- regardless of which identity runs it -- has no
raw EC command path available to it. It cannot flash firmware, cannot issue
manual RPM/PWM control, cannot touch GPIO or reboot commands, and every
write it *can* make (thermal SET) is bounded by `thermal::
validate_candidate`'s invariants and always immediately followed by a
readback verification (design §11 step 7-8) that the daemon or CLI's own
logic checks -- a compromised process could choose to *ignore* a failed
verification internally, but it still cannot construct or send any command
outside the allowlist, because no such constructor exists in the compiled
binary.

## 3. Relevant Phase 4 facts

- **The SIGTERM/SIGHUP gap is real and unresolved.** Per `docs/operations.
  md`'s "SIGTERM caveat" and `docs/impl-log/phase-4-policy-daemon.md`
  (Slice 4.8/4.9 completion evidence, restated at Slice 4.10 lines
  ~3651-3677), neither shipped unit's daemon has real `SIGTERM`/`SIGHUP`
  handling today: `NoSignalSource`/`ProcessCancellation` are stub
  production adapters that never report a signal, so the process's default
  signal disposition terminates it immediately on `systemctl --user stop`/
  logout/shutdown. `TimeoutStopSec`'s `SIGKILL` escalation never actually
  triggers in practice. For the observe unit this is safe (no write is ever
  in flight, and every trace record is flushed as a complete line as
  written). **For the mutating unit, it means the `stop_behavior =
  "baseline"` graceful-stop apply cannot execute on a real stop today** --
  the EC simply keeps the last verified profile, and the documented
  recovery commands (`apply responsive`/`restore`) apply exactly as they
  would after a crash. Real signal handling needs its own `unsafe`/FFI
  design decision or a new dependency and was deliberately deferred to
  Phase 5 (design §23), not attempted in Phase 4.
- **This gap is orthogonal to the service-model choice.** A system-service
  migration inherits it unchanged: a system unit's `SIGTERM` on `systemctl
  stop`/shutdown hits the identical unhandled-signal code path a user
  unit's does. Fixing it is independent work (also Phase 5) that applies
  equally to either model; it is not a reason to prefer one model over the
  other, but it is a reason unattended mutating operation (of either kind)
  remains a real gap regardless of which model Drew picks.
- **The user units are already checked in and functionally described.**
  `systemd/framework-fan-observe.service` and `systemd/framework-fan.service`
  exist today, are pinned by `tests/service_units.rs`
  (`ordinary_build_and_test_commands_install_nothing` and the rest of that
  suite), and are never installed/enabled/started by any of this
  repository's own build or test commands.
- **Starting any mutating service needs Drew's fresh approval regardless of
  model.** AGENTS.md's hardware-authority gate and `docs/operations.md`'s
  "Mutating invocation is gated on explicit operator intent" section both
  apply identically to `systemctl --user start framework-fan.service`,
  `systemctl start` on a future system unit, and a bare `framework-fand
  --foreground` invocation: exact command, expected writes, and recovery
  plan, every time, regardless of the unit file's mere existence or any
  prior approval. This document does not itself grant or imply any such
  approval, and picking a service model in this document does not start
  anything.

## 4. Options

### Option A: stay user-service for now

Defer system-service promotion. Phase 5 hardening applies to the existing
user units (`systemd/framework-fan-observe.service`/
`systemd/framework-fan.service`) and to documentation; no new identity,
device rule, or `/etc`/`/run` path work is added this phase.

- **Slices 5.2-5.6 under this option:**
  - 5.2 narrows to hardening the *existing* user-unit device/config/runtime
    assumptions (nothing new to generate -- the units, paths, and
    `/dev/cros_ec` access already exist) rather than building a dedicated
    identity/device-rule generator.
  - 5.3 applies design §20's candidate hardening directives
    (`NoNewPrivileges`, `PrivateTmp`, `ProtectSystem`, `ProtectHome`,
    `ProtectKernelTunables`) to the **user** units where they are
    compatible with `%h`/`%E`-based paths (`DevicePolicy=closed`/
    `DeviceAllow=` are meaningless for a user unit relying on an ambient
    device-access rule rather than a cgroup device rule, so those two would
    likely be dropped or left as system-unit-only documentation).
  - 5.4-5.6 (packaging, recovery runbooks, final audit) proceed largely as
    scoped, minus any system-identity-specific packaging content.
  - Also needed regardless: resolve the open question in §1.3 (what
    actually grants `/dev/cros_ec` access today) so the "existing access
    rule" design §20 relies on stops being undocumented.
- **Marginal risk/benefit:** lowest marginal work and risk this phase.
  Leaves the boot-coverage and login-dependence gaps in §1.1/§1.2
  unresolved (no fan policy before first login, unless lingering is
  separately enabled by the operator). Recovery ergonomics stay simple
  (§1.7). Does not require inventing a `/run`-rooted runtime-dir path in
  `src/snapshot.rs`/`src/lock.rs`.

### Option B: promote to a system service now

Add a dedicated unprivileged identity, udev/device rules for
`/dev/cros_ec`, `/etc`-rooted configuration, and `/run`-rooted runtime
state. Phase 5 slices 5.2 and 5.3 are done in full as originally scoped in
`docs/impl-log/phase-5-hardened-deployment.md`.

- **Slices 5.2-5.6 under this option:**
  - 5.2 in full: dedicated identity/group generation, a real udev rule (or
    `DeviceAllow=/dev/cros_ec rw` cgroup rule) granting exactly
    `/dev/cros_ec` and nothing else, `/etc/framework-fan.toml` readable-
    not-writable by the service identity, `/run`-rooted snapshot/lock
    directory ownership tests, hwmon/DMI read-path verification under the
    new identity, and install/uninstall staging tests under a temporary
    root.
  - 5.3 in full: the complete `NoNewPrivileges`/`PrivateTmp`/
    `ProtectSystem`/`ProtectHome`/`ProtectKernelTunables`/`DevicePolicy`/
    `DeviceAllow` hardening block design §20 already sketches, with
    `systemd-analyze verify`/`security` evidence and functional
    verification of status/telemetry/snapshot/lock/signal/reload/journald/
    restart/`/dev/cros_ec` access under the hardened unit.
  - Also requires (not currently scoped as its own bullet anywhere, but a
    structural prerequisite found by this analysis, §1.4): extending
    `src/snapshot.rs`/`src/lock.rs`'s runtime-directory resolution to
    accept a `/run`-rooted path for a system-service identity (either via
    `RUNTIME_DIRECTORY`/`Environment=XDG_RUNTIME_DIR=...` in the unit, or a
    new `--runtime-dir` override), plus deciding how (or whether)
    interactive `fanctl` recovery reaches that same directory (§1.7).
  - 5.4-5.6 largely unchanged from the original phase-log scope.
- **Marginal risk/benefit:** closes the boot-coverage/login-dependence gap
  (§1.1/§1.2) -- the only capability the user-service model cannot match.
  Costs substantially more Phase 5 work (a new identity, a new device
  rule that must be gotten right and tested, a new runtime-dir resolution
  path, and materially worse recovery ergonomics until that gap in §1.7
  is separately closed). None of this added surface changes the EC-facing
  threat model in §2 -- the allowlist, validator, and readback verification
  are identity-agnostic -- so the benefit is purely boot coverage, not
  additional safety.

### Option C: hybrid -- user service now, system-unit design documented for later

Keep the user service as the supported, installable model this phase (as
in Option A), but write the system-unit design (identity, device rule
shape, `/etc`/`/run` paths, the runtime-dir resolution extension) as
documentation only -- no new code, tests, or installable assets this phase.

- **Slices 5.2-5.6 under this option:** 5.2/5.3 produce a design addendum
  (naming the dedicated account, the udev rule text or `DeviceAllow=`
  block, the `/etc`/`/run` paths, and the `src/snapshot.rs`/`src/lock.rs`
  extension this analysis identified in §1.4) without implementing or
  testing any of it -- explicitly marked as unimplemented, deferred design
  rather than shipped hardening. 5.4-5.6 proceed against the user-service
  model exactly as in Option A, with a note that packaging/recovery
  docs would need a follow-up revision if/when Option B's work is later
  done.
- **Marginal risk/benefit:** same near-term risk profile as Option A (no
  new code surface this phase), but captures this analysis's system-unit
  findings (§1.3's udev-rule gap, §1.4's runtime-dir gap, §1.5's lock-
  coexistence hazard, §1.7's recovery-ergonomics gap) as actionable design
  text now, before context is lost, rather than requiring this whole
  investigation to be redone if system-service promotion is revisited
  later. Costs a small amount of documentation effort beyond Option A for
  that benefit.

### Recommendation (labeled technical recommendation, not the decision)

**Recommendation: Option C.** Rationale: this is a single-user laptop with
no other users who would benefit from pre-login fan policy, so §1.1/§1.2's
boot-coverage/login-dependence gap has low practical cost here (the
observe unit already runs from an interactive session, and the mutating
unit is gated on unattended-operation readiness anyway, see below).
Option B's marginal safety benefit is zero per §2's threat model -- the
allowlist/validator/readback chain is identical either way -- so its
substantial added work (new identity, device rule, runtime-dir resolution
change, recovery-path rework) buys boot coverage only, which matters most
for unattended operation, and §3's SIGTERM/SIGHUP gap already makes
unattended *mutating* operation premature regardless of which service
model runs it: promoting to a system service before signal handling exists
would make the daemon start earlier and more reliably, without also making
it stoppable/reloadable any more safely than today. Fixing signal handling
first, observing longer under the user-service model, and documenting
Option B's design now while it is still cheap to derive lets the
system-service decision be revisited from a stronger, evidence-based
position later without repeating this analysis from scratch. This is a
recommendation with stated rationale, not a decision -- see below.

## 5. Rejected alternatives and rationale

_Placeholder -- to be filled in alongside the decision. Candidate
alternatives already surfaced by this analysis that Drew may want to
explicitly accept or reject here:_

- _Promote to a system service in this phase without first fixing the
  SIGTERM/SIGHUP gap (Option B as originally scoped) -- rationale for
  acceptance/rejection: PENDING._
- _Leave the `/dev/cros_ec` access-rule question in §1.3 unresolved
  indefinitely -- rationale for acceptance/rejection: PENDING._
- _Any other alternative Drew raises during the decision conversation._

## 6. Decision: PENDING Drew's decision

_This section is intentionally left for the orchestrator to fill in with
Drew after review. Nothing in this document constitutes the decision
itself, and nothing here authorizes installing, enabling, or starting any
service unit._

- Chosen option (A/B/C/other):
- Date and how the decision was reached:
- Rationale Drew gave, if different from or in addition to §4's
  recommendation:
- Design/runtime-assumption amendments this decision requires (see design
  §25 "Open decisions" -- "Initial user-service versus system-service
  installation format" should be updated to match):
- Follow-up slice-log updates required (5.2/5.3 scope, checkboxes above):
