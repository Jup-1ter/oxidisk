//! Conversion of `stat` results into the port's metadata (spec METR-001,
//! METR-002, METR-010, METR-030, MAC-003, SCAN-014, SCAN-017, SCAN-031).

use disk_core::ports::{EntryError, EntryErrorKind, EntryFlags, EntryKind, FileId, RawMeta};
use disk_platform_unix::{kind_from_mode, system_time};
use rustix::fs::RawMode;

use crate::mounts::MountFacts;

/// `SF_DATALESS` in `st_flags`: the content is not on local disk.
///
/// Marks an iCloud Drive or other File Provider placeholder. The value is from
/// memory of `<sys/stat.h>` and unverified; `libc` does not define it. Checked
/// on a Mac by the ignored test in `tests/macos.rs` (testing.md §9).
pub const SF_DATALESS: u32 = 0x4000_0000;

/// Plain copy of the `struct stat` fields this crate uses, in
/// platform-neutral types, so the conversion in [`build_meta`] can be
/// unit-tested on any Unix with synthetic values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    /// Raw `st_dev` (see [`dev_bits`]).
    pub dev: u64,
    /// `st_mode`.
    pub mode: RawMode,
    /// `st_nlink`.
    pub nlink: u64,
    /// `st_ino`.
    pub ino: u64,
    /// `st_size`.
    pub size: i64,
    /// `st_blocks`, in 512-byte units.
    pub blocks: i64,
    /// `st_mtime` and `st_mtimensec`.
    pub mtime: (i64, i64),
    /// `st_birthtime` and `st_birthtimensec`.
    pub birth: (i64, i64),
    /// `st_flags`.
    pub st_flags: u32,
}

impl Facts {
    /// Whether `st_flags` marks the entry as dataless (MAC-003).
    #[must_use]
    pub const fn is_dataless(&self) -> bool {
        self.st_flags & SF_DATALESS != 0
    }
}

/// The 32 bits of a macOS `dev_t` (`i32`) as an unsigned device number.
/// `st_dev` and `f_fsid.val[0]` both go through this so they compare equal.
#[must_use]
pub const fn dev_bits(raw: i32) -> u64 {
    // Same bit pattern, zero-extended: a negative `dev_t` must not become a
    // huge sign-extended value that differs between the two sources.
    raw.cast_unsigned() as u64
}

const fn unavailable() -> EntryError {
    EntryError {
        kind: EntryErrorKind::MetadataUnavailable,
        os_code: None,
    }
}

fn time(pair: (i64, i64)) -> Option<std::time::SystemTime> {
    system_time(pair.0, u32::try_from(pair.1).ok()?)
}

/// Birth time, or `None` where the filesystem has none. A birth time of
/// exactly the epoch is treated as "not recorded" (SCAN-031): it is what a
/// filesystem without the field is expected to return, and no real file is
/// created at that instant. Unverified.
fn birth_time(pair: (i64, i64)) -> Option<std::time::SystemTime> {
    if pair == (0, 0) { None } else { time(pair) }
}

