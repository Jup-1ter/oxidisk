//! Linux `TrashBackend` following the freedesktop.org Trash specification 1.0
//! (CLEAN-030, CLEAN-031, ADR-0009).
//!
//! The backend never copies and never deletes: an item is moved with one
//! `renameat` on its own filesystem, and on any failure it is left where it
//! was. The home trash is `$XDG_DATA_HOME/Trash` (default
//! `~/.local/share/Trash`); the caller passes the data home to
//! [`LinuxTrash::new`], so tests never mutate the process environment.
//!
//! On another filesystem the top directory of the item's mount is used:
//! `$top/.Trash/$uid` when `$top/.Trash` is a real directory with the sticky
//! bit, otherwise `$top/.Trash-$uid`. If neither is usable, [`TrashBackend::probe`]
//! reports the path as infeasible. There is no fallback to permanent deletion.
//!
//! Both the mount table and the device lookup are injected (defaults:
//! [`LinuxMountTable`] and [`PosixDevices`]), so the home-versus-top decision
//! and the top-directory rule are testable with synthetic `st_dev` values.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use disk_core::ports::{EntryKind, MountTable, TrashBackend, TrashSupport};
use disk_platform_unix::{OpenDir, kind_from_mode};
use rustix::fs::{Access, AtFlags, CWD, Mode, OFlags, Stat};
use rustix::io::Errno;

use crate::mountinfo::LinuxMountTable;

/// Device identity (`st_dev`) of a path.
///
/// This is a seam for tests: production uses [`PosixDevices`]. The freedesktop
/// decision is per filesystem, so the backend only ever asks for `st_dev`.
pub trait DeviceProbe {
    /// Returns `st_dev` of `path`, following symbolic links in the path.
    ///
    /// # Errors
    /// Returns the `stat` error if the path cannot be inspected.
    fn device(&self, path: &Path) -> io::Result<u64>;
}

/// Production [`DeviceProbe`] from `stat`.
#[derive(Debug, Clone, Copy, Default)]
pub struct PosixDevices;

impl DeviceProbe for PosixDevices {
    fn device(&self, path: &Path) -> io::Result<u64> {
        rustix::fs::statat(CWD, path, AtFlags::empty())
            .map(|st| st.st_dev)
            .map_err(io::Error::from)
    }
}

/// A freedesktop.org trash backend for Linux (ADR-0009).
///
/// `data_home` is the XDG data home, not the trash directory: the home trash
/// is `<data_home>/Trash`. Use [`LinuxTrash::from_env`] to read
/// `$XDG_DATA_HOME` / `$HOME` in production. The generic parameters are the
/// injected mount table and device probe; tests use [`LinuxTrash::with_seams`].
#[derive(Debug, Clone)]
pub struct LinuxTrash<M = LinuxMountTable, D = PosixDevices> {
    data_home: PathBuf,
    mounts: M,
    devices: D,
}

impl LinuxTrash {
    /// Creates a backend for the home trash below `data_home`.
    ///
    /// This reads no environment variable and creates nothing.
    #[must_use]
    pub fn new(data_home: impl Into<PathBuf>) -> Self {
        Self {
            data_home: data_home.into(),
            mounts: LinuxMountTable,
            devices: PosixDevices,
        }
    }

    /// Creates a backend from `$XDG_DATA_HOME`, falling back to
    /// `$HOME/.local/share` (the XDG Base Directory default).
    ///
    /// Returns `None` when neither gives an absolute directory.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        if let Some(value) = std::env::var_os("XDG_DATA_HOME") {
            let path = PathBuf::from(value);
            if path.is_absolute() {
                return Some(Self::new(path));
            }
        }
        std::env::var_os("HOME")
            .filter(|home| Path::new(home).is_absolute())
            .map(|home| Self::new(PathBuf::from(home).join(".local").join("share")))
    }
}

impl<M, D> LinuxTrash<M, D> {
    /// Creates a backend with an injected mount table and device probe.
    ///
    /// The seam exists so [`TrashBackend::probe`] and the top-directory rule
    /// can be tested without a second filesystem (ADR-0009 Consequences).
    #[must_use]
    pub fn with_seams(data_home: impl Into<PathBuf>, mounts: M, devices: D) -> Self {
        Self {
            data_home: data_home.into(),
            mounts,
            devices,
        }
    }
}

