//! Exact supported-platform definitions.
//!
//! This module contains no filesystem paths or readers. Host input is parsed by
//! [`crate::host`], then matched here without best-effort guesses.

use std::error::Error;
use std::fmt;

use crate::thermal::{Celsius, SensorIndex};

/// A DMI or EC identity field used in diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IdentityField {
    /// DMI system manufacturer.
    SysVendor,
    /// DMI product name.
    ProductName,
    /// DMI product revision.
    ProductVersion,
    /// DMI board manufacturer.
    BoardVendor,
    /// DMI board name.
    BoardName,
    /// DMI board revision.
    BoardVersion,
    /// BIOS manufacturer.
    BiosVendor,
    /// BIOS version.
    BiosVersion,
    /// EC version report, including build and board revision.
    EcVersion,
}

impl IdentityField {
    /// DMI fields in their stable fingerprint order.
    pub const DMI: [Self; 8] = [
        Self::SysVendor,
        Self::ProductName,
        Self::ProductVersion,
        Self::BoardVendor,
        Self::BoardName,
        Self::BoardVersion,
        Self::BiosVendor,
        Self::BiosVersion,
    ];

    /// Relative sysfs file name for a DMI field.
    #[must_use]
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::SysVendor => "sys_vendor",
            Self::ProductName => "product_name",
            Self::ProductVersion => "product_version",
            Self::BoardVendor => "board_vendor",
            Self::BoardName => "board_name",
            Self::BoardVersion => "board_version",
            Self::BiosVendor => "bios_vendor",
            Self::BiosVersion => "bios_version",
            Self::EcVersion => "version",
        }
    }

    /// Stable machine-readable field name.
    #[must_use]
    pub const fn serialization_name(self) -> &'static str {
        self.file_name()
    }
}

impl fmt::Display for IdentityField {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.serialization_name())
    }
}

/// Parsed EC identity with the complete report retained for diagnostics.
#[derive(Debug, Clone)]
pub struct EcVersion {
    build: String,
    board_version: u32,
    raw: String,
}

impl EcVersion {
    pub(crate) fn new(build: String, board_version: u32, raw: String) -> Self {
        Self {
            build,
            board_version,
            raw,
        }
    }

    /// Normalized EC build identifier.
    #[must_use]
    pub fn build(&self) -> &str {
        &self.build
    }

    /// Numeric EC board revision.
    #[must_use]
    pub const fn board_version(&self) -> u32 {
        self.board_version
    }

    /// Exact text read from the EC version report.
    #[must_use]
    pub fn raw(&self) -> &str {
        &self.raw
    }
}

impl PartialEq for EcVersion {
    fn eq(&self, other: &Self) -> bool {
        self.build == other.build && self.board_version == other.board_version
    }
}

impl Eq for EcVersion {}

/// Fully parsed host identity before support matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformIdentity {
    /// DMI system manufacturer.
    pub sys_vendor: String,
    /// DMI product name.
    pub product_name: String,
    /// DMI product revision.
    pub product_version: String,
    /// DMI board manufacturer.
    pub board_vendor: String,
    /// DMI board name.
    pub board_name: String,
    /// DMI board revision.
    pub board_version: String,
    /// BIOS manufacturer.
    pub bios_vendor: String,
    /// BIOS version.
    pub bios_version: String,
    /// Parsed and raw EC identity.
    pub ec_version: EcVersion,
}

/// An identity proven to match the complete supported fingerprint.
///
/// Fields are private so callers cannot construct or modify proof of a match:
///
/// ```compile_fail
/// use framework_fan::platform::PlatformFingerprint;
/// fn forge(fingerprint: &mut PlatformFingerprint) {
///     fingerprint.sys_vendor = "Other".to_owned();
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformFingerprint {
    /// DMI system manufacturer.
    sys_vendor: String,
    /// DMI product name.
    product_name: String,
    /// DMI product revision.
    product_version: String,
    /// DMI board manufacturer.
    board_vendor: String,
    /// DMI board name.
    board_name: String,
    /// DMI board revision.
    board_version: String,
    /// BIOS manufacturer.
    bios_vendor: String,
    /// BIOS version.
    bios_version: String,
    /// Parsed and raw EC identity.
    ec_version: EcVersion,
}

