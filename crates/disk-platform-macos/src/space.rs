//! Space statistics from `statfs` counts (spec FS-001).

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

use disk_core::ports::FsSpace;

/// Computes [`FsSpace`] from the counts of `struct statfs`
/// (`f_blocks`, `f_bfree`, `f_bavail`, in units of `f_bsize`).
///
/// - `used` is `total - free`; sizes saturate instead of wrapping.
/// - `reserved` is `free - available` on filesystems that have reserved
///   blocks. On APFS it is `None`: APFS has no reserved-block concept, so the
///   difference carries no such meaning.
///
/// What this cannot express (FS-001): on APFS the counts describe the whole
/// *container* shared by all its volumes, not the volume of `path`, and
/// purgeable space (local snapshots, caches the system may drop) is counted
/// as used. `statfs` has no field for either, so `free` and `available` are
/// the "free now" values, not the "available for important usage" that
/// Finder shows. Unverified; see testing.md §9.
#[must_use]
pub fn space_from_counts(
    bsize: u64,
    blocks: u64,
    bfree: u64,
    bavail: u64,
    fs_type: &OsStr,
) -> FsSpace {
    let total = blocks.saturating_mul(bsize);
    let free = bfree.saturating_mul(bsize);
    let available = bavail.saturating_mul(bsize);
    FsSpace {
        total,
        used: total.saturating_sub(free),
        free,
        available,
        reserved: (fs_type.as_bytes() != b"apfs").then(|| free.saturating_sub(available)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: FS-001
    #[test]
    fn computes_bytes_and_reserved_for_a_classic_filesystem() {
        let s = space_from_counts(4096, 1000, 400, 300, OsStr::new("hfs"));
        assert_eq!(s.total, 4_096_000);
        assert_eq!(s.free, 1_638_400);
        assert_eq!(s.used, 2_457_600);
        assert_eq!(s.available, 1_228_800);
        assert_eq!(s.reserved, Some(409_600));
    }

    // covers: FS-001, SCAN-031
    #[test]
    fn apfs_reserved_is_unknown_not_zero() {
        let s = space_from_counts(4096, 1000, 400, 400, OsStr::new("apfs"));
        assert_eq!(s.reserved, None);
        assert_eq!(s.free, s.available);
    }

    // covers: FS-001
    #[test]
    fn saturates_instead_of_wrapping() {
        let s = space_from_counts(u64::MAX, 2, 3, 4, OsStr::new("hfs"));
        assert_eq!(s.total, u64::MAX);
        assert_eq!(s.used, 0);
        assert_eq!(s.reserved, Some(0));
    }
}
