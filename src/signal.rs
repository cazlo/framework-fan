//! Process-signal delivery and sleep-hook coordination adapters (Phase 4.5
//! Slice 4.5.3B).
//!
//! This module is the production delivery mechanism behind two `daemon`
//! seams that were, until this slice, deliberately unwired
//! (`NoSignalSource` never returned a signal, so the runtime's terminate/
//! reload/sleep lifecycle was reachable only through injected fakes):
//!
//! * [`SignalFlags`] + the `#[cfg(not(test))]` installer wire real
//!   `SIGTERM`/`SIGHUP`/`SIGUSR1`/`SIGUSR2` delivery into
//!   `daemon::SignalSource`. The recorded adapter decision
//!   (`docs/impl-log/phase-4.5-suspend-resume-viability.md` Slice 4.5.3):
//!   sleep notifications arrive as **`SIGUSR1` (entering sleep) /
//!   `SIGUSR2` (left sleep) from a sleep-ordered systemd hook** rather
//!   than from a local logind D-Bus client. A hand-written D-Bus client
//!   would need socket authentication, message marshaling, and
//!   `SCM_RIGHTS` file-descriptor passing (for the `Inhibit` fd) -- a
//!   large new unsafe/parsing surface for a zero-dependency codebase --
//!   while the signal adapter needs exactly one hand-declared libc
//!   symbol (`signal`) whose handler body is two atomic stores.
//! * [`QuiesceMarker`] is the userspace half of that hook's handshake,
//!   implementing `daemon::SleepInhibitor`: the daemon *clears* an
//!   owner-runtime-directory marker file while it is running (startup and
//!   resume), and *sets* it once quiescing completes, so the sleep hook
//!   can wait -- bounded -- for the marker before letting the system
//!   proceed into sleep. Unlike a real logind delay inhibitor this is
//!   cooperative: a dead or wedged daemon delays sleep only until the
//!   hook's timeout, never indefinitely, which is the correct failure
//!   direction for a diagnostic-phase daemon (sleep must always remain
//!   possible; an unquiesced daemon is exactly the pre-4.5 status quo).
//!
//! Everything behaviorally testable -- coalesced-flag draining, priority
//! order, marker-file semantics, error mapping -- is safe Rust below and
//! unit-tested; the unsafe surface is confined to the one `signal(2)`
//! declaration in the `#[cfg(not(test))]` installer, mirroring
//! `crate::ec::linux`'s syscall-boundary precedent.

use crate::daemon::{Signal, SleepInhibitor, SleepInhibitorError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// One pending/not-pending flag per handled signal. A signal handler may
/// only perform async-signal-safe work, so delivery is recorded as a
/// relaxed-free atomic store (`record_*`) and the daemon's poll loop
/// consumes flags with [`SignalFlags::drain`]. Repeated deliveries of the
/// same signal between polls coalesce into one pending flag, exactly like
/// the kernel's own non-realtime signal semantics.
pub struct SignalFlags {
    terminate: AtomicBool,
    reload: AtomicBool,
    sleep_entering: AtomicBool,
    sleep_left: AtomicBool,
}

impl SignalFlags {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            terminate: AtomicBool::new(false),
            reload: AtomicBool::new(false),
            sleep_entering: AtomicBool::new(false),
            sleep_left: AtomicBool::new(false),
        }
    }

    pub fn record_terminate(&self) {
        self.terminate.store(true, Ordering::SeqCst);
    }

    pub fn record_reload(&self) {
        self.reload.store(true, Ordering::SeqCst);
    }

    pub fn record_sleep_entering(&self) {
        self.sleep_entering.store(true, Ordering::SeqCst);
    }

    pub fn record_sleep_left(&self) {
        self.sleep_left.store(true, Ordering::SeqCst);
    }

    /// Consumes and returns the highest-priority pending signal, or `None`.
    ///
    /// Priority (when deliveries coalesced between polls): `Terminate`
    /// first -- an operator stop outranks everything; then `SleepEntering`
    /// before `SleepLeft`, so a suspend/resume cycle that completed
    /// entirely between two polls is still observed in order (quiesce,
    /// then resume on the next poll) rather than as a spurious
    /// `SleepLeft`; `ReloadConfig` last, because the runtime already
    /// defers reloads across a suspend and a reload during quiesce would
    /// otherwise be lost.
    pub fn drain(&self) -> Option<Signal> {
        if self.terminate.swap(false, Ordering::SeqCst) {
            return Some(Signal::Terminate);
        }
        if self.sleep_entering.swap(false, Ordering::SeqCst) {
            return Some(Signal::SleepEntering);
        }
        if self.sleep_left.swap(false, Ordering::SeqCst) {
            return Some(Signal::SleepLeft);
        }
        if self.reload.swap(false, Ordering::SeqCst) {
            return Some(Signal::ReloadConfig);
        }
        None
    }
}

