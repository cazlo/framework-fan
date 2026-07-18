//! Root-confined host text readers and platform-identity parsing.

use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::platform::{EcVersion, IdentityField, PlatformIdentity};

/// Stable category for a root-confined filesystem failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadFailureKind {
    /// The requested path did not exist.
    Missing,
    /// The process lacks permission to read the path.
    PermissionDenied,
    /// Canonical resolution left the injected root.
    PathEscape,
    /// A relative path contained disallowed components.
    MalformedPath,
    /// The requested path was not a regular file.
    NotFile,
    /// Bytes were not valid UTF-8 text.
    InvalidData,
    /// Another I/O failure occurred.
    Io,
}

/// A failed read relative to an injected root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadFailure {
    /// Relative path requested by the parser.
    pub path: PathBuf,
    /// Stable failure category.
    pub kind: ReadFailureKind,
}

impl fmt::Display for ReadFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "cannot read {}: {:?}",
            self.path.display(),
            self.kind
        )
    }
}

impl Error for ReadFailure {}

/// Narrow seam used by deterministic identity and hwmon tests.
pub trait RootedFileReader {
    /// Reads one UTF-8 file addressed relative to the injected root.
    ///
    /// # Errors
    ///
    /// Returns a stable root-confined read failure.
    fn read_text(&self, relative: &Path) -> Result<String, ReadFailure>;

    /// Lists direct child names in deterministic order.
    ///
    /// # Errors
    ///
    /// Returns a stable root-confined directory-read failure.
    fn list_names(&self, relative: &Path) -> Result<Vec<String>, ReadFailure>;
}

/// A canonical root that rejects non-relative and escaping paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecureRoot {
    root: PathBuf,
    allowed_targets: Vec<PathBuf>,
}

impl SecureRoot {
    /// Canonicalizes an explicit fixture or production root.
    ///
    /// # Errors
    ///
    /// Returns the underlying error if the root cannot be canonicalized.
    pub fn open(root: impl AsRef<Path>) -> io::Result<Self> {
        fs::canonicalize(root).map(|root| Self {
            root,
            allowed_targets: Vec::new(),
        })
    }

    pub(crate) fn allow_canonical_target(
        &mut self,
        allowed_target: impl AsRef<Path>,
    ) -> io::Result<()> {
        self.allowed_targets.push(fs::canonicalize(allowed_target)?);
        Ok(())
    }

    fn resolve(&self, relative: &Path) -> Result<PathBuf, ReadFailure> {
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(ReadFailure {
                path: relative.to_owned(),
                kind: ReadFailureKind::MalformedPath,
            });
        }
        let joined = self.root.join(relative);
        let resolved = fs::canonicalize(&joined).map_err(|error| ReadFailure {
            path: relative.to_owned(),
            kind: classify_io(&error),
        })?;
        if !resolved.starts_with(&self.root)
            && !self
                .allowed_targets
                .iter()
                .any(|target| resolved.starts_with(target))
        {
            return Err(ReadFailure {
                path: relative.to_owned(),
                kind: ReadFailureKind::PathEscape,
            });
        }
        Ok(resolved)
    }
}

impl RootedFileReader for SecureRoot {
    fn read_text(&self, relative: &Path) -> Result<String, ReadFailure> {
        let resolved = self.resolve(relative)?;
        if !resolved.is_file() {
            return Err(ReadFailure {
                path: relative.to_owned(),
                kind: ReadFailureKind::NotFile,
            });
        }
        fs::read_to_string(resolved).map_err(|error| ReadFailure {
            path: relative.to_owned(),
            kind: classify_io(&error),
        })
    }

