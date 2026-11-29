//! `DirReader` for macOS on top of `fstatat` (ADR-0002, ADR-0003).

use std::ffi::OsStr;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use disk_core::ports::{
    Capabilities, DirReader, EntryError, EntryErrorKind, EntryKind, RawEntry, RawMeta, SymlinkInfo,
};
use disk_platform_unix::{OpenDir, lstat_at, read_link_at, target_exists_at};
use rustix::fs::{AtFlags, Stat};
use rustix::io::Errno;

use crate::access::entry_error;
use crate::entry::{Facts, build_meta, dev_bits};
use crate::mounts::MountFacts;
use crate::paths::{
    is_data_volume_entry, is_under_any, resolve_link_target, root_reaches_data_volume_twice,
};
use crate::sys;

impl From<&Stat> for Facts {
    fn from(st: &Stat) -> Self {
        Self {
            dev: dev_bits(st.st_dev),
            mode: st.st_mode,
            nlink: u64::from(st.st_nlink),
            ino: st.st_ino,
            size: st.st_size,
            blocks: st.st_blocks,
            mtime: (st.st_mtime, st.st_mtime_nsec),
            birth: (st.st_birthtime, st.st_birthtime_nsec),
            st_flags: st.st_flags,
        }
    }
}

/// Path-based directory handle of [`MacDirReader`].
///
/// It holds no OS resource: the directory is opened inside
/// [`DirReader::read_dir`] and closed before it returns (ADR-0002). Paths
/// longer than `PATH_MAX` (1024 on macOS) cannot be opened this way and fail
/// with an `Io` error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacDir {
    path: PathBuf,
    /// The scan started above the data volume, so the data volume's root is
    /// an alias of what the firmlinks already show (MAC-001).
    alias_data_volume: bool,
}

impl MacDir {
    /// Path of the directory as the reader was given it.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// [`DirReader`] using `openat`, `readdir`, `fstatat` and `readlinkat`
/// (spec SCAN-010, SCAN-011, SCAN-017, METR-001, METR-002, METR-010,
/// METR-030, MAC-001, MAC-002, MAC-003).
///
/// Regular files are never opened, so dataless files are never downloaded.
/// macOS behavior is unverified until the manual check in testing.md §9.
#[derive(Debug, Clone)]
pub struct MacDirReader {
    mounts: MountFacts,
    mounts_known: bool,
}

impl MacDirReader {
    /// Creates a reader and reads the mount table once (`getfsstat`) to learn
    /// the volume merge and the `autofs` mounts. If that fails, the reader
    /// still works but without them, and
    /// [`capabilities`](DirReader::capabilities) reports
    /// `mount_identity: false`: firmlinks then look like mount boundaries.
    #[must_use]
    pub fn new() -> Self {
        sys::list_mounts().map_or_else(
            |_| Self {
                mounts: MountFacts::default(),
                mounts_known: false,
            },
            |records| Self::with_mounts(MountFacts::from_records(&records)),
        )
    }

    /// Creates a reader from already decoded mount facts.
    #[must_use]
    pub const fn with_mounts(mounts: MountFacts) -> Self {
        Self {
            mounts,
            mounts_known: true,
        }
    }

    /// Target and existence of the symlink `name` in `dirfd` (whose path is
    /// `link_dir`). The existence check follows the link, which can trigger
    /// the automounter; it is skipped (`None`) for targets that lie under a
    /// known `autofs` mount (SCAN-017). A chain of links that ends there is
    /// not detected.
    fn symlink_info<Fd: AsFd + Copy>(
        &self,
        dirfd: Fd,
        name: &OsStr,
        link_dir: &Path,
    ) -> SymlinkInfo {
        let target = read_link_at(dirfd, name);
        let into_autofs = target.as_ref().is_ok_and(|t| {
            is_under_any(
                &resolve_link_target(link_dir, t),
                &self.mounts.autofs_points,
            )
        });
        SymlinkInfo {
            target_exists: if into_autofs {
                None
            } else {
                target_exists_at(dirfd, name, AtFlags::empty()).ok()
            },
            target: target.map_err(entry_error),
        }
    }
}

impl Default for MacDirReader {
    fn default() -> Self {
        Self::new()
    }
}

impl DirReader for MacDirReader {
    type Dir = MacDir;

