//! Domain model and platform ports of Disk Analyzer.
//!
//! This crate is platform-neutral (spec PLAT-002): it uses no OS-specific API.
//! Operating-system access is described by the traits in [`ports`] and
//! implemented by the `disk-platform-*` crates.

pub mod age;
pub mod diff;
pub mod find;
pub mod managed;
pub mod names;
pub mod ports;
pub mod selection;
pub mod snapshot;
pub mod stats;