    fn list_names(&self, relative: &Path) -> Result<Vec<String>, ReadFailure> {
        let resolved = if relative.as_os_str().is_empty() {
            self.root.clone()
        } else {
            self.resolve(relative)?
        };
        let entries = fs::read_dir(resolved).map_err(|error| ReadFailure {
            path: relative.to_owned(),
            kind: classify_io(&error),
        })?;
        let mut names = Vec::new();
        for entry in entries {
            let entry = map_directory_entry(relative, entry)?;
            let name = entry.file_name().into_string().map_err(|_| ReadFailure {
                path: relative.to_owned(),
                kind: ReadFailureKind::InvalidData,
            })?;
            names.push(name);
        }
        names.sort();
        Ok(names)
    }
}

fn map_directory_entry(
    path: &Path,
    entry: io::Result<fs::DirEntry>,
) -> Result<fs::DirEntry, ReadFailure> {
    entry.map_err(|error| read_failure(path, &error))
}

fn read_failure(path: &Path, error: &io::Error) -> ReadFailure {
    ReadFailure {
        path: path.to_owned(),
        kind: classify_io(error),
    }
}

fn classify_io(error: &io::Error) -> ReadFailureKind {
    match error.kind() {
        io::ErrorKind::NotFound => ReadFailureKind::Missing,
        io::ErrorKind::PermissionDenied => ReadFailureKind::PermissionDenied,
        io::ErrorKind::InvalidData => ReadFailureKind::InvalidData,
        _ => ReadFailureKind::Io,
    }
}

/// Invalid contents of a specific identity field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityValueError {
    /// The normalized field was empty.
    Empty,
    /// The field had invalid syntax or control characters.
    Malformed,
    /// A required EC report component was absent.
    MissingPart,
    /// Repeated EC report components disagreed.
    Conflicting,
}

/// Field-specific platform identity read or parse failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityError {
    /// Filesystem access failed.
    Read {
        /// Field being read.
        field: IdentityField,
        /// Stable failure category.
        kind: ReadFailureKind,
    },
    /// File contents were not one valid identity value.
    Invalid {
        /// Invalid field.
        field: IdentityField,
        /// Stable content failure category.
        kind: IdentityValueError,
    },
}

impl fmt::Display for IdentityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { field, kind } => write!(formatter, "cannot read {field}: {kind:?}"),
            Self::Invalid { field, kind } => write!(formatter, "invalid {field}: {kind:?}"),
        }
    }
}

impl Error for IdentityError {}

/// Reads every supported identity field from explicit root-confined seams.
///
/// # Errors
///
/// Returns the first failure in stable fingerprint order.
pub fn read_platform_identity(
    dmi: &impl RootedFileReader,
    ec: &impl RootedFileReader,
) -> Result<PlatformIdentity, IdentityError> {
    let read_dmi = |field: IdentityField| {
        let raw = read_field(dmi, Path::new(field.file_name()), field)?;
        parse_dmi_value(field, &raw)
    };
    let sys_vendor = read_dmi(IdentityField::SysVendor)?;
    let product_name = read_dmi(IdentityField::ProductName)?;
    let product_version = read_dmi(IdentityField::ProductVersion)?;
    let board_vendor = read_dmi(IdentityField::BoardVendor)?;
    let board_name = read_dmi(IdentityField::BoardName)?;
    let board_version = read_dmi(IdentityField::BoardVersion)?;
    let bios_vendor = read_dmi(IdentityField::BiosVendor)?;
    let bios_version = read_dmi(IdentityField::BiosVersion)?;
    let raw_ec = read_field(ec, Path::new("version"), IdentityField::EcVersion)?;
    let ec_version = parse_ec_version(&raw_ec)?;
    Ok(PlatformIdentity {
        sys_vendor,
        product_name,
        product_version,
        board_vendor,
        board_name,
        board_version,
        bios_vendor,
        bios_version,
        ec_version,
    })
}

fn read_field(
    reader: &impl RootedFileReader,
    path: &Path,
    field: IdentityField,
) -> Result<String, IdentityError> {
    reader.read_text(path).map_err(|failure| {
        if failure.kind == ReadFailureKind::InvalidData {
            IdentityError::Invalid {
                field,
                kind: IdentityValueError::Malformed,
            }
        } else {
            IdentityError::Read {
                field,
                kind: failure.kind,
            }
        }
    })
}