impl Default for SignalFlags {
    fn default() -> Self {
        Self::new()
    }
}

/// The daemon-side half of the sleep hook's quiesce handshake (see the
/// module doc comment): a marker file named `framework-fand.quiesced` in
/// the caller-resolved runtime directory (the same directory
/// `crate::lock`/`crate::snapshot` already use). While the marker is
/// **absent** the daemon is running and the hook must wait (bounded)
/// before allowing sleep; the daemon **sets** it when quiescing completes
/// and **clears** it again at startup and on every resume.
pub struct QuiesceMarker {
    path: PathBuf,
}

/// The marker file's name inside the runtime directory, a sibling of
/// `crate::lock`'s `framework-fand.lock`.
pub const QUIESCE_MARKER_FILE_NAME: &str = "framework-fand.quiesced";

impl QuiesceMarker {
    /// A marker inside `runtime_dir`, which the caller has already
    /// resolved and validated (`crate::snapshot::resolve_runtime_dir`).
    #[must_use]
    pub fn in_runtime_dir(runtime_dir: &Path) -> Self {
        Self {
            path: runtime_dir.join(QUIESCE_MARKER_FILE_NAME),
        }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn clear(&self) -> io::Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

impl SleepInhibitor for QuiesceMarker {
    /// Clears the marker (also removing a stale one left by a crashed
    /// earlier run). A marker that cannot be cleared means the hook would
    /// see the daemon as already quiesced and let the system sleep past
    /// an active daemon -- the exact hazard this phase exists to remove --
    /// so the runtime fails closed instead.
    fn acquire(&mut self) -> Result<(), SleepInhibitorError> {
        self.clear().map_err(|error| SleepInhibitorError {
            detail: format!(
                "cannot clear the quiesce marker {}: {error}",
                self.path.display()
            ),
        })
    }

    /// Sets the marker so the waiting sleep hook proceeds. Best-effort by
    /// contract (`SleepInhibitor::release` is infallible): if the write
    /// fails the hook simply waits out its bounded timeout and the system
    /// still sleeps -- the daemon is already quiesced by this point, so
    /// nothing is unsafe about the slower path.
    fn release(&mut self) {
        let _ = std::fs::write(&self.path, b"quiesced\n");
    }
}

/// Real signal installation: one hand-declared libc symbol, x86-64 Linux
/// only (signal *numbers* are architecture-specific; these are the x86-64
/// values). `signal(2)` (glibc's BSD semantics: restarting, no handler
/// reset) is deliberately chosen over `sigaction(2)`: it avoids
/// hand-declaring glibc's `struct sigaction`/`sigset_t` layout entirely,
/// and the daemon needs neither `SA_RESETHAND` nor custom masks. The
/// handler bodies are single atomic stores -- async-signal-safe by
/// construction. `std::thread::sleep` retries `EINTR` internally, so a
/// signal arriving mid-sleep is observed at the next tick boundary (worst
/// case one interval, one second); the sleep hook's wait budget must
/// exceed that (see the recorded hook protocol in
/// `docs/impl-log/phase-4.5-suspend-resume-viability.md`).
#[cfg(all(not(test), target_os = "linux", target_arch = "x86_64"))]
pub mod install {
    use super::SignalFlags;
    use std::ffi::{c_int, c_void};

    const SIGHUP: c_int = 1;
    const SIGUSR1: c_int = 10;
    const SIGUSR2: c_int = 12;
    const SIGTERM: c_int = 15;

    /// The process-wide delivery flags the installed handlers store into.
    /// A `static` is required: a signal handler receives no closure state.
    static FLAGS: SignalFlags = SignalFlags::new();

    // SAFETY: This declaration exactly matches the Linux x86-64 glibc
    // `signal` interface. The handler passed below is an
    // `unsafe extern "C" fn(c_int)` whose body performs only atomic
    // stores.
    unsafe extern "C" {
        #[link_name = "signal"]
        fn libc_signal(signum: c_int, handler: unsafe extern "C" fn(c_int)) -> *mut c_void;
    }

    /// `SIG_ERR`, per the C definition `(void (*)(int))-1`.
    const SIG_ERR: *mut c_void = usize::MAX as *mut c_void;

    unsafe extern "C" fn on_signal(signum: c_int) {
        // Async-signal-safe: atomic stores only.
        match signum {
            SIGTERM => FLAGS.record_terminate(),
            SIGHUP => FLAGS.record_reload(),
            SIGUSR1 => FLAGS.record_sleep_entering(),
            SIGUSR2 => FLAGS.record_sleep_left(),
            _ => {}
        }
    }

    /// A `daemon::SignalSource` over the installed process-wide handlers.
    /// Constructed only by [`install_default_handlers`], so holding one is
    /// proof installation succeeded.
    pub struct InstalledSignalSource(());

    impl crate::daemon::SignalSource for InstalledSignalSource {
        fn poll(&mut self) -> Option<crate::daemon::Signal> {
            FLAGS.drain()
        }
    }

    /// Installs the four handlers. Any `SIG_ERR` is a structured error --
    /// the daemon fails closed at startup rather than running with a
    /// partially wired lifecycle (a missing `SIGUSR1` handler would mean
    /// default termination mid-suspend-preparation).
    ///
    /// # Errors
    ///
    /// Returns the failing signal's name and the OS error.
    pub fn install_default_handlers() -> Result<InstalledSignalSource, String> {
        for (signum, name) in [
            (SIGTERM, "SIGTERM"),
            (SIGHUP, "SIGHUP"),
            (SIGUSR1, "SIGUSR1"),
            (SIGUSR2, "SIGUSR2"),
        ] {
            // SAFETY: `signum` is a valid, catchable signal number and
            // `on_signal` remains installed for the process lifetime.
            let previous = unsafe { libc_signal(signum, on_signal) };
            if previous == SIG_ERR {
                return Err(format!(
                    "cannot install the {name} handler: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
        Ok(InstalledSignalSource(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicU64;

    // ---- SignalFlags ---------------------------------------------------

    #[test]
    fn drain_returns_none_when_nothing_is_pending() {
        let flags = SignalFlags::new();
        assert_eq!(flags.drain(), None);
        assert_eq!(SignalFlags::default().drain(), None);
    }

    #[test]
    fn each_recorded_signal_drains_once_then_clears() {
        let flags = SignalFlags::new();
        for (record, expected) in [
            (
                SignalFlags::record_terminate as fn(&SignalFlags),
                Signal::Terminate,
            ),
            (SignalFlags::record_reload, Signal::ReloadConfig),
            (SignalFlags::record_sleep_entering, Signal::SleepEntering),
            (SignalFlags::record_sleep_left, Signal::SleepLeft),
        ] {
            record(&flags);
            assert_eq!(flags.drain(), Some(expected));
            assert_eq!(flags.drain(), None);
        }
    }

    #[test]
    fn repeated_deliveries_between_polls_coalesce_into_one_pending_flag() {
        let flags = SignalFlags::new();
        flags.record_reload();
        flags.record_reload();
        assert_eq!(flags.drain(), Some(Signal::ReloadConfig));
        assert_eq!(flags.drain(), None);
    }

    #[test]
    fn coalesced_signals_drain_in_priority_order() {
        // All four pending at once: an operator stop outranks everything;
        // a suspend/resume cycle that completed between polls is observed
        // in order; a reload never jumps the lifecycle.
        let flags = SignalFlags::new();
        flags.record_reload();
        flags.record_sleep_left();
        flags.record_sleep_entering();
        flags.record_terminate();
        assert_eq!(flags.drain(), Some(Signal::Terminate));
        assert_eq!(flags.drain(), Some(Signal::SleepEntering));
        assert_eq!(flags.drain(), Some(Signal::SleepLeft));
        assert_eq!(flags.drain(), Some(Signal::ReloadConfig));
        assert_eq!(flags.drain(), None);
    }

    // ---- QuiesceMarker -------------------------------------------------

    static NEXT_MARKER_FIXTURE: AtomicU64 = AtomicU64::new(0);

    struct MarkerFixture(PathBuf);

    impl MarkerFixture {
        fn new() -> Self {
            let sequence = NEXT_MARKER_FIXTURE.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "framework-fan-signal-{}-{sequence}",
                std::process::id()
            ));
            std::fs::create_dir(&dir).expect("fixture directory");
            Self(dir)
        }
    }

    impl Drop for MarkerFixture {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn acquire_clears_a_stale_marker_and_succeeds_when_none_exists() {
        let fixture = MarkerFixture::new();
        let mut marker = QuiesceMarker::in_runtime_dir(&fixture.0);
        assert_eq!(
            marker.path(),
            fixture.0.join(QUIESCE_MARKER_FILE_NAME).as_path()
        );

        // No marker (fresh runtime directory): acquisition succeeds.
        assert_eq!(marker.acquire(), Ok(()));

        // A stale marker from a crashed earlier run is cleared.
        std::fs::write(marker.path(), b"stale").expect("stale marker");
        assert_eq!(marker.acquire(), Ok(()));
        assert!(!marker.path().exists());
    }

    #[test]
    fn release_sets_the_marker_and_a_following_acquire_clears_it() {
        let fixture = MarkerFixture::new();
        let mut marker = QuiesceMarker::in_runtime_dir(&fixture.0);
        marker.release();
        assert_eq!(
            std::fs::read(marker.path()).expect("marker set"),
            b"quiesced\n"
        );
        // The resume-time re-acquisition clears it again.
        assert_eq!(marker.acquire(), Ok(()));
        assert!(!marker.path().exists());
    }

    #[test]
    fn acquire_fails_closed_with_a_structured_detail_when_the_marker_cannot_be_cleared() {
        let fixture = MarkerFixture::new();
        // A marker that exists but sits in an unwritable directory cannot
        // be removed: the daemon must not run believing the hook will
        // wait for it.
        let mut marker = QuiesceMarker::in_runtime_dir(&fixture.0);
        std::fs::write(marker.path(), b"stale").expect("stale marker");
        std::fs::set_permissions(&fixture.0, std::fs::Permissions::from_mode(0o500))
            .expect("read-only directory");
        let error = marker.acquire().expect_err("clear must fail");
        assert!(error.detail.contains("cannot clear the quiesce marker"));
        assert!(error.detail.contains(QUIESCE_MARKER_FILE_NAME));
    }

    #[test]
    fn release_into_an_unwritable_directory_is_silently_best_effort() {
        let fixture = MarkerFixture::new();
        let mut marker = QuiesceMarker::in_runtime_dir(&fixture.0);
        std::fs::set_permissions(&fixture.0, std::fs::Permissions::from_mode(0o500))
            .expect("read-only directory");
        marker.release();
        assert!(!marker.path().exists());
    }
}
