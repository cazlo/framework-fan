//! Explicitly selected, write-capable verification against supported
//! hardware (Slice 2.9). Every test here is **prepared, reviewed, and
//! never run** by the author of this file; running it requires Drew's
//! explicit approval in the conversation immediately beforehand
//! (`AGENTS.md`'s hardware authority section) plus the separate runtime
//! acknowledgement checked below. Neither this file's existence nor the
//! acknowledgement itself grants permission.
//!
//! # The double guard (`AGENTS.md` authority level 3)
//!
//! In addition to `#[ignore]` (which keeps this test out of every ordinary
//! `cargo test` invocation), [`applies_and_restores_a_bounded_profile_on_supported_hardware`]
//! checks `FRAMEWORK_FAN_ALLOW_WRITE_TESTS=yes` as its *first* action, before
//! any platform, sensor, or EC access of any kind. Absent or any other
//! value fails closed: the test panics immediately with a message that
//! explicitly states the environment variable is an additional guard, not
//! permission, mirroring `AGENTS.md`'s own wording. This makes it
//! structurally impossible for an ordinary `cargo test --test hardware_write
//! -- --ignored` (without the acknowledgement) to reach any hardware path.
//!
//! # Guard chain, in exact order
//!
//! 1. `FRAMEWORK_FAN_ALLOW_WRITE_TESTS=yes` (fail closed; no hardware touched
//!    yet).
//! 2. Exact supported platform fingerprint
//!    ([`framework_fan::platform::SUPPORTED_PLATFORM`], the identical
//!    production allowlist match `hardware_readonly.rs` and every write path
//!    already use).
//! 3. Live `cros_ec` hwmon discovery, the complete four-sensor label layout,
//!    and one fresh, epoch-checked telemetry sample.
//! 4. A **read-only** pre-flight GET of all four sensors through the
//!    production GET-only capability
//!    ([`framework_fan::ec::open_default_thermal_reader`]) -- the same
//!    capability and the same four sensors `hardware_readonly.rs` proves,
//!    established here a second time as this test's own proof that the
//!    GET/decode path (which readback and restoration both depend on) is
//!    reliable *before* anything is armed to write. No `SET`- or
//!    `AUTO_FAN_CTRL`-capable handle exists yet at this point.
//!
//! Only after all four guards pass does this test resolve the real runtime
//! directory, choose the bounded candidate (below), arm the restoration
//! scope guard, and open the write-capable EC -- in that order (the scope
//! guard is armed *before* the write-capable EC is opened, so a panic during
//! or immediately after that open is still covered by restoration), immediately
//! before the one `apply_profile` call that can issue a `SET`.
//!
//! # Chosen bounded endpoints
//!
//! Sensor 3 (`cpu@4c`, the direct APU sensor), `fan_off = 50 °C`,
//! `fan_max = 80 °C` -- design §15's exact, already-documented `boost`
//! profile. A documented profile is chosen over an arbitrary "barely
//! different from live" candidate because both of design §15's profiles are
//! deliberate, in-bounds curve choices rather than untested points. `boost`
//! is chosen over `responsive` (55/85) specifically because the supported
//! laptop may already hold 55/85 from the design-time manual experimentation
//! design §2 records (the first live invocation of this test observed
//! exactly that), and it also differs from the stock 103-105 °C firmware
//! curve, so a real write cycle is provable from either starting state. It
//! sits inside [`framework_fan::platform::direct_apu_profile_policy`]'s
//! bounds (`fan_off` 40-75 °C, `fan_max` 60-95 °C) with margin on both
//! sides. If the
//! live configuration already exactly equals 50/80, [`transaction::apply_profile`]
//! returns [`transaction::ApplyCompletion::NoOp`] and this test fails loudly
//! (a `NoOp` cannot exercise or prove a real `SET`/readback/restore cycle);
//! this is a deliberate choice to fail rather than silently pass without
//! ever writing anything.
//!
//! # Why the production transaction service, not a parallel path
//!
//! This test never issues a raw `SET` itself. Capture, validation, and the
//! write are all performed by [`transaction::apply_profile`] -- the exact
//! function `framework-fanctl apply`'s non-dry-run path calls (Slice 2.8) --
//! which itself composes [`framework_fan::snapshot::capture_original_snapshot`]/
//! [`framework_fan::snapshot::load_original_snapshot`] (the boot-scoped
//! baseline machinery), [`framework_fan::lock::acquire_lock`] (the
//! process-local mutation lock), and
//! [`framework_fan::thermal::validate_candidate`] (every design §5
//! invariant). Restoration is likewise performed by [`transaction::restore`]
//! -- the exact function `framework-fanctl restore` calls -- never a
//! hand-rolled "set it back" write.
//!
//! # Scope guard (restoration on every ordinary exit)
//!
//! [`RestoreGuard`] is armed immediately before `apply_profile` is called and
//! stays alive until the end of the test function, so its `Drop` fires on
//! every ordinary exit -- a normal return *or* a panicking assertion
//! anywhere afterward (post-condition checks, an unexpected outcome shape,
//! etc.). `Drop::drop` deliberately does not reuse whatever EC handle the
//! test body itself was holding: it opens a **fresh** write-capable EC
//! handle through the same production
//! [`framework_fan::ec::open_default_thermal_writer`] opener and calls
//! [`transaction::restore`] on it -- the identical, independently-tested
//! recovery path a human would invoke by running `framework-fanctl restore`
//! after any failed `apply`. This is simpler and more conservative than
//! trying to reuse a transport handle that may be behind whatever caused the
//! panic, and it means the scope guard's own correctness rests entirely on
//! `restore`'s own already-exhaustive (Slice 2.7) fake-backed test suite
//! rather than on new, untested recovery logic invented here.
//!
//! Restoration failure is reported *prominently* to stderr
//! ([`report_restoration_failure`]) and, unless a panic is already
//! unwinding (checked via [`std::thread::panicking`], to avoid a double
//! panic aborting the process and hiding the original failure), escalated to
//! a second panic so a failed restoration can never be silently swallowed.
//! `restore` itself reasserts automatic fan control and performs its own
//! per-sensor readback verification (design §5 invariant 7); this test adds
//! one further independent post-apply readback beyond `apply_profile`'s own
//! internal verification, reading sensor 3 back through a second,
//! freshly-opened read-only handle.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::cell::RefCell;
use std::env;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use framework_fan::ec::protocol::ThermalConfig;
use framework_fan::ec::{EcError, ThermalEc, ThermalReadEc};
use framework_fan::host::read_default_platform_identity;
use framework_fan::hwmon::{SampleEpoch, discover_default_cros_ec, read_sample};
use framework_fan::platform::{SUPPORTED_PLATFORM, SUPPORTED_SENSORS, direct_apu_profile_policy};
use framework_fan::profile::Profile;
use framework_fan::snapshot::{self, SnapshotError};
use framework_fan::thermal::{Celsius, SensorIndex};
use framework_fan::transaction::{
    self, ApplyCompletion, ApplyOutcome, LinuxTransactionHost, ProposeRestoreRefusal,
    RestoreCompletion, RestoreOutcome, RestoreRefusal,
};