impl<M: MountTable, D: DeviceProbe> TrashBackend for LinuxTrash<M, D> {
    fn probe(&self, path: &Path) -> TrashSupport {
        match self.choose(path) {
            Ok(_) => TrashSupport::Feasible {
                // A `rename` inside one filesystem never frees space until the
                // trash is emptied (CLEAN-031).
                same_filesystem: true,
            },
            Err(ChoiceError::Infeasible(reason)) => TrashSupport::Infeasible { reason },
            Err(ChoiceError::Io(error)) => TrashSupport::Infeasible {
                reason: format!("cannot inspect the trash location: {error}"),
            },
        }
    }

    fn trash(&self, path: &Path) -> io::Result<()> {
        let location = self.choose(path).map_err(ChoiceError::into_io)?;
        let base = path.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the path has no file name and cannot be trashed",
            )
        })?;

        ensure_layout(&location.trash)?;
        let info = OpenDir::open(&location.trash.join("info")).map_err(io::Error::from)?;
        let files = OpenDir::open(&location.trash.join("files")).map_err(io::Error::from)?;
        let info_fd = info.fd().map_err(io::Error::from)?;
        let files_fd = files.fd().map_err(io::Error::from)?;

        let path_value =
            encoded_path(path, location.top.as_deref()).map_err(ChoiceError::into_io)?;
        let content = format!(
            "[Trash Info]\nPath={path_value}\nDeletionDate={}\n",
            deletion_date()?
        );

        let candidate = write_info(info_fd, files_fd, base, content.as_bytes())?;
        let destination = candidate.clone();
        match rustix::fs::renameat(CWD, path, files_fd, &destination) {
            Ok(()) => Ok(()),
            Err(error) => {
                // The item was not moved; remove the matching info file so the
                // trash does not gain an entry for an item that is still in
                // place (ADR-0009).
                let _ = rustix::fs::unlinkat(info_fd, info_name(&candidate), AtFlags::empty());
                Err(io::Error::from(error))
            }
        }
    }
}

/// Where one item would be trashed.
#[derive(Debug)]
struct Location {
    /// Directory that holds `files/` and `info/`.
    trash: PathBuf,
    /// Top directory of the filesystem, for a top-directory trash; `None` for
    /// the home trash.
    top: Option<PathBuf>,
}

/// Why a trash location could not be chosen.
#[derive(Debug)]
enum ChoiceError {
    /// No usable same-filesystem trash exists.
    Infeasible(String),
    /// The filesystem could not be inspected.
    Io(io::Error),
}

impl ChoiceError {
    /// The I/O error for [`TrashBackend::trash`].
    fn into_io(self) -> io::Error {
        match self {
            Self::Infeasible(reason) => io::Error::other(reason),
            Self::Io(error) => error,
        }
    }
}

impl<M: MountTable, D: DeviceProbe> LinuxTrash<M, D> {
    /// Chooses the home or top-directory trash without creating anything.
    fn choose(&self, path: &Path) -> Result<Location, ChoiceError> {
        if !path.is_absolute() {
            return Err(infeasible("the path is not absolute"));
        }
        let parent = path
            .parent()
            .ok_or_else(|| infeasible("the path has no parent directory"))?;
        let item_device = self.devices.device(parent).map_err(ChoiceError::Io)?;

        let home_trash = self.data_home.join("Trash");
        let home_device = nearest_existing_device(&self.devices, &home_trash)?;
        if item_device == home_device {
            return Ok(Location {
                trash: home_trash,
                top: None,
            });
        }

        let top = self.top_for(path, item_device)?;
        if path == top {
            return Err(infeasible("a mount point cannot be trashed"));
        }
        let trash = top_trash(&top, uid())?;
        Ok(Location {
            trash,
            top: Some(top),
        })
    }

    /// The mount point of the filesystem holding `path` (ADR-0009).
    ///
    /// Mounts are matched by the `st_dev` of their mount point, never by the
    /// mountinfo `major:minor`: on btrfs a subvolume has its own anonymous
    /// `st_dev`, so the two are not comparable (ADR-0003).
    fn top_for(&self, path: &Path, device: u64) -> Result<PathBuf, ChoiceError> {
        let mounts = self.mounts.mounts().map_err(ChoiceError::Io)?;
        let mut best: Option<PathBuf> = None;
        for mount in &mounts {
            if !path.starts_with(&mount.mount_point) {
                continue;
            }
            match self.devices.device(&mount.mount_point) {
                Ok(mount_device) if mount_device == device => {
                    if best.as_ref().is_none_or(|current| {
                        mount.mount_point.as_os_str().len() > current.as_os_str().len()
                    }) {
                        best = Some(mount.mount_point.clone());
                    }
                }
                Ok(_) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) => {}
                Err(error) => return Err(ChoiceError::Io(error)),
            }
        }
        best.ok_or_else(|| infeasible("no same-filesystem trash exists for the item's filesystem"))
    }
}

