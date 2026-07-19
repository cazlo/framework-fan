//! Boot-scoped original-configuration snapshot (design doc §12/§24).
//!
//! On the first mutating operation in a boot, [`capture_original_snapshot`]
//! atomically records the complete platform fingerprint and every live
//! sensor's exact raw thermal fields under
//! `$XDG_RUNTIME_DIR/framework-fan/original-v1.json`. Because
//! `XDG_RUNTIME_DIR` is cleared at reboot, the file's mere existence within a
//! boot is the "already captured this boot" signal: a pre-existing snapshot
//! (valid or not) is never overwritten -- the first mutating operation always
//! wins. [`load_original_snapshot`] performs the strict inverse: decode a
//! previously captured snapshot for restoration, refusing anything malformed,
//! truncated, oversized, wrong-owner/mode, or schema-unsupported.
//! [`OriginalSnapshot::require_matching_fingerprint`] performs the final
//! design §12/§24 safety gate restoration needs: a captured snapshot whose
//! fingerprint no longer matches the live platform must never be restored.
//! This module has no dependency on [`crate::ec::transport`] or any live EC
//! handle at all (only the pure wire codec in [`crate::ec::protocol`]), so
//! "prevents restore and never emits SET" holds structurally here, not only
//! by convention: there is no EC handle in scope through which a SET command
//! could ever be issued from this code.
//!
//! # Snapshots are not configuration input
//!
//! A snapshot cannot be mistaken for a `framework-fanctl` TOML configuration
//! file ([`crate::config`]): it is JSON, not TOML; it lives under the
//! ephemeral, owner-only, kernel/session-managed `XDG_RUNTIME_DIR`, never
//! under a user-authored `--config` path; every snapshot's own top-level
//! `"kind"` field carries the literal marker [`SNAPSHOT_KIND`], which no
//! configuration document contains; and its key vocabulary (`schema_version`,
//! `platform`, `sensors`, raw `*_kelvin` wire values) shares no field name
//! with configuration's schema (`version`, `baseline_profile`, `profiles`,
//! Celsius policy values). A snapshot is a machine-generated capture of
//! already-validated live EC state; a configuration file is user-authored
//! policy input that is validated, never trusted as already-safe.

use std::error::Error;
use std::fmt;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::ec::protocol::{ProtocolError, ThermalConfig, ThermalSafetyThresholds};
use crate::platform::{EcVersion, FingerprintMismatch, PlatformFingerprint, PlatformIdentity};
use crate::status::{push_json_string, push_kelvin_array};
use crate::thermal::Kelvin;

/// Directory name under `XDG_RUNTIME_DIR` holding the boot-scoped snapshot.
pub const SNAPSHOT_DIR_NAME: &str = "framework-fan";

/// File name of the boot-scoped original-configuration snapshot.
pub const SNAPSHOT_FILE_NAME: &str = "original-v1.json";

/// The only schema version this program currently produces or accepts.
pub const SCHEMA_VERSION: u32 = 1;

/// Literal top-level `"kind"` marker distinguishing a snapshot from any other
/// JSON document, including a hypothetical future JSON configuration.
const SNAPSHOT_KIND: &str = "framework-fan-original-snapshot";

/// Maximum accepted snapshot file size in bytes.
///
/// A real snapshot (ten platform fields plus four sensors' raw Kelvin
/// fields) encodes to roughly 900-1,200 bytes today. 16 KiB gives over an
/// order of magnitude of headroom for future fields while still bounding the
/// memory and parse cost of a file this program never itself makes larger
/// than that, and rejecting anything bigger before a decode attempt is a
/// cheap, cheap-to-explain defense against a truncated, corrupted, or
/// adversarially inflated file.
pub const MAX_SNAPSHOT_BYTES: u64 = 16 * 1024;

const SENSOR_COUNT: usize = 4;

/// Resolves and validates a raw `XDG_RUNTIME_DIR` value.
///
/// This is the pure, injectable half of the production environment lookup:
/// [`default_runtime_dir`] simply forwards the real environment variable
/// here. Kept separate so environment-shape rejections (absent, non-absolute)
/// are directly and deterministically testable without touching the real
/// process environment.
///
/// # Errors
///
/// Returns [`SnapshotError::RuntimeDirNotSet`] when `value` is `None`, or
/// [`SnapshotError::RuntimeDirNotAbsolute`] when it is not an absolute path.
pub fn resolve_runtime_dir(value: Option<&str>) -> Result<PathBuf, SnapshotError> {
    let value = value.ok_or(SnapshotError::RuntimeDirNotSet)?;
    let path = PathBuf::from(value);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(SnapshotError::RuntimeDirNotAbsolute(path))
    }
}

/// Resolves the real `XDG_RUNTIME_DIR` environment variable.
///
/// This constructor is absent from unit-test builds so ordinary tests cannot
/// accidentally resolve or depend on the real process environment; see
/// [`resolve_runtime_dir`] for the tested, injectable validation logic.
///
/// # Errors
///
/// Returns the same errors as [`resolve_runtime_dir`].
#[cfg(not(test))]
pub fn default_runtime_dir() -> Result<PathBuf, SnapshotError> {
    resolve_runtime_dir(std::env::var("XDG_RUNTIME_DIR").ok().as_deref())
}

/// A structured, stable-category snapshot capture, load, or decode failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    /// `XDG_RUNTIME_DIR` was not set.
    RuntimeDirNotSet,
    /// `XDG_RUNTIME_DIR` was not an absolute path.
    RuntimeDirNotAbsolute(PathBuf),
    /// `XDG_RUNTIME_DIR` could not be resolved (missing, denied, or not a
    /// directory).
    RuntimeDirUnusable(io::ErrorKind),
    /// The `framework-fan` directory escaped the runtime root (a symlink, or
    /// an entry that is not a plain directory).
    RuntimeDirEscape,
    /// The `framework-fan` directory exists but is not owned by the runtime
    /// directory's own owner, or is not exactly mode `0700`.
    RuntimeDirWrongOwnerOrMode,
    /// An I/O failure occurred that does not have a more specific category.
    Io(io::ErrorKind),
    /// The final atomic install of a freshly captured snapshot failed for a
    /// reason other than the destination already existing.
    Rename(io::ErrorKind),
    /// No snapshot has been captured yet during this boot.
    SnapshotMissing,
    /// The snapshot path is a symlink.
    SnapshotEscape,
    /// The snapshot path exists but is not a regular file.
    SnapshotNotRegularFile,
    /// The snapshot file exists but is not owned by the runtime directory's
    /// owner, or is not exactly mode `0600`.
    SnapshotWrongOwnerOrMode,
    /// The snapshot file exceeds [`MAX_SNAPSHOT_BYTES`].
    SnapshotTooLarge {
        /// The exact accepted limit.
        limit: u64,
        /// The observed size.
        actual: u64,
    },
    /// The snapshot file ended before a complete document was read.
    Truncated,
    /// The snapshot file is not a well-formed snapshot document.
    Malformed(DecodeError),
    /// The snapshot's `schema_version` is not [`SCHEMA_VERSION`].
    UnsupportedSchemaVersion(u64),
    /// The snapshot's captured platform fingerprint does not match the
    /// current platform; restoration must be refused (design §12/§24).
    FingerprintMismatch(Vec<FingerprintMismatch>),
}

impl fmt::Display for SnapshotError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RuntimeDirNotSet => formatter.write_str("XDG_RUNTIME_DIR is not set"),
            Self::RuntimeDirNotAbsolute(path) => write!(
                formatter,
                "XDG_RUNTIME_DIR must be an absolute path, found `{}`",
                path.display()
            ),
            Self::RuntimeDirUnusable(kind) => {
                write!(formatter, "cannot use XDG_RUNTIME_DIR: {kind:?}")
            }
            Self::RuntimeDirEscape => formatter.write_str(
                "the snapshot directory escaped the runtime root (symlink or unexpected entry)",
            ),
            Self::RuntimeDirWrongOwnerOrMode => {
                formatter.write_str("the snapshot directory has an unexpected owner or mode")
            }
            Self::Io(kind) => write!(formatter, "snapshot I/O failure: {kind:?}"),
            Self::Rename(kind) => {
                write!(
                    formatter,
                    "cannot atomically install the snapshot: {kind:?}"
                )
            }
            Self::SnapshotMissing => {
                formatter.write_str("no original snapshot has been captured this boot")
            }
            Self::SnapshotEscape => {
                formatter.write_str("the snapshot file escaped the runtime root (symlink)")
            }
            Self::SnapshotNotRegularFile => {
                formatter.write_str("the snapshot path is not a regular file")
            }
            Self::SnapshotWrongOwnerOrMode => {
                formatter.write_str("the snapshot file has an unexpected owner or mode")
            }
            Self::SnapshotTooLarge { limit, actual } => write!(
                formatter,
                "snapshot file is {actual} bytes, exceeding the {limit}-byte limit"
            ),
            Self::Truncated => formatter.write_str("the snapshot file is truncated"),
            Self::Malformed(error) => write!(formatter, "malformed snapshot: {error}"),
            Self::UnsupportedSchemaVersion(version) => write!(
                formatter,
                "unsupported snapshot schema version {version}, expected {SCHEMA_VERSION}"
            ),
            Self::FingerprintMismatch(mismatches) => {
                formatter.write_str("captured fingerprint mismatch:")?;
                for (position, mismatch) in mismatches.iter().enumerate() {
                    formatter.write_str(if position == 0 { " " } else { "; " })?;
                    write!(formatter, "{} expected `", mismatch.field)?;
                    formatter.write_str(&mismatch.expected)?;
                    formatter.write_str("`, found `")?;
                    formatter.write_str(&mismatch.actual)?;
                    formatter.write_str("`")?;
                }
                Ok(())
            }
        }
    }
}

