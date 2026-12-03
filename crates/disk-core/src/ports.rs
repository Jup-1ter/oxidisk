//! Ports: the traits through which upper layers reach the operating system.
//!
//! Status: **proposed skeleton** (plan M0). Shapes follow architecture §3 and
//! are refined by the first implementation of each port (M1 for [`DirReader`]
//! and [`MountTable`], M4 for [`FsStats`], [`MetadataReader`], [`Opener`] and
//! [`ConfigDirs`], M5
//! for [`TrashBackend`] and [`Remover`]). Once a port has a real
//! implementation, changing it requires approval (AGENTS.md).
//!
//! Conventions:
//! - Per-entry failures are data ([`EntryError`]), not a reason to abort.
//! - Unknown values are `None`, never `0` (spec SCAN-031).
//! - Optional platform features are reported through [`Capabilities`]
//!   (spec PLAT-004).

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::snapshot::NodePath;

// ---------------------------------------------------------------------------
// Identities
// ---------------------------------------------------------------------------

/// Platform-neutral file identity (spec METR-010).
///
/// On Unix this is `(st_dev, st_ino)`. The fields are opaque to upper layers:
/// only equality and hashing are meaningful.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId {
    volume: u64,
    index: u64,
}

impl FileId {
    /// Builds an identity from a volume identifier and a per-volume file index.
    #[must_use]
    pub const fn new(volume: u64, index: u64) -> Self {
        Self { volume, index }
    }

    /// Volume identifier, for persistence (ADR-0012).
    #[must_use]
    pub const fn volume(self) -> u64 {
        self.volume
    }

    /// Per-volume file index, for persistence (ADR-0012).
    #[must_use]
    pub const fn index(self) -> u64 {
        self.index
    }
}

/// Opaque mount identity. Two entries with equal tokens are on the same mount
/// (spec SCAN-014; method per ADR-0003).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MountToken(u64);

impl MountToken {
    /// Wraps a platform-specific mount identifier.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }
}

/// Opaque filesystem identity. Several mounts may share one filesystem
/// (bind mounts, Btrfs subvolumes); used by the "stay on filesystem" policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FsToken(u64);

impl FsToken {
    /// Wraps a platform-specific filesystem identifier.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Raw platform-specific identifier, for persistence (ADR-0012).
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

// ---------------------------------------------------------------------------
// Directory reading
// ---------------------------------------------------------------------------

/// Kind of a directory entry (spec SCAN-010).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryKind {
    /// Regular file.
    File,
    /// Directory.
    Dir,
    /// Symbolic link; never followed (spec SCAN-011).
    Symlink,
    /// Device, FIFO, socket or other non-regular file; never opened.
    Special,
}

/// Platform facts about one entry that are cheap to obtain while scanning.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent platform flags; a bitflags type is not worth a dependency yet"
)]
pub struct EntryFlags {
    /// Content is not on local disk (macOS File Provider placeholder, MAC-003).
    pub dataless: bool,
    /// The entry is the root of a mount (its mount token differs from its parent's).
    pub mount_point: bool,
    /// The entry is an automount point that has not been triggered (SCAN-017).
    pub automount: bool,
    /// The entry is a firmlink or similar alias into another volume (MAC-001).
    pub volume_alias: bool,
}

/// Metadata of one entry, as reported by the platform (architecture §3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawMeta {
    /// Logical size in bytes (spec METR-001).
    pub apparent: u64,
    /// Allocated size in bytes; `None` if unknown (spec METR-002).
    pub allocated: Option<u64>,
    /// Modification time.
    pub mtime: Option<SystemTime>,
    /// Birth (creation) time where the platform provides it (spec METR-030).
    pub birth: Option<SystemTime>,
    /// Number of hard links; `None` if unknown.
    pub link_count: Option<u64>,
    /// File identity. Always populated where cheap; required when
    /// `link_count > 1` (spec METR-010).
    pub file_id: Option<FileId>,
    /// Mount the entry lives on.
    pub mount: MountToken,
    /// Additional platform facts.
    pub flags: EntryFlags,
    /// Symbolic link details; `Some` exactly for [`EntryKind::Symlink`]
    /// (spec SCAN-011).
    pub symlink: Option<SymlinkInfo>,
}