/// Device of the nearest existing ancestor of `path`.
///
/// [`TrashBackend::probe`] must not create the home trash, so it asks for the
/// filesystem the trash would be created on.
fn nearest_existing_device<D: DeviceProbe>(devices: &D, path: &Path) -> Result<u64, ChoiceError> {
    for ancestor in path.ancestors() {
        match devices.device(ancestor) {
            Ok(device) => return Ok(device),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) => {}
            Err(error) => return Err(ChoiceError::Io(error)),
        }
    }
    Err(infeasible(
        "the home trash location has no existing ancestor",
    ))
}

/// `$top/.Trash/$uid` when `$top/.Trash` is a real sticky directory,
/// otherwise `$top/.Trash-$uid` (ADR-0009).
fn top_trash(top: &Path, uid: u32) -> Result<PathBuf, ChoiceError> {
    let shared = top.join(".Trash");
    let shared_is_sticky = is_real_sticky_dir(&shared)?;
    let (trash, parent) = if shared_is_sticky {
        (shared.join(uid.to_string()), shared)
    } else {
        (top.join(format!(".Trash-{uid}")), top.to_path_buf())
    };

    match lstat(&trash) {
        Ok(stat) => {
            if !is_real_dir(&stat) {
                return Err(infeasible(format!(
                    "{} is not a real directory",
                    trash.display()
                )));
            }
            check_writable(&trash)?;
        }
        Err(Errno::NOENT) => check_writable(&parent)?,
        Err(error) => return Err(ChoiceError::Io(io::Error::from(error))),
    }
    Ok(trash)
}

/// Whether `path` is a real directory (not a symlink) with the sticky bit.
fn is_real_sticky_dir(path: &Path) -> Result<bool, ChoiceError> {
    match lstat(path) {
        Ok(stat) => {
            Ok(is_real_dir(&stat) && Mode::from_bits_retain(stat.st_mode).contains(Mode::SVTX))
        }
        Err(Errno::NOENT) => Ok(false),
        Err(error) => Err(ChoiceError::Io(io::Error::from(error))),
    }
}

/// Makes sure `path` can be written to and entered.
fn check_writable(path: &Path) -> Result<(), ChoiceError> {
    match rustix::fs::access(path, Access::WRITE_OK | Access::EXEC_OK) {
        Ok(()) => Ok(()),
        Err(Errno::ACCESS) => Err(infeasible(format!("{} is not writable", path.display()))),
        Err(error) => Err(ChoiceError::Io(io::Error::from(error))),
    }
}

/// `lstat(path)`: metadata of the path itself, never following a symlink.
fn lstat(path: &Path) -> Result<Stat, Errno> {
    rustix::fs::statat(CWD, path, AtFlags::SYMLINK_NOFOLLOW)
}

/// Whether `stat` describes a directory and not a symbolic link.
fn is_real_dir(stat: &Stat) -> bool {
    kind_from_mode(stat.st_mode) == EntryKind::Dir
}

/// Creates the trash directory and its `files/` and `info/` subdirectories
/// with mode 0700 (ADR-0009).
fn ensure_layout(trash: &Path) -> io::Result<()> {
    if let Some(parent) = trash.parent() {
        std::fs::create_dir_all(parent)?;
    }
    ensure_real_dir(trash)?;
    ensure_real_dir(&trash.join("files"))?;
    ensure_real_dir(&trash.join("info"))?;
    Ok(())
}

/// Creates `path` with mode 0700 if absent and verifies it is a real directory.
fn ensure_real_dir(path: &Path) -> io::Result<()> {
    match rustix::fs::mkdir(path, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(error) => return Err(io::Error::from(error)),
    }
    let stat = lstat(path).map_err(io::Error::from)?;
    if !is_real_dir(&stat) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a real directory", path.display()),
        ));
    }
    Ok(())
}