impl Error for SnapshotError {}

impl From<DecodeError> for SnapshotError {
    fn from(error: DecodeError) -> Self {
        if error.kind == DecodeErrorKind::UnexpectedEnd {
            Self::Truncated
        } else {
            Self::Malformed(error)
        }
    }
}

/// A lexical or shape problem found while decoding a snapshot document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeError {
    /// Byte offset into the snapshot text where the problem was found.
    pub offset: usize,
    /// The exact problem.
    pub kind: DecodeErrorKind,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "byte offset {}: {}", self.offset, self.kind)
    }
}

/// The exact kind of lexical or shape problem found while decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeErrorKind {
    /// A character was found where a different one was required.
    UnexpectedCharacter(char),
    /// The text ended before a complete document was read.
    UnexpectedEnd,
    /// A raw (unescaped) control character appeared inside a string.
    UnescapedControlCharacter(char),
    /// A backslash was followed by a character outside the supported escape
    /// set.
    InvalidEscape(char),
    /// A `\u` escape was not four hex digits, or encoded a surrogate or
    /// otherwise invalid code point.
    InvalidUnicodeEscape,
    /// Digits did not form a valid non-negative integer (for example a
    /// leading zero before further digits).
    InvalidNumber,
    /// A number did not fit the field's accepted range.
    NumberOutOfRange,
    /// The exact expected key was not found at this position.
    ExpectedKey(&'static str),
    /// The top-level `"kind"` marker was not [`SNAPSHOT_KIND`].
    UnexpectedKind,
    /// A `sensors` entry's `"index"` was not the expected sequential value.
    UnexpectedSensorIndex {
        /// Expected sequential sensor index.
        expected: u32,
        /// Value found in the document.
        found: u64,
    },
    /// Raw Kelvin fields decoded but did not form a valid thermal
    /// configuration.
    InvalidThermalConfig(ProtocolError),
    /// Extra content followed the closing `}` of the document.
    TrailingContent,
    /// The snapshot file's bytes were not valid UTF-8.
    InvalidUtf8,
}

impl fmt::Display for DecodeErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedCharacter(character) => {
                write!(formatter, "unexpected character `{character}`")
            }
            Self::UnexpectedEnd => formatter.write_str("unexpected end of snapshot"),
            Self::UnescapedControlCharacter(character) => write!(
                formatter,
                "unescaped control character `\\u{:04x}` in string",
                *character as u32
            ),
            Self::InvalidEscape(character) => {
                write!(formatter, "invalid escape `\\{character}`")
            }
            Self::InvalidUnicodeEscape => formatter.write_str("invalid `\\u` escape"),
            Self::InvalidNumber => formatter.write_str("invalid number"),
            Self::NumberOutOfRange => formatter.write_str("number out of range"),
            Self::ExpectedKey(key) => write!(formatter, "expected key `{key}`"),
            Self::UnexpectedKind => formatter.write_str("unexpected snapshot kind marker"),
            Self::UnexpectedSensorIndex { expected, found } => {
                write!(formatter, "expected sensor index {expected}, found {found}")
            }
            Self::InvalidThermalConfig(error) => {
                write!(formatter, "invalid thermal configuration: {error}")
            }
            Self::TrailingContent => formatter.write_str("trailing content after snapshot"),
            Self::InvalidUtf8 => formatter.write_str("snapshot file is not valid UTF-8"),
        }
    }
}

/// One captured, boot-scoped original EC configuration.
///
/// Fields are private; the only ways to obtain one are
/// [`capture_original_snapshot`] (a freshly captured snapshot) and
/// [`load_original_snapshot`] (a previously captured one, strictly decoded).
/// No caller outside this module can forge a snapshot's schema version or
/// sensor data, structurally rather than only by convention:
///
/// ```compile_fail
/// use framework_fan::snapshot::OriginalSnapshot;
/// fn forge(snapshot: &mut OriginalSnapshot) {
///     snapshot.schema_version = 2;
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginalSnapshot {
    schema_version: u32,
    fingerprint: PlatformFingerprint,
    captured_at_unix_seconds: u64,
    sensors: [ThermalConfig; SENSOR_COUNT],
}

impl OriginalSnapshot {
    fn new(
        fingerprint: PlatformFingerprint,
        captured_at_unix_seconds: u64,
        sensors: [ThermalConfig; SENSOR_COUNT],
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            fingerprint,
            captured_at_unix_seconds,
            sensors,
        }
    }

    /// Returns the snapshot's schema version.
    #[must_use]
    pub const fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// Returns the platform fingerprint captured with this snapshot,
    /// including BIOS version, EC build identifier, and board/product
    /// identifiers.
    #[must_use]
    pub const fn fingerprint(&self) -> &PlatformFingerprint {
        &self.fingerprint
    }

    /// Returns the capture timestamp as whole Unix seconds from the
    /// injected clock (see [`capture_original_snapshot`]).
    #[must_use]
    pub const fn captured_at_unix_seconds(&self) -> u64 {
        self.captured_at_unix_seconds
    }

    /// Returns every captured sensor's exact raw thermal configuration,
    /// ordered by [`crate::platform::SUPPORTED_SENSORS`] index.
    #[must_use]
    pub const fn sensors(&self) -> &[ThermalConfig; SENSOR_COUNT] {
        &self.sensors
    }

    /// Requires that `current` matches the fingerprint captured with this
    /// snapshot (design §12/§24).
    ///
    /// # Errors
    ///
    /// Returns [`SnapshotError::FingerprintMismatch`] listing every
    /// mismatched field when `current` differs from the captured
    /// fingerprint.
    pub fn require_matching_fingerprint(
        &self,
        current: &PlatformFingerprint,
    ) -> Result<(), SnapshotError> {
        let mismatches = diff_fingerprints(&self.fingerprint, current);
        if mismatches.is_empty() {
            Ok(())
        } else {
            Err(SnapshotError::FingerprintMismatch(mismatches))
        }
    }

    fn encode(&self) -> String {
        let mut output = String::from("{\"kind\":");
        push_json_string(&mut output, SNAPSHOT_KIND);
        write!(
            output,
            ",\"schema_version\":{},\"captured_at_unix_seconds\":{}",
            self.schema_version, self.captured_at_unix_seconds
        )
        .expect("string write");
        output.push_str(",\"platform\":{");
        for (position, (name, value)) in self
            .fingerprint
            .serialization_fields()
            .into_iter()
            .enumerate()
        {
            if position != 0 {
                output.push(',');
            }
            push_json_string(&mut output, name);
            output.push(':');
            if name == "ec_board_version" {
                output.push_str(&value);
            } else {
                push_json_string(&mut output, &value);
            }
        }
        output.push_str("},\"sensors\":[");
        for (index, config) in self.sensors.iter().enumerate() {
            if index != 0 {
                output.push(',');
            }
            write!(output, "{{\"index\":{index},\"host_kelvin\":[").expect("string write");
            push_kelvin_array(&mut output, config.safety_thresholds().host());
            output.push_str("],\"host_release_kelvin\":[");
            push_kelvin_array(&mut output, config.safety_thresholds().host_release());
            write!(
                output,
                "],\"fan_off_kelvin\":{},\"fan_max_kelvin\":{}}}",
                config.fan_off().get(),
                config.fan_max().get()
            )
            .expect("string write");
        }
        output.push_str("]}");
        output
    }
}

fn diff_fingerprints(
    captured: &PlatformFingerprint,
    current: &PlatformFingerprint,
) -> Vec<FingerprintMismatch> {
    captured
        .serialization_fields()
        .into_iter()
        .zip(current.serialization_fields())
        .filter_map(|((field, expected), (_, actual))| {
            (expected != actual).then(|| FingerprintMismatch::new(field, expected, actual))
        })
        .collect()
}

/// The outcome of one boot-scoped capture attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureOutcome {
    /// This call created the snapshot; it is the first mutating operation
    /// this boot.
    Created(Box<OriginalSnapshot>),
    /// A snapshot already existed for this boot and was left untouched.
    AlreadyPresent,
}

pub(crate) struct ConfinedDir {
    pub(crate) path: PathBuf,
    pub(crate) owner_uid: u32,
}

