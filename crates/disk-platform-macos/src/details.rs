//! `MetadataReader` for macOS on top of `lstat` (INFO-001, INFO-002).

use std::io;
use std::path::Path;

use disk_core::ports::{Details, EntryKind, FileId, MetadataReader};
use disk_platform_unix::{kind_from_mode, system_time};

use crate::entry::dev_bits;

/// [`MetadataReader`] for the Details panel.
#[derive(Debug, Clone, Copy, Default)]
pub struct MacMetadata;

impl MetadataReader for MacMetadata {
    fn details(&self, path: &Path) -> io::Result<Details> {
        let st = rustix::fs::lstat(path).map_err(io::Error::from)?;
        let kind = kind_from_mode(st.st_mode);
        Ok(Details {
            kind,
            apparent: u64::try_from(st.st_size).unwrap_or(0),
            allocated: u64::try_from(st.st_blocks)
                .ok()
                .map(|blocks| blocks.saturating_mul(512)),
            mtime: time(st.st_mtime, st.st_mtime_nsec),
            birth: time(st.st_birthtime, st.st_birthtime_nsec),
            ctime: time(st.st_ctime, st.st_ctime_nsec),
            mode: Some(u32::from(st.st_mode)),
            uid: Some(st.st_uid),
            gid: Some(st.st_gid),
            link_count: Some(u64::from(st.st_nlink)),
            file_id: Some(FileId::new(dev_bits(st.st_dev), st.st_ino)),
            symlink_target: (kind == EntryKind::Symlink)
                .then(|| std::fs::read_link(path).ok())
                .flatten(),
        })
    }
}

/// Seconds and nanoseconds as a [`SystemTime`](std::time::SystemTime).
fn time(seconds: i64, nanos: i64) -> Option<std::time::SystemTime> {
    system_time(seconds, u32::try_from(nanos).ok()?)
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

        let details = MacMetadata.details(&path).unwrap();
        assert_eq!(details.kind, EntryKind::File);
        assert_eq!(details.apparent, 5);
        assert_eq!(details.mode.map(|mode| mode & 0o777), Some(0o640));
        assert!(details.link_count.is_some_and(|count| count >= 1));
        assert!(details.uid.is_some());
        assert!(details.gid.is_some());
        assert!(details.mtime.is_some());
        assert!(details.birth.is_some());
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

        let details = MacMetadata.details(&link).unwrap();
        assert_eq!(details.kind, EntryKind::Symlink);
        assert_eq!(details.symlink_target.as_deref(), Some(target.as_path()));
    }

    // covers: INFO-002
    #[test]
    fn missing_paths_are_io_errors() {
        let dir = tempfile::tempdir().unwrap();
        let error = MacMetadata
            .details(&dir.path().join("missing"))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
