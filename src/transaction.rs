//! Design §11's verified profile-apply transaction (Slice 2.6).
//!
//! This module is the one transaction service design §7's architecture
//! diagram calls the "profile transaction service": it composes, but does not
//! reimplement, every safety primitive earlier slices already built and
//! tested in isolation --
//! [`crate::thermal::validate_candidate`]/[`crate::thermal::ValidatedCandidate`]/[`crate::thermal::CandidateOutcome`]
//! (Slice 2.3's pure safety validator and candidate construction),
//! [`crate::snapshot::capture_original_snapshot`] (Slice 2.4's boot-scoped
//! baseline), and [`crate::lock::acquire_lock`] (Slice 2.5's process-local
//! mutation lock) -- into the ten ordered steps design §11 specifies. It is
//! generic over the write-capable [`crate::ec::ThermalEc`] capability plus
//! injected host/clock seams, mirroring how [`crate::status::inspect_status`]
//! is generic over its read-only capability, so the same service can be
//! shared by the future CLI (Slice 2.8) and the future daemon (Phase 4)
//! without either reimplementing the transaction.
//!
//! # Why a new module rather than extending `thermal.rs`
//!
//! `thermal.rs`'s own module doc comment describes [`validate_candidate`]'s
//! output as usable "by dry-run, action recording, and actual transaction
//! code without recomputing from weaker inputs" -- this module is that actual
//! transaction code. `thermal.rs` is deliberately pure (no I/O, no clock, no
//! hardware access, as its own doc comment states); this module is entirely
//! orchestration over I/O-capable seams (a live EC, host identity/telemetry
//! reads, a runtime directory, a clock). Mixing the two would make
//! `thermal.rs`'s pure validator harder to reason about and test in
//! isolation, and would blur the exact boundary earlier slices established
//! between "policy and protocol layers have no dependency on wall-clock
//! time, sleeping, ... or real hardware" (design §7) and the orchestration
//! layer that composes them.
//!
//! # Two entry points, one shared evaluation
//!
//! [`propose_apply`] performs design §11 steps 2-5 (live read, platform and
//! safety verification, candidate construction, dry-run diff) and is generic
//! over [`crate::ec::ThermalReadEc`] only, so a caller structurally cannot
//! reach a write through it -- reusing [`crate::status::inspect_status`]'s
//! own GET-only capability pattern. [`apply_profile`] performs the complete
//! ten-step transaction, generic over the write-capable
//! [`crate::ec::ThermalEc`]. Both share a private `evaluate` helper for the
//! read/verify/construct steps, so the acceptance/refusal logic itself is
//! never duplicated between the dry-run and real paths.
//!
//! # Baseline capture and "unexpected sensor drift"
//!
//! Design §12 requires the boot-scoped baseline to capture "all live thermal
//! configurations," not only the sensor being changed. [`apply_profile`]
//! first calls [`crate::snapshot::load_original_snapshot`]: if a snapshot was
//! already captured this boot, its own stored sensor array is reused
//! directly (no extra EC reads); only when nothing has been captured yet
//! does this transaction read the other three sensors fresh (in addition to
//! the target sensor's read already performed for validation) before calling
//! [`crate::snapshot::capture_original_snapshot`]. This keeps the steady-state
//! (every apply after the first mutating operation in a boot) to exactly four
//! EC commands (GET, SET, GET, `AUTO_FAN_CTRL`).
//!
//! Reading every sensor at the moment of first capture creates an
//! opportunity design §11's ten steps do not explicitly name but design §12's
//! "all live thermal configurations" implies is worth checking: a sibling
//! sensor (one this transaction is not modifying) could already be in an
//! internally contradictory state -- the same structural sanity check
//! [`crate::thermal::validate_candidate`] applies to the sensor being
//! modified ([`crate::thermal::safety_contradictions`], widened to
//! `pub(crate)` for this reuse) -- at the exact moment it is about to become
//! this boot's permanent recovery reference. This is **this slice's judgment
//! call for "unexpected sensor drift,"** recorded here and in
//! `docs/impl-log/phase-2-safe-profile-transactions.md`: it is checked once,
//! at first-capture time, against every sibling sensor, and a positive result
//! refuses the whole apply (no baseline is persisted, no SET is attempted)
//! rather than silently capturing a baseline nothing could safely restore
//! from later. The stock firmware's disabled-sensor signature (`fan_off ==
//! fan_max`, design §2) is deliberately **not** checked here, unlike
//! [`validate_candidate`]'s own `LiveSensorDisabled` check on the *target*
//! sensor: a sibling sensor being disabled (the documented stock DDR sensor)
//! is expected, ordinary firmware behavior, not a defect.
//!
//! # No blind rollback (design §11)
//!
//! Every failure that can occur *before* the `SET` command is issued is a
//! [`ApplyRefusal`]: state is provably unchanged, because this transaction
//! never sent a mutating command. Every failure that occurs *after* `SET` is
//! sent and the EC's own synchronous acknowledgment cannot be fully trusted
//! is an [`AmbiguousApply`]: this module never attempts a second, blind write
//! to "fix" it, matching design §11's explicit rule. The one exception is a
//! `SET` that the EC's controller result field synchronously and
//! unambiguously rejected ([`EcError::Controller`]): this project treats that
//! as a trustworthy negative acknowledgment (the official ABI, design §9.2,
//! describes `SET` as replacing "one complete thermal configuration" as a
//! single command; a rejected result implies nothing was applied), so it is
//! an [`ApplyRefusal::SetRejected`], not ambiguous. A syscall-level transport
//! failure, a malformed response, or a transport-response contradiction on
//! the `SET` call itself all leave genuine doubt about whether the EC
//! received or processed the command, and are ambiguous.
//!
//! # `AUTO_FAN_CTRL` placement (design §5 invariant 10)
//!
//! Design §5 invariant 10 requires automatic fan control to be "asserted when
//! the program starts and after any recovery operation." Design §11's ten
//! numbered transaction steps do not themselves mention `0x0052` at all --
//! this slice had to decide where, if anywhere, an ordinary `apply`
//! transaction fits into that invariant. **Decision, recorded here and in the
//! implementation log:** [`apply_profile`] asserts `AUTO_FAN_CTRL`
//! immediately after a fully verified `SET` (readback-confirmed, matching
//! candidate, no safety-field drift, no sibling drift), and only then --
//! never before validation, never after a refusal, and never after an
//! ambiguous outcome (which would be exactly the "second blind write" design
//! §11 forbids). This is a deliberately conservative reading: `SET` only
//! replaces threshold fields and the official ABI does not document it as
//! disturbing automatic-control mode, so reasserting `0x0052` afterward is
//! not strictly required by the protocol -- but it is cheap, allowlisted
//! (design §5's table), directly testable now against the fake, and keeps
//! invariant 10's guarantee continuously true around every verified mutation
//! rather than relying on it having been asserted correctly at some earlier
//! moment this module cannot observe. Program-start assertion is explicitly
//! **not** implemented here: no daemon or CLI entry point exists yet
//! (Slice 2.8/Phase 4), and this service has no notion of "the program just
//! started." A failure to reassert automatic control after an otherwise fully
//! verified `SET` does **not** retry blindly and does **not** downgrade the
//! outcome to ambiguous -- the fan endpoints themselves are proven correct by
//! readback -- it is reported as a distinct, structured
//! [`ApplyCompletion::AppliedAutomaticControlNotConfirmed`] outcome so a
//! future presentation layer can warn loudly without claiming the transaction
//! failed.
//!
//! # Dry-run is structurally unable to write
//!
//! [`propose_apply`]'s `E: ThermalReadEc` bound makes this a compile-time
//! property, not merely a runtime convention -- see its own compile-fail
//! doctest, mirroring [`crate::status::inspect_status`]'s identical proof.
//! [`propose_apply`] never acquires the mutation lock: design §21 states
//! "read-only status and trace operations may run concurrently," and
//! `lock.rs`'s own module doc comment already establishes this precedent for
//! [`crate::status`]. A dry-run is read-only by construction, so the
//! exclusivity lock (whose entire purpose is serializing *mutations*) would
//! only add contention with an actual in-progress apply, for no safety
//! benefit.

use std::error::Error;
use std::fmt::{self, Write as _};
use std::path::Path;

use crate::ec::protocol::{EcFailure, ThermalConfig};
use crate::ec::{EcError, ThermalEc, ThermalReadEc};
use crate::host::IdentityError;
use crate::hwmon::{HwmonError, HwmonSample, SampleEpoch};
use crate::lock::{self, LockError};
use crate::platform::{
    PlatformFingerprint, PlatformIdentity, ProfilePolicy, SUPPORTED_PLATFORM, SUPPORTED_SENSORS,
    SensorDefinition,
};
use crate::profile::Profile;
use crate::snapshot::{self, CaptureOutcome, SnapshotError};
use crate::thermal::{
    CandidateDiff, CandidateOutcome, SafetyContradiction, SensorIndex, ThermalRefusal,
    ValidatedCandidate, safety_contradictions, validate_candidate,
};