/// Target of a symbolic link. The link itself is never followed for
/// traversal; the target is only inspected to detect broken links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymlinkInfo {
    /// Link target as stored in the link, or why it could not be read.
    pub target: Result<PathBuf, EntryError>,
    /// Whether the target exists; `None` if this could not be determined.
    pub target_exists: Option<bool>,
}

/// Hint attached to a permission failure (spec MAC-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessHint {
    /// Ordinary file permissions deny access.
    Permissions,
    /// A platform privacy mechanism (macOS TCC) denies access.
    PrivacyProtection,
}

/// Classification of a per-entry failure (spec SCAN-030).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryErrorKind {
    /// Access denied; the hint says why, where the platform can tell.
    PermissionDenied(Option<AccessHint>),
    /// The entry disappeared.
    NotFound,
    /// Other I/O failure.
    Io,
    /// Symbolic link whose target does not exist.
    BrokenSymlink,
    /// The entry changed between listing and inspection.
    ChangedDuringScan,
    /// The entry exists but its metadata could not be read.
    MetadataUnavailable,
    /// The filesystem holding the entry is not available.
    FilesystemUnavailable,
}

/// A per-entry failure. Carried as data in scan results.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{kind:?} (os error {os_code:?})")]
pub struct EntryError {
    /// Classified kind.
    pub kind: EntryErrorKind,
    /// Raw OS error code, if any; for diagnostics only.
    pub os_code: Option<i32>,
}

/// One directory entry. Per-entry failure is data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawEntry {
    /// File name (no path separators); raw bytes, possibly non-UTF-8.
    pub name: OsString,
    /// Entry kind, as far as it is known from listing the directory.
    pub kind: EntryKind,
    /// Metadata, or the reason it is unavailable.
    pub meta: Result<RawMeta, EntryError>,
}

/// Directory enumeration (architecture §3).
///
/// `disk-scan` is generic over this trait so it can run against an in-memory
/// fake filesystem in tests. Static dispatch keeps the per-entry cost zero.
pub trait DirReader: Sync {
    /// Handle to an opened directory. Implementations choose its
    /// representation (descriptor or path) and must keep the number of
    /// simultaneously open OS resources bounded.
    type Dir: Send;

    /// Opens the scan root. Symbolic links are not followed: a root that is a
    /// symlink is reported as such and returns no directory handle.
    ///
    /// # Errors
    /// Returns an [`EntryError`] if the root itself cannot be inspected.
    fn root(&self, path: &Path) -> Result<(RawEntry, Option<Self::Dir>), EntryError>;

    /// Lists a directory with metadata for each entry.
    ///
    /// Implementations MUST NOT trigger automounts while inspecting entries
    /// (spec SCAN-017; e.g. `AT_NO_AUTOMOUNT` on Linux) and MUST open the
    /// directory only for the duration of the call (ADR-0002).
    ///
    /// # Errors
    /// Returns an [`EntryError`] if the directory cannot be listed at all.
    /// Failures for individual entries are reported inside the entries.
    fn read_dir(&self, dir: &Self::Dir) -> Result<Vec<RawEntry>, EntryError>;

    /// Opens a child directory of `parent` without following symbolic links.
    ///
    /// # Errors
    /// Returns an [`EntryError`] if the child cannot be opened or is no longer
    /// a directory.
    fn open_child(&self, parent: &Self::Dir, name: &OsStr) -> Result<Self::Dir, EntryError>;

    /// Optional features of this implementation.
    fn capabilities(&self) -> Capabilities;
}