/// The exact acknowledgement `AGENTS.md`/design §19.5 require, checked at
/// runtime in addition to `#[ignore]` selection.
const ACK_VAR: &str = "FRAMEWORK_FAN_ALLOW_WRITE_TESTS";
const ACK_VALUE: &str = "yes";

/// One EC command this test (or its restoration scope guard) issued, for the
/// final exact-order audit -- mirrors `hardware_readonly.rs`'s
/// `ReadRecord`/`AuditedReader`, extended to the full write surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordedCommand {
    Get(SensorIndex),
    Set(SensorIndex),
    AutoFanControl,
}

type Journal = Rc<RefCell<Vec<RecordedCommand>>>;

/// Wraps a production write-capable [`ThermalEc`] with a shared command
/// journal. Both the test body's own writer and the scope guard's later,
/// freshly-opened writer share one [`Journal`] so the complete, real command
/// order (pre-flight GETs, `apply`'s GET/SET/GET/`AUTO_FAN_CTRL`, and
/// `restore`'s own GET/(SET/GET)*/`AUTO_FAN_CTRL`) can be reported as one
/// sequence.
struct AuditedWriter<E> {
    inner: E,
    journal: Journal,
}

impl<E: ThermalEc> ThermalEc for AuditedWriter<E> {
    fn get_thermal_config(&mut self, sensor: SensorIndex) -> Result<ThermalConfig, EcError> {
        self.journal.borrow_mut().push(RecordedCommand::Get(sensor));
        self.inner.get_thermal_config(sensor)
    }

    fn set_thermal_config(
        &mut self,
        sensor: SensorIndex,
        config: &ThermalConfig,
    ) -> Result<(), EcError> {
        self.journal.borrow_mut().push(RecordedCommand::Set(sensor));
        self.inner.set_thermal_config(sensor, config)
    }