impl PlatformFingerprint {
    /// Rebuilds a fingerprint from its component fields.
    ///
    /// Crate-internal: production code reaches this only through
    /// [`SupportedPlatform::match_identity`]'s successful match. [`crate::snapshot`]
    /// also uses it to reconstruct the fingerprint recorded in a decoded boot
    /// snapshot from the same field set [`PlatformFingerprint::serialization_fields`]
    /// persists, without widening the public API with a second unchecked
    /// public constructor.
    pub(crate) fn from_identity(identity: PlatformIdentity) -> Self {
        Self {
            sys_vendor: identity.sys_vendor,
            product_name: identity.product_name,
            product_version: identity.product_version,
            board_vendor: identity.board_vendor,
            board_name: identity.board_name,
            board_version: identity.board_version,
            bios_vendor: identity.bios_vendor,
            bios_version: identity.bios_version,
            ec_version: identity.ec_version,
        }
    }

    /// Returns the matched EC identity, including its retained raw report.
    #[must_use]
    pub const fn ec_version(&self) -> &EcVersion {
        &self.ec_version
    }

    /// Returns stable, ordered fields for future serializers.
    #[must_use]
    pub fn serialization_fields(&self) -> Vec<(&'static str, String)> {
        vec![
            ("sys_vendor", self.sys_vendor.clone()),
            ("product_name", self.product_name.clone()),
            ("product_version", self.product_version.clone()),
            ("board_vendor", self.board_vendor.clone()),
            ("board_name", self.board_name.clone()),
            ("board_version", self.board_version.clone()),
            ("bios_vendor", self.bios_vendor.clone()),
            ("bios_version", self.bios_version.clone()),
            ("ec_build", self.ec_version.build.clone()),
            (
                "ec_board_version",
                self.ec_version.board_version.to_string(),
            ),
        ]
    }
}

/// Expected sensor at one exact Linux hwmon slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensorDefinition {
    /// Zero-based EC sensor slot.
    pub index: u8,
    /// One-based Linux `tempN` slot.
    pub hwmon_slot: u8,
    /// Exact `tempN_label` contents.
    pub label: &'static str,
}

/// Exact sensor layout for the supported laptop.
pub const SUPPORTED_SENSORS: [SensorDefinition; 4] = [
    SensorDefinition {
        index: 0,
        hwmon_slot: 1,
        label: "local_f75303@4d",
    },
    SensorDefinition {
        index: 1,
        hwmon_slot: 2,
        label: "cpu_f75303@4d",
    },
    SensorDefinition {
        index: 2,
        hwmon_slot: 3,
        label: "ddr_f75303@4d",
    },
    SensorDefinition {
        index: 3,
        hwmon_slot: 4,
        label: "cpu@4c",
    },
];

/// Exact identity allowlist for the Framework Laptop 13 AMD Ryzen 7040 Series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupportedPlatform {
    /// Short definition name for diagnostics.
    pub name: &'static str,
}

/// The only currently supported platform definition.
pub const SUPPORTED_PLATFORM: SupportedPlatform = SupportedPlatform {
    name: "framework-laptop-13-amd-ryzen-7040-a7-bios-03.20-ec-e0a4f2",
};