/// Resolves, and optionally creates, the confined `framework-fan` directory
/// under `runtime_dir`.
///
/// This follows [`crate::host::SecureRoot`]'s canonicalize-and-confine design
/// approach (Slice 1.5), adapted for a directory this module also creates
/// and writes into, which `SecureRoot`'s deliberately read-only contract does
/// not support. The runtime directory's own owner (not a `geteuid()` call,
/// which would require `unsafe` FFI this project avoids) is used as the
/// expected owner: `XDG_RUNTIME_DIR` is created by the session manager for
/// exactly the invoking user, so its owner uid is already "my uid" without
/// needing any new syscall.
///
/// `pub(crate)` (not private) so [`crate::lock`] can reuse the identical
/// runtime-root confinement rather than reimplementing a second copy of it;
/// see that module's own doc comment for why the process-local mutation lock
/// lives inside this same confined `framework-fan` directory.
pub(crate) fn open_confined_dir(
    runtime_dir: &Path,
    create_if_missing: bool,
) -> Result<ConfinedDir, SnapshotError> {
    if !runtime_dir.is_absolute() {
        return Err(SnapshotError::RuntimeDirNotAbsolute(runtime_dir.to_owned()));
    }
    let canonical_runtime = fs::canonicalize(runtime_dir)
        .map_err(|error| SnapshotError::RuntimeDirUnusable(error.kind()))?;
    let owner_uid = fs::metadata(&canonical_runtime)
        .map_err(|error| SnapshotError::RuntimeDirUnusable(error.kind()))?
        .uid();

    let dir = canonical_runtime.join(SNAPSHOT_DIR_NAME);
    let dir_meta = match fs::symlink_metadata(&dir) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !create_if_missing {
                return Err(SnapshotError::SnapshotMissing);
            }
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&dir)
                .map_err(|error| SnapshotError::Io(error.kind()))?;
            fs::symlink_metadata(&dir).map_err(|error| SnapshotError::Io(error.kind()))?
        }
        Err(error) => return Err(SnapshotError::RuntimeDirUnusable(error.kind())),
    };

    // `dir_meta` is an `lstat` (not `stat`) result, so it reports the
    // `framework-fan` entry itself, never a symlink target: a symlinked or
    // otherwise non-directory entry is refused here without ever being
    // followed. Combined with `canonical_runtime` already being fully
    // symlink-resolved, `dir` (canonical parent + one confirmed-plain-
    // directory leaf) is itself already canonical -- unlike
    // `crate::host::SecureRoot::resolve`, which re-canonicalizes and checks a
    // `starts_with` prefix because it confines caller-supplied, arbitrary-
    // depth relative paths, this function confines exactly one fixed,
    // hardcoded leaf name, so a second canonicalize-and-compare would only
    // ever catch a `canonical_runtime` swap racing between the two syscalls
    // above, not a fundamentally different class of confinement failure.
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return Err(SnapshotError::RuntimeDirEscape);
    }
    if dir_meta.uid() != owner_uid || dir_meta.mode() & 0o777 != 0o700 {
        return Err(SnapshotError::RuntimeDirWrongOwnerOrMode);
    }

    Ok(ConfinedDir {
        path: dir,
        owner_uid,
    })
}

fn next_temp_suffix() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Maps a failed final atomic install into the right outcome.
///
/// A separate, small, pure function so its exact `AlreadyExists`-versus-other
/// dispatch is directly unit-testable with synthetic [`io::ErrorKind`]
/// values, mirroring [`crate::host`]'s existing `classify_io` precedent: real
/// non-`AlreadyExists` link failures (disk full, I/O error) require an actual
/// OS-level fault that a non-privileged sandboxed test cannot construct, but
/// the dispatch logic itself needs no real fault to prove correct.
fn finish_link_failure(kind: io::ErrorKind) -> Result<CaptureOutcome, SnapshotError> {
    if kind == io::ErrorKind::AlreadyExists {
        Ok(CaptureOutcome::AlreadyPresent)
    } else {
        Err(SnapshotError::Rename(kind))
    }
}

/// Captures the complete live platform fingerprint and every live sensor's
/// raw thermal configuration as the boot-scoped original snapshot, unless one
/// already exists for this boot.
///
/// `sensors` must be ordered by [`crate::platform::SUPPORTED_SENSORS`] index,
/// mirroring [`crate::status`]'s existing `[ThermalConfig; 4]`-shaped
/// convention. `now_unix_seconds` is the injected capture-timestamp clock
/// seam, called at most once and only when a snapshot is actually created.
///
/// The snapshot directory (`0700`) and file (`0600`) are created with their
/// final owner-only permissions from the very first syscall that creates
/// them (`DirBuilder::mode`/`OpenOptions::mode`, applied atomically by the
/// kernel alongside `mkdir`/`open`), so there is no window during which a
/// more permissive default mode could leak the file's contents to another
/// local user. The complete encoded content is written and `fsync`ed to a
/// uniquely named temporary file in the same directory before any attempt to
/// make it visible at the final path, and the temporary file is always
/// removed afterward regardless of outcome.
///
/// The final, durable install uses `hard_link` (which fails atomically with
/// [`io::ErrorKind::AlreadyExists`] exactly when the destination already
/// exists) rather than a plain `rename` (which unconditionally replaces an
/// existing destination on POSIX and therefore cannot express "create only if
/// absent" without a separate, race-prone existence check). This gives
/// deterministic, race-free "first mutating operation wins" semantics for two
/// processes racing to capture the same boot's baseline without any `unsafe`
/// FFI (no `O_EXCL`-with-symlink-safety tricks or `renameat2` are needed): the
/// loser's `hard_link` fails, and it simply reports [`CaptureOutcome::AlreadyPresent`]
/// instead of an error, since losing this race is an entirely ordinary
/// outcome, not a fault. A fixed, shared temporary file name was deliberately
/// avoided as the exclusivity primitive instead: it would strand every later
/// capture attempt in the same boot behind a single crash-orphaned lock file.
///
/// # Errors
///
/// Returns a [`SnapshotError`] for an unusable/unsafe runtime root or
/// directory, or an I/O failure while writing or installing the snapshot.
pub fn capture_original_snapshot(
    runtime_dir: &Path,
    fingerprint: &PlatformFingerprint,
    sensors: [ThermalConfig; SENSOR_COUNT],
    now_unix_seconds: impl FnOnce() -> u64,
) -> Result<CaptureOutcome, SnapshotError> {
    let dir = open_confined_dir(runtime_dir, true)?;
    let target = dir.path.join(SNAPSHOT_FILE_NAME);

    let snapshot = OriginalSnapshot::new(fingerprint.clone(), now_unix_seconds(), sensors);
    let encoded = snapshot.encode();

    let temp_path = dir.path.join(format!(
        ".{SNAPSHOT_FILE_NAME}.tmp-{}-{}",
        std::process::id(),
        next_temp_suffix()
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp_path)
        .map_err(|error| SnapshotError::Io(error.kind()))?;

    let write_result = file
        .write_all(encoded.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(SnapshotError::Io(error.kind()));
    }

    let outcome = match fs::hard_link(&temp_path, &target) {
        Ok(()) => Ok(CaptureOutcome::Created(Box::new(snapshot))),
        Err(error) => finish_link_failure(error.kind()),
    };
    let _ = fs::remove_file(&temp_path);
    outcome
}

/// Loads and strictly decodes the boot-scoped original snapshot, if one has
/// been captured this boot.
///
/// Confinement and structural checks run before any content is trusted: the
/// path must resolve without escaping the runtime root, must be a regular
/// file (not a symlink or directory), must be owned by the runtime
/// directory's owner with exactly mode `0600`, and must not exceed
/// [`MAX_SNAPSHOT_BYTES`]. Only then is the content read and decoded.
/// Decoding does not by itself check the platform fingerprint against the
/// current platform; call [`OriginalSnapshot::require_matching_fingerprint`]
/// before treating a loaded snapshot as a valid restoration target.
///
/// # Errors
///
/// Returns a [`SnapshotError`] for any confinement, ownership, size, or
/// decode failure, or [`SnapshotError::SnapshotMissing`] when nothing has
/// been captured yet this boot.
pub fn load_original_snapshot(runtime_dir: &Path) -> Result<OriginalSnapshot, SnapshotError> {
    let dir = open_confined_dir(runtime_dir, false)?;
    let target = dir.path.join(SNAPSHOT_FILE_NAME);

    let meta = fs::symlink_metadata(&target).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            SnapshotError::SnapshotMissing
        } else {
            SnapshotError::Io(error.kind())
        }
    })?;
    if meta.file_type().is_symlink() {
        return Err(SnapshotError::SnapshotEscape);
    }
    if !meta.is_file() {
        return Err(SnapshotError::SnapshotNotRegularFile);
    }
    if meta.uid() != dir.owner_uid || meta.mode() & 0o777 != 0o600 {
        return Err(SnapshotError::SnapshotWrongOwnerOrMode);
    }
    if meta.len() > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotError::SnapshotTooLarge {
            limit: MAX_SNAPSHOT_BYTES,
            actual: meta.len(),
        });
    }

    // A second post-read recheck of `bytes.len()` against `MAX_SNAPSHOT_BYTES`
    // was deliberately not added here: on a real filesystem, `meta.len()`
    // above is authoritative for a confirmed regular file unless another
    // same-uid process grows it in the narrow window between the two
    // syscalls, a TOCTOU race no fake or fixture can express without real
    // concurrent filesystem I/O (see `docs/impl-log/README.md`'s coverage
    // exceptions). A redundant, always-equal-in-practice second check would
    // only reproduce the untestable-without-real-concurrency gap the
    // directory confinement logic already avoided by not re-canonicalizing.
    let bytes = fs::read(&target).map_err(|error| SnapshotError::Io(error.kind()))?;
    let text = String::from_utf8(bytes).map_err(|error| {
        SnapshotError::Malformed(DecodeError {
            offset: error.utf8_error().valid_up_to(),
            kind: DecodeErrorKind::InvalidUtf8,
        })
    })?;
    decode(&text)
}

