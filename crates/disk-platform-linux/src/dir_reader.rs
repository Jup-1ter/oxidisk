//! `DirReader` for Linux on top of `statx` (ADR-0002, ADR-0003).

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use disk_core::ports::{
    Capabilities, DirReader, EntryError, EntryErrorKind, EntryFlags, EntryKind, FileId, MountToken,
    RawEntry, RawMeta, SymlinkInfo,
};
use disk_platform_unix::{
    OpenDir, entry_error, kind_from_mode, read_link_at, system_time, target_exists_at,
};
use rustix::fs::{AtFlags, CWD, RawMode, Statx, StatxAttributes, StatxFlags, makedev};
use rustix::io::Errno;

/// Flags for every `statx` call: never follow the final symlink and never
/// trigger an automount (spec SCAN-011, SCAN-017).
const STAT_FLAGS: AtFlags = AtFlags::SYMLINK_NOFOLLOW.union(AtFlags::NO_AUTOMOUNT);

/// Fields requested from `statx`.
const STAT_MASK: StatxFlags = StatxFlags::TYPE
    .union(StatxFlags::MODE)
    .union(StatxFlags::NLINK)
    .union(StatxFlags::INO)
    .union(StatxFlags::SIZE)
    .union(StatxFlags::BLOCKS)
    .union(StatxFlags::MTIME)
    .union(StatxFlags::BTIME)
    .union(StatxFlags::MNT_ID);

/// Path-based directory handle of [`LinuxDirReader`].
///
/// It holds no OS resource: the directory is opened inside
/// [`DirReader::read_dir`] and closed before it returns (ADR-0002), so the
/// number of open descriptors is bounded by the number of concurrent
/// `read_dir` calls. Paths longer than `PATH_MAX` cannot be opened this way
/// and fail with an `Io` error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxDir {
    path: PathBuf,
}

impl LinuxDir {
    /// Path of the directory as the reader was given it.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// [`DirReader`] using `openat`, `getdents64`, `statx` and `readlinkat`
/// (spec SCAN-010, SCAN-011, SCAN-017, METR-001, METR-002, METR-010).
#[derive(Debug, Clone, Copy)]
pub struct LinuxDirReader {
    caps: Capabilities,
}

impl LinuxDirReader {
    /// Creates a reader. Probes the kernel once (`statx` on `/`) to find out
    /// whether it returns a mount id and a birth time; see
    /// [`DirReader::capabilities`].
    #[must_use]
    pub fn new() -> Self {
        let (mount_identity, birth_time) = rustix::fs::statx(
            CWD,
            "/",
            STAT_FLAGS,
            StatxFlags::TYPE | StatxFlags::MNT_ID | StatxFlags::BTIME,
        )
        .map_or((false, false), |sx| {
            let mask = StatxFlags::from_bits_retain(sx.stx_mask);
            (
                mask.contains(StatxFlags::MNT_ID),
                mask.contains(StatxFlags::BTIME),
            )
        });
        Self {
            caps: Capabilities {
                birth_time,
                allocated_size: true,
                mount_identity,
                dataless_detection: false,
            },
        }
    }
}

impl Default for LinuxDirReader {
    fn default() -> Self {
        Self::new()
    }
}

impl DirReader for LinuxDirReader {
    type Dir = LinuxDir;

    fn root(&self, path: &Path) -> Result<(RawEntry, Option<LinuxDir>), EntryError> {
        let sx = rustix::fs::statx(CWD, path, STAT_FLAGS, STAT_MASK).map_err(entry_error)?;
        let facts = Facts::from(&sx);
        let (kind, mut meta) = build_meta(&facts, None)?;
        // For the root there is no parent token to compare with; the kernel
        // tells directly whether the entry is the root of a mount.
        meta.flags.mount_point = facts.attributes.contains(StatxAttributes::MOUNT_ROOT);
        if kind == EntryKind::Symlink {
            meta.symlink = Some(symlink_info(CWD, path.as_os_str()));
        }
        let dir = (kind == EntryKind::Dir).then(|| LinuxDir {
            path: path.to_path_buf(),
        });
        let name = path.file_name().unwrap_or(path.as_os_str()).to_os_string();
        Ok((
            RawEntry {
                name,
                kind,
                meta: Ok(meta),
            },
            dir,
        ))
    }

