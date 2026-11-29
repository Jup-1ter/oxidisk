//! POSIX-common building blocks shared by `disk-platform-linux` and
//! `disk-platform-macos` (architecture §2): descriptor-relative directory
//! reading, `fstatat`, `statvfs`, and descriptor-relative removal.
//!
//! This crate implements no port by itself. Empty on non-Unix targets.
#![cfg(unix)]