    fn enable_automatic_fan_control(&mut self) -> Result<(), EcError> {
        self.journal
            .borrow_mut()
            .push(RecordedCommand::AutoFanControl);
        self.inner.enable_automatic_fan_control()
    }
}

/// Fails closed unless the exact write-test acknowledgement is present. This
/// is the very first thing the test does; nothing above it touches any
/// filesystem, sysfs, or device path.
///
/// # Panics
///
/// Always panics when the acknowledgement is absent or has any value other
/// than `"yes"`; this is the intended fail-closed behavior, not a defect.
fn require_write_acknowledgement() {
    match env::var(ACK_VAR).ok().as_deref() {
        Some(ACK_VALUE) => {}
        Some(other) => panic!(
            "{ACK_VAR} was set to {other:?}, not exactly {ACK_VALUE:?}: refusing to proceed. \
             An environment variable is an additional guard, not permission (AGENTS.md); it \
             does not by itself authorize a hardware write."
        ),
        None => panic!(
            "{ACK_VAR} was not set: refusing to proceed with a hardware write. An environment \
             variable is an additional guard, not permission (AGENTS.md) -- obtain Drew's \
             explicit approval in the current conversation before running this test, and only \
             then set {ACK_VAR}={ACK_VALUE}."
        ),
    }
}

/// Prints a prominent, impossible-to-miss stderr banner and, unless a panic
/// is already unwinding (which would make a second panic abort the process
/// and hide the original failure), escalates to a panic so a failed
/// restoration can never be silently swallowed.
fn report_restoration_failure(detail: &str) {
    eprintln!(
        "\n\
         ################################################################\n\
         # HARDWARE RESTORATION FAILURE -- MANUAL RECOVERY REQUIRED    #\n\
         ################################################################\n\
         {detail}\n\
         Recovery (design §24): run `framework-fanctl restore`, or \
         `framework-fanctl apply responsive` to reach a known EC-managed \
         profile, then verify with `framework-fanctl status`. Reboot if in \
         doubt; a full EC reset restores firmware threshold defaults.\n\
         ################################################################\n"
    );
    assert!(
        std::thread::panicking(),
        "hardware_write: restoration failed -- see the stderr banner above"
    );
}

/// Restores the boot-scoped baseline through a freshly opened write-capable
/// EC handle on every ordinary exit from the mutating section (success or a
/// panicking assertion), reasserting automatic fan control and verifying
/// every sensor by readback -- exactly what [`transaction::restore`] itself
/// (the same function `framework-fanctl restore` calls) already proves.
struct RestoreGuard {
    runtime_dir: PathBuf,
    epoch: SampleEpoch,
    journal: Journal,
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        eprintln!("hardware_write: scope guard restoring the original EC configuration...");
        let opened = framework_fan::ec::open_default_thermal_writer();
        let mut ec = match opened {
            Ok(inner) => AuditedWriter {
                inner,
                journal: Rc::clone(&self.journal),
            },
            Err(error) => {
                report_restoration_failure(&format!(
                    "cannot reopen the EC for restoration: {error}"
                ));
                return;
            }
        };
        let mut host = LinuxTransactionHost;
        let outcome = transaction::restore(&mut ec, &mut host, &self.runtime_dir, self.epoch);
        match outcome {
            RestoreOutcome::Completed(RestoreCompletion::Restored { .. }) => {
                eprintln!(
                    "hardware_write: restoration verified by readback for every sensor; \
                     automatic fan control reasserted and confirmed."
                );
            }
            RestoreOutcome::Completed(
                RestoreCompletion::RestoredAutomaticControlNotConfirmed { .. },
            ) => {
                report_restoration_failure(
                    "every sensor's fan endpoints were restored and readback-verified, but \
                     reasserting automatic fan control was NOT confirmed. Run \
                     `framework-fanctl restore` again to retry the automatic-control \
                     assertion.",
                );
            }
            RestoreOutcome::Refused(RestoreRefusal::Evaluation(
                ProposeRestoreRefusal::SnapshotRejected(SnapshotError::SnapshotMissing),
            )) => {
                // No boot-scoped snapshot exists, and `apply_profile` always
                // captures the baseline before its one SET -- so no mutating
                // operation ever ran this boot and the EC is untouched. This
                // is the guard firing after a pre-write failure (for example
                // the deliberate already-active NoOp panic), not a
                // restoration failure; do not demand manual recovery.
                eprintln!(
                    "hardware_write: no baseline snapshot exists for this boot, which proves \
                     no mutating operation ever ran; the EC configuration is untouched and \
                     no restoration is needed."
                );
            }
            RestoreOutcome::Refused(refusal) => {
                report_restoration_failure(&format!(
                    "restore refused before any write: {refusal}. The device may still hold \
                     the test's bounded candidate; run `framework-fanctl restore` immediately."
                ));
            }
            RestoreOutcome::Ambiguous(ambiguous) => {
                report_restoration_failure(&format!(
                    "restore could not confirm every sensor: {ambiguous}"
                ));
            }
        }
    }
}