    fn read_dir(&self, dir: &LinuxDir) -> Result<Vec<RawEntry>, EntryError> {
        let mut open = OpenDir::open(&dir.path).map_err(entry_error)?;
        let items = open.list().map_err(entry_error)?;
        let fd = open.fd().map_err(entry_error)?;
        // Mount of the directory itself, to flag entries that are mount roots.
        let own = rustix::fs::statx(
            fd,
            "",
            AtFlags::EMPTY_PATH,
            StatxFlags::TYPE | StatxFlags::MNT_ID,
        )
        .map_err(entry_error)?;
        let own_token = mount_token(&Facts::from(&own));

        let mut entries = Vec::with_capacity(items.len());
        for item in items {
            let stat = rustix::fs::statx(fd, item.name.as_os_str(), STAT_FLAGS, STAT_MASK);
            let (kind, meta) = match stat {
                Ok(sx) => match build_meta(&Facts::from(&sx), Some(own_token)) {
                    Ok((kind, mut meta)) => {
                        if kind == EntryKind::Symlink {
                            meta.symlink = Some(symlink_info(fd, item.name.as_os_str()));
                        }
                        (kind, Ok(meta))
                    }
                    Err(e) => (item.kind_hint.unwrap_or(EntryKind::Special), Err(e)),
                },
                // Unknown type and no metadata: `Special` is never opened.
                Err(e) => (
                    item.kind_hint.unwrap_or(EntryKind::Special),
                    Err(entry_error(e)),
                ),
            };
            entries.push(RawEntry {
                name: item.name,
                kind,
                meta,
            });
        }
        // `open` (the descriptor) is dropped here, before returning.
        Ok(entries)
    }

    /// Joins `name` to the parent's path.
    ///
    /// Unlike the trait's wording, this does not touch the filesystem: the
    /// child is checked (no symlink, still a directory) by the `open` inside
    /// [`DirReader::read_dir`], which then fails with `ChangedDuringScan`.
    /// This saves an `open`/`close` pair per directory.
    fn open_child(&self, parent: &LinuxDir, name: &OsStr) -> Result<LinuxDir, EntryError> {
        let bytes = name.as_bytes();
        if bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') {
            return Err(entry_error(Errno::INVAL));
        }
        Ok(LinuxDir {
            path: parent.path.join(name),
        })
    }

    /// `mount_identity` and `birth_time` come from a probe of `/` made in
    /// [`LinuxDirReader::new`]; individual filesystems may differ, and entries
    /// carry `birth: None` where the filesystem has no birth time.
    fn capabilities(&self) -> Capabilities {
        self.caps
    }
}

/// Reads the target of the symlink `name` (relative to `dirfd`) and whether
/// it exists, without triggering automounts.
fn symlink_info<Fd: std::os::fd::AsFd + Copy>(dirfd: Fd, name: &OsStr) -> SymlinkInfo {
    SymlinkInfo {
        target: read_link_at(dirfd, name).map_err(entry_error),
        target_exists: target_exists_at(dirfd, name, AtFlags::NO_AUTOMOUNT).ok(),
    }
}

/// Plain copy of the `statx` fields this crate uses, so the conversion in
/// [`build_meta`] can be unit-tested with synthetic values.
#[derive(Debug, Clone, Copy)]
struct Facts {
    mask: StatxFlags,
    attributes: StatxAttributes,
    mode: u16,
    nlink: u32,
    ino: u64,
    size: u64,
    blocks: u64,
    mtime: (i64, u32),
    btime: (i64, u32),
    dev: u64,
    mnt_id: u64,
}

impl From<&Statx> for Facts {
    fn from(sx: &Statx) -> Self {
        Self {
            mask: StatxFlags::from_bits_retain(sx.stx_mask),
            attributes: sx.stx_attributes,
            mode: sx.stx_mode,
            nlink: sx.stx_nlink,
            ino: sx.stx_ino,
            size: sx.stx_size,
            blocks: sx.stx_blocks,
            mtime: (sx.stx_mtime.tv_sec, sx.stx_mtime.tv_nsec),
            btime: (sx.stx_btime.tv_sec, sx.stx_btime.tv_nsec),
            dev: makedev(sx.stx_dev_major, sx.stx_dev_minor),
            mnt_id: sx.stx_mnt_id,
        }
    }
}

/// Mount id if the kernel returned one, otherwise `st_dev` (ADR-0003).
const fn mount_token(f: &Facts) -> MountToken {
    if f.mask.contains(StatxFlags::MNT_ID) {
        MountToken::new(f.mnt_id)
    } else {
        MountToken::new(f.dev)
    }
}

const fn unavailable() -> EntryError {
    EntryError {
        kind: EntryErrorKind::MetadataUnavailable,
        os_code: None,
    }
}

/// Converts `statx` results into the port's metadata. `parent_mount` is the
/// token of the containing directory; `None` leaves `flags.mount_point` unset.
/// `symlink` is left empty for the caller to fill.
fn build_meta(
    f: &Facts,
    parent_mount: Option<MountToken>,
) -> Result<(EntryKind, RawMeta), EntryError> {
    // Without the type and the size the entry cannot be recorded at all.
    if !f.mask.contains(StatxFlags::TYPE) || !f.mask.contains(StatxFlags::SIZE) {
        return Err(unavailable());
    }
    let kind = kind_from_mode(RawMode::from(f.mode));
    let has = |bit: StatxFlags| f.mask.contains(bit);
    let mount = mount_token(f);
    let meta = RawMeta {
        apparent: f.size,
        allocated: has(StatxFlags::BLOCKS).then(|| f.blocks.saturating_mul(512)),
        mtime: has(StatxFlags::MTIME)
            .then(|| system_time(f.mtime.0, f.mtime.1))
            .flatten(),
        birth: has(StatxFlags::BTIME)
            .then(|| system_time(f.btime.0, f.btime.1))
            .flatten(),
        link_count: has(StatxFlags::NLINK).then_some(u64::from(f.nlink)),
        file_id: has(StatxFlags::INO).then(|| FileId::new(f.dev, f.ino)),
        mount,
        flags: EntryFlags {
            dataless: false,
            mount_point: parent_mount.is_some_and(|p| p != mount),
            automount: f.attributes.contains(StatxAttributes::AUTOMOUNT),
            volume_alias: false,
        },
        symlink: None,
    };
    Ok((kind, meta))
}