/// Creates `info/<candidate>.trashinfo` with `O_CREAT|O_EXCL` and writes
/// `content`; returns the chosen candidate name.
///
/// The candidate starts as the item name, then gains `.2`, `.3`, … on an
/// existing info file or an existing item in `files/`.
fn write_info(
    info_fd: rustix::fd::BorrowedFd<'_>,
    files_fd: rustix::fd::BorrowedFd<'_>,
    base: &OsStr,
    content: &[u8],
) -> io::Result<OsString> {
    let mut suffix = 1u64;
    loop {
        let candidate = candidate_name(base, suffix);
        let info = info_name(&candidate);

        // Never overwrite an item already in the trash: `rename` would replace
        // it silently.
        match rustix::fs::statat(files_fd, &candidate, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => {}
            Err(Errno::NOENT) => match rustix::fs::openat(
                info_fd,
                &info,
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            ) {
                Ok(fd) => {
                    let mut file = File::from(fd);
                    if let Err(error) = file.write_all(content) {
                        drop(file);
                        let _ = rustix::fs::unlinkat(info_fd, &info, AtFlags::empty());
                        return Err(error);
                    }
                    return Ok(candidate);
                }
                Err(Errno::EXIST) => {}
                Err(error) => return Err(io::Error::from(error)),
            },
            Err(error) => return Err(io::Error::from(error)),
        }

        suffix = suffix.checked_add(1).ok_or_else(|| {
            io::Error::new(io::ErrorKind::AlreadyExists, "no free trash name remains")
        })?;
    }
}

/// The candidate base name: `base`, then `base.2`, `base.3`, …
fn candidate_name(base: &OsStr, suffix: u64) -> OsString {
    if suffix == 1 {
        return base.to_os_string();
    }
    let mut bytes = base.as_bytes().to_vec();
    bytes.push(b'.');
    bytes.extend_from_slice(suffix.to_string().as_bytes());
    OsString::from_vec(bytes)
}

/// `candidate` with `.trashinfo` appended.
fn info_name(candidate: &OsStr) -> OsString {
    let mut bytes = candidate.as_bytes().to_vec();
    bytes.extend_from_slice(b".trashinfo");
    OsString::from_vec(bytes)
}

/// `Path=` value for the info file.
///
/// The home trash records the absolute path; a top-directory trash records the
/// path relative to `$top` (ADR-0009). Slashes are not encoded, every other
/// byte is percent-encoded as specified by RFC 2396.
fn encoded_path(path: &Path, top: Option<&Path>) -> Result<String, ChoiceError> {
    let bytes = if let Some(top) = top {
        let relative = path
            .strip_prefix(top)
            .map_err(|_| infeasible("the item is not below the mount point"))?;
        if relative.as_os_str().is_empty() {
            return Err(infeasible("the mount point itself cannot be trashed"));
        }
        relative.as_os_str().as_bytes()
    } else {
        path.as_os_str().as_bytes()
    };
    Ok(percent_encode(bytes))
}

/// Percent-encodes `bytes` per RFC 2396, leaving `/` and the unreserved
/// characters (`A–Z a–z 0–9 - _ . ! ~ * ' ( )`) as they are.
fn percent_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(bytes.len());
    for &byte in bytes {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' | b'/'
            )
        {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    encoded
}

/// Current local time in the freedesktop `YYYY-MM-DDThh:mm:ss` format.
#[expect(
    unsafe_code,
    reason = "localtime_r(3) has no safe wrapper in rustix or std"
)]
fn deletion_date() -> io::Result<String> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let seconds = libc::time_t::try_from(elapsed.as_secs()).unwrap_or(libc::time_t::MAX);

    // SAFETY: `libc::tm` is a plain C struct of integers; zeroing it is valid.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the duration of the call:
    // `seconds` lives on this stack frame and `tm` points to the zeroed struct.
    let result = unsafe { libc::localtime_r(&raw const seconds, &raw mut tm) };
    if result.is_null() {
        return Err(io::Error::other("localtime_r failed"));
    }

    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        i64::from(tm.tm_year) + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    ))
}

/// Current real user id, for `$top/.Trash-$uid`.
#[expect(
    unsafe_code,
    reason = "getuid(2) has no safe wrapper in rustix without the process feature"
)]
fn uid() -> u32 {
    // SAFETY: `getuid` takes no arguments, cannot fail and has no side effects.
    unsafe { libc::getuid() }
}

/// Shorthand for a [`ChoiceError::Infeasible`].
fn infeasible(reason: impl Into<String>) -> ChoiceError {
    ChoiceError::Infeasible(reason.into())
}