/// Injected identity/telemetry capability shared by [`propose_apply`] and
/// [`apply_profile`], mirroring [`crate::status::StatusHost`]'s shape closely
/// enough to stay consistent with this codebase's other injected-host
/// pattern, but returning the exact already-typed inputs
/// [`crate::thermal::validate_candidate`] itself needs
/// ([`PlatformIdentity`], a caller-epoch-tagged [`HwmonSample`]) rather than
/// [`crate::status::StatusHost`]'s own already-reduced
/// [`crate::status::StatusTelemetry`].
pub trait TransactionHost {
    /// Reads the complete platform identity.
    ///
    /// # Errors
    ///
    /// Returns a field-specific read or parse failure.
    fn read_identity(&mut self) -> Result<PlatformIdentity, IdentityError>;

    /// Discovers, validates, and samples the complete `cros_ec` hwmon device,
    /// tagging the sample with `epoch` (design §13's sampling-generation
    /// model).
    ///
    /// # Errors
    ///
    /// Returns the exact discovery, sensor expectation, or sampling failure.
    fn read_telemetry(&mut self, epoch: SampleEpoch) -> Result<HwmonSample, HwmonError>;
}

/// Production Linux host composition, reusing the exact same already-tested
/// production seams [`crate::status::LinuxStatusHost`] uses.
#[cfg(not(test))]
#[derive(Debug, Default)]
pub struct LinuxTransactionHost;

#[cfg(not(test))]
impl TransactionHost for LinuxTransactionHost {
    fn read_identity(&mut self) -> Result<PlatformIdentity, IdentityError> {
        crate::host::read_default_platform_identity()
    }

    fn read_telemetry(&mut self, epoch: SampleEpoch) -> Result<HwmonSample, HwmonError> {
        let (root, device) = crate::hwmon::discover_default_cros_ec()?;
        crate::hwmon::read_sample(&root, &device, epoch)
    }
}

/// Why [`propose_apply`] -- and, wrapped, [`apply_profile`] -- refused before
/// any write was even considered. Every variant means zero EC commands were
/// issued for this reason; the target sensor's own live read may still have
/// happened (`LiveReadFailed` is itself that read's own failure).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposeRefusal {
    /// The platform identity could not be read at all (a filesystem/parse
    /// failure, not merely a mismatch).
    IdentityUnreadable(IdentityError),
    /// A required live thermal-configuration read failed.
    LiveReadFailed {
        /// The sensor whose read failed.
        sensor: SensorIndex,
        /// The exact transport/controller failure.
        error: EcError,
    },
    /// [`validate_candidate`] rejected the candidate.
    Validation(ThermalRefusal),
}

impl fmt::Display for ProposeRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IdentityUnreadable(error) => {
                write!(formatter, "cannot read platform identity: {error}")
            }
            Self::LiveReadFailed { sensor, error } => write!(
                formatter,
                "cannot read the live thermal configuration for sensor {}: {error}",
                sensor.get()
            ),
            Self::Validation(refusal) => write!(formatter, "{refusal}"),
        }
    }
}

impl Error for ProposeRefusal {}

/// One sibling sensor's live safety-threshold group failed the same
/// structural sanity check [`validate_candidate`] applies to the sensor being
/// modified, discovered while assembling the boot-scoped baseline (see this
/// module's own doc comment, "unexpected sensor drift").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensorDriftDetail {
    /// The sibling sensor found contradictory.
    pub sensor: SensorIndex,
    /// Its exact live configuration.
    pub live: ThermalConfig,
    /// Every violated structural sanity check.
    pub contradictions: Vec<SafetyContradiction>,
}

/// Why [`apply_profile`] refused. Every variant means zero EC write
/// (`SET`/`AUTO_FAN_CTRL`) commands were issued this transaction; state is
/// provably unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyRefusal {
    /// Another process (or this one, re-entrantly) already holds the
    /// mutation lock.
    LockContended(LockError),
    /// The shared read/verify/construct evaluation refused; see
    /// [`ProposeRefusal`].
    Evaluation(ProposeRefusal),
    /// A sibling sensor's live configuration was internally contradictory
    /// while assembling the boot-scoped baseline for the first time this
    /// boot.
    UnexpectedSensorDrift(Vec<SensorDriftDetail>),
    /// A snapshot already exists at the boot-scoped baseline path but could
    /// not be trusted (corrupted, wrong owner/mode, or otherwise not a valid
    /// snapshot) -- distinct from nothing having been captured yet.
    BaselineUnreadable(SnapshotError),
    /// Capturing the boot-scoped baseline failed.
    BaselineCaptureFailed(SnapshotError),
    /// The EC's controller result field synchronously rejected the `SET`
    /// command (a trustworthy negative acknowledgment; see this module's own
    /// doc comment on why this is a refusal, not an ambiguity).
    SetRejected {
        /// The sensor the rejected `SET` targeted.
        sensor: SensorIndex,
        /// The complete configuration that was rejected.
        candidate: ThermalConfig,
        /// The EC's exact rejection.
        failure: EcFailure,
    },
}

impl fmt::Display for ApplyRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LockContended(error) => {
                write!(formatter, "cannot acquire the mutation lock: {error}")
            }
            Self::Evaluation(refusal) => write!(formatter, "{refusal}"),
            Self::UnexpectedSensorDrift(details) => {
                // Built into a plain `String` first (never fallible; `.expect`
                // documents that, matching `snapshot.rs`'s/`status.rs`'s own
                // established encoder idiom) so the only fallible write to
                // `formatter` itself is the one final, tail-position call
                // below -- avoiding an intermediate `?` early-return arm that
                // an infallible `String`-backed formatter can never actually
                // take.
                let mut summary = String::from(
                    "refusing to capture a baseline containing an internally inconsistent sensor:",
                );
                for detail in details {
                    write!(summary, " sensor {}:", detail.sensor.get()).expect("string write");
                    for (position, contradiction) in detail.contradictions.iter().enumerate() {
                        summary.push_str(if position == 0 { " " } else { ", " });
                        write!(summary, "{contradiction}").expect("string write");
                    }
                }
                formatter.write_str(&summary)
            }
            Self::BaselineUnreadable(error) => {
                write!(
                    formatter,
                    "an existing baseline snapshot could not be trusted: {error}"
                )
            }
            Self::BaselineCaptureFailed(error) => {
                write!(
                    formatter,
                    "cannot capture the original configuration baseline: {error}"
                )
            }
            Self::SetRejected {
                sensor,
                candidate,
                failure,
            } => write!(
                formatter,
                "the EC rejected setting sensor {} to fan_off {} / fan_max {}: {failure}",
                sensor.get(),
                candidate.fan_off(),
                candidate.fan_max()
            ),
        }
    }
}

impl Error for ApplyRefusal {}

/// One way a target sensor's post-`SET` readback disagreed with what this
/// transaction sent (design §5 invariants 3 and 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadbackDiscrepancy {
    /// The observed `fan_off`/`fan_max` do not match what was sent.
    EndpointMismatch,
    /// One or more of the six preserved safety fields drifted from the
    /// original configuration.
    SafetyFieldDrift,
}

impl fmt::Display for ReadbackDiscrepancy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::EndpointMismatch => "the observed fan endpoints do not match what was sent",
            Self::SafetyFieldDrift => {
                "the six preserved safety fields drifted from the original configuration"
            }
        })
    }
}

/// Why [`apply_profile`] cannot honestly report a final, verified state
/// without an explicit restore. Design §11 forbids a second, blind write
/// after any of these; this module never attempts one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AmbiguousApply {
    /// The `SET` transport call itself failed in a way that leaves genuine
    /// doubt about whether the EC received or processed it (a syscall
    /// failure, a malformed response, or a transport-response
    /// contradiction -- anything other than a trustworthy controller
    /// rejection).
    SetTransportFailure {
        /// The sensor the uncertain `SET` targeted.
        sensor: SensorIndex,
        /// The complete configuration that was being sent.
        expected: ThermalConfig,
        /// The exact transport failure.
        error: EcError,
    },
    /// `SET` was acknowledged, but the immediate readback (design §11 step
    /// 7) failed.
    ReadbackFailed {
        /// The sensor whose readback failed.
        sensor: SensorIndex,
        /// The complete configuration that was expected.
        expected: ThermalConfig,
        /// The exact transport/controller failure.
        error: EcError,
    },
    /// `SET` was acknowledged and readback succeeded, but the observed
    /// configuration disagrees with what was sent.
    ReadbackVerificationFailed {
        /// The sensor whose readback disagreed.
        sensor: SensorIndex,
        /// The complete configuration that was expected.
        expected: ThermalConfig,
        /// The complete configuration actually observed.
        observed: ThermalConfig,
        /// Every way the two disagreed.
        discrepancies: Vec<ReadbackDiscrepancy>,
    },
}