#[cfg(test)]
mod tests {
    use super::*;

    const S_IFREG: u16 = 0o100_000;
    const S_IFLNK: u16 = 0o120_000;
    const S_IFDIR: u16 = 0o040_000;

    fn full(mode: u16) -> Facts {
        Facts {
            mask: STAT_MASK,
            attributes: StatxAttributes::empty(),
            mode: mode | 0o644,
            nlink: 2,
            ino: 77,
            size: 1000,
            blocks: 8,
            mtime: (100, 5),
            btime: (50, 0),
            dev: 0x0801,
            mnt_id: 42,
        }
    }

    // covers: METR-001, METR-002, METR-010
    #[test]
    fn full_statx_maps_every_field() {
        let (kind, m) = build_meta(&full(S_IFREG), Some(MountToken::new(42))).unwrap();
        assert_eq!(kind, EntryKind::File);
        assert_eq!(m.apparent, 1000);
        assert_eq!(m.allocated, Some(4096));
        assert_eq!(m.link_count, Some(2));
        assert_eq!(m.file_id, Some(FileId::new(0x0801, 77)));
        assert_eq!(m.mount, MountToken::new(42));
        assert!(m.mtime.is_some() && m.birth.is_some());
        assert_eq!(m.flags, EntryFlags::default());
    }

    // covers: SCAN-014
    #[test]
    fn mount_id_is_preferred_and_differing_parent_sets_mount_point() {
        let (_, m) = build_meta(&full(S_IFDIR), Some(MountToken::new(41))).unwrap();
        assert!(m.flags.mount_point);
        assert_eq!(m.mount, MountToken::new(42));
    }

    // covers: SCAN-014, PLAT-004
    #[test]
    fn missing_mnt_id_falls_back_to_dev() {
        let mut f = full(S_IFDIR);
        f.mask = f.mask.difference(StatxFlags::MNT_ID);
        let (_, m) = build_meta(&f, Some(MountToken::new(0x0802))).unwrap();
        assert_eq!(m.mount, MountToken::new(0x0801));
        assert!(m.flags.mount_point);
        let (_, m) = build_meta(&f, Some(MountToken::new(0x0801))).unwrap();
        assert!(!m.flags.mount_point);
    }

    // covers: METR-030, SCAN-031
    #[test]
    fn missing_btime_and_blocks_are_none_not_zero() {
        let mut f = full(S_IFREG);
        f.mask = f.mask.difference(StatxFlags::BTIME | StatxFlags::BLOCKS);
        let (_, m) = build_meta(&f, None).unwrap();
        assert_eq!(m.birth, None);
        assert_eq!(m.allocated, None);
        assert!(m.mtime.is_some());
    }

    // covers: SCAN-031
    #[test]
    fn missing_nlink_and_ino_are_none() {
        let mut f = full(S_IFREG);
        f.mask = f.mask.difference(StatxFlags::NLINK | StatxFlags::INO);
        let (_, m) = build_meta(&f, None).unwrap();
        assert_eq!(m.link_count, None);
        assert_eq!(m.file_id, None);
    }

    // covers: SCAN-030
    #[test]
    fn missing_type_or_size_is_metadata_unavailable() {
        for bit in [StatxFlags::TYPE, StatxFlags::SIZE] {
            let mut f = full(S_IFREG);
            f.mask = f.mask.difference(bit);
            let e = build_meta(&f, None).unwrap_err();
            assert_eq!(e.kind, EntryErrorKind::MetadataUnavailable);
        }
    }

    // covers: SCAN-017
    #[test]
    fn automount_attribute_sets_flag() {
        let mut f = full(S_IFDIR);
        f.attributes = StatxAttributes::AUTOMOUNT;
        let (_, m) = build_meta(&f, None).unwrap();
        assert!(m.flags.automount);
        assert!(!m.flags.dataless);
    }

    // covers: SCAN-011
    #[test]
    fn symlink_mode_is_symlink_kind() {
        let (kind, m) = build_meta(&full(S_IFLNK), None).unwrap();
        assert_eq!(kind, EntryKind::Symlink);
        assert!(m.symlink.is_none());
    }

    #[test]
    fn open_child_validates_name() {
        let r = LinuxDirReader::new();
        let parent = LinuxDir {
            path: PathBuf::from("/a"),
        };
        assert_eq!(
            r.open_child(&parent, OsStr::new("b")).unwrap().path(),
            Path::new("/a/b")
        );
        for bad in ["", ".", "..", "x/y"] {
            assert!(r.open_child(&parent, OsStr::new(bad)).is_err(), "{bad:?}");
        }
    }
}
