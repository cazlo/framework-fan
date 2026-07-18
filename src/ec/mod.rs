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
    EcError, SyscallFailure, SyscallFailureCategory, SyscallOperation, ThermalEc,
    TransportResponseError,
};