impl fmt::Display for AmbiguousApply {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SetTransportFailure {
                sensor,
                expected,
                error,
            } => write!(
                formatter,
                "sensor {}: SET may or may not have reached the EC (expected fan_off {} / fan_max {}): {error}; \
                 state is not confirmed, no automatic rollback was attempted",
                sensor.get(),
                expected.fan_off(),
                expected.fan_max()
            ),
            Self::ReadbackFailed {
                sensor,
                expected,
                error,
            } => write!(
                formatter,
                "sensor {}: SET was acknowledged but the verifying readback failed (expected fan_off {} / fan_max {}): {error}; \
                 state is not confirmed",
                sensor.get(),
                expected.fan_off(),
                expected.fan_max()
            ),
            Self::ReadbackVerificationFailed {
                sensor,
                expected,
                observed,
                discrepancies,
            } => {
                // See `UnexpectedSensorDrift` above: build into a `String`
                // first so the only fallible write to `formatter` is the
                // final, tail-position one.
                let mut summary = format!(
                    "sensor {}: readback disagrees with the SET candidate (expected fan_off {} / fan_max {}, observed fan_off {} / fan_max {}):",
                    sensor.get(),
                    expected.fan_off(),
                    expected.fan_max(),
                    observed.fan_off(),
                    observed.fan_max(),
                );
                for (position, discrepancy) in discrepancies.iter().enumerate() {
                    summary.push_str(if position == 0 { " " } else { "; " });
                    write!(summary, "{discrepancy}").expect("string write");
                }
                formatter.write_str(&summary)
            }
        }
    }
}

impl Error for AmbiguousApply {}

/// A successfully completed apply, including the idempotent no-op case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyCompletion {
    /// The live configuration already matched the profile; no `SET` was
    /// issued.
    NoOp(ValidatedCandidate),
    /// The candidate was written, verified by readback, and automatic fan
    /// control was reasserted successfully.
    Applied {
        /// The verified candidate that was written.
        candidate: ValidatedCandidate,
        /// Whether this transaction created the boot-scoped baseline or one
        /// already existed.
        baseline: CaptureOutcome,
    },
    /// The candidate was written and verified by readback, but reasserting
    /// automatic fan control afterward failed. The fan endpoints themselves
    /// are proven correct; only the automatic-control assertion is
    /// unconfirmed. This module never retries `AUTO_FAN_CTRL` blindly.
    AppliedAutomaticControlNotConfirmed {
        /// The verified candidate that was written.
        candidate: ValidatedCandidate,
        /// Whether this transaction created the boot-scoped baseline or one
        /// already existed.
        baseline: CaptureOutcome,
        /// The exact `AUTO_FAN_CTRL` failure.
        error: EcError,
    },
}

/// [`apply_profile`]'s complete typed result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The transaction completed; see [`ApplyCompletion`].
    Completed(ApplyCompletion),
    /// The transaction refused before any write; see [`ApplyRefusal`].
    Refused(ApplyRefusal),
    /// The transaction cannot honestly confirm the final state; see
    /// [`AmbiguousApply`].
    Ambiguous(AmbiguousApply),
}

/// [`propose_apply`]'s complete typed result. Structurally never contains a
/// written or ambiguous state, since `propose_apply` cannot write at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposeOutcome {
    /// The candidate differs from the live configuration and may be applied.
    Proposed(CandidateDiff),
    /// The live configuration already matches the profile.
    NoOpAlreadyActive(CandidateDiff),
    /// The candidate was refused; see [`ProposeRefusal`].
    Refused(ProposeRefusal),
}

/// Design §11 steps 2-5: the live read, platform/safety verification, and
/// candidate construction shared by [`propose_apply`] and [`apply_profile`].
///
/// `get` is a closure rather than a second generic `ThermalReadEc`/`ThermalEc`
/// bound so both callers -- one holding `&mut impl ThermalReadEc`, the other
/// `&mut impl ThermalEc` -- can share this one implementation without
/// duplicating it per trait.
fn evaluate(
    get: &mut dyn FnMut(SensorIndex) -> Result<ThermalConfig, EcError>,
    host: &mut impl TransactionHost,
    profile: &Profile,
    policy: &ProfilePolicy,
    epoch: SampleEpoch,
) -> Result<(PlatformFingerprint, CandidateOutcome), ProposeRefusal> {
    let target = profile.sensor();
    let live = get(target).map_err(|error| ProposeRefusal::LiveReadFailed {
        sensor: target,
        error,
    })?;

    let identity = host
        .read_identity()
        .map_err(ProposeRefusal::IdentityUnreadable)?;
    let platform = SUPPORTED_PLATFORM.match_identity(&identity);
    let telemetry = host.read_telemetry(epoch);

    let outcome = validate_candidate(&platform, &telemetry, epoch, target, live, profile, policy)
        .map_err(ProposeRefusal::Validation)?;

    let fingerprint =
        platform.expect("validate_candidate only returns Ok when the platform matched");
    Ok((fingerprint, outcome))
}

/// Computes design §11 steps 2-5 (live read, platform/safety verification,
/// candidate construction, dry-run diff) without ever writing to the EC.
///
/// The `E: ThermalReadEc` bound makes this a structural, compile-time
/// guarantee, not merely a runtime convention -- exactly mirroring
/// [`crate::status::inspect_status`]'s own proof:
///
/// ```compile_fail
/// use framework_fan::ec::{ThermalEc, ThermalReadEc};
/// use framework_fan::thermal::SensorIndex;
/// fn propose_apply_cannot_write<E: ThermalReadEc>(ec: &mut E) {
///     ec.enable_automatic_fan_control();
/// }
/// ```
pub fn propose_apply<E: ThermalReadEc>(
    ec: &mut E,
    host: &mut impl TransactionHost,
    profile: &Profile,
    policy: &ProfilePolicy,
    epoch: SampleEpoch,
) -> ProposeOutcome {
    match evaluate(
        &mut |sensor| ec.get_thermal_config(sensor),
        host,
        profile,
        policy,
        epoch,
    ) {
        Err(refusal) => ProposeOutcome::Refused(refusal),
        Ok((_, CandidateOutcome::NoOpAlreadyActive(candidate))) => {
            ProposeOutcome::NoOpAlreadyActive(candidate.diff())
        }
        Ok((_, CandidateOutcome::Apply(candidate))) => ProposeOutcome::Proposed(candidate.diff()),
    }
}

/// Performs design §11's complete ten-step verified apply transaction:
/// acquire the mutation lock, read the live configuration, verify platform
/// and safety invariants, construct the candidate, capture the boot-scoped
/// baseline when this is the first mutating operation this boot, send the
/// complete candidate, read it back, require an exact match and unchanged
/// safety fields, and reassert automatic fan control.
///
/// The mutation lock is held for the entire transaction as a single local
/// binding; every return path -- success, refusal, or ambiguity -- releases
/// it through [`crate::lock::LockGuard`]'s own `Drop`.
///
/// # Panics
///
/// Never panics for any input this function's own type signature can
/// express: [`SUPPORTED_SENSORS`]' fixed indexes are always valid
/// [`SensorIndex`] values, and a successful [`validate_candidate`] outcome
/// always carries a platform result that matched.
pub fn apply_profile<E: ThermalEc>(
    ec: &mut E,
    host: &mut impl TransactionHost,
    runtime_dir: &Path,
    profile: &Profile,
    policy: &ProfilePolicy,
    epoch: SampleEpoch,
    now_unix_seconds: impl FnOnce() -> u64,
) -> ApplyOutcome {
    let _guard = match lock::acquire_lock(runtime_dir) {
        Ok(guard) => guard,
        Err(error) => return ApplyOutcome::Refused(ApplyRefusal::LockContended(error)),
    };

    let (fingerprint, outcome) = match evaluate(
        &mut |sensor| ec.get_thermal_config(sensor),
        host,
        profile,
        policy,
        epoch,
    ) {
        Ok(result) => result,
        Err(refusal) => return ApplyOutcome::Refused(ApplyRefusal::Evaluation(refusal)),
    };

    let candidate = match outcome {
        CandidateOutcome::NoOpAlreadyActive(candidate) => {
            return ApplyOutcome::Completed(ApplyCompletion::NoOp(candidate));
        }
        CandidateOutcome::Apply(candidate) => candidate,
    };
    let target = candidate.sensor();

    let sensors_before = match snapshot::load_original_snapshot(runtime_dir) {
        Ok(existing) => *existing.sensors(),
        Err(SnapshotError::SnapshotMissing) => {
            match assemble_fresh_baseline(ec, target, candidate.original()) {
                Ok(sensors) => sensors,
                Err(outcome) => return outcome,
            }
        }
        Err(error) => return ApplyOutcome::Refused(ApplyRefusal::BaselineUnreadable(error)),
    };

    let baseline = match snapshot::capture_original_snapshot(
        runtime_dir,
        &fingerprint,
        sensors_before,
        now_unix_seconds,
    ) {
        Ok(outcome) => outcome,
        Err(error) => return ApplyOutcome::Refused(ApplyRefusal::BaselineCaptureFailed(error)),
    };

    if let Err(error) = ec.set_thermal_config(target, &candidate.candidate()) {
        return match error {
            EcError::Controller(failure) => ApplyOutcome::Refused(ApplyRefusal::SetRejected {
                sensor: target,
                candidate: candidate.candidate(),
                failure,
            }),
            other => ApplyOutcome::Ambiguous(AmbiguousApply::SetTransportFailure {
                sensor: target,
                expected: candidate.candidate(),
                error: other,
            }),
        };
    }

    let observed = match ec.get_thermal_config(target) {
        Ok(observed) => observed,
        Err(error) => {
            return ApplyOutcome::Ambiguous(AmbiguousApply::ReadbackFailed {
                sensor: target,
                expected: candidate.candidate(),
                error,
            });
        }
    };

    let discrepancies = readback_discrepancies(&candidate.candidate(), &observed);
    if !discrepancies.is_empty() {
        return ApplyOutcome::Ambiguous(AmbiguousApply::ReadbackVerificationFailed {
            sensor: target,
            expected: candidate.candidate(),
            observed,
            discrepancies,
        });
    }

    match ec.enable_automatic_fan_control() {
        Ok(()) => ApplyOutcome::Completed(ApplyCompletion::Applied {
            candidate,
            baseline,
        }),
        Err(error) => {
            ApplyOutcome::Completed(ApplyCompletion::AppliedAutomaticControlNotConfirmed {
                candidate,
                baseline,
                error,
            })
        }
    }
}