/// Optional platform features (spec PLAT-004).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "a flat set of independent capabilities is the clearest representation"
)]
pub struct Capabilities {
    /// Birth time is reported.
    pub birth_time: bool,
    /// Allocated size is reported.
    pub allocated_size: bool,
    /// Mount tokens distinguish mounts reliably.
    pub mount_identity: bool,
    /// Dataless files are detected.
    pub dataless_detection: bool,
}

// ---------------------------------------------------------------------------
// Mounts and filesystem statistics
// ---------------------------------------------------------------------------

/// How a mount should be treated by the scanner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MountClass {
    /// Ordinary local filesystem.
    Regular,
    /// Pseudo filesystem (proc, sysfs, devfs, …); excluded by default (SCAN-014).
    Pseudo,
    /// Automount trigger (SCAN-017).
    Automount,
    /// Network filesystem.
    Network,
}

/// One entry of the mount table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountInfo {
    /// Mount identity, comparable with [`RawMeta::mount`].
    pub token: MountToken,
    /// Filesystem identity.
    pub filesystem: FsToken,
    /// Where the mount is attached.
    pub mount_point: PathBuf,
    /// Filesystem type name as reported by the platform (`ext4`, `apfs`, …).
    pub fs_type: OsString,
    /// Treatment class.
    pub class: MountClass,
}

/// Access to the system mount table.
pub trait MountTable {
    /// Returns all current mounts.
    ///
    /// # Errors
    /// Returns an I/O error if the mount table cannot be read.
    fn mounts(&self) -> io::Result<Vec<MountInfo>>;
}

/// Space statistics of one filesystem (spec FS-001).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsSpace {
    /// Total size in bytes.
    pub total: u64,
    /// Used bytes.
    pub used: u64,
    /// Free bytes, including space reserved for privileged users.
    pub free: u64,
    /// Bytes available to the current user; may differ from `free`
    /// (reserved blocks, APFS purgeable space, shared APFS containers).
    pub available: u64,
    /// Reserved bytes, if the platform reports them.
    pub reserved: Option<u64>,
}

/// Filesystem space statistics.
pub trait FsStats {
    /// Returns space statistics for the filesystem containing `path`.
    ///
    /// # Errors
    /// Returns an I/O error if the statistics cannot be read.
    fn space(&self, path: &Path) -> io::Result<FsSpace>;
}

/// Metadata read on demand for the Details panel (INFO-001, INFO-002).
///
/// The snapshot stores only what scanning needs; permissions, owner, group,
/// ctime and the symlink target are read again when the panel opens. Every
/// field that the platform cannot report is `None`, never a placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Details {
    /// Kind of the entry, never following a symbolic link.
    pub kind: EntryKind,
    /// Logical size in bytes.
    pub apparent: u64,
    /// Allocated size in bytes; `None` if unknown.
    pub allocated: Option<u64>,
    /// Modification time.
    pub mtime: Option<SystemTime>,
    /// Birth time where the platform provides it.
    pub birth: Option<SystemTime>,
    /// Status-change time.
    pub ctime: Option<SystemTime>,
    /// Permission and type bits (`st_mode`).
    pub mode: Option<u32>,
    /// Owner user id.
    pub uid: Option<u32>,
    /// Owner group id.
    pub gid: Option<u32>,
    /// Number of hard links.
    pub link_count: Option<u64>,
    /// Platform file identity.
    pub file_id: Option<FileId>,
    /// Target of a symbolic link; `None` for other kinds.
    pub symlink_target: Option<PathBuf>,
}

/// Reads metadata that the snapshot does not keep.
pub trait MetadataReader {
    /// Reads the details of `path`, never following a symbolic link.
    ///
    /// # Errors
    /// Returns an I/O error if the entry is missing or cannot be inspected.
    fn details(&self, path: &Path) -> io::Result<Details>;
}

