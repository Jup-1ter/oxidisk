//! POSIX-common building blocks shared by `disk-platform-linux` and
//! `disk-platform-macos` (architecture §2): descriptor-relative directory
//! reading, `fstatat`, `readlinkat`, `statvfs`, errno classification and
//! guarded descriptor-relative removal (ADR-0010).
//!
//! This crate implements the `Remover` port ([`UnixRemover`]) and no other
//! port by itself. Everything here uses only POSIX calls that exist on Linux
//! and macOS (through `rustix`), contains no `unsafe`, and compiles for
//! `aarch64-apple-darwin`. Linux-only calls such as `statx` belong in
//! `disk-platform-linux`. Empty on non-Unix targets.
#![cfg(unix)]

mod dir;
mod errno;
mod remove;
mod space;
mod time;

pub use dir::{DirItem, OpenDir, kind_from_mode, lstat_at, read_link_at, target_exists_at};
pub use errno::{classify_errno, entry_error};
pub use remove::UnixRemover;
pub use space::statvfs_space;
pub use time::system_time;