/// Converts `stat` facts into the port's metadata. `parent_dev` is the raw
/// device of the containing directory; `None` leaves `flags.mount_point`
/// unset. `symlink` and `volume_alias` are left for the caller to fill.
///
/// - `allocated` is `st_blocks * 512` (saturating), `None` if negative.
/// - The mount token is the canonical device ([`MountFacts::group`]); the
///   `FileId` uses the raw device, since inode numbers are per volume.
/// - A directory on an `autofs` device is an untriggered automount point.
///
/// # Errors
/// `MetadataUnavailable` if the size is negative (cannot be represented).
pub fn build_meta(
    f: &Facts,
    parent_dev: Option<u64>,
    mounts: &MountFacts,
) -> Result<(EntryKind, RawMeta), EntryError> {
    let apparent = u64::try_from(f.size).map_err(|_| unavailable())?;
    let kind = kind_from_mode(f.mode);
    let mount = mounts.group.token(f.dev);
    let meta = RawMeta {
        apparent,
        allocated: u64::try_from(f.blocks).ok().map(|b| b.saturating_mul(512)),
        mtime: time(f.mtime),
        birth: birth_time(f.birth),
        link_count: Some(f.nlink),
        file_id: Some(FileId::new(f.dev, f.ino)),
        mount,
        flags: EntryFlags {
            dataless: f.is_dataless(),
            mount_point: parent_dev.is_some_and(|p| mounts.group.token(p) != mount),
            automount: kind == EntryKind::Dir && mounts.is_autofs_dev(f.dev),
            volume_alias: false,
        },
        symlink: None,
    };
    Ok((kind, meta))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use disk_core::ports::MountToken;

    use super::*;
    use crate::mounts::{FsRecord, MNT_LOCAL};

    const S_IFREG: RawMode = 0o100_000;
    const S_IFLNK: RawMode = 0o120_000;
    const S_IFDIR: RawMode = 0o040_000;

    fn full(mode: RawMode) -> Facts {
        Facts {
            dev: 10,
            mode: mode | 0o644,
            nlink: 2,
            ino: 77,
            size: 1000,
            blocks: 8,
            mtime: (100, 5),
            birth: (50, 7),
            st_flags: 0,
        }
    }

    fn table() -> MountFacts {
        let rec = |dev, fs: &str, at: &str, flags| FsRecord {
            dev,
            fs_type: fs.into(),
            mount_point: at.into(),
            flags,
        };
        MountFacts::from_records(&[
            rec(10, "apfs", "/", MNT_LOCAL),
            rec(11, "apfs", "/System/Volumes/Data", MNT_LOCAL),
            rec(12, "autofs", "/System/Volumes/Data/net", 0),
        ])
    }

    // covers: METR-001, METR-002, METR-010, METR-030
    #[test]
    fn full_stat_maps_every_field() {
        let (kind, m) = build_meta(&full(S_IFREG), Some(10), &table()).unwrap();
        assert_eq!(kind, EntryKind::File);
        assert_eq!(m.apparent, 1000);
        assert_eq!(m.allocated, Some(4096));
        assert_eq!(m.link_count, Some(2));
        assert_eq!(m.file_id, Some(FileId::new(10, 77)));
        assert_eq!(m.mount, MountToken::new(10));
        assert_eq!(m.mtime, Some(UNIX_EPOCH + Duration::new(100, 5)));
        assert_eq!(m.birth, Some(UNIX_EPOCH + Duration::new(50, 7)));
        assert_eq!(m.flags, EntryFlags::default());
        assert!(m.symlink.is_none());
    }

    // covers: SCAN-011
    #[test]
    fn symlink_and_directory_modes() {
        let t = table();
        assert_eq!(
            build_meta(&full(S_IFLNK), None, &t).unwrap().0,
            EntryKind::Symlink
        );
        assert_eq!(
            build_meta(&full(S_IFDIR), None, &t).unwrap().0,
            EntryKind::Dir
        );
    }

    // covers: MAC-003
    #[test]
    fn dataless_flag_is_decoded_from_st_flags() {
        let t = table();
        let mut f = full(S_IFREG);
        f.st_flags = SF_DATALESS | 0x20;
        let (_, m) = build_meta(&f, None, &t).unwrap();
        assert!(m.flags.dataless);
        // The size stays the logical size of the cloud file; blocks are real.
        assert_eq!(m.apparent, 1000);
        f.st_flags = 0x20;
        assert!(!build_meta(&f, None, &t).unwrap().1.flags.dataless);
    }

    // covers: SCAN-014, MAC-001
    #[test]
    fn data_volume_files_get_the_system_volume_token_but_their_own_file_id() {
        let t = table();
        let mut f = full(S_IFREG);
        f.dev = 11;
        let (_, m) = build_meta(&f, Some(10), &t).unwrap();
        assert_eq!(m.mount, MountToken::new(10));
        assert_eq!(m.file_id, Some(FileId::new(11, 77)));
        // A firmlinked directory under `/` is not a mount boundary.
        f.mode = S_IFDIR | 0o755;
        assert!(!build_meta(&f, Some(10), &t).unwrap().1.flags.mount_point);
        assert!(!build_meta(&f, Some(11), &t).unwrap().1.flags.mount_point);
    }

    // covers: SCAN-014
    #[test]
    fn a_different_volume_is_a_mount_point() {
        let t = table();
        let mut f = full(S_IFDIR);
        f.dev = 99;
        assert!(build_meta(&f, Some(10), &t).unwrap().1.flags.mount_point);
        assert!(!build_meta(&f, Some(99), &t).unwrap().1.flags.mount_point);
        assert!(!build_meta(&f, None, &t).unwrap().1.flags.mount_point);
    }

    // covers: SCAN-017
    #[test]
    fn untriggered_autofs_directory_is_flagged() {
        let t = table();
        let mut f = full(S_IFDIR);
        f.dev = 12;
        let (_, m) = build_meta(&f, Some(10), &t).unwrap();
        assert!(m.flags.automount);
        assert!(m.flags.mount_point);
        assert!(!m.flags.dataless);
        // Only directories are automount points.
        f.mode = S_IFREG | 0o644;
        assert!(!build_meta(&f, Some(10), &t).unwrap().1.flags.automount);
    }

    // covers: METR-030, SCAN-031
    #[test]
    fn epoch_birth_time_is_unknown_not_a_date() {
        let t = table();
        let mut f = full(S_IFREG);
        f.birth = (0, 0);
        let (_, m) = build_meta(&f, None, &t).unwrap();
        assert_eq!(m.birth, None);
        assert!(m.mtime.is_some());
        // A negative nanosecond field is not a valid time either.
        f.birth = (5, -1);
        assert_eq!(build_meta(&f, None, &t).unwrap().1.birth, None);
    }

    // covers: SCAN-031, METR-002
    #[test]
    fn negative_blocks_are_unknown_and_negative_size_is_an_error() {
        let t = table();
        let mut f = full(S_IFREG);
        f.blocks = -1;
        assert_eq!(build_meta(&f, None, &t).unwrap().1.allocated, None);
        f.blocks = i64::MAX;
        assert_eq!(
            build_meta(&f, None, &t).unwrap().1.allocated,
            Some(u64::MAX)
        );
        f.size = -1;
        assert_eq!(
            build_meta(&f, None, &t).unwrap_err().kind,
            EntryErrorKind::MetadataUnavailable
        );
    }

    #[test]
    fn dev_bits_keeps_the_bit_pattern() {
        assert_eq!(dev_bits(0x0100_0004), 0x0100_0004);
        assert_eq!(dev_bits(-1), 0xffff_ffff);
        assert_eq!(dev_bits(0), 0);
    }
}