struct Cursor<'a> {
    text: &'a str,
    iter: std::iter::Peekable<std::str::CharIndices<'a>>,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            iter: text.char_indices().peekable(),
        }
    }

    fn offset(&mut self) -> usize {
        self.iter
            .peek()
            .map_or(self.text.len(), |&(index, _)| index)
    }

    fn peek(&mut self) -> Option<char> {
        self.iter.peek().map(|&(_, character)| character)
    }

    fn bump(&mut self) -> Option<char> {
        self.iter.next().map(|(_, character)| character)
    }

    fn is_eof(&mut self) -> bool {
        self.peek().is_none()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.bump();
        }
    }

    fn error_here(&mut self, kind: DecodeErrorKind) -> DecodeError {
        DecodeError {
            offset: self.offset(),
            kind,
        }
    }

    fn expect_char(&mut self, expected: char) -> Result<(), DecodeError> {
        let offset = self.offset();
        match self.bump() {
            Some(found) if found == expected => Ok(()),
            Some(found) => Err(DecodeError {
                offset,
                kind: DecodeErrorKind::UnexpectedCharacter(found),
            }),
            None => Err(DecodeError {
                offset,
                kind: DecodeErrorKind::UnexpectedEnd,
            }),
        }
    }

    fn parse_hex4(&mut self) -> Result<u32, DecodeError> {
        let mut value = 0u32;
        for _ in 0..4 {
            let offset = self.offset();
            match self.bump() {
                Some(character) if character.is_ascii_hexdigit() => {
                    value = value * 16 + character.to_digit(16).expect("checked hex digit");
                }
                _ => {
                    return Err(DecodeError {
                        offset,
                        kind: DecodeErrorKind::InvalidUnicodeEscape,
                    });
                }
            }
        }
        Ok(value)
    }

    fn parse_json_string(&mut self) -> Result<String, DecodeError> {
        self.expect_char('"')?;
        let mut result = String::new();
        loop {
            let offset = self.offset();
            match self.bump() {
                None => {
                    return Err(DecodeError {
                        offset,
                        kind: DecodeErrorKind::UnexpectedEnd,
                    });
                }
                Some('"') => return Ok(result),
                Some('\\') => {
                    let escape_offset = self.offset();
                    match self.bump() {
                        Some('"') => result.push('"'),
                        Some('\\') => result.push('\\'),
                        Some('/') => result.push('/'),
                        Some('b') => result.push('\u{0008}'),
                        Some('f') => result.push('\u{000c}'),
                        Some('n') => result.push('\n'),
                        Some('r') => result.push('\r'),
                        Some('t') => result.push('\t'),
                        Some('u') => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDFFF).contains(&code) {
                                return Err(DecodeError {
                                    offset: escape_offset,
                                    kind: DecodeErrorKind::InvalidUnicodeEscape,
                                });
                            }
                            // `parse_hex4` only ever returns a 4-hex-digit
                            // value (0x0000..=0xFFFF), and the surrogate
                            // range is rejected immediately above, so every
                            // remaining value is a valid Basic Multilingual
                            // Plane scalar value; `char::from_u32` cannot
                            // fail here.
                            result.push(
                                char::from_u32(code)
                                    .expect("non-surrogate BMP code point is always a valid char"),
                            );
                        }
                        Some(other) => {
                            return Err(DecodeError {
                                offset: escape_offset,
                                kind: DecodeErrorKind::InvalidEscape(other),
                            });
                        }
                        None => {
                            return Err(DecodeError {
                                offset: escape_offset,
                                kind: DecodeErrorKind::UnexpectedEnd,
                            });
                        }
                    }
                }
                Some(character) if (character as u32) < 0x20 => {
                    return Err(DecodeError {
                        offset,
                        kind: DecodeErrorKind::UnescapedControlCharacter(character),
                    });
                }
                Some(character) => result.push(character),
            }
        }
    }

    fn parse_uint(&mut self) -> Result<u64, DecodeError> {
        let start = self.offset();
        let mut digits = String::new();
        while matches!(self.peek(), Some(character) if character.is_ascii_digit()) {
            digits.push(self.bump().expect("checked digit"));
        }
        if digits.is_empty() {
            let offset = self.offset();
            return Err(match self.peek() {
                Some(character) => DecodeError {
                    offset,
                    kind: DecodeErrorKind::UnexpectedCharacter(character),
                },
                None => DecodeError {
                    offset,
                    kind: DecodeErrorKind::UnexpectedEnd,
                },
            });
        }
        if digits.len() > 1 && digits.starts_with('0') {
            return Err(DecodeError {
                offset: start,
                kind: DecodeErrorKind::InvalidNumber,
            });
        }
        digits.parse::<u64>().map_err(|_| DecodeError {
            offset: start,
            kind: DecodeErrorKind::NumberOutOfRange,
        })
    }

    fn expect_key(&mut self, expected: &'static str) -> Result<(), DecodeError> {
        self.skip_ws();
        let offset = self.offset();
        let found = self.parse_json_string()?;
        if found != expected {
            return Err(DecodeError {
                offset,
                kind: DecodeErrorKind::ExpectedKey(expected),
            });
        }
        self.skip_ws();
        self.expect_char(':')?;
        self.skip_ws();
        Ok(())
    }

    fn expect_separator(&mut self) -> Result<(), DecodeError> {
        self.skip_ws();
        self.expect_char(',')?;
        self.skip_ws();
        Ok(())
    }
}

fn field_string(cursor: &mut Cursor<'_>, key: &'static str) -> Result<String, DecodeError> {
    cursor.expect_key(key)?;
    cursor.parse_json_string()
}

fn parse_kelvin(cursor: &mut Cursor<'_>) -> Result<Kelvin, DecodeError> {
    let offset = cursor.offset();
    let value = cursor.parse_uint()?;
    let value = u32::try_from(value).map_err(|_| DecodeError {
        offset,
        kind: DecodeErrorKind::NumberOutOfRange,
    })?;
    Ok(Kelvin::new(value))
}

fn parse_kelvin_array(cursor: &mut Cursor<'_>) -> Result<[Kelvin; 3], DecodeError> {
    cursor.skip_ws();
    cursor.expect_char('[')?;
    cursor.skip_ws();
    let first = parse_kelvin(cursor)?;
    cursor.expect_separator()?;
    let second = parse_kelvin(cursor)?;
    cursor.expect_separator()?;
    let third = parse_kelvin(cursor)?;
    cursor.skip_ws();
    cursor.expect_char(']')?;
    Ok([first, second, third])
}

fn parse_platform(cursor: &mut Cursor<'_>) -> Result<PlatformFingerprint, DecodeError> {
    cursor.skip_ws();
    cursor.expect_char('{')?;
    let sys_vendor = field_string(cursor, "sys_vendor")?;
    cursor.expect_separator()?;
    let product_name = field_string(cursor, "product_name")?;
    cursor.expect_separator()?;
    let product_version = field_string(cursor, "product_version")?;
    cursor.expect_separator()?;
    let board_vendor = field_string(cursor, "board_vendor")?;
    cursor.expect_separator()?;
    let board_name = field_string(cursor, "board_name")?;
    cursor.expect_separator()?;
    let board_version = field_string(cursor, "board_version")?;
    cursor.expect_separator()?;
    let bios_vendor = field_string(cursor, "bios_vendor")?;
    cursor.expect_separator()?;
    let bios_version = field_string(cursor, "bios_version")?;
    cursor.expect_separator()?;
    let ec_build = field_string(cursor, "ec_build")?;
    cursor.expect_separator()?;
    cursor.expect_key("ec_board_version")?;
    let offset = cursor.offset();
    let ec_board_version = cursor.parse_uint()?;
    let ec_board_version = u32::try_from(ec_board_version).map_err(|_| DecodeError {
        offset,
        kind: DecodeErrorKind::NumberOutOfRange,
    })?;
    cursor.skip_ws();
    cursor.expect_char('}')?;

    Ok(PlatformFingerprint::from_identity(PlatformIdentity {
        sys_vendor,
        product_name,
        product_version,
        board_vendor,
        board_name,
        board_version,
        bios_vendor,
        bios_version,
        ec_version: EcVersion::new(ec_build, ec_board_version, String::new()),
    }))
}

