# Phase 5: hardened deployment

Status: In progress (unblocked 2026-07-19 by Phase 4.5's completion under
Drew's gate amendment)

Hardware authority: packaging/unit analysis is offline; starting a mutating
service requires immediate explicit permission

Design source: `docs/design.md` sections 20–24

Carried-in requirement from Phase 4.5's gate amendment: a long-term
real-world soak period — the fixed daemon in ordinary daily use across
routine suspend/resume — must accumulate during this phase before any final
release/packaging claim. Any recurrence of the R5 hard hang immediately
re-blocks this phase and reopens the Phase 4.5 investigation under its
original no-go rule. (Original blocker, resolved: two live observe-mode runs
reproducibly hard-hung this laptop during s2idle; Phase 4.5's quiesce fix
was implemented and live-validated 2026-07-19, `afc7942` plus the live
attempt log.)
If Phase 4.5 reaches a no-go result, this phase remains blocked; do not harden or
package a daemon that is not viable for the laptop's ordinary suspend-heavy use.

## Outcome

Choose and validate the long-term service model, harden only with functionally
tested directives, package auditable artifacts, and document recovery and BIOS
update workflows. Deployment must preserve telemetry/DMI read access and the
narrow `/dev/cros_ec` write boundary without broad privileges.

## Slice 5.1: deployment decision record

- [x] Compare user service and dedicated system service against boot coverage,
  login dependence, `/dev/cros_ec` permissions, runtime snapshot location,
  mutation lock ownership, configuration ownership, and recovery ergonomics.
- [x] Threat-model local privilege, config tampering, device access, snapshot
  tampering, daemon coexistence, and compromised process impact.
- [ ] Decide with Drew whether promotion to a system service is warranted.
- [ ] Record the choice and rejected alternatives in a concise decision document.
- [ ] Amend design/runtime assumptions that differ between user and system
  service before implementation.

Checkpoint: `docs: decide framework-fan service model`

Draft evidence (2026-07-19): `docs/deployment-decision.md` added, covering
the seven-axis comparison (§1), the six-part threat model (§2), the Phase 4
SIGTERM/SIGHUP-gap and lock/runtime-dir facts relevant to the choice (§3),
and three labeled options with a technical recommendation (§4, not a
decision). It found two structural gaps the comparison surfaced beyond the
original checklist wording: `src/snapshot.rs`/`src/lock.rs` resolve only
`$XDG_RUNTIME_DIR` today, with no `/run`-rooted path a system service could
use without a code change; and the repository has never documented what
currently grants the login user's `/dev/cros_ec` access (design §20's
"existing access rule" is host state this project has never independently
verified). The decision, rejected-alternatives, and amendment sections
remain intentionally unfilled pending Drew.

## Slice 5.2: service identity and permissions

Red/offline tests:

- [ ] Validate unit syntax and exact executable/config/runtime paths from
  checked-in fixtures.
- [ ] Test dedicated identity/group/device-rule generation if a system service
  is chosen.
- [ ] Assert configuration is readable but not writable by the service identity.
- [ ] Assert runtime snapshot/lock directories have the intended owner and mode.
- [ ] Assert device rules grant only the access required for `/dev/cros_ec` and
  do not expose unrelated devices.
- [ ] Assert telemetry and DMI paths remain readable under the chosen identity.
- [ ] Test installation/uninstallation staging under a temporary root; never
  mutate the host from ordinary tests.

Green/refactor:

- [ ] Add the smallest packaging/install assets needed by the chosen model.
- [ ] Keep platform-specific paths configurable/testable where deployment varies.
- [ ] Document any non-Cargo host prerequisites explicitly.

Checkpoint: `feat: package least-privilege service identity`

## Slice 5.3: systemd hardening with functional evidence

- [ ] Start from the minimal functional unit and add one directive at a time.
- [ ] Evaluate `NoNewPrivileges`, `PrivateTmp`, `ProtectSystem`, `ProtectHome`,
  `ProtectKernelTunables`, `DevicePolicy`, and `DeviceAllow` against actual path
  requirements.