impl SupportedPlatform {
    /// Requires equality with every allowlisted identity field.
    ///
    /// # Errors
    ///
    /// Returns all mismatches in stable fingerprint order.
    pub fn match_identity(
        self,
        identity: &PlatformIdentity,
    ) -> Result<PlatformFingerprint, PlatformMismatch> {
        let actual = [
            identity.sys_vendor.as_str(),
            identity.product_name.as_str(),
            identity.product_version.as_str(),
            identity.board_vendor.as_str(),
            identity.board_name.as_str(),
            identity.board_version.as_str(),
            identity.bios_vendor.as_str(),
            identity.bios_version.as_str(),
            identity.ec_version.build(),
        ];
        let expected = [
            ("sys_vendor", "Framework"),
            ("product_name", "Laptop 13 (AMD Ryzen 7040Series)"),
            ("product_version", "A7"),
            ("board_vendor", "Framework"),
            ("board_name", "FRANMDCP07"),
            ("board_version", "A7"),
            ("bios_vendor", "INSYDE Corp."),
            ("bios_version", "03.20"),
            ("ec_build", "e0a4f2"),
        ];
        let mut mismatches = Vec::new();
        for ((field, wanted), found) in expected.into_iter().zip(actual) {
            if wanted != found {
                mismatches.push(FingerprintMismatch::new(field, wanted, found));
            }
        }
        if identity.ec_version.board_version() != 10 {
            mismatches.push(FingerprintMismatch::new(
                "ec_board_version",
                "10",
                identity.ec_version.board_version().to_string(),
            ));
        }

        if mismatches.is_empty() {
            Ok(PlatformFingerprint::from_identity(identity.clone()))
        } else {
            Err(PlatformMismatch { mismatches })
        }
    }
}

/// One normalized identity mismatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintMismatch {
    /// Stable field name.
    pub field: &'static str,
    /// Required value.
    pub expected: String,
    /// Observed value.
    pub actual: String,
}

impl FingerprintMismatch {
    /// Creates a mismatch diagnostic.
    #[must_use]
    pub fn new(
        field: &'static str,
        expected: impl Into<String>,
        actual: impl Into<String>,
    ) -> Self {
        Self {
            field,
            expected: expected.into(),
            actual: actual.into(),
        }
    }
}

/// Complete stable set of unsupported-platform mismatches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformMismatch {
    mismatches: Vec<FingerprintMismatch>,
}

impl PlatformMismatch {
    /// Ordered mismatch details.
    #[must_use]
    pub fn mismatches(&self) -> &[FingerprintMismatch] {
        &self.mismatches
    }
}

impl fmt::Display for PlatformMismatch {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("unsupported platform identity: ")?;
        for (position, mismatch) in self.mismatches.iter().enumerate() {
            if position != 0 {
                formatter.write_str("; ")?;
            }
            formatter.write_str(mismatch.field)?;
            formatter.write_str(" expected `")?;
            formatter.write_str(&mismatch.expected)?;
            formatter.write_str("`, found `")?;
            formatter.write_str(&mismatch.actual)?;
            formatter.write_str("`")?;
        }
        Ok(())
    }
}

impl Error for PlatformMismatch {}

/// An inclusive Celsius range accepted for one profile fan endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointBounds {
    minimum: Celsius,
    maximum: Celsius,
}

impl EndpointBounds {
    /// Creates a checked inclusive bound.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyBoundsError`] when `minimum` exceeds `maximum`.
    pub const fn new(minimum: Celsius, maximum: Celsius) -> Result<Self, PolicyBoundsError> {
        if minimum.get() > maximum.get() {
            return Err(PolicyBoundsError { minimum, maximum });
        }

        Ok(Self { minimum, maximum })
    }

    /// Returns the inclusive lower bound.
    #[must_use]
    pub const fn minimum(&self) -> Celsius {
        self.minimum
    }

    /// Returns the inclusive upper bound.
    #[must_use]
    pub const fn maximum(&self) -> Celsius {
        self.maximum
    }

    /// Returns whether `value` lies within the inclusive bound.
    #[must_use]
    pub const fn contains(&self, value: Celsius) -> bool {
        value.get() >= self.minimum.get() && value.get() <= self.maximum.get()
    }
}

/// An inverted endpoint-bounds range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyBoundsError {
    /// Rejected lower bound.
    pub minimum: Celsius,
    /// Rejected upper bound.
    pub maximum: Celsius,
}

impl fmt::Display for PolicyBoundsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "policy bounds minimum {} must not exceed maximum {}",
            self.minimum, self.maximum
        )
    }
}

impl Error for PolicyBoundsError {}

/// The single currently supported sensor and policy bounds for dynamic
/// profiles.
///
/// This is exact-sensor and exact-bound platform data; it carries no live
/// telemetry or host/release safety threshold and performs no I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfilePolicy {
    sensor: SensorIndex,
    fan_off_bounds: EndpointBounds,
    fan_max_bounds: EndpointBounds,
}

