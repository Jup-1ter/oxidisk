//! Mapping of `errno` values to [`EntryErrorKind`] (spec SCAN-030).

use disk_core::ports::{AccessHint, EntryError, EntryErrorKind};
use rustix::io::Errno;

/// Classifies an `errno` returned by a per-entry operation.
///
/// | errno | kind |
/// |---|---|
/// | `EACCES` | `PermissionDenied(Some(Permissions))` |
/// | `EPERM` | `PermissionDenied(None)` (macOS may refine this to TCC) |
/// | `ENOENT` | `NotFound` |
/// | `ENOTDIR`, `ELOOP` | `ChangedDuringScan` (the entry is no longer what the listing said) |
/// | `EOVERFLOW` | `MetadataUnavailable` (a value does not fit the interface) |
/// | `ENODEV`, `ESTALE`, `ENXIO`, `ENOTCONN` | `FilesystemUnavailable` |
/// | anything else (`EIO`, …) | `Io` |
#[must_use]
pub const fn classify_errno(errno: Errno) -> EntryErrorKind {
    match errno {
        Errno::ACCESS => EntryErrorKind::PermissionDenied(Some(AccessHint::Permissions)),
        Errno::PERM => EntryErrorKind::PermissionDenied(None),
        Errno::NOENT => EntryErrorKind::NotFound,
        Errno::NOTDIR | Errno::LOOP => EntryErrorKind::ChangedDuringScan,
        Errno::OVERFLOW => EntryErrorKind::MetadataUnavailable,
        Errno::NODEV | Errno::STALE | Errno::NXIO | Errno::NOTCONN => {
            EntryErrorKind::FilesystemUnavailable
        }
        _ => EntryErrorKind::Io,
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

    // covers: SCAN-030
    #[test]
    fn maps_errno_to_kind() {
        use EntryErrorKind::{
            ChangedDuringScan, FilesystemUnavailable, Io, MetadataUnavailable, NotFound,
            PermissionDenied,
        };
        let cases = [
            (
                Errno::ACCESS,
                PermissionDenied(Some(AccessHint::Permissions)),
            ),
            (Errno::PERM, PermissionDenied(None)),
            (Errno::NOENT, NotFound),
            (Errno::NOTDIR, ChangedDuringScan),
            (Errno::LOOP, ChangedDuringScan),
            (Errno::OVERFLOW, MetadataUnavailable),
            (Errno::NODEV, FilesystemUnavailable),
            (Errno::STALE, FilesystemUnavailable),
            (Errno::NXIO, FilesystemUnavailable),
            (Errno::NOTCONN, FilesystemUnavailable),
            (Errno::IO, Io),
            (Errno::NAMETOOLONG, Io),
            (Errno::MFILE, Io),
        ];
        for (errno, kind) in cases {
            assert_eq!(classify_errno(errno), kind, "{errno:?}");
        }
    }

    // covers: SCAN-016, SCAN-030
    #[test]
    fn entry_error_keeps_raw_code() {
        let e = entry_error(Errno::NOENT);
        assert_eq!(e.kind, EntryErrorKind::NotFound);
        assert_eq!(e.os_code, Some(Errno::NOENT.raw_os_error()));
    }
}