// ---------------------------------------------------------------------------
// Cleanup (M5; shapes to be fixed by ADR-0009 and ADR-0010)
// ---------------------------------------------------------------------------

/// Result of probing whether an item can be moved to the trash (CLEAN-030).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashSupport {
    /// The item can be trashed. `same_filesystem` means trashing frees ≈ 0
    /// bytes until the trash is emptied (CLEAN-031).
    Feasible {
        /// Trash location is on the same filesystem as the item.
        same_filesystem: bool,
    },
    /// The item cannot be trashed; the reason is shown in Review.
    Infeasible {
        /// Human-readable reason (display edge only).
        reason: String,
    },
}

/// Platform trash. Implementations MUST NOT fall back to permanent deletion.
pub trait TrashBackend {
    /// Probes feasibility for one item.
    fn probe(&self, path: &Path) -> TrashSupport;

    /// Moves one item to the trash.
    ///
    /// # Errors
    /// Returns an I/O error if the item could not be trashed; the item is then
    /// left in place.
    fn trash(&self, path: &Path) -> io::Result<()>;
}

/// Expected identity of an item, re-verified before removal (CLEAN-041).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedIdentity {
    /// Kind recorded in the snapshot.
    pub kind: EntryKind,
    /// Identity recorded in the snapshot.
    pub file_id: FileId,
}

/// Why a removal failed (CLEAN-040…042, REL-002).
///
/// The executor reports this outcome per item; a failure never aborts the
/// whole plan and already removed entries stay removed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoveErrorKind {
    /// A guard refused the removal before or during the walk.
    #[error("refused: {0}")]
    Refused(&'static str),
    /// The entry no longer matches the identity recorded in the snapshot
    /// (CLEAN-041); the user is asked to re-scan.
    #[error("the entry changed since the scan; re-scan before removing")]
    IdentityChanged,
    /// The removal would cross a filesystem boundary (CLEAN-040).
    #[error("the removal would cross a filesystem boundary")]
    CrossesFilesystem,
    /// An operating-system call failed.
    #[error("I/O error: {0}")]
    Io(io::ErrorKind),
}

/// A failed removal and the progress made before it (REL-002).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{kind} (at {path_relative:?}; {removed_entries} entries removed)")]
pub struct RemoveError {
    /// What kind of failure ended the removal.
    pub kind: RemoveErrorKind,
    /// Path below `allowed_root` where the removal stopped.
    ///
    /// Empty when the requested path could not be expressed below the allowed
    /// root (a lexical refusal such as an outside path).
    pub path_relative: NodePath,
    /// Entries already removed before the failure; they cannot be restored.
    pub removed_entries: u64,
}

/// Guarded, directory-relative permanent removal (CLEAN-040…042, ADR-0010).
pub trait Remover {
    /// Removes `path` (recursively for directories) if and only if it lies
    /// inside `allowed_root`, matches `expected`, and removal never follows a
    /// symbolic link or descends into another mount.
    ///
    /// # Errors
    /// Returns a typed [`RemoveError`] describing the first failure; partial
    /// progress of a recursive removal is reported by `removed_entries`.
    fn remove(
        &self,
        allowed_root: &Path,
        path: &Path,
        expected: &ExpectedIdentity,
    ) -> Result<(), RemoveError>;
}

// ---------------------------------------------------------------------------
// Desktop integration (M4)
// ---------------------------------------------------------------------------

/// Reveals paths in the platform file manager.
pub trait Opener {
    /// Shows `path` in the file manager.
    ///
    /// # Errors
    /// Returns an I/O error if no file manager could be asked.
    fn reveal(&self, path: &Path) -> io::Result<()>;
}

/// Platform-standard directories (CFG-001).
pub trait ConfigDirs {
    /// Directory for configuration files, if one can be determined.
    fn config_dir(&self) -> Option<PathBuf>;
    /// Directory for caches, if one can be determined.
    fn cache_dir(&self) -> Option<PathBuf>;
}