impl ProfilePolicy {
    /// Creates a policy for one supported sensor and its endpoint bounds.
    #[must_use]
    pub const fn new(
        sensor: SensorIndex,
        fan_off_bounds: EndpointBounds,
        fan_max_bounds: EndpointBounds,
    ) -> Self {
        Self {
            sensor,
            fan_off_bounds,
            fan_max_bounds,
        }
    }

    /// Returns the only sensor a profile may target under this policy.
    #[must_use]
    pub const fn sensor(&self) -> SensorIndex {
        self.sensor
    }

    /// Returns the allowed range for `fan_off`.
    #[must_use]
    pub const fn fan_off_bounds(&self) -> EndpointBounds {
        self.fan_off_bounds
    }

    /// Returns the allowed range for `fan_max`.
    #[must_use]
    pub const fn fan_max_bounds(&self) -> EndpointBounds {
        self.fan_max_bounds
    }
}

/// The initial direct-APU-only policy (design §15's documented examples use
/// `fan_off` in 50–55 °C and `fan_max` in 80–85 °C on sensor 3, `cpu@4c`).
///
/// These bounds are a conservative starting judgment call recorded in
/// `docs/impl-log/phase-2-safe-profile-transactions.md`; design.md does not
/// otherwise specify exact numeric profile policy bounds, and revisiting them
/// is expected once observe-mode traces are available (design §25).
///
/// # Panics
///
/// Never panics: sensor 3 and the fixed bound literals are always valid.
#[must_use]
pub fn direct_apu_profile_policy() -> ProfilePolicy {
    ProfilePolicy::new(
        SensorIndex::new(3).expect("sensor 3 is within the supported wire range"),
        EndpointBounds::new(
            Celsius::new(40).expect("40 is valid"),
            Celsius::new(75).expect("75 is valid"),
        )
        .expect("fixed direct-APU fan_off bounds are internally consistent"),
        EndpointBounds::new(
            Celsius::new(60).expect("60 is valid"),
            Celsius::new(95).expect("95 is valid"),
        )
        .expect("fixed direct-APU fan_max bounds are internally consistent"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn exact_supported_identity_matches_and_serializes_stably() {
        let identity = identity();
        let fingerprint = SUPPORTED_PLATFORM.match_identity(&identity).unwrap();
        let independently_matched = SUPPORTED_PLATFORM.match_identity(&identity).unwrap();

        assert_eq!(fingerprint, independently_matched);
        assert_eq!(fingerprint.ec_version().raw(), "raw report");
        assert_eq!(
            fingerprint.serialization_fields(),
            vec![
                ("sys_vendor", "Framework".to_owned()),
                (
                    "product_name",
                    "Laptop 13 (AMD Ryzen 7040Series)".to_owned()
                ),
                ("product_version", "A7".to_owned()),
                ("board_vendor", "Framework".to_owned()),
                ("board_name", "FRANMDCP07".to_owned()),
                ("board_version", "A7".to_owned()),
                ("bios_vendor", "INSYDE Corp.".to_owned()),
                ("bios_version", "03.20".to_owned()),
                ("ec_build", "e0a4f2".to_owned()),
                ("ec_board_version", "10".to_owned()),
            ]
        );
    }

    #[test]
    fn unsupported_identity_reports_all_ordered_mismatches() {
        let mut identity = identity();
        identity.product_name = "Laptop 16".into();
        identity.bios_version = "03.21".into();
        identity.ec_version = EcVersion::new("ffffff".into(), 11, "other".into());

        let error = SUPPORTED_PLATFORM.match_identity(&identity).unwrap_err();
        assert_eq!(
            error.mismatches(),
            [
                FingerprintMismatch::new(
                    "product_name",
                    "Laptop 13 (AMD Ryzen 7040Series)",
                    "Laptop 16"
                ),
                FingerprintMismatch::new("bios_version", "03.20", "03.21"),
                FingerprintMismatch::new("ec_build", "e0a4f2", "ffffff"),
                FingerprintMismatch::new("ec_board_version", "10", "11"),
            ]
        );
        assert!(error.to_string().contains("product_name"));
        assert!(
            error
                .to_string()
                .contains("expected `e0a4f2`, found `ffffff`")
        );
        assert_eq!(
            error.to_string(),
            "unsupported platform identity: product_name expected `Laptop 13 (AMD Ryzen 7040Series)`, found `Laptop 16`; bios_version expected `03.20`, found `03.21`; ec_build expected `e0a4f2`, found `ffffff`; ec_board_version expected `10`, found `11`"
        );
    }

    #[test]
    fn normalized_ec_identity_equality_ignores_retained_raw_formatting() {
        let left = EcVersion::new("e0a4f2".into(), 10, "first".into());
        let right = EcVersion::new("e0a4f2".into(), 10, "second".into());
        assert_eq!(left, right);
        assert_ne!(left.raw(), right.raw());
        assert_ne!(
            left,
            EcVersion::new("ffffff".into(), 10, "different build".into())
        );
        assert_ne!(
            left,
            EcVersion::new("e0a4f2".into(), 11, "different board".into())
        );
    }

    #[test]
    fn endpoint_bounds_accept_the_inclusive_range_and_reject_outside_values() {
        let bounds =
            EndpointBounds::new(Celsius::new(40).unwrap(), Celsius::new(75).unwrap()).unwrap();

        assert_eq!(bounds.minimum(), Celsius::new(40).unwrap());
        assert_eq!(bounds.maximum(), Celsius::new(75).unwrap());
        assert!(bounds.contains(Celsius::new(40).unwrap()));
        assert!(bounds.contains(Celsius::new(75).unwrap()));
        assert!(bounds.contains(Celsius::new(55).unwrap()));
        assert!(!bounds.contains(Celsius::new(39).unwrap()));
        assert!(!bounds.contains(Celsius::new(76).unwrap()));
    }

    #[test]
    fn endpoint_bounds_reject_an_inverted_range() {
        assert_eq!(
            EndpointBounds::new(Celsius::new(76).unwrap(), Celsius::new(75).unwrap()),
            Err(PolicyBoundsError {
                minimum: Celsius::new(76).unwrap(),
                maximum: Celsius::new(75).unwrap(),
            })
        );
    }

    #[test]
    fn endpoint_bounds_accept_a_single_degree_range() {
        let bounds =
            EndpointBounds::new(Celsius::new(50).unwrap(), Celsius::new(50).unwrap()).unwrap();
        assert!(bounds.contains(Celsius::new(50).unwrap()));
    }

    #[test]
    fn policy_bounds_error_has_a_stable_message() {
        let error = PolicyBoundsError {
            minimum: Celsius::new(76).unwrap(),
            maximum: Celsius::new(75).unwrap(),
        };
        assert_eq!(
            error.to_string(),
            "policy bounds minimum 76 °C must not exceed maximum 75 °C"
        );
    }

    #[test]
    fn direct_apu_profile_policy_matches_the_documented_examples() {
        let policy = direct_apu_profile_policy();

        assert_eq!(policy.sensor(), SensorIndex::new(3).unwrap());
        assert!(policy.fan_off_bounds().contains(Celsius::new(50).unwrap()));
        assert!(policy.fan_off_bounds().contains(Celsius::new(55).unwrap()));
        assert!(policy.fan_max_bounds().contains(Celsius::new(80).unwrap()));
        assert!(policy.fan_max_bounds().contains(Celsius::new(85).unwrap()));
    }

    #[test]
    fn identity_field_names_are_stable() {
        let names: Vec<_> = IdentityField::DMI
            .into_iter()
            .map(IdentityField::serialization_name)
            .collect();
        assert_eq!(
            names,
            [
                "sys_vendor",
                "product_name",
                "product_version",
                "board_vendor",
                "board_name",
                "board_version",
                "bios_vendor",
                "bios_version",
            ]
        );
        assert_eq!(IdentityField::EcVersion.to_string(), "version");
    }
}