/// Reads every sensor other than `target` fresh, assembles the complete
/// design §12 baseline array (reusing `target_original` for the target
/// sensor's own slot rather than reading it a second time), and checks each
/// sibling for the "unexpected sensor drift" contradiction described in this
/// module's own doc comment.
fn assemble_fresh_baseline<E: ThermalEc>(
    ec: &mut E,
    target: SensorIndex,
    target_original: ThermalConfig,
) -> Result<[ThermalConfig; 4], ApplyOutcome> {
    let mut assembled = [target_original; 4];
    let mut drift = Vec::new();

    for definition in SUPPORTED_SENSORS {
        let sibling = sensor_index(definition);
        if sibling == target {
            continue;
        }
        let live = ec.get_thermal_config(sibling).map_err(|error| {
            ApplyOutcome::Refused(ApplyRefusal::Evaluation(ProposeRefusal::LiveReadFailed {
                sensor: sibling,
                error,
            }))
        })?;
        assembled[usize::from(definition.index)] = live;

        let contradictions = safety_contradictions(live.safety_thresholds());
        if !contradictions.is_empty() {
            drift.push(SensorDriftDetail {
                sensor: sibling,
                live,
                contradictions,
            });
        }
    }

    if drift.is_empty() {
        Ok(assembled)
    } else {
        Err(ApplyOutcome::Refused(ApplyRefusal::UnexpectedSensorDrift(
            drift,
        )))
    }
}

fn readback_discrepancies(
    expected: &ThermalConfig,
    observed: &ThermalConfig,
) -> Vec<ReadbackDiscrepancy> {
    let mut discrepancies = Vec::new();
    if expected.fan_off() != observed.fan_off() || expected.fan_max() != observed.fan_max() {
        discrepancies.push(ReadbackDiscrepancy::EndpointMismatch);
    }
    if expected.safety_thresholds() != observed.safety_thresholds() {
        discrepancies.push(ReadbackDiscrepancy::SafetyFieldDrift);
    }
    discrepancies
}