    fn root(&self, path: &Path) -> Result<(RawEntry, Option<MacDir>), EntryError> {
        let st = rustix::fs::lstat(path).map_err(entry_error)?;
        let parent_dev = path
            .parent()
            .and_then(|p| rustix::fs::stat(p).ok())
            .map(|s| dev_bits(s.st_dev));
        let (kind, mut meta) = build_meta(&Facts::from(&st), parent_dev, &self.mounts)?;
        // `/` has no parent to compare with and is the root of its mount.
        if path.parent().is_none() {
            meta.flags.mount_point = true;
        }
        if kind == EntryKind::Symlink {
            let link_dir = path.parent().unwrap_or(path);
            meta.symlink = Some(self.symlink_info(rustix::fs::CWD, path.as_os_str(), link_dir));
        }
        let dir = (kind == EntryKind::Dir).then(|| MacDir {
            path: path.to_path_buf(),
            alias_data_volume: root_reaches_data_volume_twice(path),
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

    fn read_dir(&self, dir: &MacDir) -> Result<Vec<RawEntry>, EntryError> {
        let mut open = OpenDir::open(&dir.path).map_err(entry_error)?;
        let own = rustix::fs::fstat(open.fd().map_err(entry_error)?).map_err(entry_error)?;
        let own = Facts::from(&own);
        // A dataless directory is not listed: listing it may make the File
        // Provider fetch it (MAC-003). Reported as an unreadable directory.
        if own.is_dataless() {
            return Err(EntryError {
                kind: EntryErrorKind::FilesystemUnavailable,
                os_code: None,
            });
        }
        let items = open.list().map_err(entry_error)?;
        let fd = open.fd().map_err(entry_error)?;

        let mut entries = Vec::with_capacity(items.len());
        for item in items {
            let stat = lstat_at(fd, item.name.as_os_str());
            let (kind, meta) = match stat {
                Ok(st) => match build_meta(&Facts::from(&st), Some(own.dev), &self.mounts) {
                    Ok((kind, meta)) => (kind, Ok(self.finish(kind, meta, dir, fd, &item.name))),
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
    /// Like the Linux reader, this does not touch the filesystem: the child
    /// is checked (no symlink, still a directory) by the `open` inside
    /// [`DirReader::read_dir`], which then fails with `ChangedDuringScan`.
    fn open_child(&self, parent: &MacDir, name: &OsStr) -> Result<MacDir, EntryError> {
        let bytes = name.as_bytes();
        if bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') {
            return Err(entry_error(Errno::INVAL));
        }
        Ok(MacDir {
            path: parent.path.join(name),
            alias_data_volume: parent.alias_data_volume,
        })
    }

    /// Everything is reported on APFS and HFS+. `mount_identity` is false if
    /// the mount table could not be read in [`MacDirReader::new`].
    /// Individual filesystems may lack a birth time; such entries carry
    /// `birth: None`.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            birth_time: true,
            allocated_size: true,
            mount_identity: self.mounts_known,
            dataless_detection: true,
        }
    }
}

impl MacDirReader {
    /// Adds what needs the directory context: the symlink target and the
    /// data volume alias flag.
    fn finish<Fd: AsFd + Copy>(
        &self,
        kind: EntryKind,
        mut meta: RawMeta,
        dir: &MacDir,
        fd: Fd,
        name: &OsStr,
    ) -> RawMeta {
        match kind {
            EntryKind::Symlink => {
                meta.symlink = Some(self.symlink_info(fd, name, &dir.path));
            }
            EntryKind::Dir if dir.alias_data_volume && is_data_volume_entry(&dir.path, name) => {
                meta.flags.volume_alias = true;
            }
            _ => {}
        }
        meta
    }
}