fn parse_sensor(
    cursor: &mut Cursor<'_>,
    expected_index: u32,
) -> Result<ThermalConfig, DecodeError> {
    let object_start = cursor.offset();
    cursor.skip_ws();
    cursor.expect_char('{')?;
    cursor.expect_key("index")?;
    let offset = cursor.offset();
    let found_index = cursor.parse_uint()?;
    if found_index != u64::from(expected_index) {
        return Err(DecodeError {
            offset,
            kind: DecodeErrorKind::UnexpectedSensorIndex {
                expected: expected_index,
                found: found_index,
            },
        });
    }
    cursor.expect_separator()?;
    cursor.expect_key("host_kelvin")?;
    let host = parse_kelvin_array(cursor)?;
    cursor.expect_separator()?;
    cursor.expect_key("host_release_kelvin")?;
    let host_release = parse_kelvin_array(cursor)?;
    cursor.expect_separator()?;
    cursor.expect_key("fan_off_kelvin")?;
    let fan_off = parse_kelvin(cursor)?;
    cursor.expect_separator()?;
    cursor.expect_key("fan_max_kelvin")?;
    let fan_max = parse_kelvin(cursor)?;
    cursor.skip_ws();
    cursor.expect_char('}')?;

    let safety = ThermalSafetyThresholds::new(host, host_release).map_err(|error| DecodeError {
        offset: object_start,
        kind: DecodeErrorKind::InvalidThermalConfig(error),
    })?;
    ThermalConfig::new(safety, fan_off, fan_max).map_err(|error| DecodeError {
        offset: object_start,
        kind: DecodeErrorKind::InvalidThermalConfig(error),
    })
}

fn parse_sensors(cursor: &mut Cursor<'_>) -> Result<[ThermalConfig; SENSOR_COUNT], DecodeError> {
    cursor.skip_ws();
    cursor.expect_char('[')?;
    cursor.skip_ws();
    let first = parse_sensor(cursor, 0)?;
    cursor.expect_separator()?;
    let second = parse_sensor(cursor, 1)?;
    cursor.expect_separator()?;
    let third = parse_sensor(cursor, 2)?;
    cursor.expect_separator()?;
    let fourth = parse_sensor(cursor, 3)?;
    cursor.skip_ws();
    cursor.expect_char(']')?;
    Ok([first, second, third, fourth])
}