fn sensor_index(definition: SensorDefinition) -> SensorIndex {
    SensorIndex::new(u32::from(definition.index))
        .expect("SUPPORTED_SENSORS' fixed indexes are always within the checked range")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ec::fake::FakeEcTransport;
    use crate::ec::protocol::{EcResult, ThermalSafetyThresholds};
    use crate::ec::{SyscallFailure, SyscallOperation};
    use crate::host::ReadFailureKind;
    use crate::platform::{EcVersion, IdentityField, PlatformIdentity, direct_apu_profile_policy};
    use crate::snapshot::{SNAPSHOT_DIR_NAME, SNAPSHOT_FILE_NAME};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process;
    use std::sync::atomic::{AtomicU64, Ordering};

    // -- shared fixtures --

    static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

    struct RuntimeFixture(PathBuf);

    impl RuntimeFixture {
        fn new() -> Self {
            let sequence = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "framework-fan-transaction-{}-{sequence}",
                process::id()
            ));
            fs::create_dir(&path).expect("unique temp directory");
            Self(path)
        }

        fn root(&self) -> &Path {
            &self.0
        }

        fn snapshot_dir(&self) -> PathBuf {
            self.0.join(SNAPSHOT_DIR_NAME)
        }

        fn snapshot_file(&self) -> PathBuf {
            self.snapshot_dir().join(SNAPSHOT_FILE_NAME)
        }

        fn lock_file(&self) -> PathBuf {
            self.snapshot_dir().join(crate::lock::LOCK_FILE_NAME)
        }
    }

    impl Drop for RuntimeFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A temporary, real fixture tree used only to exercise the genuine
    /// `hwmon::read_sample` path, mirroring `thermal.rs`'s own
    /// `TelemetryFixture`; it never touches host `/sys` paths.
    struct TelemetryFixture(PathBuf);

    impl TelemetryFixture {
        fn new() -> Self {
            let sequence = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "framework-fan-transaction-hwmon-{}-{sequence}",
                process::id()
            ));
            fs::create_dir(&path).expect("unique temp directory");
            let tree = Self(path);
            tree.write("hwmon19/name", "cros_ec\n");
            for (slot, label, input) in [
                (1, "local_f75303@4d", "41000\n"),
                (2, "cpu_f75303@4d", "52000\n"),
                (3, "ddr_f75303@4d", "43000\n"),
                (4, "cpu@4c", "65000\n"),
            ] {
                tree.write(&format!("hwmon19/temp{slot}_label"), label);
                tree.write(&format!("hwmon19/temp{slot}_input"), input);
            }
            tree.write("hwmon19/fan1_input", "3210\n");
            tree.write("hwmon19/fan1_target", "4426\n");
            tree
        }

        fn root(&self) -> &Path {
            &self.0
        }

        fn write(&self, relative: &str, value: &str) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().expect("relative path has a parent"))
                .expect("create fixture parent directories");
            fs::write(path, value).expect("write fixture file");
        }
    }

    impl Drop for TelemetryFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A [`TransactionHost`] driven entirely by fixtures: a canned identity
    /// result plus a real (temporary) hwmon fixture tree sampled on demand.
    struct FixtureHost {
        identity: Result<PlatformIdentity, IdentityError>,
        telemetry_tree: TelemetryFixture,
        telemetry_override: Option<Result<HwmonSample, HwmonError>>,
    }

    impl FixtureHost {
        fn supported() -> Self {
            Self {
                identity: Ok(identity()),
                telemetry_tree: TelemetryFixture::new(),
                telemetry_override: None,
            }
        }

        fn with_identity(identity: Result<PlatformIdentity, IdentityError>) -> Self {
            Self {
                identity,
                telemetry_tree: TelemetryFixture::new(),
                telemetry_override: None,
            }
        }

        fn with_telemetry_override(mut self, result: Result<HwmonSample, HwmonError>) -> Self {
            self.telemetry_override = Some(result);
            self
        }
    }

    impl TransactionHost for FixtureHost {
        fn read_identity(&mut self) -> Result<PlatformIdentity, IdentityError> {
            self.identity.clone()
        }

        fn read_telemetry(&mut self, epoch: SampleEpoch) -> Result<HwmonSample, HwmonError> {
            if let Some(ref overridden) = self.telemetry_override {
                return overridden.clone();
            }
            let root = crate::host::SecureRoot::open(self.telemetry_tree.root())
                .expect("canonicalize fixture root");
            let device =
                crate::hwmon::discover_cros_ec(&root).expect("fixture tree exposes cros_ec");
            crate::hwmon::read_sample(&root, &device, epoch)
        }
    }

    fn sensor(value: u32) -> SensorIndex {
        SensorIndex::new(value).expect("fixture sensors are supported")
    }

    fn celsius(value: i32) -> crate::thermal::Celsius {
        crate::thermal::Celsius::new(value).expect("fixture values are valid")
    }

    fn kelvin_c(value: i32) -> crate::thermal::Kelvin {
        crate::thermal::Kelvin::from(celsius(value))
    }

    fn safety(host: [i32; 3], release: [i32; 3]) -> ThermalSafetyThresholds {
        ThermalSafetyThresholds::new(host.map(kelvin_c), release.map(kelvin_c))
            .expect("fixture safety thresholds are valid")
    }

    fn default_safety() -> ThermalSafetyThresholds {
        safety([96, 101, 105], [90, 95, 100])
    }

    fn config(fan_off: i32, fan_max: i32) -> ThermalConfig {
        ThermalConfig::new(default_safety(), kelvin_c(fan_off), kelvin_c(fan_max))
            .expect("fixture configuration is valid")
    }

    fn contradictory_config() -> ThermalConfig {
        ThermalConfig::new(
            safety([101, 101, 105], [90, 95, 100]),
            kelvin_c(41),
            kelvin_c(41),
        )
        .expect("fixture configuration decodes even though its thresholds are contradictory")
    }

    fn identity() -> PlatformIdentity {
        PlatformIdentity {
            sys_vendor: "Framework".into(),
            product_name: "Laptop 13 (AMD Ryzen 7040Series)".into(),
            product_version: "A7".into(),
            board_vendor: "Framework".into(),
            board_name: "FRANMDCP07".into(),
            board_version: "A7".into(),
            bios_vendor: "INSYDE Corp.".into(),
            bios_version: "03.20".into(),
            ec_version: EcVersion::new("e0a4f2".into(), 10, "test report".into()),
        }
    }

    fn apu_profile(fan_off: i32, fan_max: i32) -> Profile {
        Profile::new(sensor(3), celsius(fan_off), celsius(fan_max))
            .expect("fixture endpoints are ordered")
    }

    fn policy() -> ProfilePolicy {
        direct_apu_profile_policy()
    }

    /// A fresh fake with every supported sensor initialized; sensor 3 (the
    /// direct-APU sensor `apu_profile` targets) uses `apu_fan_off`/
    /// `apu_fan_max`.
    fn fake_with_apu(apu_fan_off: i32, apu_fan_max: i32) -> FakeEcTransport {
        FakeEcTransport::try_new([
            (sensor(0), config(41, 90)),
            (sensor(1), config(42, 91)),
            (sensor(2), config(128, 128)),
            (sensor(3), config(apu_fan_off, apu_fan_max)),
        ])
        .expect("fixture sensors are unique")
    }

    fn seed_baseline(fixture: &RuntimeFixture, fake: &FakeEcTransport) {
        let sensors = [
            fake.configuration(sensor(0)).unwrap(),
            fake.configuration(sensor(1)).unwrap(),
            fake.configuration(sensor(2)).unwrap(),
            fake.configuration(sensor(3)).unwrap(),
        ];
        let fingerprint = SUPPORTED_PLATFORM
            .match_identity(&identity())
            .expect("fixture identity is supported");
        snapshot::capture_original_snapshot(fixture.root(), &fingerprint, sensors, || {
            1_700_000_000
        })
        .expect("fixture baseline capture succeeds");
    }

    fn no_writes_recorded(fake: &FakeEcTransport) -> bool {
        fake.journal()
            .iter()
            .all(|command| !matches!(command.command_id(), 0x0050 | 0x0052))
    }

    fn set_count(fake: &FakeEcTransport) -> usize {
        fake.journal()
            .iter()
            .filter(|command| command.command_id() == 0x0050)
            .count()
    }

    /// Shared `now_unix_seconds` seam for every test asserting a transaction
    /// refuses (or completes as a no-op) strictly before baseline capture:
    /// the clock is called at most once and only when a snapshot is actually
    /// created, so reaching this body at all proves the assertion under test
    /// already failed. One named function (rather than a separate inline
    /// closure per call site) so every such assertion collapses onto the
    /// same never-executed body instead of a dozen distinct ones.
    fn never_read_clock() -> u64 {
        panic!("this transaction must never read the clock before baseline capture")
    }

    // -- propose_apply: dry-run --

    #[test]
    fn propose_apply_reports_a_proposed_diff_without_writing() {
        let mut fake = fake_with_apu(55, 85);
        let mut ec = crate::ec::TransportThermalReadEc::new(&mut fake);
        let mut host = FixtureHost::supported();

        let outcome = propose_apply(
            &mut ec,
            &mut host,
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
        );

        let ProposeOutcome::Proposed(diff) = outcome else {
            panic!("expected a proposed diff, got {outcome:?}");
        };
        assert_eq!(diff.fan_off_before(), celsius(55));
        assert_eq!(diff.fan_off_after(), celsius(50));
        assert!(no_writes_recorded(&fake));
        assert_eq!(fake.configuration(sensor(3)), Some(config(55, 85)));
    }

    #[test]
    fn propose_apply_reports_no_op_when_already_active() {
        let mut fake = fake_with_apu(50, 80);
        let mut ec = crate::ec::TransportThermalReadEc::new(&mut fake);
        let mut host = FixtureHost::supported();

        let outcome = propose_apply(
            &mut ec,
            &mut host,
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
        );

        let ProposeOutcome::NoOpAlreadyActive(diff) = outcome else {
            panic!("expected a no-op diff, got {outcome:?}");
        };
        assert!(!diff.fan_off_before().to_string().is_empty());
        assert!(no_writes_recorded(&fake));
    }

    #[test]
    fn propose_apply_refuses_and_reuses_validate_candidate_reasons() {
        let mut fake = fake_with_apu(85, 85); // fan_off == fan_max: disabled signature
        let mut ec = crate::ec::TransportThermalReadEc::new(&mut fake);
        let mut host = FixtureHost::supported();

        let outcome = propose_apply(
            &mut ec,
            &mut host,
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
        );

        match outcome {
            ProposeOutcome::Refused(ProposeRefusal::Validation(refusal)) => {
                assert!(refusal.reasons().iter().any(|reason| matches!(
                    reason,
                    crate::thermal::ThermalRejectionReason::LiveSensorDisabled { .. }
                )));
            }
            other => panic!("expected a validation refusal, got {other:?}"),
        }
        assert!(no_writes_recorded(&fake));
    }

    #[test]
    fn propose_apply_refuses_on_live_read_failure_without_touching_identity_or_telemetry() {
        let mut fake = fake_with_apu(55, 85);
        fake.queue_syscall_failure(SyscallFailure {
            operation: SyscallOperation::Command,
            raw_os_error: Some(5),
        });
        let mut ec = crate::ec::TransportThermalReadEc::new(&mut fake);
        let mut host = FixtureHost::with_identity(Ok(identity()));

        let outcome = propose_apply(
            &mut ec,
            &mut host,
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
        );

        assert!(matches!(
            outcome,
            ProposeOutcome::Refused(ProposeRefusal::LiveReadFailed { sensor: got_sensor, .. })
                if got_sensor == sensor(3)
        ));
        assert_eq!(fake.journal().len(), 1);
    }

    #[test]
    fn propose_apply_refuses_on_identity_read_failure() {
        let mut fake = fake_with_apu(55, 85);
        let mut ec = crate::ec::TransportThermalReadEc::new(&mut fake);
        let mut host = FixtureHost::with_identity(Err(IdentityError::Read {
            field: IdentityField::SysVendor,
            kind: ReadFailureKind::Missing,
        }));

        let outcome = propose_apply(
            &mut ec,
            &mut host,
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
        );

        assert!(matches!(
            outcome,
            ProposeOutcome::Refused(ProposeRefusal::IdentityUnreadable(_))
        ));
        assert_eq!(fake.journal().len(), 1, "only the live read should occur");
    }

    #[test]
    fn propose_apply_refuses_when_the_host_reports_untrusted_telemetry() {
        let mut fake = fake_with_apu(55, 85);
        let mut ec = crate::ec::TransportThermalReadEc::new(&mut fake);
        let mut host = FixtureHost::with_identity(Ok(identity()))
            .with_telemetry_override(Err(HwmonError::CrosEcNotFound));

        let outcome = propose_apply(
            &mut ec,
            &mut host,
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
        );

        match outcome {
            ProposeOutcome::Refused(ProposeRefusal::Validation(refusal)) => {
                assert!(refusal.reasons().iter().any(|reason| matches!(
                    reason,
                    crate::thermal::ThermalRejectionReason::UntrustedTelemetry(_)
                )));
            }
            other => panic!("expected an untrusted-telemetry refusal, got {other:?}"),
        }
    }

    #[test]
    fn propose_apply_never_acquires_the_mutation_lock() {
        let fixture = RuntimeFixture::new();
        let _held = lock::acquire_lock(fixture.root()).expect("acquire the lock in this test");

        let mut fake = fake_with_apu(55, 85);
        let mut ec = crate::ec::TransportThermalReadEc::new(&mut fake);
        let mut host = FixtureHost::supported();

        let outcome = propose_apply(
            &mut ec,
            &mut host,
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
        );

        assert!(matches!(outcome, ProposeOutcome::Proposed(_)));
    }

    // -- apply_profile: successful order and idempotence --

    #[test]
    fn apply_profile_successful_steady_state_order_is_get_set_get_auto_with_exactly_one_set() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        seed_baseline(&fixture, &fake);
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            || 1_700_000_100,
        );

        match &outcome {
            ApplyOutcome::Completed(ApplyCompletion::Applied {
                candidate,
                baseline,
            }) => {
                assert_eq!(candidate.candidate(), config(50, 80));
                assert_eq!(*baseline, CaptureOutcome::AlreadyPresent);
            }
            other => panic!("expected a completed apply, got {other:?}"),
        }

        let journal = fake.journal();
        assert_eq!(journal.len(), 4, "GET, SET, GET, AUTO_FAN_CTRL");
        assert_eq!(journal[0].command_id(), 0x0051);
        assert_eq!(journal[1].command_id(), 0x0050);
        assert_eq!(journal[2].command_id(), 0x0051);
        assert_eq!(journal[3].command_id(), 0x0052);
        assert_eq!(set_count(&fake), 1);
        assert_eq!(fake.configuration(sensor(3)), Some(config(50, 80)));
        assert!(!fixture.lock_file().exists(), "lock released on success");
    }

    #[test]
    fn apply_profile_first_mutating_operation_reads_every_sensor_and_captures_the_baseline() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        let mut host = FixtureHost::supported();
        assert!(!fixture.snapshot_file().exists());

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            || 1_700_000_200,
        );

        match &outcome {
            ApplyOutcome::Completed(ApplyCompletion::Applied { baseline, .. }) => {
                assert!(matches!(baseline, CaptureOutcome::Created(_)));
            }
            other => panic!("expected a completed apply, got {other:?}"),
        }
        assert!(fixture.snapshot_file().exists());

        let loaded = snapshot::load_original_snapshot(fixture.root()).expect("baseline loads back");
        assert_eq!(loaded.sensors()[0], config(41, 90));
        assert_eq!(loaded.sensors()[1], config(42, 91));
        assert_eq!(loaded.sensors()[2], config(128, 128));
        assert_eq!(loaded.sensors()[3], config(55, 85));

        // GET(target) + 3 sibling GETs + SET + GET(readback) + AUTO.
        assert_eq!(fake.journal().len(), 7);
        assert_eq!(set_count(&fake), 1);
        assert!(!fixture.lock_file().exists());
    }

    #[test]
    fn apply_profile_reuses_an_existing_baseline_without_extra_reads_on_a_second_apply() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let first = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            || 1_700_000_300,
        );
        assert!(matches!(
            first,
            ApplyOutcome::Completed(ApplyCompletion::Applied { .. })
        ));
        let after_first = fake.journal().len();
        assert_eq!(after_first, 7);

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let second = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(45, 75),
            &policy(),
            SampleEpoch::new(2),
            || 1_700_000_400,
        );
        match &second {
            ApplyOutcome::Completed(ApplyCompletion::Applied { baseline, .. }) => {
                assert_eq!(*baseline, CaptureOutcome::AlreadyPresent);
            }
            other => panic!("expected a completed apply, got {other:?}"),
        }
        assert_eq!(fake.journal().len() - after_first, 4);
        assert_eq!(set_count(&fake), 2);
    }

    #[test]
    fn apply_profile_is_idempotent_and_emits_no_set_when_already_active() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(50, 80);
        seed_baseline(&fixture, &fake);
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            never_read_clock,
        );

        assert!(matches!(
            outcome,
            ApplyOutcome::Completed(ApplyCompletion::NoOp(_))
        ));
        assert_eq!(fake.journal().len(), 1, "only the live read should occur");
        assert!(no_writes_recorded(&fake));
        assert!(!fixture.lock_file().exists());
    }

    // -- apply_profile: refusals (no write ever attempted) --

    #[test]
    fn apply_refuses_when_lock_is_already_held_and_issues_no_ec_commands() {
        let fixture = RuntimeFixture::new();
        let _held = lock::acquire_lock(fixture.root()).expect("acquire the lock in this test");
        let mut fake = fake_with_apu(55, 85);
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            never_read_clock,
        );

        assert!(matches!(
            outcome,
            ApplyOutcome::Refused(ApplyRefusal::LockContended(_))
        ));
        assert!(fake.journal().is_empty(), "the lock must be acquired first");
    }

    #[test]
    fn apply_refuses_on_read_before_write_failure_with_zero_writes() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        fake.queue_syscall_failure(SyscallFailure {
            operation: SyscallOperation::Command,
            raw_os_error: Some(5),
        });
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            never_read_clock,
        );

        assert!(matches!(
            outcome,
            ApplyOutcome::Refused(ApplyRefusal::Evaluation(
                ProposeRefusal::LiveReadFailed { .. }
            ))
        ));
        assert!(no_writes_recorded(&fake));
        assert!(!fixture.lock_file().exists());
    }

    #[test]
    fn apply_refuses_on_identity_read_failure_with_zero_writes() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        let mut host = FixtureHost::with_identity(Err(IdentityError::Read {
            field: IdentityField::SysVendor,
            kind: ReadFailureKind::Missing,
        }));

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            never_read_clock,
        );

        assert!(matches!(
            outcome,
            ApplyOutcome::Refused(ApplyRefusal::Evaluation(
                ProposeRefusal::IdentityUnreadable(_)
            ))
        ));
        assert!(no_writes_recorded(&fake));
    }

    #[test]
    fn apply_refuses_on_validation_rejection_with_zero_writes() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(85, 85); // disabled-sensor signature
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            never_read_clock,
        );

        assert!(matches!(
            outcome,
            ApplyOutcome::Refused(ApplyRefusal::Evaluation(ProposeRefusal::Validation(_)))
        ));
        assert!(no_writes_recorded(&fake));
        assert!(!fixture.snapshot_file().exists());
    }

    #[test]
    fn apply_refuses_on_sibling_read_failure_while_assembling_a_fresh_baseline() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        // GET(target=3) is real; GET(sibling=0) fails.
        fake.queue_response(config(55, 85).encode_get_response());
        fake.queue_syscall_failure(SyscallFailure {
            operation: SyscallOperation::Command,
            raw_os_error: Some(5),
        });
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            never_read_clock,
        );

        assert!(matches!(
            outcome,
            ApplyOutcome::Refused(ApplyRefusal::Evaluation(ProposeRefusal::LiveReadFailed {
                sensor: got_sensor,
                ..
            })) if got_sensor == sensor(0)
        ));
        assert!(no_writes_recorded(&fake));
        assert!(!fixture.snapshot_file().exists());
    }

    #[test]
    fn apply_refuses_on_unexpected_sensor_drift_during_first_capture_without_writing_or_persisting()
    {
        let fixture = RuntimeFixture::new();
        let mut fake = FakeEcTransport::try_new([
            (sensor(0), contradictory_config()),
            (sensor(1), config(42, 91)),
            (sensor(2), config(128, 128)),
            (sensor(3), config(55, 85)),
        ])
        .unwrap();
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            never_read_clock,
        );

        match outcome {
            ApplyOutcome::Refused(ApplyRefusal::UnexpectedSensorDrift(details)) => {
                assert_eq!(details.len(), 1);
                assert_eq!(details[0].sensor, sensor(0));
                assert!(!details[0].contradictions.is_empty());
            }
            other => panic!("expected unexpected sensor drift, got {other:?}"),
        }
        assert!(no_writes_recorded(&fake));
        assert!(!fixture.snapshot_file().exists());
    }

    #[test]
    fn apply_refuses_when_an_existing_baseline_snapshot_cannot_be_trusted() {
        let fixture = RuntimeFixture::new();
        fs::create_dir_all(fixture.snapshot_dir()).unwrap();
        fs::set_permissions(fixture.snapshot_dir(), fs::Permissions::from_mode(0o700)).unwrap();
        // Plant a directory where the snapshot file should be: a valid
        // directory (not the runtime root) but not a regular file.
        fs::create_dir(fixture.snapshot_file()).unwrap();

        let mut fake = fake_with_apu(55, 85);
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            never_read_clock,
        );

        assert!(matches!(
            outcome,
            ApplyOutcome::Refused(ApplyRefusal::BaselineUnreadable(
                SnapshotError::SnapshotNotRegularFile
            ))
        ));
        assert!(no_writes_recorded(&fake));
        assert_eq!(fake.journal().len(), 1, "only the target's own live read");
    }

    #[test]
    fn apply_refuses_when_the_ec_rejects_the_set_command() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        seed_baseline(&fixture, &fake);
        // GET(target) passes through with its real bytes; SET is rejected.
        fake.queue_response(config(55, 85).encode_get_response());
        fake.queue_ec_failure(EcResult::Busy).unwrap();
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            || 1_700_000_500,
        );

        match outcome {
            ApplyOutcome::Refused(ApplyRefusal::SetRejected {
                sensor: got_sensor,
                candidate,
                failure,
            }) => {
                assert_eq!(got_sensor, sensor(3));
                assert_eq!(candidate, config(50, 80));
                assert_eq!(failure.result, EcResult::Busy);
            }
            other => panic!("expected a rejected SET, got {other:?}"),
        }
        // Exactly one SET was attempted (and journaled, even though
        // rejected); no retry occurred.
        assert_eq!(set_count(&fake), 1);
        assert_eq!(fake.configuration(sensor(3)), Some(config(55, 85)));
        assert!(!fixture.lock_file().exists());
    }

    // -- apply_profile: ambiguous outcomes (no blind rollback) --

    #[test]
    fn apply_is_ambiguous_when_the_set_transport_call_fails() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        seed_baseline(&fixture, &fake);
        // GET(target) passes through with its real bytes; SET fails at the
        // transport layer.
        fake.queue_response(config(55, 85).encode_get_response());
        fake.queue_syscall_failure(SyscallFailure {
            operation: SyscallOperation::Command,
            raw_os_error: Some(5),
        });
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            || 1_700_000_600,
        );

        match outcome {
            ApplyOutcome::Ambiguous(AmbiguousApply::SetTransportFailure {
                sensor: got_sensor,
                expected,
                ..
            }) => {
                assert_eq!(got_sensor, sensor(3));
                assert_eq!(expected, config(50, 80));
            }
            other => panic!("expected an ambiguous SET transport failure, got {other:?}"),
        }
        // Exactly one SET was attempted (and journaled, even though its
        // outcome is uncertain); no second, blind write is ever attempted.
        assert_eq!(set_count(&fake), 1);
    }

    #[test]
    fn apply_is_ambiguous_when_the_readback_fails() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        seed_baseline(&fixture, &fake);
        // GET(target) and SET both pass through with their real bytes; the
        // verifying readback GET fails.
        fake.queue_response(config(55, 85).encode_get_response());
        fake.queue_response(Vec::new());
        fake.queue_syscall_failure(SyscallFailure {
            operation: SyscallOperation::Command,
            raw_os_error: Some(5),
        });
        let mut host = FixtureHost::supported();
        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            || 1_700_000_700,
        );

        match outcome {
            ApplyOutcome::Ambiguous(AmbiguousApply::SetTransportFailure { .. }) => {
                panic!("fixture misconfigured: failure landed on SET, not readback")
            }
            ApplyOutcome::Ambiguous(AmbiguousApply::ReadbackFailed {
                sensor: got_sensor,
                expected,
                ..
            }) => {
                assert_eq!(got_sensor, sensor(3));
                assert_eq!(expected, config(50, 80));
            }
            other => panic!("expected an ambiguous readback failure, got {other:?}"),
        }
    }

    #[test]
    fn apply_readback_failure_lands_precisely_after_a_real_set() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        seed_baseline(&fixture, &fake);
        // Pass through the target GET and the SET with their real bytes,
        // then fail exactly the readback GET.
        fake.queue_response(config(55, 85).encode_get_response());
        fake.queue_response(Vec::new());
        fake.queue_syscall_failure(SyscallFailure {
            operation: SyscallOperation::Command,
            raw_os_error: Some(5),
        });
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            || 1_700_000_800,
        );

        assert!(matches!(
            outcome,
            ApplyOutcome::Ambiguous(AmbiguousApply::ReadbackFailed { .. })
        ));
        // The SET itself genuinely mutated state even though we could not
        // verify it afterward -- exactly the "ambiguous" situation design
        // §11 forbids blindly rolling back.
        assert_eq!(fake.configuration(sensor(3)), Some(config(50, 80)));
        assert_eq!(set_count(&fake), 1);
    }

    #[test]
    fn apply_is_ambiguous_on_endpoint_mismatch_after_readback() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        seed_baseline(&fixture, &fake);
        fake.queue_response(config(55, 85).encode_get_response());
        fake.queue_response(Vec::new());
        // Readback disagrees on the endpoints while safety fields match.
        fake.queue_response(config(45, 80).encode_get_response());
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            || 1_700_000_900,
        );

        match outcome {
            ApplyOutcome::Ambiguous(AmbiguousApply::ReadbackVerificationFailed {
                discrepancies,
                observed,
                ..
            }) => {
                assert_eq!(discrepancies, vec![ReadbackDiscrepancy::EndpointMismatch]);
                assert_eq!(observed, config(45, 80));
            }
            other => panic!("expected a readback endpoint mismatch, got {other:?}"),
        }
    }

    #[test]
    fn apply_is_ambiguous_on_safety_field_drift_after_readback() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        seed_baseline(&fixture, &fake);
        fake.queue_response(config(55, 85).encode_get_response());
        fake.queue_response(Vec::new());
        // Endpoints match the candidate, but the preserved safety fields do
        // not.
        let drifted = ThermalConfig::new(
            safety([97, 101, 105], [90, 95, 100]),
            kelvin_c(50),
            kelvin_c(80),
        )
        .unwrap();
        fake.queue_response(drifted.encode_get_response());
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            || 1_700_001_000,
        );

        match outcome {
            ApplyOutcome::Ambiguous(AmbiguousApply::ReadbackVerificationFailed {
                discrepancies,
                ..
            }) => {
                assert_eq!(discrepancies, vec![ReadbackDiscrepancy::SafetyFieldDrift]);
            }
            other => panic!("expected safety-field drift, got {other:?}"),
        }
    }

    #[test]
    fn apply_readback_discrepancy_reports_both_endpoint_and_safety_field_issues_together() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        seed_baseline(&fixture, &fake);
        fake.queue_response(config(55, 85).encode_get_response());
        fake.queue_response(Vec::new());
        let both_drifted = ThermalConfig::new(
            safety([97, 101, 105], [90, 95, 100]),
            kelvin_c(44),
            kelvin_c(79),
        )
        .unwrap();
        fake.queue_response(both_drifted.encode_get_response());
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            || 1_700_001_100,
        );

        match outcome {
            ApplyOutcome::Ambiguous(AmbiguousApply::ReadbackVerificationFailed {
                discrepancies,
                ..
            }) => {
                assert_eq!(
                    discrepancies,
                    vec![
                        ReadbackDiscrepancy::EndpointMismatch,
                        ReadbackDiscrepancy::SafetyFieldDrift,
                    ]
                );
            }
            other => panic!("expected both discrepancies, got {other:?}"),
        }
    }

    // -- apply_profile: AUTO_FAN_CTRL placement and failure behavior --

    #[test]
    fn apply_reasserts_automatic_control_only_after_a_fully_verified_set() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        seed_baseline(&fixture, &fake);
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            || 1_700_001_200,
        );

        assert!(matches!(
            outcome,
            ApplyOutcome::Completed(ApplyCompletion::Applied { .. })
        ));
        assert_eq!(
            fake.journal()
                .iter()
                .filter(|command| command.command_id() == 0x0052)
                .count(),
            1
        );
    }

    #[test]
    fn apply_never_asserts_automatic_control_when_refused() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(85, 85);
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            never_read_clock,
        );

        assert!(matches!(outcome, ApplyOutcome::Refused(_)));
        assert!(no_writes_recorded(&fake));
    }

    #[test]
    fn apply_never_asserts_automatic_control_after_an_ambiguous_outcome() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        seed_baseline(&fixture, &fake);
        fake.queue_response(config(55, 85).encode_get_response());
        fake.queue_syscall_failure(SyscallFailure {
            operation: SyscallOperation::Command,
            raw_os_error: Some(5),
        });
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            || 1_700_001_300,
        );

        assert!(matches!(outcome, ApplyOutcome::Ambiguous(_)));
        assert!(
            fake.journal()
                .iter()
                .all(|command| command.command_id() != 0x0052)
        );
    }

    #[test]
    fn apply_reports_automatic_control_not_confirmed_without_retrying_or_losing_the_verified_set() {
        let fixture = RuntimeFixture::new();
        let mut fake = fake_with_apu(55, 85);
        seed_baseline(&fixture, &fake);
        fake.queue_response(config(55, 85).encode_get_response());
        fake.queue_response(Vec::new());
        fake.queue_response(config(50, 80).encode_get_response());
        fake.queue_syscall_failure(SyscallFailure {
            operation: SyscallOperation::Command,
            raw_os_error: Some(5),
        });
        let mut host = FixtureHost::supported();

        let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
        let outcome = apply_profile(
            &mut ec,
            &mut host,
            fixture.root(),
            &apu_profile(50, 80),
            &policy(),
            SampleEpoch::new(1),
            || 1_700_001_400,
        );

        match outcome {
            ApplyOutcome::Completed(ApplyCompletion::AppliedAutomaticControlNotConfirmed {
                candidate,
                ..
            }) => {
                assert_eq!(candidate.candidate(), config(50, 80));
            }
            other => panic!("expected automatic control not confirmed, got {other:?}"),
        }
        // Exactly one SET, and the value it verified stays exactly as
        // verified: this outcome must never look like a retry or a loss of
        // the already-proven write.
        assert_eq!(set_count(&fake), 1);
        assert_eq!(fake.configuration(sensor(3)), Some(config(50, 80)));
        assert_eq!(
            fake.journal()
                .iter()
                .filter(|command| command.command_id() == 0x0052)
                .count(),
            1
        );
    }

    // -- lock released on every return path --

    #[test]
    fn lock_is_released_after_every_distinct_apply_outcome_shape() {
        type Scenario = Box<dyn Fn(&RuntimeFixture) -> ApplyOutcome>;
        let scenarios: Vec<Scenario> = vec![
            Box::new(|fixture| {
                let mut fake = fake_with_apu(50, 80);
                seed_baseline(fixture, &fake);
                let mut host = FixtureHost::supported();
                let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
                apply_profile(
                    &mut ec,
                    &mut host,
                    fixture.root(),
                    &apu_profile(50, 80),
                    &policy(),
                    SampleEpoch::new(1),
                    || 1,
                )
            }),
            Box::new(|fixture| {
                let mut fake = fake_with_apu(85, 85);
                let mut host = FixtureHost::supported();
                let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
                apply_profile(
                    &mut ec,
                    &mut host,
                    fixture.root(),
                    &apu_profile(50, 80),
                    &policy(),
                    SampleEpoch::new(1),
                    never_read_clock,
                )
            }),
            Box::new(|fixture| {
                let mut fake = fake_with_apu(55, 85);
                seed_baseline(fixture, &fake);
                fake.queue_syscall_failure(SyscallFailure {
                    operation: SyscallOperation::Command,
                    raw_os_error: Some(5),
                });
                let mut host = FixtureHost::supported();
                let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
                apply_profile(
                    &mut ec,
                    &mut host,
                    fixture.root(),
                    &apu_profile(50, 80),
                    &policy(),
                    SampleEpoch::new(1),
                    || 1,
                )
            }),
        ];

        for scenario in scenarios {
            let fixture = RuntimeFixture::new();
            let _ = scenario(&fixture);
            assert!(
                !fixture.lock_file().exists(),
                "lock file left behind after {:?}",
                fixture.root()
            );
        }
    }

    // -- property test: rejected transactions never mutate fake state --

    #[test]
    fn generated_rejected_apply_transactions_never_mutate_fake_state() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |min: i32, max: i32| -> i32 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let span = u64::from(u32::try_from(max - min + 1).expect("positive fixture span"));
            min + i32::try_from(state % span).expect("span fits in i32")
        };

        for iteration in 0..256 {
            let fixture = RuntimeFixture::new();
            let mechanism = iteration % 4;
            let (apu_fan_off, apu_fan_max, profile_fan_off, profile_fan_max) = match mechanism {
                0 => {
                    // Inverted live endpoints.
                    let low = next(40, 90);
                    let high = next(low + 1, 95);
                    (high, low, 50, 80)
                }
                1 => {
                    // Disabled live sensor (fan_off == fan_max).
                    let shared = next(40, 90);
                    (shared, shared, 50, 80)
                }
                2 => {
                    // Live fan_max not below host warning (host warning is 96
                    // in `default_safety`).
                    (next(40, 90), next(96, 99), 50, 80)
                }
                _ => {
                    // Profile endpoints outside policy bounds
                    // (`direct_apu_profile_policy`'s fan_off bound is
                    // 40..=75).
                    (55, 85, next(1, 39), 80)
                }
            };

            let mut fake = fake_with_apu(apu_fan_off, apu_fan_max);
            let mut host = FixtureHost::supported();
            let before = fake.configuration(sensor(3));

            let mut ec = crate::ec::TransportThermalEc::new(&mut fake);
            let outcome = apply_profile(
                &mut ec,
                &mut host,
                fixture.root(),
                &apu_profile(profile_fan_off, profile_fan_max),
                &policy(),
                SampleEpoch::new(1),
                never_read_clock,
            );

            assert!(
                matches!(outcome, ApplyOutcome::Refused(_)),
                "iteration {iteration} (mechanism {mechanism}) unexpectedly accepted: {outcome:?}"
            );
            assert!(
                no_writes_recorded(&fake),
                "iteration {iteration} (mechanism {mechanism}) recorded a write"
            );
            assert_eq!(
                fake.configuration(sensor(3)),
                before,
                "iteration {iteration} (mechanism {mechanism}) mutated fake state"
            );
            assert!(!fixture.snapshot_file().exists());
        }
    }

    // -- error Display coverage --

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "exercising every refusal/ambiguity Display variant, several with golden text, is clearest in one function"
    )]
    fn refusal_and_ambiguity_errors_have_non_empty_display_messages() {
        let lock_error = ApplyRefusal::LockContended(LockError::Contended {
            holder_pid: Some(1),
        });
        assert!(!lock_error.to_string().is_empty());

        let identity_error = ProposeRefusal::IdentityUnreadable(IdentityError::Read {
            field: IdentityField::SysVendor,
            kind: ReadFailureKind::Missing,
        });
        assert!(!identity_error.to_string().is_empty());
        assert!(
            !ApplyRefusal::Evaluation(identity_error.clone())
                .to_string()
                .is_empty()
        );

        let live_read_error = ProposeRefusal::LiveReadFailed {
            sensor: sensor(3),
            error: EcError::Syscall(SyscallFailure {
                operation: SyscallOperation::Command,
                raw_os_error: None,
            }),
        };
        assert!(!live_read_error.to_string().is_empty());

        // `ThermalRefusal` has no public constructor other than
        // `validate_candidate` itself (Slice 2.3's unforgeability proof);
        // reuse it here exactly as `evaluate` does to obtain a genuine one.
        let mut telemetry_host = FixtureHost::supported();
        let telemetry = telemetry_host
            .read_telemetry(SampleEpoch::new(1))
            .expect("fixture telemetry samples cleanly");
        let thermal_refusal = validate_candidate(
            &SUPPORTED_PLATFORM.match_identity(&identity()),
            &Ok(telemetry),
            SampleEpoch::new(1),
            sensor(3),
            contradictory_config(),
            &apu_profile(50, 80),
            &policy(),
        )
        .expect_err("a contradictory live configuration is refused");
        let validation_refusal = ProposeRefusal::Validation(thermal_refusal);
        assert!(!validation_refusal.to_string().is_empty());

        let drift = ApplyRefusal::UnexpectedSensorDrift(vec![SensorDriftDetail {
            sensor: sensor(0),
            live: contradictory_config(),
            contradictions: safety_contradictions(contradictory_config().safety_thresholds()),
        }]);
        assert!(!drift.to_string().is_empty());
        assert_eq!(
            drift.to_string(),
            "refusing to capture a baseline containing an internally inconsistent sensor: \
             sensor 0: HostWarning 374 K is not strictly below HostHigh 374 K"
        );

        let baseline_unreadable =
            ApplyRefusal::BaselineUnreadable(SnapshotError::SnapshotNotRegularFile);
        assert!(!baseline_unreadable.to_string().is_empty());

        let baseline_capture_failed =
            ApplyRefusal::BaselineCaptureFailed(SnapshotError::Io(std::io::ErrorKind::Other));
        assert!(!baseline_capture_failed.to_string().is_empty());

        let set_rejected = ApplyRefusal::SetRejected {
            sensor: sensor(3),
            candidate: config(50, 80),
            failure: EcFailure {
                result: EcResult::Busy,
            },
        };
        assert!(!set_rejected.to_string().is_empty());

        for discrepancy in [
            ReadbackDiscrepancy::EndpointMismatch,
            ReadbackDiscrepancy::SafetyFieldDrift,
        ] {
            assert!(!discrepancy.to_string().is_empty());
        }

        let set_transport_failure = AmbiguousApply::SetTransportFailure {
            sensor: sensor(3),
            expected: config(50, 80),
            error: EcError::Syscall(SyscallFailure {
                operation: SyscallOperation::Command,
                raw_os_error: None,
            }),
        };
        assert!(!set_transport_failure.to_string().is_empty());

        let readback_failed = AmbiguousApply::ReadbackFailed {
            sensor: sensor(3),
            expected: config(50, 80),
            error: EcError::Syscall(SyscallFailure {
                operation: SyscallOperation::Command,
                raw_os_error: None,
            }),
        };
        assert!(!readback_failed.to_string().is_empty());

        let readback_verification_failed = AmbiguousApply::ReadbackVerificationFailed {
            sensor: sensor(3),
            expected: config(50, 80),
            observed: config(45, 79),
            discrepancies: vec![
                ReadbackDiscrepancy::EndpointMismatch,
                ReadbackDiscrepancy::SafetyFieldDrift,
            ],
        };
        assert!(!readback_verification_failed.to_string().is_empty());
        assert_eq!(
            readback_verification_failed.to_string(),
            "sensor 3: readback disagrees with the SET candidate (expected fan_off 323 K / \
             fan_max 353 K, observed fan_off 318 K / fan_max 352 K): \
             the observed fan endpoints do not match what was sent; \
             the six preserved safety fields drifted from the original configuration"
        );
    }
}
