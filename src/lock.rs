//! Process-local advisory EC mutation lock (design §21, §11 step 1).
//!
//! Design §21 requires "only one mutating process may operate at a time,"
//! with `framework-fand` (or a mutating `framework-fanctl` invocation) holding
//! an advisory runtime lock, while read-only status and trace operations run
//! concurrently without it. Design §11 step 1 requires a future apply/restore
//! transaction to acquire that lock before anything else -- before reading
//! live thermal state, capturing the boot-scoped original snapshot
//! ([`crate::snapshot`]), or sending any EC command.
//!
//! [`acquire_lock`] is the sole entry point and returns an RAII
//! [`LockGuard`]: `let _guard = lock::acquire_lock(runtime_dir)?;` is the
//! entire ordering primitive later slices (2.6 apply, 2.7 restore) need as
//! their first statement, composing directly ahead of
//! [`crate::snapshot::capture_original_snapshot`] and any live EC call
//! (both already take the identical, already-resolved `runtime_dir`).
//! [`crate::status`] never references this module at all -- read-only status
//! has no dependency on it, structurally rather than only by convention (see
//! `status_operations_succeed_while_the_mutation_lock_is_held` below, and
//! `grep -c 'crate::lock' src/status.rs` in the completion evidence).
//!
//! # Lock mechanism decision: `O_EXCL` create + PID + `/proc` staleness probe
//!
//! Two mechanisms were considered for the exclusivity primitive itself:
//!
//! 1. A real Linux `flock(2)` advisory lock, which the kernel automatically
//!    releases when the holding process dies (even on `SIGKILL`), with no
//!    stale-file window at all. `std` has no `flock` wrapper, so this would
//!    require a small, dedicated `unsafe`-confined module extending
//!    `AGENTS.md`'s "confine unsafe/FFI to the Linux transport boundary"
//!    policy to a second boundary, mirroring [`crate::ec::linux`]'s
//!    `Syscalls` trait/`SAFETY`-comment/injected-fake discipline for exactly
//!    one additional libc call.
//! 2. A pure-`std`, no-`unsafe` mechanism: create the lock file with
//!    `OpenOptions::create_new` (`O_CREAT|O_EXCL`, which fails atomically
//!    with `AlreadyExists` -- and never follows a symlink at that path --
//!    exactly when the destination already exists), write the holder's PID
//!    as decimal text, and treat a lock file whose recorded PID no longer has
//!    a `/proc/<pid>` entry as stale and safe to reclaim. `/proc/<pid>`
//!    existence is a plain filesystem read, not a signal to the holder, so it
//!    does not touch or affect the other process at all.
//!
//! **Decision: option 2 (pure `std`, no `unsafe`).** This project already
//! treats "prefer `std`, keep `unsafe` confined to exactly the EC transport
//! boundary" as a load-bearing, repeatedly-applied principle (`AGENTS.md`;
//! `host::SecureRoot`, `snapshot::open_confined_dir`, and `hwmon`'s discovery
//! logic all separately chose real-uid/real-owner comparisons over a
//! `geteuid()` FFI call for exactly this reason). A mutation lock is not the
//! EC transport `ec::linux` exists for, and extending the unsafe boundary to
//! a second, unrelated purpose for one call's worth of convenience was
//! judged not worth trading away that policy's simplicity and auditability,
//! especially when a fully deterministic, fixture-testable `std`-only
//! mechanism covers the same requirement. The accepted tradeoff, recorded
//! here rather than left implicit: unlike `flock`, this mechanism has no
//! kernel-enforced self-release, so a holder killed by `SIGKILL` (or any
//! signal it cannot catch) leaves a stale lock file behind until the next
//! acquisition attempt notices and reclaims it (this module's
//! `acquire_after_contention`); and in the astronomically unlikely event the
//! kernel reuses the dead holder's exact PID for a new, unrelated process
//! before that reclaim happens, this mechanism would misreport the lock as
//! still legitimately held. Every ordinary release path (normal return,
//! error return, panic unwind) is unaffected by this tradeoff, since
//! [`LockGuard`]'s own `Drop` removes the file directly in all three cases;
//! the tradeoff applies only to a holder that cannot run its own destructor
//! at all.
//!
//! # Directory reuse
//!
//! The lock file lives inside the exact same confined `$XDG_RUNTIME_DIR/framework-fan/`
//! directory [`crate::snapshot`] uses ([`snapshot::open_confined_dir`],
//! widened to `pub(crate)` for this reuse), alongside (never instead of)
//! `original-v1.json`: one runtime-root resolution/confinement
//! implementation, not two. The lock file itself is named [`LOCK_FILE_NAME`].

use std::error::Error;
use std::fmt;
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::{fs, process};

use crate::snapshot::{self, SnapshotError};

/// File name of the process-local mutation lock, inside the same confined
/// `framework-fan` runtime directory [`crate::snapshot`] uses.
pub const LOCK_FILE_NAME: &str = "lock";