/// Strictly decodes a complete snapshot document.
///
/// This is a fixed-grammar decoder for exactly the schema
/// [`OriginalSnapshot::encode`] produces (mirroring [`crate::ec::protocol`]'s
/// fixed-layout wire codec precedent, rather than a general-purpose JSON
/// object/array walker): every key is expected at an exact position, so an
/// unknown, missing, reordered, or duplicated key is simply a position where
/// the exact expected key literal was not found. This project's only JSON
/// producer and consumer for this file is itself, so no general JSON parser
/// is warranted for one small, fixed, machine-generated schema -- following
/// this project's established local-implementation-over-dependency
/// precedent (`docs/impl-log/README.md`'s dependency table).
///
/// # Errors
///
/// Returns [`SnapshotError::Truncated`] when the text ends before a complete
/// document is read, [`SnapshotError::UnsupportedSchemaVersion`] when the
/// schema version is not [`SCHEMA_VERSION`], or [`SnapshotError::Malformed`]
/// for any other lexical or shape problem.
pub fn decode(text: &str) -> Result<OriginalSnapshot, SnapshotError> {
    let mut cursor = Cursor::new(text);
    cursor.skip_ws();
    cursor.expect_char('{')?;
    cursor.expect_key("kind")?;
    let kind_offset = cursor.offset();
    let kind = cursor.parse_json_string()?;
    if kind != SNAPSHOT_KIND {
        return Err(SnapshotError::Malformed(DecodeError {
            offset: kind_offset,
            kind: DecodeErrorKind::UnexpectedKind,
        }));
    }
    cursor.expect_separator()?;
    cursor.expect_key("schema_version")?;
    let version = cursor.parse_uint()?;
    if version != u64::from(SCHEMA_VERSION) {
        return Err(SnapshotError::UnsupportedSchemaVersion(version));
    }
    cursor.expect_separator()?;
    cursor.expect_key("captured_at_unix_seconds")?;
    let captured_at_unix_seconds = cursor.parse_uint()?;
    cursor.expect_separator()?;
    cursor.expect_key("platform")?;
    let fingerprint = parse_platform(&mut cursor)?;
    cursor.expect_separator()?;
    cursor.expect_key("sensors")?;
    let sensors = parse_sensors(&mut cursor)?;
    cursor.skip_ws();
    cursor.expect_char('}')?;
    cursor.skip_ws();
    if !cursor.is_eof() {
        return Err(SnapshotError::Malformed(
            cursor.error_here(DecodeErrorKind::TrailingContent),
        ));
    }

    Ok(OriginalSnapshot {
        schema_version: SCHEMA_VERSION,
        fingerprint,
        captured_at_unix_seconds,
        sensors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ec::protocol::{ThermalConfig, ThermalField, ThermalSafetyThresholds};
    use crate::platform::{EcVersion, PlatformFingerprint, PlatformIdentity, SUPPORTED_PLATFORM};
    use crate::thermal::Kelvin;
    use std::fs;
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_RUNTIME: AtomicU64 = AtomicU64::new(0);

    struct RuntimeFixture(PathBuf);

    impl RuntimeFixture {
        fn new() -> Self {
            let sequence = NEXT_RUNTIME.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "framework-fan-snapshot-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir(&path).unwrap();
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
    }

    impl Drop for RuntimeFixture {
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
            ec_version: EcVersion::new("e0a4f2".into(), 10, "raw report".into()),
        }
    }

    fn fingerprint() -> PlatformFingerprint {
        SUPPORTED_PLATFORM.match_identity(&identity()).unwrap()
    }

    fn different_fingerprint() -> PlatformFingerprint {
        let mut changed = identity();
        changed.sys_vendor = "Other".into();
        changed.bios_version = "03.21".into();
        PlatformFingerprint::from_identity(changed)
    }

    fn config(seed: u32) -> ThermalConfig {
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
        [config(0), config(1), config(2), config(3)]
    }

    #[test]
    fn capture_creates_an_atomic_owner_only_snapshot_with_full_fingerprint_and_all_sensors() {
        let fixture = RuntimeFixture::new();
        let outcome =
            capture_original_snapshot(fixture.root(), &fingerprint(), sensors(), || 1_700_000_000)
                .unwrap();
        let CaptureOutcome::Created(snapshot) = outcome else {
            panic!("expected a freshly created snapshot");
        };

        assert_eq!(snapshot.schema_version(), SCHEMA_VERSION);
        assert_eq!(snapshot.captured_at_unix_seconds(), 1_700_000_000);
        assert_eq!(snapshot.fingerprint(), &fingerprint());
        assert_eq!(snapshot.sensors(), &sensors());

        let dir_meta = fs::metadata(fixture.snapshot_dir()).unwrap();
        assert!(dir_meta.is_dir());
        assert_eq!(dir_meta.mode() & 0o777, 0o700);

        let file_meta = fs::metadata(fixture.snapshot_file()).unwrap();
        assert!(file_meta.is_file());
        assert_eq!(file_meta.mode() & 0o777, 0o600);

        let names: Vec<_> = fs::read_dir(fixture.snapshot_dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, [SNAPSHOT_FILE_NAME.to_owned()]);

        let loaded = load_original_snapshot(fixture.root()).unwrap();
        assert_eq!(loaded, *snapshot);
    }

    #[test]
    fn every_sensor_records_exact_raw_kelvin_fields_byte_for_byte() {
        let fixture = RuntimeFixture::new();
        let outcome =
            capture_original_snapshot(fixture.root(), &fingerprint(), sensors(), || 42).unwrap();
        let CaptureOutcome::Created(snapshot) = outcome else {
            panic!("expected creation");
        };

        for (index, expected) in sensors().iter().enumerate() {
            let recorded = snapshot.sensors()[index];
            assert_eq!(recorded.safety_thresholds(), expected.safety_thresholds());
            assert_eq!(recorded.fan_off(), expected.fan_off());
            assert_eq!(recorded.fan_max(), expected.fan_max());
        }
    }

    #[test]
    fn second_capture_within_the_same_runtime_directory_does_not_overwrite_the_first() {
        let fixture = RuntimeFixture::new();
        capture_original_snapshot(fixture.root(), &fingerprint(), sensors(), || 1).unwrap();
        let first_bytes = fs::read(fixture.snapshot_file()).unwrap();

        let mut other_sensors = sensors();
        other_sensors[0] = config(99);
        let outcome = capture_original_snapshot(
            fixture.root(),
            &different_fingerprint(),
            other_sensors,
            || 999,
        )
        .unwrap();
        assert_eq!(outcome, CaptureOutcome::AlreadyPresent);

        let second_bytes = fs::read(fixture.snapshot_file()).unwrap();
        assert_eq!(first_bytes, second_bytes);

        let names: Vec<_> = fs::read_dir(fixture.snapshot_dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(
            names,
            [SNAPSHOT_FILE_NAME.to_owned()],
            "no leftover temp file after losing the capture race"
        );
    }

    #[test]
    fn resolve_runtime_dir_rejects_absent_and_relative_values_and_accepts_absolute_ones() {
        assert_eq!(
            resolve_runtime_dir(None),
            Err(SnapshotError::RuntimeDirNotSet)
        );
        assert_eq!(
            resolve_runtime_dir(Some("relative/path")),
            Err(SnapshotError::RuntimeDirNotAbsolute(PathBuf::from(
                "relative/path"
            )))
        );
        assert_eq!(
            resolve_runtime_dir(Some("/run/user/1000")),
            Ok(PathBuf::from("/run/user/1000"))
        );
    }

    #[test]
    fn capture_rejects_a_non_absolute_runtime_directory() {
        let error =
            capture_original_snapshot(Path::new("relative"), &fingerprint(), sensors(), || 1)
                .unwrap_err();
        assert_eq!(
            error,
            SnapshotError::RuntimeDirNotAbsolute(PathBuf::from("relative"))
        );
    }

    #[test]
    fn capture_rejects_a_runtime_directory_that_does_not_exist() {
        let fixture = RuntimeFixture::new();
        let missing = fixture.root().join("does-not-exist");
        let error =
            capture_original_snapshot(&missing, &fingerprint(), sensors(), || 1).unwrap_err();
        assert!(matches!(error, SnapshotError::RuntimeDirUnusable(_)));
    }

    #[test]
    fn capture_reports_unusable_runtime_directory_when_it_cannot_be_searched() {
        let fixture = RuntimeFixture::new();
        fs::set_permissions(fixture.root(), std::fs::Permissions::from_mode(0o000)).unwrap();
        let error = capture_original_snapshot(fixture.root(), &fingerprint(), sensors(), || 1);
        fs::set_permissions(fixture.root(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(
            error.unwrap_err(),
            SnapshotError::RuntimeDirUnusable(_)
        ));
    }

    #[test]
    fn capture_reports_io_failure_when_the_snapshot_directory_cannot_be_created() {
        let fixture = RuntimeFixture::new();
        fs::set_permissions(fixture.root(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let error = capture_original_snapshot(fixture.root(), &fingerprint(), sensors(), || 1);
        fs::set_permissions(fixture.root(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(error.unwrap_err(), SnapshotError::Io(_)));
    }

    #[test]
    fn capture_and_load_reject_a_framework_fan_entry_that_is_not_a_directory() {
        let fixture = RuntimeFixture::new();
        fs::write(fixture.snapshot_dir(), b"not a directory").unwrap();

        assert_eq!(
            capture_original_snapshot(fixture.root(), &fingerprint(), sensors(), || 1).unwrap_err(),
            SnapshotError::RuntimeDirEscape
        );
        assert_eq!(
            load_original_snapshot(fixture.root()).unwrap_err(),
            SnapshotError::RuntimeDirEscape
        );
    }

    #[test]
    fn capture_and_load_reject_a_symlinked_framework_fan_directory() {
        use std::os::unix::fs::symlink;

        let fixture = RuntimeFixture::new();
        let outside = RuntimeFixture::new();
        symlink(outside.root(), fixture.snapshot_dir()).unwrap();

        assert_eq!(
            capture_original_snapshot(fixture.root(), &fingerprint(), sensors(), || 1).unwrap_err(),
            SnapshotError::RuntimeDirEscape
        );
        assert_eq!(
            load_original_snapshot(fixture.root()).unwrap_err(),
            SnapshotError::RuntimeDirEscape
        );
    }

    #[test]
    fn capture_and_load_reject_a_framework_fan_directory_with_the_wrong_mode() {
        let fixture = RuntimeFixture::new();
        fs::create_dir(fixture.snapshot_dir()).unwrap();
        fs::set_permissions(
            fixture.snapshot_dir(),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();

        assert_eq!(
            capture_original_snapshot(fixture.root(), &fingerprint(), sensors(), || 1).unwrap_err(),
            SnapshotError::RuntimeDirWrongOwnerOrMode
        );
        assert_eq!(
            load_original_snapshot(fixture.root()).unwrap_err(),
            SnapshotError::RuntimeDirWrongOwnerOrMode
        );
    }

    #[test]
    fn load_reports_no_snapshot_captured_when_nothing_exists_yet() {
        let fixture = RuntimeFixture::new();
        assert_eq!(
            load_original_snapshot(fixture.root()).unwrap_err(),
            SnapshotError::SnapshotMissing
        );

        fs::DirBuilder::new()
            .mode(0o700)
            .create(fixture.snapshot_dir())
            .unwrap();
        assert_eq!(
            load_original_snapshot(fixture.root()).unwrap_err(),
            SnapshotError::SnapshotMissing
        );
    }

    #[test]
    fn load_rejects_a_symlinked_snapshot_file() {
        use std::os::unix::fs::symlink;

        let fixture = RuntimeFixture::new();
        capture_original_snapshot(fixture.root(), &fingerprint(), sensors(), || 1).unwrap();
        let content = fs::read(fixture.snapshot_file()).unwrap();
        fs::remove_file(fixture.snapshot_file()).unwrap();

        let outside = RuntimeFixture::new();
        let outside_file = outside.root().join("elsewhere.json");
        fs::write(&outside_file, content).unwrap();
        fs::set_permissions(&outside_file, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&outside_file, fixture.snapshot_file()).unwrap();

        assert_eq!(
            load_original_snapshot(fixture.root()).unwrap_err(),
            SnapshotError::SnapshotEscape
        );
    }

    #[test]
    fn load_rejects_a_snapshot_path_that_is_a_directory() {
        let fixture = RuntimeFixture::new();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(fixture.snapshot_dir())
            .unwrap();
        fs::DirBuilder::new()
            .mode(0o600)
            .create(fixture.snapshot_file())
            .unwrap();

        assert_eq!(
            load_original_snapshot(fixture.root()).unwrap_err(),
            SnapshotError::SnapshotNotRegularFile
        );
    }

    #[test]
    fn load_rejects_a_snapshot_file_with_the_wrong_mode() {
        let fixture = RuntimeFixture::new();
        capture_original_snapshot(fixture.root(), &fingerprint(), sensors(), || 1).unwrap();
        fs::set_permissions(
            fixture.snapshot_file(),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();

        assert_eq!(
            load_original_snapshot(fixture.root()).unwrap_err(),
            SnapshotError::SnapshotWrongOwnerOrMode
        );
    }

    #[test]
    fn load_rejects_an_oversized_snapshot_file() {
        let fixture = RuntimeFixture::new();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(fixture.snapshot_dir())
            .unwrap();
        let padding = "x".repeat(usize::try_from(MAX_SNAPSHOT_BYTES + 1).unwrap());
        fs::write(fixture.snapshot_file(), padding).unwrap();
        fs::set_permissions(
            fixture.snapshot_file(),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();

        let error = load_original_snapshot(fixture.root()).unwrap_err();
        assert_eq!(
            error,
            SnapshotError::SnapshotTooLarge {
                limit: MAX_SNAPSHOT_BYTES,
                actual: MAX_SNAPSHOT_BYTES + 1,
            }
        );
    }

    #[test]
    fn load_does_not_reject_a_file_of_exactly_the_size_cap_on_size_grounds() {
        let fixture = RuntimeFixture::new();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(fixture.snapshot_dir())
            .unwrap();
        let exactly_at_cap = "x".repeat(usize::try_from(MAX_SNAPSHOT_BYTES).unwrap());
        fs::write(fixture.snapshot_file(), exactly_at_cap).unwrap();
        fs::set_permissions(
            fixture.snapshot_file(),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();

        let error = load_original_snapshot(fixture.root()).unwrap_err();
        assert!(
            !matches!(error, SnapshotError::SnapshotTooLarge { .. }),
            "a file of exactly the size cap must not be rejected on size grounds: {error:?}"
        );
    }

    fn write_fixed_snapshot(fixture: &RuntimeFixture, content: &str) {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(fixture.snapshot_dir())
            .unwrap();
        fs::write(fixture.snapshot_file(), content).unwrap();
        fs::set_permissions(
            fixture.snapshot_file(),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }

    #[test]
    fn load_rejects_a_truncated_snapshot_file() {
        let fixture = RuntimeFixture::new();
        write_fixed_snapshot(&fixture, "{\"kind\":\"framework-fan-original-snapshot\"");

        assert_eq!(
            load_original_snapshot(fixture.root()).unwrap_err(),
            SnapshotError::Truncated
        );
    }

    #[test]
    fn load_rejects_a_malformed_snapshot_file_through_the_full_confinement_path() {
        let fixture = RuntimeFixture::new();
        write_fixed_snapshot(&fixture, "not json at all");
        assert!(matches!(
            load_original_snapshot(fixture.root()).unwrap_err(),
            SnapshotError::Malformed(_)
        ));
    }

    #[test]
    fn load_rejects_a_snapshot_file_with_invalid_utf8() {
        let fixture = RuntimeFixture::new();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(fixture.snapshot_dir())
            .unwrap();
        fs::write(fixture.snapshot_file(), [0x7b, 0xff, 0xfe, 0x00]).unwrap();
        fs::set_permissions(
            fixture.snapshot_file(),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();

        assert!(matches!(
            load_original_snapshot(fixture.root()).unwrap_err(),
            SnapshotError::Malformed(DecodeError {
                kind: DecodeErrorKind::InvalidUtf8,
                ..
            })
        ));
    }

    /// The expected outcome of one [`decode`] rejection case: either
    /// [`SnapshotError::Truncated`] (unable to name a [`DecodeErrorKind`],
    /// since text simply ran out) or a specific [`DecodeErrorKind`] wrapped
    /// in [`SnapshotError::Malformed`].
    enum Expected {
        Truncated,
        Kind(DecodeErrorKind),
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn decode_rejects_every_malformed_shape_in_one_table() {
        let golden = golden_json();
        let cases: Vec<(&str, String, Expected)> = vec![
            ("empty document", String::new(), Expected::Truncated),
            (
                "garbage prefix",
                "not json at all".to_owned(),
                Expected::Kind(DecodeErrorKind::UnexpectedCharacter('n')),
            ),
            (
                "unterminated string",
                "{\"kind\":\"framework-fan-original-snapshot".to_owned(),
                Expected::Truncated,
            ),
            (
                "wrong kind key name",
                golden.replacen("\"kind\":", "\"kine\":", 1),
                Expected::Kind(DecodeErrorKind::ExpectedKey("kind")),
            ),
            (
                "wrong kind marker value",
                golden.replacen("framework-fan-original-snapshot", "something-else", 1),
                Expected::Kind(DecodeErrorKind::UnexpectedKind),
            ),
            (
                "schema_version wrong type",
                golden.replacen("\"schema_version\":1", "\"schema_version\":\"1\"", 1),
                Expected::Kind(DecodeErrorKind::UnexpectedCharacter('"')),
            ),
            (
                "schema_version leading zero",
                golden.replacen("\"schema_version\":1", "\"schema_version\":01", 1),
                Expected::Kind(DecodeErrorKind::InvalidNumber),
            ),
            (
                "captured_at_unix_seconds overflows u64",
                golden.replacen(
                    "\"captured_at_unix_seconds\":1700000001",
                    "\"captured_at_unix_seconds\":999999999999999999999999999999",
                    1,
                ),
                Expected::Kind(DecodeErrorKind::NumberOutOfRange),
            ),
            (
                "missing comma before platform",
                golden.replacen(",\"platform\"", "\"platform\"", 1),
                Expected::Kind(DecodeErrorKind::UnexpectedCharacter('"')),
            ),
            (
                "platform field wrong key",
                golden.replacen("\"sys_vendor\"", "\"sys_vendour\"", 1),
                Expected::Kind(DecodeErrorKind::ExpectedKey("sys_vendor")),
            ),
            (
                "ec_board_version overflows u32",
                golden.replacen(
                    "\"ec_board_version\":10",
                    "\"ec_board_version\":4294967296",
                    1,
                ),
                Expected::Kind(DecodeErrorKind::NumberOutOfRange),
            ),
            (
                "kelvin array wrong bracket",
                golden.replacen(
                    "\"host_kelvin\":[343,353,363]",
                    "\"host_kelvin\":(343,353,363)",
                    1,
                ),
                Expected::Kind(DecodeErrorKind::UnexpectedCharacter('(')),
            ),
            (
                "kelvin value overflows u32",
                golden.replacen("\"fan_off_kelvin\":313", "\"fan_off_kelvin\":4294967296", 1),
                Expected::Kind(DecodeErrorKind::NumberOutOfRange),
            ),
            (
                "fan_off kelvin value not representable as celsius",
                golden.replacen("\"fan_off_kelvin\":313", "\"fan_off_kelvin\":4294967295", 1),
                Expected::Kind(DecodeErrorKind::InvalidThermalConfig(
                    ProtocolError::InvalidTemperature {
                        field: ThermalField::FanOff,
                        kelvin: 4_294_967_295,
                    },
                )),
            ),
            (
                "host kelvin value not representable as celsius",
                golden.replacen(
                    "\"host_kelvin\":[343,353,363]",
                    "\"host_kelvin\":[4294967295,353,363]",
                    1,
                ),
                Expected::Kind(DecodeErrorKind::InvalidThermalConfig(
                    ProtocolError::InvalidTemperature {
                        field: ThermalField::HostWarning,
                        kelvin: 4_294_967_295,
                    },
                )),
            ),
            (
                "sensor index out of sequence",
                golden.replacen("\"index\":1", "\"index\":5", 1),
                Expected::Kind(DecodeErrorKind::UnexpectedSensorIndex {
                    expected: 1,
                    found: 5,
                }),
            ),
            (
                "trailing content",
                format!("{golden}x"),
                Expected::Kind(DecodeErrorKind::TrailingContent),
            ),
            (
                "invalid escape",
                golden.replacen("Framework", "Frame\\qwork", 1),
                Expected::Kind(DecodeErrorKind::InvalidEscape('q')),
            ),
            (
                "invalid unicode escape (bad hex digit)",
                golden.replacen("Framework", "Frame\\u12G4work", 1),
                Expected::Kind(DecodeErrorKind::InvalidUnicodeEscape),
            ),
            (
                "truncated unicode escape",
                "{\"kind\":\"abc\\u12".to_owned(),
                Expected::Kind(DecodeErrorKind::InvalidUnicodeEscape),
            ),
            (
                "surrogate unicode escape",
                golden.replacen("Framework", "Frame\\ud800work", 1),
                Expected::Kind(DecodeErrorKind::InvalidUnicodeEscape),
            ),
            (
                "unescaped control character",
                golden.replacen("Framework", "Frame\u{0001}work", 1),
                Expected::Kind(DecodeErrorKind::UnescapedControlCharacter('\u{0001}')),
            ),
        ];

        for (label, text, expected) in cases {
            let error = decode(&text).unwrap_err();
            match expected {
                Expected::Truncated => {
                    assert_eq!(error, SnapshotError::Truncated, "case {label:?}");
                }
                Expected::Kind(kind) => {
                    let SnapshotError::Malformed(decode_error) = &error else {
                        panic!("case {label:?} produced {error:?}, expected Malformed({kind:?})");
                    };
                    assert_eq!(decode_error.kind, kind, "case {label:?}");
                }
            }
        }
    }

    #[test]
    fn load_rejects_an_unsupported_schema_version() {
        let fixture = RuntimeFixture::new();
        capture_original_snapshot(fixture.root(), &fingerprint(), sensors(), || 1).unwrap();
        let content = fs::read_to_string(fixture.snapshot_file()).unwrap();
        let bumped = content.replacen("\"schema_version\":1", "\"schema_version\":2", 1);
        fs::write(fixture.snapshot_file(), bumped).unwrap();
        fs::set_permissions(
            fixture.snapshot_file(),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();

        assert_eq!(
            load_original_snapshot(fixture.root()).unwrap_err(),
            SnapshotError::UnsupportedSchemaVersion(2)
        );
    }

    #[test]
    fn require_matching_fingerprint_accepts_the_same_platform_and_lists_every_mismatch_otherwise() {
        let fixture = RuntimeFixture::new();
        let outcome =
            capture_original_snapshot(fixture.root(), &fingerprint(), sensors(), || 1).unwrap();
        let CaptureOutcome::Created(snapshot) = outcome else {
            panic!("expected creation");
        };

        assert_eq!(
            snapshot.require_matching_fingerprint(&fingerprint()),
            Ok(())
        );

        let error = snapshot
            .require_matching_fingerprint(&different_fingerprint())
            .unwrap_err();
        let SnapshotError::FingerprintMismatch(mismatches) = error else {
            panic!("expected a fingerprint mismatch");
        };
        assert_eq!(mismatches.len(), 2);
        assert_eq!(mismatches[0].field, "sys_vendor");
        assert_eq!(mismatches[0].expected, "Framework");
        assert_eq!(mismatches[0].actual, "Other");
        assert_eq!(mismatches[1].field, "bios_version");
        let message = SnapshotError::FingerprintMismatch(mismatches).to_string();
        assert_eq!(
            message,
            "captured fingerprint mismatch: sys_vendor expected `Framework`, found `Other`; bios_version expected `03.20`, found `03.21`"
        );
    }

    fn golden_json() -> String {
        "{\"kind\":\"framework-fan-original-snapshot\",\"schema_version\":1,\"captured_at_unix_seconds\":1700000001,\"platform\":{\"sys_vendor\":\"Framework\",\"product_name\":\"Laptop 13 (AMD Ryzen 7040Series)\",\"product_version\":\"A7\",\"board_vendor\":\"Framework\",\"board_name\":\"FRANMDCP07\",\"board_version\":\"A7\",\"bios_vendor\":\"INSYDE Corp.\",\"bios_version\":\"03.20\",\"ec_build\":\"e0a4f2\",\"ec_board_version\":10},\"sensors\":[{\"index\":0,\"host_kelvin\":[343,353,363],\"host_release_kelvin\":[338,348,358],\"fan_off_kelvin\":313,\"fan_max_kelvin\":323},{\"index\":1,\"host_kelvin\":[344,354,364],\"host_release_kelvin\":[339,349,359],\"fan_off_kelvin\":314,\"fan_max_kelvin\":324},{\"index\":2,\"host_kelvin\":[345,355,365],\"host_release_kelvin\":[340,350,360],\"fan_off_kelvin\":315,\"fan_max_kelvin\":325},{\"index\":3,\"host_kelvin\":[346,356,366],\"host_release_kelvin\":[341,351,361],\"fan_off_kelvin\":316,\"fan_max_kelvin\":326}]}".to_owned()
    }

    #[test]
    fn encode_decode_round_trips_through_an_exact_golden_fixture() {
        let snapshot = OriginalSnapshot::new(fingerprint(), 1_700_000_001, sensors());
        let encoded = snapshot.encode();
        assert_eq!(encoded, golden_json());
        assert_eq!(decode(&encoded).unwrap(), snapshot);
    }

    #[test]
    fn escaped_platform_fields_round_trip_through_encode_and_decode() {
        let mut changed = identity();
        changed.sys_vendor = "Weird \"Vendor\"\\With\nControl\tChars".into();
        let fingerprint = PlatformFingerprint::from_identity(changed);
        let snapshot = OriginalSnapshot::new(fingerprint, 1, sensors());

        let encoded = snapshot.encode();
        assert!(encoded.contains("Weird \\\"Vendor\\\"\\\\With\\nControl\\tChars"));
        assert_eq!(decode(&encoded).unwrap(), snapshot);
    }

    #[test]
    fn decode_accepts_every_supported_escape_and_insignificant_whitespace() {
        let escaped_vendor = "\"Slash\\/Backspace\\bFormfeed\\fReturn\\rLetter\\u0041\"";
        let text = golden_json().replacen("\"Framework\"", escaped_vendor, 1);
        let text = format!(" \t\n{text}\n");

        let snapshot = decode(&text).unwrap();
        assert_eq!(
            snapshot.fingerprint().serialization_fields()[0].1,
            "Slash/Backspace\u{0008}Formfeed\u{000c}Return\rLetterA"
        );
    }

    #[test]
    fn decode_rejects_a_string_ending_right_after_a_backslash() {
        assert_eq!(
            decode("{\"kind\":\"abc\\").unwrap_err(),
            SnapshotError::Truncated
        );
    }

    #[test]
    fn decode_rejects_a_number_field_that_ends_before_any_digit() {
        let text = "{\"kind\":\"framework-fan-original-snapshot\",\"schema_version\":".to_owned();
        assert_eq!(decode(&text).unwrap_err(), SnapshotError::Truncated);
    }

    #[test]
    fn generated_valid_snapshots_round_trip_through_encode_and_decode() {
        let mut state = 0x4d59_5df4_d0f3_3173_u64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state
        };

        for _ in 0..2_048 {
            let mut identity = identity();
            identity.bios_version = format!("03.{:02}", next() % 100);
            let fingerprint = PlatformFingerprint::from_identity(identity);
            let captured_at = next();
            let sensors = std::array::from_fn::<_, 4, _>(|index| {
                let seed = u32::try_from(next() % 500).unwrap() + u32::try_from(index).unwrap() * 4;
                config(seed)
            });
            let snapshot = OriginalSnapshot::new(fingerprint, captured_at, sensors);
            let encoded = snapshot.encode();
            assert_eq!(decode(&encoded), Ok(snapshot));
        }
    }

    #[test]
    fn finish_link_failure_distinguishes_already_exists_from_other_io_errors() {
        assert_eq!(
            finish_link_failure(io::ErrorKind::AlreadyExists),
            Ok(CaptureOutcome::AlreadyPresent)
        );
        assert_eq!(
            finish_link_failure(io::ErrorKind::PermissionDenied),
            Err(SnapshotError::Rename(io::ErrorKind::PermissionDenied))
        );
    }

    #[test]
    fn snapshot_and_decode_errors_have_stable_diagnostic_messages() {
        assert_eq!(
            SnapshotError::UnsupportedSchemaVersion(7).to_string(),
            "unsupported snapshot schema version 7, expected 1"
        );
        assert_eq!(
            SnapshotError::Truncated.to_string(),
            "the snapshot file is truncated"
        );
        assert_eq!(
            SnapshotError::SnapshotTooLarge {
                limit: 100,
                actual: 200
            }
            .to_string(),
            "snapshot file is 200 bytes, exceeding the 100-byte limit"
        );
        assert_eq!(
            SnapshotError::RuntimeDirNotAbsolute(PathBuf::from("relative")).to_string(),
            "XDG_RUNTIME_DIR must be an absolute path, found `relative`"
        );
        let mismatch_message =
            SnapshotError::FingerprintMismatch(vec![crate::platform::FingerprintMismatch::new(
                "sys_vendor",
                "Framework",
                "Other",
            )])
            .to_string();
        assert!(mismatch_message.contains("sys_vendor expected `Framework`, found `Other`"));
    }

    #[test]
    fn max_snapshot_bytes_is_the_documented_sixteen_kibibyte_cap() {
        assert_eq!(MAX_SNAPSHOT_BYTES, 16_384);
    }

    #[test]
    fn next_temp_suffix_never_repeats_within_a_process() {
        let first = next_temp_suffix();
        let second = next_temp_suffix();
        assert_ne!(first, second);
    }

    #[test]
    fn cursor_bump_advances_and_agrees_with_peek() {
        let mut cursor = Cursor::new("ab");
        assert_eq!(cursor.offset(), 0);
        assert_eq!(cursor.peek(), Some('a'));
        assert_eq!(cursor.bump(), Some('a'));
        assert_eq!(cursor.offset(), 1);
        assert_eq!(cursor.peek(), Some('b'));
        assert_eq!(cursor.bump(), Some('b'));
        assert_eq!(cursor.offset(), 2);
        assert_eq!(cursor.peek(), None);
        assert_eq!(cursor.bump(), None);
    }

    #[test]
    fn decode_error_offsets_point_at_the_exact_problem_position() {
        assert_eq!(
            decode("not json at all").unwrap_err(),
            SnapshotError::Malformed(DecodeError {
                offset: 0,
                kind: DecodeErrorKind::UnexpectedCharacter('n'),
            })
        );

        let golden = golden_json();
        let text = golden.replacen("\"schema_version\":1", "\"schema_version\":01", 1);
        let expected_offset = text.find(":01").unwrap() + 1;
        assert_eq!(
            decode(&text).unwrap_err(),
            SnapshotError::Malformed(DecodeError {
                offset: expected_offset,
                kind: DecodeErrorKind::InvalidNumber,
            })
        );
    }

    #[test]
    fn every_snapshot_error_variant_has_a_display_message() {
        let cases: Vec<(SnapshotError, &str)> = vec![
            (
                SnapshotError::RuntimeDirNotSet,
                "XDG_RUNTIME_DIR is not set",
            ),
            (
                SnapshotError::RuntimeDirUnusable(io::ErrorKind::NotFound),
                "cannot use XDG_RUNTIME_DIR",
            ),
            (SnapshotError::RuntimeDirEscape, "escaped the runtime root"),
            (
                SnapshotError::RuntimeDirWrongOwnerOrMode,
                "unexpected owner or mode",
            ),
            (
                SnapshotError::Io(io::ErrorKind::Other),
                "snapshot I/O failure",
            ),
            (
                SnapshotError::Rename(io::ErrorKind::PermissionDenied),
                "cannot atomically install",
            ),
            (
                SnapshotError::SnapshotMissing,
                "no original snapshot has been captured",
            ),
            (
                SnapshotError::SnapshotEscape,
                "escaped the runtime root (symlink)",
            ),
            (SnapshotError::SnapshotNotRegularFile, "not a regular file"),
            (
                SnapshotError::SnapshotWrongOwnerOrMode,
                "unexpected owner or mode",
            ),
        ];
        for (error, needle) in cases {
            let message = error.to_string();
            assert!(message.contains(needle), "{error:?} -> {message}");
        }
    }

    #[test]
    fn every_decode_error_kind_has_a_display_message() {
        let cases: Vec<(DecodeErrorKind, &str)> = vec![
            (
                DecodeErrorKind::UnexpectedCharacter('x'),
                "unexpected character `x`",
            ),
            (DecodeErrorKind::UnexpectedEnd, "unexpected end"),
            (
                DecodeErrorKind::UnescapedControlCharacter('\u{1}'),
                "unescaped control character",
            ),
            (DecodeErrorKind::InvalidEscape('q'), "invalid escape `\\q`"),
            (
                DecodeErrorKind::InvalidUnicodeEscape,
                "invalid `\\u` escape",
            ),
            (DecodeErrorKind::InvalidNumber, "invalid number"),
            (DecodeErrorKind::NumberOutOfRange, "number out of range"),
            (DecodeErrorKind::ExpectedKey("kind"), "expected key `kind`"),
            (
                DecodeErrorKind::UnexpectedKind,
                "unexpected snapshot kind marker",
            ),
            (
                DecodeErrorKind::UnexpectedSensorIndex {
                    expected: 1,
                    found: 2,
                },
                "expected sensor index 1, found 2",
            ),
            (
                DecodeErrorKind::InvalidThermalConfig(
                    crate::ec::protocol::ProtocolError::SizeOverflow { size: 1 },
                ),
                "invalid thermal configuration",
            ),
            (DecodeErrorKind::TrailingContent, "trailing content"),
            (DecodeErrorKind::InvalidUtf8, "not valid UTF-8"),
        ];
        for (kind, needle) in cases {
            let message = kind.to_string();
            assert!(message.contains(needle), "{kind:?} -> {message}");

            let decode_error = DecodeError { offset: 3, kind };
            assert_eq!(
                decode_error.to_string(),
                format!("byte offset 3: {message}")
            );
            assert_eq!(
                SnapshotError::Malformed(decode_error).to_string(),
                format!("malformed snapshot: {decode_error}")
            );
        }
    }
}