/// Guards 2-3: the exact supported platform fingerprint, live `cros_ec`
/// hwmon layout, and one fresh, epoch-checked telemetry sample -- identical
/// to `hardware_readonly.rs`'s own read-only proof.
fn verify_platform_and_telemetry() {
    let identity = read_default_platform_identity().expect("read exact DMI and EC identity");
    SUPPORTED_PLATFORM
        .match_identity(&identity)
        .expect("host must match the exact supported fingerprint");

    let (root, device) = discover_default_cros_ec().expect("discover exact cros_ec hwmon layout");
    let sample = read_sample(&root, &device, SampleEpoch::new(1))
        .expect("read every exact temperature and fan field");
    sample
        .require_epoch(SampleEpoch::new(1))
        .expect("sample belongs to this explicit read epoch");
}

/// Guard 4: prove the GET/decode path -- which readback and restoration both
/// depend on -- is reliable for every supported sensor, through the
/// production **read-only** capability, before anything write-capable is
/// even opened.
fn prove_get_path_is_reliable(journal: &Journal) {
    let mut reader = framework_fan::ec::open_default_thermal_reader()
        .expect("open the production GET-only EC capability");
    for definition in SUPPORTED_SENSORS {
        let sensor = SensorIndex::new(u32::from(definition.index)).expect("supported sensor index");
        reader
            .get_thermal_config(sensor)
            .expect("decode exact live GET response for every sensor before any write");
        journal.borrow_mut().push(RecordedCommand::Get(sensor));
    }
}

/// Requires [`ApplyOutcome::Completed`]`(`[`ApplyCompletion::Applied`]`)`
/// specifically: any other outcome (refused, ambiguous, an unconfirmed
/// automatic-control reassertion, or an idempotent no-op) means this test
/// cannot prove a real write/readback/restore cycle, so it panics with a
/// message naming exactly what happened. The scope guard still attempts
/// restoration regardless of which arm panics here.
fn expect_applied(outcome: ApplyOutcome) -> framework_fan::thermal::ValidatedCandidate {
    match outcome {
        ApplyOutcome::Completed(ApplyCompletion::Applied { candidate, .. }) => candidate,
        ApplyOutcome::Completed(ApplyCompletion::AppliedAutomaticControlNotConfirmed {
            candidate,
            error,
            ..
        }) => panic!(
            "applied and readback-verified, but automatic fan control reassertion was not \
             confirmed ({error}); the scope guard will still attempt restoration. \
             Candidate: {candidate:?}"
        ),
        ApplyOutcome::Completed(ApplyCompletion::NoOp(candidate)) => panic!(
            "the chosen candidate ({candidate:?}) was already the live configuration, so no \
             SET was issued; this test cannot prove a real write/readback/restore cycle. \
             Choose a different bounded endpoint pair before running this test."
        ),
        ApplyOutcome::Refused(refusal) => panic!("apply refused before any write: {refusal}"),
        ApplyOutcome::Ambiguous(ambiguous) => panic!(
            "apply could not confirm the write: {ambiguous}. The scope guard will still attempt \
             restoration."
        ),
    }
}

