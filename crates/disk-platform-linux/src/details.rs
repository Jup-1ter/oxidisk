//! `MetadataReader` on top of `statx` (INFO-001, INFO-002).

use std::io;
use std::path::Path;

use disk_core::ports::{Details, EntryKind, FileId, MetadataReader};
use disk_platform_unix::{kind_from_mode, system_time};
use rustix::fs::{AtFlags, CWD, RawMode, StatxFlags, makedev};
use rustix::io::Errno;

/// Flags for every call: never follow the final symlink and never trigger an
/// automount (SCAN-011, SCAN-017).
const FLAGS: AtFlags = AtFlags::SYMLINK_NOFOLLOW.union(AtFlags::NO_AUTOMOUNT);

/// Fields requested from `statx`; what the kernel does not return stays
/// `None` (SCAN-031).
const MASK: StatxFlags = StatxFlags::TYPE
    .union(StatxFlags::MODE)
    .union(StatxFlags::NLINK)
    .union(StatxFlags::UID)
    .union(StatxFlags::GID)
    .union(StatxFlags::INO)
    .union(StatxFlags::SIZE)
    .union(StatxFlags::BLOCKS)
    .union(StatxFlags::MTIME)
    .union(StatxFlags::CTIME)
    .union(StatxFlags::BTIME);

/// [`MetadataReader`] for the Details panel.
#[derive(Debug, Clone, Copy, Default)]
pub struct LinuxMetadata;

impl MetadataReader for LinuxMetadata {
    fn details(&self, path: &Path) -> io::Result<Details> {
        let sx = rustix::fs::statx(CWD, path, FLAGS, MASK).map_err(errno)?;
        let kind = kind_from_mode(RawMode::from(sx.stx_mode));
        let mask = StatxFlags::from_bits_retain(sx.stx_mask);
        let has = |bit: StatxFlags| mask.contains(bit);
        Ok(Details {
            kind,
            apparent: sx.stx_size,
            allocated: has(StatxFlags::BLOCKS).then(|| sx.stx_blocks.saturating_mul(512)),
            mtime: has(StatxFlags::MTIME)
                .then(|| system_time(sx.stx_mtime.tv_sec, sx.stx_mtime.tv_nsec))
                .flatten(),
            birth: has(StatxFlags::BTIME)
                .then(|| system_time(sx.stx_btime.tv_sec, sx.stx_btime.tv_nsec))
                .flatten(),
            ctime: has(StatxFlags::CTIME)
                .then(|| system_time(sx.stx_ctime.tv_sec, sx.stx_ctime.tv_nsec))
                .flatten(),
            mode: has(StatxFlags::MODE).then_some(u32::from(sx.stx_mode)),
            uid: has(StatxFlags::UID).then_some(sx.stx_uid),
            gid: has(StatxFlags::GID).then_some(sx.stx_gid),
            link_count: has(StatxFlags::NLINK).then_some(u64::from(sx.stx_nlink)),
            file_id: has(StatxFlags::INO)
                .then(|| FileId::new(makedev(sx.stx_dev_major, sx.stx_dev_minor), sx.stx_ino)),
            symlink_target: (kind == EntryKind::Symlink)
                .then(|| std::fs::read_link(path).ok())
                .flatten(),
        })
    }
}

/// Converts a system-call error into the port's `io::Error`.
fn errno(error: Errno) -> io::Error {
    io::Error::from_raw_os_error(error.raw_os_error())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    // covers: INFO-001, INFO-002
    #[test]
    fn details_of_a_file_carry_permissions_owner_and_times() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        std::fs::write(&path, b"hello").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();

        let details = LinuxMetadata.details(&path).unwrap();
        assert_eq!(details.kind, EntryKind::File);
        assert_eq!(details.apparent, 5);
        assert_eq!(details.mode.map(|mode| mode & 0o777), Some(0o640));
        assert!(details.link_count.is_some_and(|count| count >= 1));
        assert!(details.uid.is_some());
        assert!(details.gid.is_some());
        assert!(details.mtime.is_some());
        assert!(details.ctime.is_some());
        assert!(details.file_id.is_some());
        assert_eq!(details.symlink_target, None);
    }

    // covers: INFO-002
    #[test]
    fn details_of_a_symlink_report_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let link = dir.path().join("link");
        std::fs::write(&target, b"x").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let details = LinuxMetadata.details(&link).unwrap();
        assert_eq!(details.kind, EntryKind::Symlink);
        assert_eq!(details.symlink_target.as_deref(), Some(target.as_path()));
    }

    // covers: INFO-002
    #[test]
    fn missing_paths_are_io_errors() {
        let dir = tempfile::tempdir().unwrap();
        let error = LinuxMetadata
            .details(&dir.path().join("missing"))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