fn parse_dmi_value(field: IdentityField, raw: &str) -> Result<String, IdentityError> {
    let value = raw.trim_end_matches(['\r', '\n']);
    let kind = if value.is_empty() {
        Some(IdentityValueError::Empty)
    } else if value.trim() != value || value.chars().any(char::is_control) {
        Some(IdentityValueError::Malformed)
    } else {
        None
    };
    kind.map_or_else(
        || Ok(value.to_owned()),
        |kind| Err(IdentityError::Invalid { field, kind }),
    )
}

fn parse_ec_version(raw: &str) -> Result<EcVersion, IdentityError> {
    if raw.trim().is_empty() {
        return Err(invalid_ec(IdentityValueError::Empty));
    }
    if raw.chars().any(|character| {
        character.is_control() && character != '\n' && character != '\r' && character != '\t'
    }) {
        return Err(invalid_ec(IdentityValueError::Malformed));
    }

    let mut readonly_build = None;
    let mut writable_build = None;
    let mut build_info = None;
    let mut board_version = None;
    for line in raw.lines() {
        if let Some((key, value)) = line.split_once(':') {
            match key.trim() {
                "RO version" => set_ec_build(&mut readonly_build, parse_ec_build(value)?)?,
                "RW version" => set_ec_build(&mut writable_build, parse_ec_build(value)?)?,
                "Build info" => set_ec_build(&mut build_info, parse_ec_build(value)?)?,
                "Board version" => {
                    let parsed = value
                        .trim()
                        .parse::<u32>()
                        .map_err(|_| invalid_ec(IdentityValueError::Malformed))?;
                    if board_version.is_some_and(|existing| existing != parsed) {
                        return Err(invalid_ec(IdentityValueError::Conflicting));
                    }
                    board_version = Some(parsed);
                }
                _ => {}
            }
        }
    }
    let (Some(readonly_build), Some(writable_build), Some(build_info), Some(board_version)) =
        (readonly_build, writable_build, build_info, board_version)
    else {
        return Err(invalid_ec(IdentityValueError::MissingPart));
    };
    if readonly_build != writable_build || readonly_build != build_info {
        return Err(invalid_ec(IdentityValueError::Conflicting));
    }
    Ok(EcVersion::new(
        readonly_build.to_owned(),
        board_version,
        raw.to_owned(),
    ))
}

fn parse_ec_build(value: &str) -> Result<&str, IdentityError> {
    let (_, suffix) = value
        .split_once("-ec:")
        .ok_or_else(|| invalid_ec(IdentityValueError::Malformed))?;
    let build = suffix
        .split(|character: char| character == ',' || character.is_whitespace())
        .next()
        .unwrap_or_default();
    if !(6..=40).contains(&build.len()) || !build.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(invalid_ec(IdentityValueError::Malformed));
    }
    Ok(build)
}

fn set_ec_build<'a>(slot: &mut Option<&'a str>, build: &'a str) -> Result<(), IdentityError> {
    if slot.is_some_and(|existing| existing != build) {
        return Err(invalid_ec(IdentityValueError::Conflicting));
    }
    *slot = Some(build);
    Ok(())
}

fn invalid_ec(kind: IdentityValueError) -> IdentityError {
    IdentityError::Invalid {
        field: IdentityField::EcVersion,
        kind,
    }
}

#[cfg(not(test))]
const DMI_ROOT: &str = "/sys/class/dmi/id";
#[cfg(not(test))]
const EC_ROOT: &str = "/sys/class/chromeos/cros_ec";

