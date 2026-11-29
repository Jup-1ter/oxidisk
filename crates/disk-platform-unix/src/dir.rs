//! Descriptor-relative directory access.

use std::ffi::{OsStr, OsString};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use disk_core::ports::EntryKind;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, RawMode, Stat};
use rustix::io::Errno;
use rustix::path::Arg;

/// One name found while listing a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirItem {
    /// Entry name as raw bytes (no separators; never `.` or `..`).
    pub name: OsString,
    /// Kind reported by the directory stream (`d_type`), if the filesystem
    /// provides it. A hint only: it can be stale by the time the entry is
    /// stat'ed, so the result of [`lstat_at`] wins.
    pub kind_hint: Option<EntryKind>,
}

/// An open directory descriptor.
///
/// Opened with `O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`, so a
/// symbolic link or non-directory in its place fails instead of being
/// followed. The descriptor is closed when the value is dropped.
#[derive(Debug)]
pub struct OpenDir {
    dir: Dir,
}

impl OpenDir {
    const FLAGS: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);

    /// Opens the directory at `path` (absolute, or relative to the current
    /// directory). The final component is not followed if it is a symlink.
    ///
    /// # Errors
    /// `ENOTDIR` if the path is not a directory; for a symlink as the final
    /// component Linux reports `ENOTDIR` and other systems may report `ELOOP`.
    /// Plus the usual `open(2)` errors.
    pub fn open(path: &Path) -> Result<Self, Errno> {
        Self::open_at(rustix::fs::CWD, path.as_os_str())
    }

    /// Opens the child directory `name` of the directory open on `self`.
    ///
    /// # Errors
    /// As for [`OpenDir::open`].
    pub fn open_child(&self, name: &OsStr) -> Result<Self, Errno> {
        Self::open_at(self.fd()?, name)
    }

    /// Opens `path` relative to `dirfd`, with the flags described on the type.
    ///
    /// # Errors
    /// As for [`OpenDir::open`].
    pub fn open_at<Fd: AsFd, P: Arg>(dirfd: Fd, path: P) -> Result<Self, Errno> {
        let fd = rustix::fs::openat(dirfd, path, Self::FLAGS, Mode::empty())?;
        Ok(Self { dir: Dir::new(fd)? })
    }

    /// The underlying descriptor, for `*at` calls relative to this directory.
    ///
    /// # Errors
    /// Fails only if the stream has no descriptor, which does not happen on
    /// Linux and macOS.
    pub fn fd(&self) -> Result<BorrowedFd<'_>, Errno> {
        self.dir.fd()
    }

    /// Lists the entries, skipping `.` and `..`, from the current stream
    /// position to the end. Call it once per opened directory.
    ///
    /// # Errors
    /// The first error returned by `getdents`/`readdir`; entries read before
    /// it are discarded.
    pub fn list(&mut self) -> Result<Vec<DirItem>, Errno> {
        let mut items = Vec::new();
        while let Some(entry) = self.dir.read() {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            items.push(DirItem {
                name: OsStr::from_bytes(name).to_os_string(),
                kind_hint: kind_hint(entry.file_type()),
            });
        }
        Ok(items)
    }
}

const fn kind_hint(file_type: FileType) -> Option<EntryKind> {
    match file_type {
        FileType::RegularFile => Some(EntryKind::File),
        FileType::Directory => Some(EntryKind::Dir),
        FileType::Symlink => Some(EntryKind::Symlink),
        FileType::Fifo | FileType::Socket | FileType::CharacterDevice | FileType::BlockDevice => {
            Some(EntryKind::Special)
        }
        FileType::Unknown => None,
    }
}

/// Maps the `S_IFMT` bits of a `st_mode` to an [`EntryKind`]. Everything that
/// is not a regular file, directory or symlink is [`EntryKind::Special`].
#[must_use]
pub const fn kind_from_mode(mode: RawMode) -> EntryKind {
    match FileType::from_raw_mode(mode) {
        FileType::RegularFile => EntryKind::File,
        FileType::Directory => EntryKind::Dir,
        FileType::Symlink => EntryKind::Symlink,
        _ => EntryKind::Special,
    }
}

/// `fstatat(dirfd, name, AT_SYMLINK_NOFOLLOW)`: metadata of `name` itself,
/// even if it is a symlink.
///
/// # Errors
/// The `fstatat(2)` error.
pub fn lstat_at<Fd: AsFd, P: Arg>(dirfd: Fd, name: P) -> Result<Stat, Errno> {
    rustix::fs::statat(dirfd, name, AtFlags::SYMLINK_NOFOLLOW)
}

/// `readlinkat`: the target stored in the symlink `name`, as raw bytes.
///
/// # Errors
/// `EINVAL` if `name` is not a symlink, plus the `readlinkat(2)` errors.
pub fn read_link_at<Fd: AsFd, P: Arg>(dirfd: Fd, name: P) -> Result<PathBuf, Errno> {
    let target = rustix::fs::readlinkat(dirfd, name, Vec::new())?;
    Ok(PathBuf::from(OsString::from_vec(target.into_bytes())))
}

