//! macOS implementations of the `disk-core` ports (architecture §2, spec §3.1).
//!
//! - [`MacDirReader`]: `DirReader` on `fstatat` relative to an open directory
//!   descriptor, with dataless files, TCC hints, autofs and data-volume
//!   (firmlink) handling.
//! - [`MacMountTable`]: `MountTable` from `getfsstat(2)`.
//! - [`MacFsStats`]: `FsStats` from `statfs(2)`.
//! - [`MacMetadata`]: `MetadataReader` from `lstat`.
//! - [`MacConfigDirs`]: `ConfigDirs` in the Library layout.
//! - [`MacOpener`]: `Opener` through `NSWorkspace`.
//!
//! The platform-neutral logic lives in [`access`], [`entry`], [`mounts`],
//! [`paths`] and [`space`]; it compiles and is unit-tested on every Unix. The
//! system-call code is `cfg(target_os = "macos")`, so on Linux the crate holds
//! only that logic. Nothing here has run on a Mac yet: see `docs/testing.md`
//! §9.
#![cfg(unix)]

pub mod access;
pub mod entry;
pub mod mounts;
pub mod paths;
pub mod space;

#[cfg(target_os = "macos")]
mod config;
#[cfg(target_os = "macos")]
mod details;
#[cfg(target_os = "macos")]
mod open;
#[cfg(target_os = "macos")]
mod reader;
#[cfg(target_os = "macos")]
mod stats;
#[cfg(target_os = "macos")]
pub mod sys;
#[cfg(target_os = "macos")]
mod table;

#[cfg(target_os = "macos")]
pub use config::MacConfigDirs;
#[cfg(target_os = "macos")]
pub use details::MacMetadata;
#[cfg(target_os = "macos")]
pub use open::MacOpener;
#[cfg(target_os = "macos")]
pub use reader::{MacDir, MacDirReader};
#[cfg(target_os = "macos")]
pub use stats::MacFsStats;
#[cfg(target_os = "macos")]
pub use table::MacMountTable;
