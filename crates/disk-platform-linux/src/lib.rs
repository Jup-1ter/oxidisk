//! Linux implementations of the `disk-core` ports (architecture §2).
//!
//! - [`LinuxDirReader`]: `DirReader` on `statx` relative to an open directory
//!   descriptor (ADR-0002, ADR-0003).
//! - [`LinuxMountTable`]: `MountTable` from `/proc/self/mountinfo`;
//!   [`parse_mountinfo`] is the pure parser behind it.
//! - [`LinuxFsStats`]: `FsStats` from `statvfs`.
//! - [`LinuxMetadata`]: `MetadataReader` from `statx`.
//! - [`LinuxConfigDirs`]: `ConfigDirs` per the XDG specification.
//! - [`LinuxOpener`]: `Opener` through `xdg-open`.
//! - [`LinuxTrash`]: freedesktop.org `TrashBackend` (home trash and
//!   top-directory trashes, ADR-0009). [`PosixDevices`] and [`DeviceProbe`]
//!   are the device seam used by tests.
//! - [`UnixRemover`]: guarded descriptor-relative removal from
//!   `disk-platform-unix` (ADR-0010).
//! - [`builtin_managed_regions`]: the built-in managed regions (ADR-0011).
//!
//! Empty on other targets, so `cargo check --workspace` works everywhere.
#![cfg(target_os = "linux")]

mod config;
mod details;
mod dir_reader;
mod managed;
mod mountinfo;
mod open;
mod stats;
mod trash;

pub use config::LinuxConfigDirs;
pub use details::LinuxMetadata;
pub use dir_reader::{LinuxDir, LinuxDirReader};
pub use disk_platform_unix::UnixRemover;
pub use managed::builtin_managed_regions;
pub use mountinfo::{
    LinuxMountTable, MOUNTINFO_PATH, MountEntry, MountInfoError, classify_fs_type, parse_mountinfo,
};
pub use open::LinuxOpener;
pub use stats::LinuxFsStats;
pub use trash::{DeviceProbe, LinuxTrash, PosixDevices};