/// The real `/proc` root [`acquire_lock`] probes to decide whether a
/// recorded lock holder is still alive. Kept as a named constant so the
/// production wrapper has exactly one place reading it; see
/// `acquire_lock_at` for the injectable, directly testable form.
const PROC_ROOT: &str = "/proc";

/// A structured, stable-category mutation-lock acquisition failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockError {
    /// The confined runtime lock directory could not be resolved or created;
    /// see [`crate::snapshot::SnapshotError`] for the exact reason.
    Directory(SnapshotError),
    /// An I/O failure occurred creating, writing, or reclaiming the lock
    /// file itself.
    Io(io::ErrorKind),
    /// Another process -- or this same process, re-entrantly -- already
    /// holds the mutation lock.
    Contended {
        /// The PID recorded in the lock file, when it was a genuine,
        /// readable, well-formed regular file at the moment of contention.
        /// `None` when the holder could not be determined (an unreclaimable
        /// non-regular entry, or a race where the file vanished mid-read).
        holder_pid: Option<u32>,
    },
}

impl fmt::Display for LockError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Directory(error) => write!(formatter, "cannot use the lock directory: {error}"),
            Self::Io(kind) => write!(formatter, "lock I/O failure: {kind:?}"),
            Self::Contended {
                holder_pid: Some(pid),
            } => write!(formatter, "the mutation lock is held by process {pid}"),
            Self::Contended { holder_pid: None } => {
                formatter.write_str("the mutation lock is held by another process")
            }
        }
    }
}

impl Error for LockError {}

/// RAII guard for one held process-local mutation lock.
///
/// The only way to obtain a [`LockGuard`] is [`acquire_lock`]; there is no
/// public constructor, so calling code cannot fabricate a "held" lock it
/// never actually acquired -- structurally, not just by convention:
///
/// ```compile_fail
/// use framework_fan::lock::LockGuard;
/// use std::path::PathBuf;
/// fn forge() -> LockGuard {
///     LockGuard { path: PathBuf::new() }
/// }
/// ```
///
/// Dropping the guard -- on normal return, an early `?` error return, or a
/// (non-aborting) panic unwind -- always releases the lock by removing the
/// lock file, using the same best-effort-cleanup discipline as
/// [`crate::snapshot::capture_original_snapshot`]'s temporary-file cleanup.
#[derive(Debug)]
pub struct LockGuard {
    path: PathBuf,
}

impl LockGuard {
    const fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Returns the exact path of the held lock file (diagnostics and tests).
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CreateError {
    AlreadyExists,
    Io(io::ErrorKind),
}

/// Attempts to atomically create the lock file with owner-only permissions
/// and this process's PID as its complete content.
///
/// Uses `O_CREAT|O_EXCL` (`OpenOptions::create_new`), which fails atomically
/// with `AlreadyExists` exactly when an entry -- including a symlink, never
/// followed -- already exists at `lock_path`, giving the same race-free
/// "create only if absent" semantics [`crate::snapshot::capture_original_snapshot`]
/// relies on for its own atomic install.
fn attempt_create(lock_path: &Path) -> Result<(), CreateError> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(lock_path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                CreateError::AlreadyExists
            } else {
                CreateError::Io(error.kind())
            }
        })?;

    let write_result = write!(file, "{}", process::id()).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = write_result {
        let _ = fs::remove_file(lock_path);
        return Err(CreateError::Io(error.kind()));
    }
    Ok(())
}

