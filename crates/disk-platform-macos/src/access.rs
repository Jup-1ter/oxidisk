//! Permission failures on macOS (spec MAC-002).

use disk_core::ports::{AccessHint, EntryError, EntryErrorKind};
use rustix::io::Errno;

/// Classifies an `errno` from a per-entry operation, refining the generic
/// mapping of [`disk_platform_unix::classify_errno`] for macOS.
///
/// `EPERM` ("Operation not permitted") on a read-only `open`, `readdir` or
/// `fstatat` is how macOS reports a denial by a privacy mechanism (TCC, for
/// example `~/Library/Mail` or `~/Documents` without Full Disk Access) or by
/// another mandatory access control policy. It is reported as
/// `PermissionDenied(Some(PrivacyProtection))`. `EACCES` stays an ordinary
/// permission failure.
///
/// This is a heuristic from memory and unverified on a Mac (testing.md §9):
/// `EPERM` is the only signal the kernel gives, so a non-TCC `EPERM` would be
/// labelled the same way.
#[must_use]
pub const fn classify_errno(errno: Errno) -> EntryErrorKind {
    match errno {
        Errno::PERM => EntryErrorKind::PermissionDenied(Some(AccessHint::PrivacyProtection)),
        other => disk_platform_unix::classify_errno(other),
    }
}

/// Builds an [`EntryError`] from an `errno`, keeping the raw code.
#[must_use]
pub const fn entry_error(errno: Errno) -> EntryError {
    EntryError {
        kind: classify_errno(errno),
        os_code: Some(errno.raw_os_error()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: MAC-002
    #[test]
    fn eperm_is_a_privacy_denial() {
        let e = entry_error(Errno::PERM);
        assert_eq!(
            e.kind,
            EntryErrorKind::PermissionDenied(Some(AccessHint::PrivacyProtection))
        );
        assert_eq!(e.os_code, Some(Errno::PERM.raw_os_error()));
    }

    // covers: MAC-002, SCAN-030
    #[test]
    fn eacces_stays_an_ordinary_permission_failure() {
        assert_eq!(
            classify_errno(Errno::ACCESS),
            EntryErrorKind::PermissionDenied(Some(AccessHint::Permissions))
        );
    }

    // covers: SCAN-030
    #[test]
    fn other_errors_use_the_shared_mapping() {
        for errno in [
            Errno::NOENT,
            Errno::NOTDIR,
            Errno::LOOP,
            Errno::OVERFLOW,
            Errno::NODEV,
            Errno::IO,
        ] {
            assert_eq!(
                classify_errno(errno),
                disk_platform_unix::classify_errno(errno),
                "{errno:?}"
            );
        }
    }
}