/// Reads the production Linux identity paths.
///
/// This constructor is absent from unit-test builds so ordinary tests cannot
/// accidentally resolve host sysfs paths.
///
/// # Errors
///
/// Returns the first field-specific root, read, or parse failure.
#[cfg(not(test))]
pub fn read_default_platform_identity() -> Result<PlatformIdentity, IdentityError> {
    let dmi = SecureRoot::open(DMI_ROOT).map_err(|error| IdentityError::Read {
        field: IdentityField::SysVendor,
        kind: classify_io(&error),
    })?;
    let ec = SecureRoot::open(EC_ROOT).map_err(|error| IdentityError::Read {
        field: IdentityField::EcVersion,
        kind: classify_io(&error),
    })?;
    read_platform_identity(&dmi, &ec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TREE: AtomicU64 = AtomicU64::new(0);

    struct TestTree(PathBuf);

    impl TestTree {
        fn new() -> Self {
            let sequence = NEXT_TREE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "framework-fan-host-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn root(&self) -> &Path {
            &self.0
        }

        fn write(&self, relative: &str, value: &str) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, value).unwrap();
        }
    }

    impl Drop for TestTree {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    const EC_VERSION: &str = "RO version:    azalea_v3.4.113405-ec:e0a4f2,os\n\
RW version:    azalea_v3.4.113405-ec:e0a4f2,os\n\
Build info:    azalea_v3.4.113405-ec:e0a4f2,os\n\
Board version: 10\n";

    fn supported_tree() -> TestTree {
        let tree = TestTree::new();
        for (name, value) in [
            ("dmi/sys_vendor", "Framework\n"),
            ("dmi/product_name", "Laptop 13 (AMD Ryzen 7040Series)\n"),
            ("dmi/product_version", "A7\n"),
            ("dmi/board_vendor", "Framework\n"),
            ("dmi/board_name", "FRANMDCP07\n"),
            ("dmi/board_version", "A7\n"),
            ("dmi/bios_vendor", "INSYDE Corp.\n"),
            ("dmi/bios_version", "03.20\n"),
            ("ec/version", EC_VERSION),
        ] {
            tree.write(name, value);
        }
        tree
    }

    struct FailingReader<'a> {
        inner: &'a dyn RootedFileReader,
        path: PathBuf,
        kind: ReadFailureKind,
    }

    impl<'a> FailingReader<'a> {
        fn new(inner: &'a dyn RootedFileReader, path: &str, kind: io::ErrorKind) -> Self {
            Self {
                inner,
                path: path.into(),
                kind: classify_io(&io::Error::from(kind)),
            }
        }
    }

    impl RootedFileReader for FailingReader<'_> {
        fn read_text(&self, relative: &Path) -> Result<String, ReadFailure> {
            if relative == self.path {
                Err(ReadFailure {
                    path: relative.to_owned(),
                    kind: self.kind,
                })
            } else {
                self.inner.read_text(relative)
            }
        }

        fn list_names(&self, relative: &Path) -> Result<Vec<String>, ReadFailure> {
            self.inner.list_names(relative)
        }
    }

    #[test]
    fn exact_fixture_identity_is_parsed_with_raw_ec_report() {
        let tree = supported_tree();
        let dmi = SecureRoot::open(tree.root().join("dmi")).unwrap();
        let ec = SecureRoot::open(tree.root().join("ec")).unwrap();
        let identity = read_platform_identity(&dmi, &ec).unwrap();
        assert_eq!(identity.ec_version.build(), "e0a4f2");
        assert_eq!(identity.ec_version.board_version(), 10);
        assert_eq!(identity.ec_version.raw(), EC_VERSION);
    }

    #[test]
    fn every_dmi_field_has_a_specific_missing_empty_malformed_and_permission_error() {
        for field in IdentityField::DMI {
            let tree = supported_tree();
            let path = tree.root().join("dmi").join(field.file_name());
            fs::remove_file(&path).unwrap();
            let dmi = SecureRoot::open(tree.root().join("dmi")).unwrap();
            let ec = SecureRoot::open(tree.root().join("ec")).unwrap();
            assert_eq!(
                read_platform_identity(&dmi, &ec).unwrap_err(),
                IdentityError::Read {
                    field,
                    kind: ReadFailureKind::Missing,
                }
            );

            fs::write(&path, "\n").unwrap();
            assert_eq!(
                read_platform_identity(&dmi, &ec).unwrap_err(),
                IdentityError::Invalid {
                    field,
                    kind: IdentityValueError::Empty,
                }
            );

            fs::write(&path, "bad\0value\n").unwrap();
            assert_eq!(
                read_platform_identity(&dmi, &ec).unwrap_err(),
                IdentityError::Invalid {
                    field,
                    kind: IdentityValueError::Malformed,
                }
            );

            let denied =
                FailingReader::new(&dmi, field.file_name(), io::ErrorKind::PermissionDenied);
            assert_eq!(
                read_platform_identity(&denied, &ec).unwrap_err(),
                IdentityError::Read {
                    field,
                    kind: ReadFailureKind::PermissionDenied,
                }
            );
        }
    }

    #[test]
    fn ec_version_rejects_missing_empty_malformed_conflicting_and_denied_input() {
        let cases = [
            ("\n", IdentityValueError::Empty),
            ("Board version: 10\n", IdentityValueError::MissingPart),
            (
                "RO version: azalea-ec:e0a4f2,os\n",
                IdentityValueError::MissingPart,
            ),
            (
                "RO version: azalea-ec:bad,os\nBoard version: 10\n",
                IdentityValueError::Malformed,
            ),
            (
                "RO version: azalea-ec:e0a4f2,os\0\nBoard version: 10\n",
                IdentityValueError::Malformed,
            ),
            (
                "RO version: azalea-ec:e0a4f2,os\nBoard version: ten\n",
                IdentityValueError::Malformed,
            ),
            (
                "RO version: malformed\nRW version: azalea-ec:e0a4f2,os\nBuild info: azalea-ec:e0a4f2,os\nBoard version: 10\n",
                IdentityValueError::Malformed,
            ),
            (
                "RO version: azalea-ec:e0a4f2,os\nRW version: azalea-ec:ffffff,os\nBuild info: azalea-ec:e0a4f2,os\nBoard version: 10\n",
                IdentityValueError::Conflicting,
            ),
            (
                "RO version: azalea-ec:e0a4f2,os\nRO version: azalea-ec:ffffff,os\nRW version: azalea-ec:e0a4f2,os\nBuild info: azalea-ec:e0a4f2,os\nBoard version: 10\n",
                IdentityValueError::Conflicting,
            ),
            (
                "RO version: azalea-ec:e0a4f2,os\nBoard version: 10\nBoard version: 11\n",
                IdentityValueError::Conflicting,
            ),
        ];

        for (value, kind) in cases {
            let tree = supported_tree();
            tree.write("ec/version", value);
            let dmi = SecureRoot::open(tree.root().join("dmi")).unwrap();
            let ec = SecureRoot::open(tree.root().join("ec")).unwrap();
            assert_eq!(
                read_platform_identity(&dmi, &ec).unwrap_err(),
                IdentityError::Invalid {
                    field: IdentityField::EcVersion,
                    kind,
                }
            );
        }

        let tree = supported_tree();
        let dmi = SecureRoot::open(tree.root().join("dmi")).unwrap();
        let ec = SecureRoot::open(tree.root().join("ec")).unwrap();
        let denied = FailingReader::new(&ec, "version", io::ErrorKind::PermissionDenied);
        assert_eq!(
            read_platform_identity(&dmi, &denied).unwrap_err(),
            IdentityError::Read {
                field: IdentityField::EcVersion,
                kind: ReadFailureKind::PermissionDenied,
            }
        );
    }

    #[test]
    fn ec_version_requires_exact_ro_rw_and_build_info_fields_without_normalizing_case() {
        let fields = [
            ("RO version", "azalea_v3.4.113405-ec:e0a4f2,os"),
            ("RW version", "azalea_v3.4.113405-ec:e0a4f2,os"),
            ("Build info", "azalea_v3.4.113405-ec:e0a4f2,os"),
        ];
        for missing in ["RO version", "RW version", "Build info"] {
            let mut report = String::new();
            for (field, value) in fields {
                if field != missing {
                    report.push_str(field);
                    report.push_str(": ");
                    report.push_str(value);
                    report.push('\n');
                }
            }
            report.push_str("Board version: 10\n");
            assert_eq!(
                parse_ec_version(&report),
                Err(invalid_ec(IdentityValueError::MissingPart)),
                "missing {missing}"
            );
        }

        let uppercase = parse_ec_version(
            "RO version: azalea-ec:E0A4F2,os\n\
RW version: azalea-ec:E0A4F2,os\n\
Build info: azalea-ec:E0A4F2,os\n\
Board version: 10\n",
        )
        .unwrap();
        assert_eq!(uppercase.build(), "E0A4F2");
        let tree = supported_tree();
        tree.write("ec/version", uppercase.raw());
        let dmi = SecureRoot::open(tree.root().join("dmi")).unwrap();
        let ec = SecureRoot::open(tree.root().join("ec")).unwrap();
        let identity = read_platform_identity(&dmi, &ec).unwrap();
        let mismatch = crate::platform::SUPPORTED_PLATFORM
            .match_identity(&identity)
            .unwrap_err();
        assert_eq!(mismatch.mismatches()[0].field, "ec_build");
        assert_eq!(mismatch.mismatches()[0].actual, "E0A4F2");

        let report = "Diagnostic: unrelated-ec:ffffff,os\n\
RO version: azalea-ec:e0a4f2,os\n\
RW version: azalea-ec:e0a4f2,os\n\
Build info: azalea-ec:e0a4f2,os\n\
Board version: 10\n";
        assert_eq!(parse_ec_version(report).unwrap().build(), "e0a4f2");
    }

    #[test]
    fn repeated_recognized_ec_fields_must_repeat_the_exact_same_build() {
        let identical = "RO version: azalea-ec:e0a4f2,os\n\
RO version: azalea-ec:e0a4f2,os\n\
RW version: azalea-ec:e0a4f2,os\n\
Build info: azalea-ec:e0a4f2,os\n\
Board version: 10\n";
        assert_eq!(parse_ec_version(identical).unwrap().build(), "e0a4f2");

        let conflicting = "RO version: azalea-ec:e0a4f2,os\n\
RO version: azalea-ec:ffffff,os\n\
RW version: azalea-ec:ffffff,os\n\
Build info: azalea-ec:ffffff,os\n\
Board version: 10\n";
        assert_eq!(
            parse_ec_version(conflicting),
            Err(invalid_ec(IdentityValueError::Conflicting))
        );
    }

    #[cfg(unix)]
    #[test]
    fn secure_root_rejects_symlink_escape_and_malformed_relative_paths() {
        use std::os::unix::fs::symlink;

        let tree = supported_tree();
        let outside = TestTree::new();
        outside.write("sys_vendor", "Framework\n");
        fs::remove_file(tree.root().join("dmi/sys_vendor")).unwrap();
        symlink(
            outside.root().join("sys_vendor"),
            tree.root().join("dmi/sys_vendor"),
        )
        .unwrap();
        let dmi = SecureRoot::open(tree.root().join("dmi")).unwrap();
        let ec = SecureRoot::open(tree.root().join("ec")).unwrap();
        assert_eq!(
            read_platform_identity(&dmi, &ec).unwrap_err(),
            IdentityError::Read {
                field: IdentityField::SysVendor,
                kind: ReadFailureKind::PathEscape,
            }
        );
        let mut kernel_class_root = dmi.clone();
        kernel_class_root
            .allow_canonical_target(outside.root())
            .unwrap();
        assert_eq!(
            kernel_class_root
                .read_text(Path::new("sys_vendor"))
                .unwrap(),
            "Framework\n"
        );
        assert_eq!(
            dmi.read_text(Path::new("../outside")).unwrap_err().kind,
            ReadFailureKind::MalformedPath
        );
        assert_eq!(
            dmi.read_text(Path::new("")).unwrap_err().kind,
            ReadFailureKind::MalformedPath
        );
    }

    #[test]
    fn secure_root_and_identity_map_remaining_text_and_io_boundaries() {
        let tree = supported_tree();
        tree.write("dmi/subdir/value", "value");
        let dmi = SecureRoot::open(tree.root().join("dmi")).unwrap();
        let ec = SecureRoot::open(tree.root().join("ec")).unwrap();

        assert_eq!(
            dmi.read_text(Path::new("subdir")).unwrap_err().kind,
            ReadFailureKind::NotFile
        );
        assert_eq!(dmi.list_names(Path::new("subdir")).unwrap(), ["value"]);
        assert_eq!(
            dmi.list_names(Path::new("sys_vendor")).unwrap_err().kind,
            ReadFailureKind::Io
        );
        assert_eq!(
            classify_io(&io::Error::from(io::ErrorKind::WouldBlock)),
            ReadFailureKind::Io
        );
        assert_eq!(
            read_failure(
                Path::new("entry"),
                &io::Error::from(io::ErrorKind::PermissionDenied),
            ),
            ReadFailure {
                path: PathBuf::from("entry"),
                kind: ReadFailureKind::PermissionDenied,
            }
        );
        assert_eq!(
            map_directory_entry(
                Path::new("entries"),
                Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            )
            .unwrap_err(),
            ReadFailure {
                path: PathBuf::from("entries"),
                kind: ReadFailureKind::PermissionDenied,
            }
        );

        fs::write(tree.root().join("dmi/sys_vendor"), [0xff]).unwrap();
        let failure = dmi.read_text(Path::new("sys_vendor")).unwrap_err();
        assert_eq!(failure.kind, ReadFailureKind::InvalidData);
        assert!(failure.to_string().contains("sys_vendor"));
        assert_eq!(
            read_platform_identity(&dmi, &ec).unwrap_err(),
            IdentityError::Invalid {
                field: IdentityField::SysVendor,
                kind: IdentityValueError::Malformed,
            }
        );

        fs::write(tree.root().join("dmi/sys_vendor"), " Framework\n").unwrap();
        let error = read_platform_identity(&dmi, &ec).unwrap_err();
        assert_eq!(
            error,
            IdentityError::Invalid {
                field: IdentityField::SysVendor,
                kind: IdentityValueError::Malformed,
            }
        );
        assert_eq!(error.to_string(), "invalid sys_vendor: Malformed");
        assert_eq!(
            IdentityError::Read {
                field: IdentityField::EcVersion,
                kind: ReadFailureKind::PermissionDenied,
            }
            .to_string(),
            "cannot read version: PermissionDenied"
        );

        let parsed = parse_ec_version(
            "unstructured diagnostic line\n\
RO version: azalea-ec:e0a4f2,os\n\
RW version: azalea-ec:e0a4f2,os\n\
Build info: azalea-ec:e0a4f2,os\n\
Board version: 10\n",
        )
        .unwrap();
        assert_eq!(parsed.build(), "e0a4f2");

        fs::remove_file(tree.root().join("dmi/sys_vendor")).unwrap();
        tree.write("ec/version", "bad EC report");
        assert_eq!(
            read_platform_identity(&dmi, &ec).unwrap_err(),
            IdentityError::Read {
                field: IdentityField::SysVendor,
                kind: ReadFailureKind::Missing,
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn directory_listing_rejects_non_utf8_child_names() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let tree = supported_tree();
        let directory = tree.root().join("dmi/non_utf8");
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join(OsString::from_vec(vec![0xff])), "value").unwrap();
        let dmi = SecureRoot::open(tree.root().join("dmi")).unwrap();
        assert_eq!(
            dmi.list_names(Path::new("non_utf8")).unwrap_err().kind,
            ReadFailureKind::InvalidData
        );

        let forwarding = FailingReader::new(&dmi, "unused", io::ErrorKind::PermissionDenied);
        assert_eq!(
            forwarding.list_names(Path::new("subdir")).unwrap_err().kind,
            ReadFailureKind::Missing
        );
    }
}
