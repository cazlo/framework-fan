//! Restricted embedded-controller protocol support.

#[cfg(any(test, feature = "mutation-testing"))]
#[cfg_attr(
    all(not(test), feature = "mutation-testing"),
    allow(
        dead_code,
        reason = "the fake is compiled outside tests only for mutation analysis"
    )
)]
pub(crate) mod fake;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux;
pub mod protocol;
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "the Linux implementation is added in Slice 1.4")
)]
mod transport;

pub use transport::{
    EcError, SyscallFailure, SyscallFailureCategory, SyscallOperation, ThermalEc, ThermalReadEc,
    TransportResponseError,
};

#[cfg(test)]
pub(crate) use transport::{CommandRecord, TransportThermalEc, TransportThermalReadEc};

/// Opens the production EC device behind a capability that can only issue
/// thermal GET requests.
///
/// The opaque return type deliberately prevents status composition from
/// recovering the write-capable transport or the broader future control API.
///
/// # Errors
///
/// Returns a typed device-open failure.
#[cfg(all(not(test), target_os = "linux", target_arch = "x86_64"))]
pub fn open_default_thermal_reader() -> Result<impl ThermalReadEc, EcError> {
    linux::open_default_thermal_reader()
}

/// Opens the production EC device behind a complete, write-capable
/// [`ThermalEc`].
///
/// Slice 2.8's mutating `apply`/`restore` CLI paths use this exactly once,
/// only after CLI argument validation and (for `apply`) profile resolution
/// have already succeeded, mirroring [`open_default_thermal_reader`]'s own
/// already-established shape. Absent from unit-test builds exactly like
/// [`open_default_thermal_reader`], so the ordinary test suite can never
/// resolve or open the real device through this path.
///
/// # Errors
///
/// Returns a typed device-open failure.
#[cfg(all(not(test), target_os = "linux", target_arch = "x86_64"))]
pub fn open_default_thermal_writer() -> Result<impl ThermalEc, EcError> {
    linux::open_default_thermal_writer()
}
