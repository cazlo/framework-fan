//! Restricted embedded-controller protocol support.

#[cfg(test)]
pub(crate) mod fake;
pub mod protocol;
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "the Linux implementation is added in Slice 1.4")
)]
mod transport;

pub use transport::{EcError, SyscallFailure, SyscallOperation, ThermalEc};
