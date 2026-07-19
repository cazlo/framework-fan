//! Testable fan-policy control for Framework laptops.
//!
//! The implementation is currently being designed. See `docs/design.md` for
//! the intended architecture and safety invariants.

pub mod action;
pub mod config;
pub mod cpu;
pub mod daemon;
pub mod ec;
pub mod explain;
pub mod host;
pub mod hwmon;
pub mod lock;
pub mod platform;
pub mod policy;
pub mod probe;
pub mod profile;
pub mod record;
pub mod replay;
pub mod sampler;
pub mod signal;
pub mod snapshot;
pub mod status;
pub mod telemetry;
pub mod thermal;
pub mod trace;
pub mod transaction;
pub mod watch;