/// Whether the symlink `name` resolves to an existing file.
///
/// Calls `fstatat` *following* the link, relative to `dirfd`, so relative
/// targets resolve from the link's own directory. `ENOENT`, `ENOTDIR` and
/// `ELOOP` (a dangling link, a non-directory path component, a symlink loop)
/// mean "does not exist" and give `Ok(false)`. `extra_flags` is added to the
/// call, for example `AT_NO_AUTOMOUNT` on Linux.
///
/// # Errors
/// Any other `errno` (for example `EACCES` on a component of the target):
/// existence is then unknown.
pub fn target_exists_at<Fd: AsFd, P: Arg>(
    dirfd: Fd,
    name: P,
    extra_flags: AtFlags,
) -> Result<bool, Errno> {
    match rustix::fs::statat(dirfd, name, extra_flags) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    fn names(items: &[DirItem]) -> Vec<OsString> {
        let mut n: Vec<_> = items.iter().map(|i| i.name.clone()).collect();
        n.sort();
        n
    }

    /// Linux reports `ENOTDIR` for `O_DIRECTORY | O_NOFOLLOW` on a symlink
    /// (the `O_DIRECTORY` check comes first); other systems may report `ELOOP`.
    /// Both map to `ChangedDuringScan`.
    fn assert_not_followed(e: Errno) {
        assert!(e == Errno::NOTDIR || e == Errno::LOOP, "{e:?}");
    }

    // covers: SCAN-010
    #[test]
    fn lists_entries_without_dot_entries() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a"), b"x").unwrap();
        fs::create_dir(tmp.path().join("d")).unwrap();
        symlink("a", tmp.path().join("l")).unwrap();
        let mut d = OpenDir::open(tmp.path()).unwrap();
        let items = d.list().unwrap();
        assert_eq!(names(&items), ["a", "d", "l"]);
        let hint = |n: &str| items.iter().find(|i| i.name == n).unwrap().kind_hint;
        // Some filesystems return DT_UNKNOWN; the hint is optional.
        assert!(matches!(hint("a"), Some(EntryKind::File) | None));
        assert!(matches!(hint("d"), Some(EntryKind::Dir) | None));
        assert!(matches!(hint("l"), Some(EntryKind::Symlink) | None));
    }

    // covers: SCAN-011
    #[test]
    fn open_refuses_symlink_and_file() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("real")).unwrap();
        fs::write(tmp.path().join("file"), b"x").unwrap();
        symlink("real", tmp.path().join("link")).unwrap();
        assert_not_followed(OpenDir::open(&tmp.path().join("link")).unwrap_err());
        assert_eq!(
            OpenDir::open(&tmp.path().join("file")).unwrap_err(),
            Errno::NOTDIR
        );
        assert_eq!(
            OpenDir::open(&tmp.path().join("none")).unwrap_err(),
            Errno::NOENT
        );
    }

    // covers: SCAN-011
    #[test]
    fn open_child_does_not_follow_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("real")).unwrap();
        symlink("real", tmp.path().join("link")).unwrap();
        let d = OpenDir::open(tmp.path()).unwrap();
        assert!(d.open_child(OsStr::new("real")).is_ok());
        assert_not_followed(d.open_child(OsStr::new("link")).unwrap_err());
    }

    // covers: SCAN-011, SCAN-030
    #[test]
    fn symlink_helpers() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("t"), b"x").unwrap();
        symlink("t", tmp.path().join("good")).unwrap();
        symlink("missing", tmp.path().join("bad")).unwrap();
        symlink("loop", tmp.path().join("loop")).unwrap();
        symlink("t/sub", tmp.path().join("notdir")).unwrap();
        let d = OpenDir::open(tmp.path()).unwrap();
        let fd = d.fd().unwrap();

        let st = lstat_at(fd, "good").unwrap();
        assert_eq!(kind_from_mode(st.st_mode), EntryKind::Symlink);
        assert_eq!(read_link_at(fd, "good").unwrap(), Path::new("t"));
        assert_eq!(read_link_at(fd, "bad").unwrap(), Path::new("missing"));
        assert_eq!(read_link_at(fd, "t").unwrap_err(), Errno::INVAL);

        assert_eq!(target_exists_at(fd, "good", AtFlags::empty()), Ok(true));
        assert_eq!(target_exists_at(fd, "bad", AtFlags::empty()), Ok(false));
        assert_eq!(target_exists_at(fd, "loop", AtFlags::empty()), Ok(false));
        assert_eq!(target_exists_at(fd, "notdir", AtFlags::empty()), Ok(false));
    }

    // covers: SCAN-010
    #[test]
    fn lstat_classifies_kinds() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("f"), b"abc").unwrap();
        fs::create_dir(tmp.path().join("d")).unwrap();
        // rustix has no mknodat/mkfifoat on Apple targets.
        #[cfg(target_os = "linux")]
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            tmp.path().join("p"),
            Mode::RUSR | Mode::WUSR,
        )
        .unwrap();
        #[cfg(not(target_os = "linux"))]
        std::os::unix::net::UnixListener::bind(tmp.path().join("p")).unwrap();
        let d = OpenDir::open(tmp.path()).unwrap();
        let fd = d.fd().unwrap();
        assert_eq!(
            kind_from_mode(lstat_at(fd, "f").unwrap().st_mode),
            EntryKind::File
        );
        assert_eq!(
            kind_from_mode(lstat_at(fd, "d").unwrap().st_mode),
            EntryKind::Dir
        );
        assert_eq!(
            kind_from_mode(lstat_at(fd, "p").unwrap().st_mode),
            EntryKind::Special
        );
        assert_eq!(lstat_at(fd, "none").unwrap_err(), Errno::NOENT);
    }

    // covers: SCAN-030
    #[test]
    fn unreadable_directory_is_access_denied() {
        // Vacuity guard (testing.md §3): if the process can read a 0o000
        // directory, the assertion below would be meaningless.
        let tmp = tempfile::tempdir().unwrap();
        let locked = tmp.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let result = OpenDir::open(&locked);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            result.is_err(),
            "chmod 000 did not deny access: running as root or with CAP_DAC_OVERRIDE; \
             permission tests would pass vacuously"
        );
        assert_eq!(result.unwrap_err(), Errno::ACCESS);
    }
}