/// An independent post-apply readback beyond `apply_profile`'s own internal
/// verification, through a second, freshly-opened read-only handle, plus the
/// final command-journal audit (exactly one `SET` for the target sensor from
/// this test body; restoration's own `SET`s are recorded separately, after
/// this function returns, by the scope guard).
fn verify_post_apply_and_audit(
    target_sensor: SensorIndex,
    applied_candidate: &framework_fan::thermal::ValidatedCandidate,
    journal: &Journal,
) {
    let mut reader = framework_fan::ec::open_default_thermal_reader()
        .expect("reopen the GET-only capability for an independent post-apply readback");
    let observed = reader
        .get_thermal_config(target_sensor)
        .expect("read back the applied sensor 3 configuration");
    journal
        .borrow_mut()
        .push(RecordedCommand::Get(target_sensor));

    assert_eq!(observed.fan_off(), applied_candidate.candidate().fan_off());
    assert_eq!(observed.fan_max(), applied_candidate.candidate().fan_max());
    assert_eq!(
        observed.safety_thresholds(),
        applied_candidate.candidate().safety_thresholds(),
        "the six preserved safety fields must be byte-for-byte unchanged"
    );

    let set_count = journal
        .borrow()
        .iter()
        .filter(
            |command| matches!(command, RecordedCommand::Set(sensor) if *sensor == target_sensor),
        )
        .count();
    assert_eq!(
        set_count, 1,
        "exactly one SET for the target sensor is expected from this test body \
         (restoration's own SETs are recorded separately by the scope guard)"
    );
}

#[test]
#[ignore = "requires FRAMEWORK_FAN_ALLOW_WRITE_TESTS=yes, Drew's prior explicit approval in the \
            conversation, and performs a real, scope-guarded, verified-and-restored EC SET on \
            supported hardware"]
fn applies_and_restores_a_bounded_profile_on_supported_hardware() {
    // Guard 1: environment acknowledgement. Fails closed before any
    // filesystem, sysfs, or device path is touched.
    require_write_acknowledgement();

    // Guards 2-3: exact platform fingerprint, hwmon layout, fresh telemetry.
    verify_platform_and_telemetry();

    // Guard 4: prove the GET path is reliable before anything write-capable
    // is opened.
    let journal: Journal = Rc::new(RefCell::new(Vec::new()));
    prove_get_path_is_reliable(&journal);

    // Chosen bounded candidate: design §15's documented `boost` profile
    // (see this file's module doc comment for the full rationale).
    let policy = direct_apu_profile_policy();
    let target_sensor = SensorIndex::new(3).expect("sensor 3 is the supported direct-APU sensor");
    let profile = Profile::new(
        target_sensor,
        Celsius::new(50).expect("50 C is a valid Celsius value"),
        Celsius::new(80).expect("80 C is a valid Celsius value"),
    )
    .expect("fan_off < fan_max holds for the documented boost profile");

    let runtime_dir = snapshot::default_runtime_dir().expect("resolve the real XDG_RUNTIME_DIR");
    // Matches `run_apply_cli`/`run_restore_cli`'s own convention exactly
    // (both hardcode `SampleEpoch::new(0)` for a one-shot CLI invocation);
    // no new epoch convention is invented here.
    let epoch = SampleEpoch::new(0);

    // Arm restoration *before* the mutating call: any exit from this point
    // forward -- normal return or a panicking assertion below -- restores
    // the captured baseline through a freshly opened write-capable handle.
    let _guard = RestoreGuard {
        runtime_dir: runtime_dir.clone(),
        epoch,
        journal: Rc::clone(&journal),
    };

    let mut host = LinuxTransactionHost;
    let mut writer = AuditedWriter {
        inner: framework_fan::ec::open_default_thermal_writer()
            .expect("open the production write-capable EC capability"),
        journal: Rc::clone(&journal),
    };

    let outcome = transaction::apply_profile(
        &mut writer,
        &mut host,
        &runtime_dir,
        &profile,
        &policy,
        epoch,
        production_now_unix_seconds,
    );

    let applied_candidate = expect_applied(outcome);
    assert_eq!(applied_candidate.sensor(), target_sensor);
    assert_eq!(
        applied_candidate.candidate().fan_off(),
        framework_fan::thermal::Kelvin::from(Celsius::new(50).expect("50 C is valid")),
        "the verified candidate must carry exactly the chosen fan_off endpoint"
    );
    assert_eq!(
        applied_candidate.candidate().fan_max(),
        framework_fan::thermal::Kelvin::from(Celsius::new(80).expect("80 C is valid")),
        "the verified candidate must carry exactly the chosen fan_max endpoint"
    );

    verify_post_apply_and_audit(target_sensor, &applied_candidate, &journal);

    // `_guard` drops here (end of scope): it opens a fresh write-capable EC
    // handle, calls `transaction::restore`, and panics loudly if the
    // original configuration cannot be verified as restored.
}

/// The real wall-clock second count `apply_profile`'s boot-scoped baseline
/// capture records, mirroring `framework-fanctl.rs`'s own
/// `production_now_unix_seconds` seam exactly (a wall-clock read, not a
/// device open, so it needs no `#[cfg(not(test))]` gate here either).
fn production_now_unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}
