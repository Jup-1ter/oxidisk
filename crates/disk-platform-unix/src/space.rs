//! `statvfs`-based filesystem space statistics (spec FS-001).

use std::io;
use std::path::Path;

use disk_core::ports::FsSpace;

/// Space statistics of the filesystem containing `path`, from `statvfs(3)`.
///
/// Sizes are `f_blocks`, `f_bfree` and `f_bavail` times `f_frsize`
/// (saturating). `reserved` is `free - available`, the space held back for
/// privileged users.
///
/// # Errors
/// Returns the OS error of `statvfs` (the path does not exist, access denied, …).
pub fn statvfs_space(path: &Path) -> io::Result<FsSpace> {
    let st = rustix::fs::statvfs(path).map_err(io::Error::from)?;
    Ok(space_from_counts(
        st.f_frsize,
        st.f_blocks,
        st.f_bfree,
        st.f_bavail,
    ))
}

const fn space_from_counts(frsize: u64, blocks: u64, bfree: u64, bavail: u64) -> FsSpace {
    let total = blocks.saturating_mul(frsize);
    let free = bfree.saturating_mul(frsize);
    let available = bavail.saturating_mul(frsize);
    FsSpace {
        total,
        used: total.saturating_sub(free),
        free,
        available,
        reserved: Some(free.saturating_sub(available)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: FS-001
    #[test]
    fn computes_bytes_from_counts() {
        let s = space_from_counts(4096, 1000, 400, 300);
        assert_eq!(s.total, 4_096_000);
        assert_eq!(s.free, 1_638_400);
        assert_eq!(s.used, 2_457_600);
        assert_eq!(s.available, 1_228_800);
        assert_eq!(s.reserved, Some(409_600));
    }

    // covers: FS-001
    #[test]
    fn saturates_instead_of_wrapping() {
        let s = space_from_counts(u64::MAX, 2, 3, 4);
        assert_eq!(s.total, u64::MAX);
        assert_eq!(s.used, 0);
        assert_eq!(s.reserved, Some(0));
    }

    // covers: FS-001
    #[test]
    fn reads_real_filesystem() {
        let dir = tempfile::tempdir().unwrap();
        let s = statvfs_space(dir.path()).unwrap();
        assert!(s.total > 0);
        assert!(s.used <= s.total);
        assert!(s.available <= s.free);
    }

    // covers: FS-001
    #[test]
    fn missing_path_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let err = statvfs_space(&dir.path().join("nope")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }
}