/// Reads the PID recorded in an existing lock file, refusing to trust
/// anything that is not itself a genuine regular file.
///
/// A symlink (or any other non-regular entry) at `lock_path` is never
/// dereferenced for its content: [`fs::symlink_metadata`] (`lstat`, never
/// following the final component) is checked first, so a pre-planted `lock`
/// symlink pointing at an attacker-chosen file can never have its target's
/// content trusted here. [`acquire_after_contention`]'s own removal
/// (`fs::remove_file`, i.e. `unlink`) never follows a symlink either, so
/// reclaiming such an entry only ever deletes the symlink itself, never its
/// target.
fn read_holder_pid(lock_path: &Path) -> Option<u32> {
    let metadata = fs::symlink_metadata(lock_path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    fs::read_to_string(lock_path)
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()
}

/// Checks whether `pid` still has a `/proc/<pid>` entry under `proc_root`.
///
/// This is the injectable half of stale-holder detection: [`acquire_lock`]
/// always calls [`acquire_lock_at`] with the real [`PROC_ROOT`], but every
/// stale/live/malformed lock-file permutation is exercised directly against
/// a fixture directory standing in for `/proc`, without depending on real
/// process timing or PID allocation for the interesting cases. The one
/// exception is deliberate: `a_second_acquisition_while_the_first_guard_is_held_is_rejected_with_our_own_pid`
/// exercises `acquire_lock` (the real `/proc`) directly, using this process's
/// own PID, which is always alive by construction -- a fully deterministic,
/// host-portable Linux fact, unlike hardware/DMI/hwmon data.
fn holder_is_alive(proc_root: &Path, pid: u32) -> bool {
    proc_root.join(pid.to_string()).is_dir()
}

/// Resolves an `AlreadyExists` contention outcome from [`attempt_create`]:
/// either the existing holder is confirmed alive (a hard rejection with its
/// PID, when determinable), or it is stale/unreadable and reclaimed by one
/// further creation attempt.
///
/// A stale lock is the expected steady-state signature of a holder that
/// crashed (or was killed) without running its own [`LockGuard::drop`] --
/// this pure-`O_EXCL`-plus-liveness-probe mechanism has no kernel-enforced
/// self-release the way a real `flock` would, so reclaiming here is what
/// keeps a crashed holder from wedging the lock forever (see the module doc
/// comment's mechanism-decision section for the accepted tradeoff). Exactly
/// one reclaim attempt is made; if it also loses (a non-regular entry that
/// [`fs::remove_file`] cannot remove, such as a stray directory, or a
/// genuinely fast concurrent recreation), contention is reported with
/// whatever holder PID can still be read, which may be `None`.
fn acquire_after_contention(lock_path: &Path, proc_root: &Path) -> Result<LockGuard, LockError> {
    let observed_pid = read_holder_pid(lock_path);
    if let Some(pid) = observed_pid {
        if holder_is_alive(proc_root, pid) {
            return Err(LockError::Contended {
                holder_pid: Some(pid),
            });
        }
    }
    reclaim_stale_lock(lock_path, observed_pid)
}

/// Returns a path in the same directory as `lock_path`, guaranteed unique to
/// this call: this process's PID plus a monotonically increasing per-process
/// counter, so no two calls -- even two racing reclaim attempts inside the
/// same test binary process, which shares one PID across many parallel
/// `#[test]` functions -- can ever collide on the same tomb name. The
/// leading `.` and `tomb-` infix, plus the `LOCK_FILE_NAME` stem, make a
/// tomb path structurally impossible to confuse with the lock file itself or
/// with [`crate::snapshot::SNAPSHOT_FILE_NAME`].
fn tomb_path_for(lock_path: &Path) -> PathBuf {
    static NEXT_TOMB: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let suffix = NEXT_TOMB.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    lock_path.with_file_name(format!(".{LOCK_FILE_NAME}.tomb-{}-{suffix}", process::id()))
}

/// Best-effort removes a reclaimed tomb, tolerating a stray directory tomb
/// (see [`reclaim_stale_lock`]'s directory case) the same way every other
/// cleanup path in this module and [`crate::snapshot`] tolerates a failed
/// removal: an orphaned tomb is harmless (never read by lock acquisition,
/// which only ever looks at [`LOCK_FILE_NAME`] itself) rather than something
/// the caller must block on or propagate an error for.
fn remove_tomb(tomb_path: &Path) {
    if fs::remove_file(tomb_path).is_err() {
        let _ = fs::remove_dir(tomb_path);
    }
}

/// Finishes a reclaim by attempting exactly one fresh [`attempt_create`] at
/// `lock_path`, mapping the result the same way every acquisition path in
/// this module does. Shared by both of [`reclaim_stale_lock`]'s branches so
/// the `AlreadyExists` outcome -- reached only via real inter-process racing
/// in production -- has one deterministic, directly unit-testable seam (see
/// `finish_reclaim_attempt_reports_contention_when_something_else_already_holds_the_path`)
/// instead of needing real concurrency to exercise from either caller.
fn finish_reclaim_attempt(lock_path: &Path) -> Result<LockGuard, LockError> {
    match attempt_create(lock_path) {
        Ok(()) => Ok(LockGuard::new(lock_path.to_path_buf())),
        Err(CreateError::Io(kind)) => Err(LockError::Io(kind)),
        Err(CreateError::AlreadyExists) => Err(LockError::Contended {
            holder_pid: read_holder_pid(lock_path),
        }),
    }
}

/// Atomically reclaims a stale lock file and installs this process's own
/// fresh lock in its place, with at most one process ever winning.
///
/// # At-most-one-winner argument
///
/// The reclaim is a `fs::rename(lock_path, tomb_path)` to a name unique to
/// this call ([`tomb_path_for`]), never a `remove_file`. `rename(2)` is a
/// single atomic kernel operation with respect to its source: of any number
/// of processes concurrently calling `rename` with the *same* source path
/// (each to its own distinct destination), the kernel serializes them so
/// that exactly one finds an entry there to move, and every other racer's
/// call fails with [`io::ErrorKind::NotFound`] because, by the time it runs,
/// nothing remains at the source path. This closes the review finding's
/// literal failure mode -- two racers independently unlinking (and thereby
/// destroying) whatever the *other* just created -- for the case where both
/// racers' `rename` calls race directly against the one still-stale entry.
///
/// That guarantee alone is not sufficient for the finding's full scenario,
/// in which a slower racer B is delayed long enough that A has already
/// *finished* reclaiming (rename *and* recreate) before B's own `rename`
/// call runs: `rename` does not know or care whether the entry currently at
/// `lock_path` is A's fresh, live lock or the original stale one, so B's
/// `rename` would still succeed against A's entry. To close that window
/// too, every winner of the `rename` (including a delayed B) re-reads the
/// PID recorded in what it just moved into its own tomb and compares it
/// against `expected_stale_pid` -- the PID this specific reclaim decision
/// was based on, captured by the caller *before* the race. A mismatch means
/// the entry that got moved was not the one this call decided was stale (a
/// concurrent reclaimer must have already won and recreated in between);
/// such a call refuses to call [`attempt_create`] at all and reports
/// contention with the mismatched entry's own PID instead of ever minting a
/// second [`LockGuard`]. Only a verified match -- content unchanged since
/// the caller's own staleness read -- proceeds to [`finish_reclaim_attempt`].
///
/// A racer that loses the initial `rename` outright (`NotFound`) never
/// retries the reclaim (no second `remove_file`/`rename`): it makes exactly
/// one further [`finish_reclaim_attempt`] call, which either finds the path
/// free (the winner has not yet recreated it) or reports contention with
/// whatever the winner installed.
///
/// # Residual risk (documented, not eliminated)
///
/// A verified-match winner that reclaimed the *wrong* (mismatched, live)
/// entry destroys it: the tomb is discarded via [`remove_tomb`], not
/// restored, since a best-effort restore would itself need a further
/// `rename` against a destination that may have changed yet again by then,
/// trading one narrow window for another rather than closing it. This
/// requires a racer to be scheduled out for the *entire* duration of another
/// process's `rename` + `open` + `write` + `sync_all` + `close` sequence --
/// meaningfully wider than the single-syscall race the mismatch check
/// otherwise closes, but still narrow, and of the same accepted,
/// low-probability character as this module's already-documented PID-reuse
/// window (see the module doc comment's "Lock mechanism decision" section).
/// Neither window is silently unhandled: both are recorded here and in the
/// module doc.
fn reclaim_stale_lock(
    lock_path: &Path,
    expected_stale_pid: Option<u32>,
) -> Result<LockGuard, LockError> {
    let tomb_path = tomb_path_for(lock_path);
    match fs::rename(lock_path, &tomb_path) {
        Ok(()) => {
            let tomb_pid = read_holder_pid(&tomb_path);
            let result = if tomb_pid == expected_stale_pid {
                finish_reclaim_attempt(lock_path)
            } else {
                Err(LockError::Contended {
                    holder_pid: tomb_pid,
                })
            };
            remove_tomb(&tomb_path);
            result
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => finish_reclaim_attempt(lock_path),
        Err(error) => Err(LockError::Io(error.kind())),
    }
}

/// The injectable half of [`acquire_lock`]: takes an explicit `/proc`-style
/// root so every stale/live/malformed lock-holder permutation is directly
/// and deterministically unit-testable against a fixture tree instead of
/// real process state.
///
/// # Errors
///
/// See [`acquire_lock`].
fn acquire_lock_at(runtime_dir: &Path, proc_root: &Path) -> Result<LockGuard, LockError> {
    let dir = snapshot::open_confined_dir(runtime_dir, true).map_err(LockError::Directory)?;
    let lock_path = dir.path.join(LOCK_FILE_NAME);
    match attempt_create(&lock_path) {
        Ok(()) => Ok(LockGuard::new(lock_path)),
        Err(CreateError::Io(kind)) => Err(LockError::Io(kind)),
        Err(CreateError::AlreadyExists) => acquire_after_contention(&lock_path, proc_root),
    }
}

/// Acquires the process-local advisory EC mutation lock inside the same
/// confined `framework-fan` runtime directory [`crate::snapshot`] uses
/// (design §21: "only one mutating process may operate at a time").
///
/// This is the ordering primitive design §11 step 1 requires: a future
/// apply/restore transaction (Slice 2.6/2.7) calls this as its very first
/// step, before reading live thermal state, capturing the boot-scoped
/// baseline snapshot, or sending any EC command --
/// `let _guard = lock::acquire_lock(runtime_dir)?;` composes directly ahead
/// of [`crate::snapshot::capture_original_snapshot`] and any live EC call,
/// both of which take the identical already-resolved `runtime_dir`.
/// Read-only status and trace operations ([`crate::status`]) never call this
/// function at all and have no dependency on this module whatsoever (design
/// §21: "read-only status and trace operations may run concurrently").
///
/// # Errors
///
/// Returns [`LockError::Directory`] for the same runtime-directory failures
/// [`crate::snapshot::capture_original_snapshot`] can return,
/// [`LockError::Io`] for any other lock-file I/O failure, and
/// [`LockError::Contended`] when another process (or this one, re-entrantly)
/// already holds the lock.
pub fn acquire_lock(runtime_dir: &Path) -> Result<LockGuard, LockError> {
    acquire_lock_at(runtime_dir, Path::new(PROC_ROOT))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ec::TransportThermalReadEc;
    use crate::ec::fake::FakeEcTransport;
    use crate::ec::protocol::{ThermalConfig, ThermalSafetyThresholds};
    use crate::platform::{EcVersion, PlatformIdentity, SUPPORTED_PLATFORM};
    use crate::status::{self, StatusHost, StatusHostError, StatusOutcome, StatusTelemetry};
    use crate::telemetry::Rpm;
    use crate::thermal::{Kelvin, MilliCelsius, SensorIndex};
    use std::os::unix::fs::symlink;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::panic::{self, AssertUnwindSafe};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

    struct RuntimeFixture(PathBuf);

    impl RuntimeFixture {
        fn new() -> Self {
            let sequence = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("framework-fan-lock-{}-{sequence}", process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn root(&self) -> &Path {
            &self.0
        }

        fn snapshot_dir(&self) -> PathBuf {
            self.0.join(snapshot::SNAPSHOT_DIR_NAME)
        }

        fn lock_file(&self) -> PathBuf {
            self.snapshot_dir().join(LOCK_FILE_NAME)
        }
    }

    impl Drop for RuntimeFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct ProcFixture(PathBuf);

    impl ProcFixture {
        fn new() -> Self {
            let sequence = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "framework-fan-lock-proc-{}-{sequence}",
                process::id()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn root(&self) -> &Path {
            &self.0
        }

        fn mark_alive(&self, pid: u32) {
            fs::create_dir(self.0.join(pid.to_string())).unwrap();
        }
    }

    impl Drop for ProcFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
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

    fn thermal_config(seed: u32) -> ThermalConfig {
        ThermalConfig::new(
            ThermalSafetyThresholds::new(
                [
                    Kelvin::new(343 + seed),
                    Kelvin::new(353 + seed),
                    Kelvin::new(363 + seed),
                ],
                [
                    Kelvin::new(338 + seed),
                    Kelvin::new(348 + seed),
                    Kelvin::new(358 + seed),
                ],
            )
            .unwrap(),
            Kelvin::new(313 + seed),
            Kelvin::new(323 + seed),
        )
        .unwrap()
    }

    fn sensors() -> [ThermalConfig; 4] {
        [
            thermal_config(0),
            thermal_config(1),
            thermal_config(2),
            thermal_config(3),
        ]
    }

    #[test]
    fn acquire_lock_creates_an_owner_only_lock_file_recording_our_pid() {
        let fixture = RuntimeFixture::new();
        let guard = acquire_lock(fixture.root()).unwrap();
        assert_eq!(guard.path(), fixture.lock_file());

        let metadata = fs::metadata(fixture.lock_file()).unwrap();
        assert!(metadata.is_file());
        assert_eq!(metadata.mode() & 0o777, 0o600);

        let contents = fs::read_to_string(fixture.lock_file()).unwrap();
        assert_eq!(contents, process::id().to_string());
    }

    #[test]
    fn dropping_the_guard_releases_the_lock() {
        let fixture = RuntimeFixture::new();
        let guard = acquire_lock(fixture.root()).unwrap();
        assert!(fixture.lock_file().exists());

        drop(guard);
        assert!(!fixture.lock_file().exists());

        // A fresh acquisition succeeds immediately after release.
        let _second = acquire_lock(fixture.root()).unwrap();
    }

    #[test]
    fn a_second_acquisition_while_the_first_guard_is_held_is_rejected_with_our_own_pid() {
        let fixture = RuntimeFixture::new();
        let _first = acquire_lock(fixture.root()).unwrap();

        let error = acquire_lock(fixture.root()).unwrap_err();
        assert_eq!(
            error,
            LockError::Contended {
                holder_pid: Some(process::id())
            }
        );
        // The first guard's lock file is untouched by the failed attempt.
        assert!(fixture.lock_file().exists());
    }

    fn hold_and_return_ok(dir: &Path) -> Result<(), LockError> {
        let _guard = acquire_lock(dir)?;
        Ok(())
    }

    #[test]
    fn guard_is_released_on_normal_return_from_a_scope() {
        let fixture = RuntimeFixture::new();
        hold_and_return_ok(fixture.root()).unwrap();
        assert!(!fixture.lock_file().exists());
    }

    fn hold_and_fail(dir: &Path) -> Result<(), &'static str> {
        let _guard = acquire_lock(dir).map_err(|_| "lock")?;
        Err("later failure")
    }

    #[test]
    fn guard_is_released_on_an_early_error_return() {
        let fixture = RuntimeFixture::new();
        assert_eq!(hold_and_fail(fixture.root()), Err("later failure"));
        assert!(!fixture.lock_file().exists());
    }

    #[test]
    fn guard_is_released_on_panic_unwind() {
        let fixture = RuntimeFixture::new();
        let root = fixture.root().to_path_buf();
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            let _guard = acquire_lock(&root).unwrap();
            panic!("simulated failure while holding the lock");
        }));
        assert!(result.is_err());
        assert!(!fixture.lock_file().exists());

        // A fresh acquisition succeeds immediately after the panicking scope
        // unwound, proving `Drop` genuinely ran during unwind rather than
        // being skipped.
        let _next = acquire_lock(fixture.root()).unwrap();
    }

    #[test]
    fn acquire_lock_rejects_a_non_absolute_runtime_directory() {
        let error = acquire_lock(Path::new("relative")).unwrap_err();
        assert_eq!(
            error,
            LockError::Directory(SnapshotError::RuntimeDirNotAbsolute(PathBuf::from(
                "relative"
            )))
        );
    }

    #[test]
    fn acquire_lock_surfaces_directory_permission_failures() {
        let fixture = RuntimeFixture::new();
        fs::set_permissions(fixture.root(), fs::Permissions::from_mode(0o000)).unwrap();
        let error = acquire_lock(fixture.root());
        fs::set_permissions(fixture.root(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(
            error.unwrap_err(),
            LockError::Directory(SnapshotError::RuntimeDirUnusable(_))
        ));
    }

    enum Setup {
        DeadPidContent(u32),
        LivePidContent(u32),
        MalformedContent(&'static str),
        EmptyContent,
        DanglingSymlink,
        SymlinkToLiveLookingContent(u32),
        StrayDirectory,
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one table test covering every existing lock-file shape, matching \
                  snapshot::tests::decode_rejects_every_malformed_shape_in_one_table's \
                  precedent for a single exhaustive table over many short, focused cases"
    )]
    fn acquire_lock_at_resolves_every_existing_lock_file_shape() {
        struct Case {
            name: &'static str,
            setup: Setup,
            expected: Result<(), Option<u32>>,
        }

        let cases = [
            Case {
                name: "a dead holder's pid content is reclaimed",
                setup: Setup::DeadPidContent(999_999),
                expected: Ok(()),
            },
            Case {
                name: "a live holder's pid content is rejected with its pid",
                setup: Setup::LivePidContent(4_242),
                expected: Err(Some(4_242)),
            },
            Case {
                name: "malformed content is reclaimed",
                setup: Setup::MalformedContent("not-a-pid"),
                expected: Ok(()),
            },
            Case {
                name: "empty content is reclaimed",
                setup: Setup::EmptyContent,
                expected: Ok(()),
            },
            Case {
                name: "a dangling symlink is reclaimed without ever being dereferenced",
                setup: Setup::DanglingSymlink,
                expected: Ok(()),
            },
            Case {
                name: "a symlink to live-looking content is reclaimed, never dereferenced",
                setup: Setup::SymlinkToLiveLookingContent(4_242),
                expected: Ok(()),
            },
            Case {
                name: "a stray directory at the lock path is reclaimed via rename, never merged \
                       into, and leaves no leftover tomb",
                setup: Setup::StrayDirectory,
                expected: Ok(()),
            },
        ];

        for case in cases {
            let fixture = RuntimeFixture::new();
            let proc_fixture = ProcFixture::new();
            let dir = fixture.snapshot_dir();
            fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
            let lock_path = dir.join(LOCK_FILE_NAME);

            match case.setup {
                Setup::DeadPidContent(pid) => {
                    fs::write(&lock_path, pid.to_string()).unwrap();
                }
                Setup::LivePidContent(pid) => {
                    proc_fixture.mark_alive(pid);
                    fs::write(&lock_path, pid.to_string()).unwrap();
                }
                Setup::MalformedContent(text) => {
                    fs::write(&lock_path, text).unwrap();
                }
                Setup::EmptyContent => {
                    fs::write(&lock_path, "").unwrap();
                }
                Setup::DanglingSymlink => {
                    symlink(dir.join("nowhere"), &lock_path).unwrap();
                }
                Setup::SymlinkToLiveLookingContent(pid) => {
                    proc_fixture.mark_alive(pid);
                    let target = dir.join("target-content");
                    fs::write(&target, pid.to_string()).unwrap();
                    symlink(&target, &lock_path).unwrap();
                }
                Setup::StrayDirectory => {
                    fs::create_dir(&lock_path).unwrap();
                }
            }

            let result = acquire_lock_at(fixture.root(), proc_fixture.root());
            match case.expected {
                Ok(()) => {
                    let guard = result.unwrap_or_else(|error| {
                        panic!("case '{}': expected reclamation, got {error:?}", case.name)
                    });
                    assert_eq!(guard.path(), &lock_path, "case '{}'", case.name);
                    let metadata = fs::symlink_metadata(&lock_path).unwrap();
                    assert!(
                        metadata.is_file(),
                        "case '{}': reclaimed entry must be a regular file",
                        case.name
                    );
                    assert_eq!(metadata.mode() & 0o777, 0o600, "case '{}'", case.name);
                    let contents = fs::read_to_string(&lock_path).unwrap();
                    assert_eq!(contents, process::id().to_string(), "case '{}'", case.name);
                    // No leftover tomb after a successful reclaim (a tomb
                    // name always contains "tomb-"; the `SymlinkToLiveLookingContent`
                    // case's own, unrelated `target-content` fixture file is
                    // not a tomb and is deliberately left alone).
                    let leftover_tombs: Vec<_> = fs::read_dir(&dir)
                        .unwrap()
                        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                        .filter(|name| name.contains("tomb-"))
                        .collect();
                    assert!(
                        leftover_tombs.is_empty(),
                        "case '{}': no leftover tomb after a successful reclaim, found {leftover_tombs:?}",
                        case.name
                    );
                }
                Err(expected_holder) => {
                    let error = result.unwrap_err();
                    assert_eq!(
                        error,
                        LockError::Contended {
                            holder_pid: expected_holder
                        },
                        "case '{}'",
                        case.name
                    );
                }
            }
        }
    }

    #[test]
    fn reclaim_after_a_concurrent_reclaimer_already_won_never_mints_a_second_guard() {
        let fixture = RuntimeFixture::new();
        let dir = fixture.snapshot_dir();
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let lock_path = dir.join(LOCK_FILE_NAME);
        let dead_pid = 999_999;
        fs::write(&lock_path, dead_pid.to_string()).unwrap();

        // "Process A" and "process B" both independently read the SAME
        // stale holder pid before either one mutates anything -- the exact
        // adversarial interleaving the review finding describes ("A unlinks
        // the stale file and create_new's its own lock; B then unlinks A's
        // fresh lock and create_new's its own"). `expected_stale_pid`
        // captures each racer's own prior, now-outdated observation.
        let observed = Some(dead_pid);

        // A completes its full reclaim first.
        let guard_a = reclaim_stale_lock(&lock_path, observed).expect("A reclaims the stale lock");
        assert_eq!(guard_a.path(), &lock_path);

        // B now performs its own reclaim attempt, unaware that A has
        // already replaced the entry with a live, fresh lock of its own.
        let result_b = reclaim_stale_lock(&lock_path, observed);

        // At most one of A/B may ever hold a live guard: B must be
        // rejected -- never a second, silent unlink of a live lock that
        // mints a second guard. The rejection specifically names A's own
        // (live) pid as the holder, proving B's rejection came from
        // recognizing it moved a *mismatched* entry, not an unrelated error.
        assert_eq!(
            result_b.unwrap_err(),
            LockError::Contended {
                holder_pid: Some(process::id())
            },
            "B must be rejected because the entry it reclaimed no longer matched its own \
             staleness decision"
        );
        // B never obtains an `Ok(LockGuard)`: only `guard_a` exists as a
        // live Rust value anywhere in this test, proving the core invariant.
        // (B's rename did destroy A's on-disk file in this fully-delayed
        // scenario -- the documented residual risk in `reclaim_stale_lock`'s
        // doc comment -- but that is a narrower, separately accepted
        // tradeoff from "two live guards," which never happens here.)
        drop(guard_a);
    }

    #[test]
    fn reclaim_refuses_to_mint_a_guard_when_the_reclaimed_entry_no_longer_matches_the_staleness_decision()
     {
        let fixture = RuntimeFixture::new();
        let dir = fixture.snapshot_dir();
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let lock_path = dir.join(LOCK_FILE_NAME);
        // The entry currently at `lock_path` is not the one this reclaim
        // decision was based on -- simulating a concurrent reclaimer having
        // already installed its own fresh, live lock in the window between
        // the caller's staleness read and this call.
        fs::write(&lock_path, "555555").unwrap();

        let result = reclaim_stale_lock(&lock_path, Some(999_999));
        assert_eq!(
            result.unwrap_err(),
            LockError::Contended {
                holder_pid: Some(555_555)
            }
        );
        // The mismatched entry was moved away and discarded (see the
        // residual-risk note in `reclaim_stale_lock`'s doc comment), not
        // left in place and not merged with a fresh lock; nothing is left
        // behind in the directory.
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(
            names.is_empty(),
            "no leftover tomb after a discarded mismatch: {names:?}"
        );
    }

    #[test]
    fn reclaim_after_losing_the_rename_race_outright_still_succeeds_when_the_path_is_free() {
        let fixture = RuntimeFixture::new();
        let dir = fixture.snapshot_dir();
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        // Never created: the `rename` source is absent, so `reclaim_stale_lock`
        // loses the initial race outright (`NotFound`) rather than winning it.
        let lock_path = dir.join(LOCK_FILE_NAME);

        let guard = reclaim_stale_lock(&lock_path, Some(999_999))
            .expect("losing the rename race outright still succeeds when the path is free");
        assert_eq!(guard.path(), &lock_path);
        let contents = fs::read_to_string(&lock_path).unwrap();
        assert_eq!(contents, process::id().to_string());
    }

    #[test]
    fn finish_reclaim_attempt_reports_contention_when_something_else_already_holds_the_path() {
        let fixture = RuntimeFixture::new();
        let dir = fixture.snapshot_dir();
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let lock_path = dir.join(LOCK_FILE_NAME);
        fs::write(&lock_path, "4242").unwrap();

        // This is the exact outcome a rename-race loser reaches when its one
        // permitted retry finds the winner has already recreated the lock --
        // deterministic and directly testable here without real concurrency,
        // since both of `reclaim_stale_lock`'s branches share this function.
        let result = finish_reclaim_attempt(&lock_path);
        assert_eq!(
            result.unwrap_err(),
            LockError::Contended {
                holder_pid: Some(4_242)
            }
        );
    }

    #[test]
    fn reclaim_reports_io_failure_when_the_rename_itself_cannot_be_performed() {
        let fixture = RuntimeFixture::new();
        let dir = fixture.snapshot_dir();
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let lock_path = dir.join(LOCK_FILE_NAME);
        fs::write(&lock_path, "999999").unwrap();

        // No write permission on the containing directory: `rename` (which
        // must unlink the source dirent) fails for a reason other than
        // `NotFound`.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
        let result = reclaim_stale_lock(&lock_path, Some(999_999));
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();

        assert!(matches!(result.unwrap_err(), LockError::Io(_)));
    }

    #[test]
    fn lock_can_be_acquired_and_then_the_boot_scoped_snapshot_captured_in_the_same_directory() {
        let fixture = RuntimeFixture::new();
        let guard = acquire_lock(fixture.root()).unwrap();

        let fingerprint = SUPPORTED_PLATFORM.match_identity(&identity()).unwrap();
        let outcome =
            snapshot::capture_original_snapshot(fixture.root(), &fingerprint, sensors(), || 1)
                .unwrap();
        assert!(matches!(outcome, snapshot::CaptureOutcome::Created(_)));

        let mut names: Vec<_> = fs::read_dir(fixture.snapshot_dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                LOCK_FILE_NAME.to_owned(),
                snapshot::SNAPSHOT_FILE_NAME.to_owned()
            ]
        );

        drop(guard);
        let names_after: Vec<_> = fs::read_dir(fixture.snapshot_dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names_after, [snapshot::SNAPSHOT_FILE_NAME.to_owned()]);
    }

    struct FakeStatusHost;

    impl StatusHost for FakeStatusHost {
        fn read_identity(&mut self) -> Result<PlatformIdentity, StatusHostError> {
            Ok(identity())
        }

        fn read_telemetry(&mut self) -> Result<StatusTelemetry, StatusHostError> {
            Ok(StatusTelemetry::new(
                "hwmon-lock-test".into(),
                [
                    MilliCelsius::new(40_000).unwrap(),
                    MilliCelsius::new(46_000).unwrap(),
                    MilliCelsius::new(0).unwrap(),
                    MilliCelsius::new(70_000).unwrap(),
                ],
                Rpm::new(3_000),
                Rpm::new(4_000),
            ))
        }
    }

    #[test]
    fn status_operations_succeed_while_the_mutation_lock_is_held() {
        let fixture = RuntimeFixture::new();
        let _guard = acquire_lock(fixture.root()).unwrap();

        let mut host = FakeStatusHost;
        let mut fake = FakeEcTransport::try_new(
            (0..4).map(|index| (SensorIndex::new(index).unwrap(), thermal_config(index))),
        )
        .unwrap();

        let report =
            status::inspect_status(&mut host, || Ok(TransportThermalReadEc::new(&mut fake)));
        assert_eq!(report.outcome(), StatusOutcome::Supported);
    }

    #[test]
    fn lock_errors_have_stable_display_messages() {
        assert_eq!(
            LockError::Directory(SnapshotError::RuntimeDirNotSet).to_string(),
            "cannot use the lock directory: XDG_RUNTIME_DIR is not set"
        );
        assert_eq!(
            LockError::Io(io::ErrorKind::PermissionDenied).to_string(),
            "lock I/O failure: PermissionDenied"
        );
        assert_eq!(
            LockError::Contended {
                holder_pid: Some(4_242)
            }
            .to_string(),
            "the mutation lock is held by process 4242"
        );
        assert_eq!(
            LockError::Contended { holder_pid: None }.to_string(),
            "the mutation lock is held by another process"
        );
    }
}