- [ ] Add offline/unit assertions for each retained directive.
- [ ] Run `systemd-analyze verify` and capture actionable results.
- [ ] Run `systemd-analyze security` only as an evaluation aid, not a score to
  optimize blindly.
- [ ] Functionally verify status/telemetry, runtime snapshot, lock, signal,
  reload, journald, restart, and `/dev/cros_ec` access under the hardened unit.
- [ ] Remove or adjust any directive that breaks required behavior and document
  the tradeoff.
- [ ] Starting the service in mutating mode requires Drew's immediate explicit
  permission, exact command/write summary, and recovery plan.

Checkpoint: `feat: harden service with functional validation`

## Slice 5.4: release and packaging integrity

- [ ] Produce reproducible debug/release build instructions without embedding
  host paths or runtime snapshots.
- [ ] Inventory direct/transitive dependencies, licenses, unsafe code, and
  attributed Framework-derived code.
- [ ] Include MIT license, third-party attribution, example config, service unit,
  and operational docs in package staging tests.
- [ ] Test version/schema reporting and upgrade/downgrade rejection paths.
- [ ] Define supported architecture/kernel/device prerequisites.
- [ ] Define artifact checksums/signing/publishing only if a distribution channel
  is chosen; do not add network/runtime update behavior.
- [ ] Test install/upgrade/uninstall under a temporary root and preserve user
  configuration according to documented policy.

Checkpoint: `build: add auditable release packaging`

## Slice 5.5: recovery and BIOS/EC update runbooks

- [ ] Document recovery order: apply responsive, restore snapshot, reassert
  automatic fan control, suspend/reboot/full EC reset as applicable.
- [ ] Clearly distinguish commands that write hardware and therefore require
  operator intent/permission during development.
- [ ] Document ambiguous SET/readback failures without recommending blind retries.
- [ ] Document how to stop/disable the service safely and identify the active
  profile/configuration.
- [ ] Document that boot-scoped snapshots must not cross reboot or firmware
  fingerprint changes.
- [ ] Define post-BIOS/EC update validation: platform match, command versions,
  read-only layout, new baseline capture, and renewed observe-only review before
  dynamic writes.
- [ ] Walk through runbooks using fakes/dry-run first; perform real write steps
  only with immediate explicit permission.
- [ ] Include rollback/removal instructions for packaged service assets without
  deleting user data unexpectedly.

Checkpoint: `docs: add recovery and firmware update runbooks`

## Slice 5.6: final safety and quality audit

- [ ] Trace every reachable hardware write from CLI/service entrypoint to the
  allowlisted typed transport and verify prerequisite ordering.
- [ ] Confirm no public/raw RPM, PWM, flash, GPIO, reboot, or generic EC command
  exists.
- [ ] Confirm unsafe code and coverage exceptions remain narrow and justified.
- [ ] Run format, clippy, all-target default tests, full coverage, mutation tests,
  schema fixtures, packaging tests, and systemd offline validation.
- [ ] Verify ignored read-only and write hardware tests cannot be selected
  accidentally by documented ordinary commands.
- [ ] Review logs/traces/fixtures/packages for secrets and unnecessary identifiers.
- [ ] Review dependency/license/attribution records and the MSRV check.
- [ ] Review all implementation-log checkboxes and convert unresolved items into
  explicit tracked follow-up rather than silently declaring completion.

Checkpoint: `chore: complete pre-release safety audit`

## Phase exit gate

- [ ] Service model and permissions have a recorded rationale.
- [ ] Hardening is supported by functional evidence, not directives alone.
- [ ] Package contents, licensing, attribution, schemas, and upgrade behavior are
  tested.
- [ ] Recovery and BIOS-update workflows are complete and rehearsed safely.
- [ ] Hardware-independent quality and coverage gates are green.
- [ ] Any live mutating service validation has current approval and verified
  final-state evidence.
- [ ] Every checkpoint commit is signed and reviewable.
- [ ] Global definition of done in `docs/impl-log/README.md` is satisfied or
  remaining limitations are prominently documented.
- [ ] Update this status and the phase index to `Complete`.
