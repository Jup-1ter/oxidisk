//! Linux implementations of the `disk-core` ports (architecture §2).
//!
//! - [`LinuxDirReader`]: `DirReader` on `statx` relative to an open directory
//!   descriptor (ADR-0002, ADR-0003).
//! - [`LinuxMountTable`]: `MountTable` from `/proc/self/mountinfo`;
//!   [`parse_mountinfo`] is the pure parser behind it.
//! - [`LinuxFsStats`]: `FsStats` from `statvfs`.
//!
//! Empty on other targets, so `cargo check --workspace` works everywhere.
#![cfg(target_os = "linux")]

mod dir_reader;
mod mountinfo;
mod stats;

pub use dir_reader::{LinuxDir, LinuxDirReader};
pub use mountinfo::{
    LinuxMountTable, MOUNTINFO_PATH, MountEntry, MountInfoError, classify_fs_type, parse_mountinfo,
};
pub use stats::LinuxFsStats;
