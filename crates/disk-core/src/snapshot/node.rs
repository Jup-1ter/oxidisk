//! Stored node record and node-level identifiers (ADR-0005 §2, §5).
//!
//! One [`NodeRec`] is stored per node in a [`Snapshot`](crate::snapshot::Snapshot);
//! the record is fixed-size and holds no names, only a [`NameId`] into the
//! snapshot's name arena. Fields are private: upper layers read them through
//! the accessor methods or through the snapshot, which owns the side tables.

use std::mem::size_of;
use std::ops::{BitOr, BitOrAssign};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::names::NameId;
use crate::ports::{EntryErrorKind, EntryKind};

/// Number of error classes a node can carry (spec SCAN-032).
///
/// The full error, including the access hint, is in the snapshot's `errors`
/// side table; the record only stores the class.
pub const ERROR_KIND_COUNT: usize = 7;

/// Index of a node in a [`Snapshot`](crate::snapshot::Snapshot).
///
/// Ids are positions in the preorder node list and are meaningful only for
/// the snapshot that produced them. The subtree of `id` is the id range
/// `id .. id + subtree_len`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(u32);

impl NodeId {
    /// The root node; every snapshot has one.
    pub const ROOT: Self = Self(0);

    /// Position in the preorder node list.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// Builds an id from a position in a snapshot's preorder node list.
    ///
    /// Persistence uses this to rebuild side-table rows (ADR-0012); upper
    /// layers get ids from the builder or from navigation methods instead.
    #[must_use]
    pub const fn from_index(index: u32) -> Self {
        Self(index)
    }

    /// Raw position in the preorder node list, for persistence (ADR-0012).
    ///
    /// Within a build this equals [`Self::index`] narrowed to `u32`.
    #[must_use]
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Set of boolean node properties (ADR-0005 §2).
///
/// The flag values match the M1 scanner model bit for bit; new flags are only
/// appended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct NodeFlags(u16);

impl NodeFlags {
    /// No flag set.
    pub const EMPTY: Self = Self(0);
    /// Part of the subtree (or the entry itself) could not be read; sizes are
    /// lower bounds (spec SCAN-031). Propagates to all ancestors.
    pub const INCOMPLETE: Self = Self(1 << 0);
    /// Another name of the same file with a smaller path carries the bytes;
    /// this name adds 0 to size totals and still counts as a name (METR-011).
    pub const HARDLINK_SECONDARY: Self = Self(1 << 1);
    /// The file has more hard links than names found in the scan (METR-012).
    pub const EXTERNAL_LINKS: Self = Self(1 << 2);
    /// A mount point that the mount policy did not cross; no contents, no
    /// size contribution.
    pub const MOUNT_BOUNDARY: Self = Self(1 << 3);
    /// A pseudo filesystem that was not entered (spec SCAN-014).
    pub const PSEUDO_SKIPPED: Self = Self(1 << 4);
    /// An automount point; never triggered or entered (spec SCAN-017).
    pub const AUTOMOUNT: Self = Self(1 << 5);
    /// Matched an exclusion pattern; not descended, not counted (SCAN-015).
    pub const EXCLUDED: Self = Self(1 << 6);
    /// Content is not on local disk (MAC-003).
    pub const DATALESS: Self = Self(1 << 7);
    /// `alloc_total` is a lower bound because a contributing allocated size
    /// was unknown (spec SCAN-031). Propagates to all ancestors.
    pub const ALLOC_UNKNOWN: Self = Self(1 << 8);
    /// A symbolic link whose target does not exist.
    pub const BROKEN_SYMLINK: Self = Self(1 << 9);

    /// Nodes with any of these flags are recorded but contribute nothing.
    pub const NOT_COUNTED: Self = Self(
        Self::MOUNT_BOUNDARY.0 | Self::PSEUDO_SKIPPED.0 | Self::AUTOMOUNT.0 | Self::EXCLUDED.0,
    );

    /// Flags that propagate from a child to its parent.
    pub(crate) const PROPAGATING: Self = Self(Self::INCOMPLETE.0 | Self::ALLOC_UNKNOWN.0);

    /// Every flag bit this version knows.
    ///
    /// Persistence rejects stored bits outside this mask (ADR-0012); new flags
    /// are only appended, so an older reader cannot silently drop them.
    pub const ALL: Self = Self(
        Self::INCOMPLETE.0
            | Self::HARDLINK_SECONDARY.0
            | Self::EXTERNAL_LINKS.0
            | Self::MOUNT_BOUNDARY.0
            | Self::PSEUDO_SKIPPED.0
            | Self::AUTOMOUNT.0
            | Self::EXCLUDED.0
            | Self::DATALESS.0
            | Self::ALLOC_UNKNOWN.0
            | Self::BROKEN_SYMLINK.0,
    );

    /// Builds flags from stored bits (ADR-0012).
    #[must_use]
    pub const fn from_bits(bits: u16) -> Self {
        Self(bits)
    }

    /// Whether all flags of `other` are set.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether any flag of `other` is set.
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    /// The flags of `self` that are also in `mask`.
    #[must_use]
    pub(crate) const fn masked(self, mask: Self) -> Self {
        Self(self.0 & mask.0)
    }

    /// The flags of `self` without the flags of `other`.
    #[must_use]
    pub(crate) const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Sets the flags of `other`.
    pub const fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Raw bits (stable only within one build).
    #[must_use]
    pub const fn bits(self) -> u16 {
        self.0
    }
}

impl BitOr for NodeFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for NodeFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// Kind of a stored node (ADR-0005 §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum NodeKind {
    /// Regular file.
    File = 0,
    /// Directory.
    Dir = 1,
    /// Symbolic link.
    Symlink = 2,
    /// Device, FIFO, socket or other non-regular entry.
    Special = 3,
}

impl NodeKind {
    pub(crate) const fn code(self) -> u8 {
        self as u8
    }
}

impl From<EntryKind> for NodeKind {
    fn from(kind: EntryKind) -> Self {
        match kind {
            EntryKind::File => Self::File,
            EntryKind::Dir => Self::Dir,
            EntryKind::Symlink => Self::Symlink,
            EntryKind::Special => Self::Special,
        }
    }
}

/// One stored node (ADR-0005 §2).
///
/// The record is `#[repr(C)]` and 56 bytes on the supported targets
/// (MEM-001). Fields are private by design; names live in the snapshot arena.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeRec {
    pub(crate) parent: u32,
    pub(crate) subtree_len: u32,
    pub(crate) name: NameId,
    pub(crate) flags: NodeFlags,
    pub(crate) kind: u8,
    pub(crate) error: u8,
    pub(crate) mtime: i64,
    pub(crate) alloc_total: u64,
    pub(crate) apparent_total: u64,
    pub(crate) files: u32,
    pub(crate) dirs: u32,
    pub(crate) inodes: u32,
}

// MEM-001: at most 64 bytes per node record.
const _: () = assert!(size_of::<NodeRec>() <= 64);

impl NodeRec {
    /// Parent of the root (no node).
    pub const NO_PARENT: u32 = u32::MAX;
    /// Stored mtime meaning "unknown".
    pub const UNKNOWN_MTIME: i64 = i64::MIN;

    /// Parent node; `None` for the root.
    #[must_use]
    pub const fn parent(self) -> Option<NodeId> {
        if self.parent == Self::NO_PARENT {
            None
        } else {
            Some(NodeId(self.parent))
        }
    }

    /// Number of nodes in the subtree, including this node.
    #[must_use]
    pub const fn subtree_len(self) -> u32 {
        self.subtree_len
    }

    /// Name of this node in the snapshot's name arena.
    #[must_use]
    pub const fn name_id(self) -> NameId {
        self.name
    }

    /// Properties of the node.
    #[must_use]
    pub const fn flags(self) -> NodeFlags {
        self.flags
    }

    /// Kind of the entry.
    #[must_use]
    pub const fn kind(self) -> NodeKind {
        match self.kind {
            0 => NodeKind::File,
            1 => NodeKind::Dir,
            2 => NodeKind::Symlink,
            _ => NodeKind::Special,
        }
    }

    /// Error class recorded for this very entry, without the access hint.
    ///
    /// The complete [`crate::ports::EntryError`] (including the hint) is
    /// available through [`Snapshot::error`](crate::snapshot::Snapshot::error).
    #[must_use]
    pub const fn error(self) -> Option<EntryErrorKind> {
        match self.error {
            1 => Some(EntryErrorKind::PermissionDenied(None)),
            2 => Some(EntryErrorKind::NotFound),
            3 => Some(EntryErrorKind::Io),
            4 => Some(EntryErrorKind::BrokenSymlink),
            5 => Some(EntryErrorKind::ChangedDuringScan),
            6 => Some(EntryErrorKind::MetadataUnavailable),
            7 => Some(EntryErrorKind::FilesystemUnavailable),
            _ => None,
        }
    }

    /// Modification time; `None` if unknown.
    #[must_use]
    pub fn mtime(self) -> Option<SystemTime> {
        if self.mtime == Self::UNKNOWN_MTIME {
            return None;
        }
        let secs = Duration::from_secs(self.mtime.unsigned_abs());
        if self.mtime >= 0 {
            UNIX_EPOCH.checked_add(secs)
        } else {
            UNIX_EPOCH.checked_sub(secs)
        }
    }

    /// Allocated bytes of the subtree (counted bytes only).
    #[must_use]
    pub const fn alloc_total(self) -> u64 {
        self.alloc_total
    }

    /// Apparent bytes of the subtree (counted bytes only).
    #[must_use]
    pub const fn apparent_total(self) -> u64 {
        self.apparent_total
    }

    /// Non-directory names in the subtree, this node included if it is one.
    #[must_use]
    pub const fn files(self) -> u32 {
        self.files
    }

    /// Directories in the subtree, this node included if it is one.
    #[must_use]
    pub const fn dirs(self) -> u32 {
        self.dirs
    }

    /// Non-directory entries that carry bytes: not a secondary hard link and
    /// not skipped by the mount or exclusion policy (METR-012).
    #[must_use]
    pub const fn inodes(self) -> u32 {
        self.inodes
    }

    pub(crate) const fn raw_error_code(self) -> u8 {
        self.error
    }
}

/// Stores the error class of `kind` in a [`NodeRec::error`] byte (0 = none).
pub(super) const fn error_code(kind: EntryErrorKind) -> u8 {
    match kind {
        EntryErrorKind::PermissionDenied(_) => 1,
        EntryErrorKind::NotFound => 2,
        EntryErrorKind::Io => 3,
        EntryErrorKind::BrokenSymlink => 4,
        EntryErrorKind::ChangedDuringScan => 5,
        EntryErrorKind::MetadataUnavailable => 6,
        EntryErrorKind::FilesystemUnavailable => 7,
    }
}

#[cfg(test)]
mod tests {
    use std::mem::align_of;

    use super::*;

    #[test]
    fn record_fits_the_memory_budget() {
        assert_eq!(size_of::<NodeRec>(), 56, "MEM-001 layout");
        assert_eq!(align_of::<NodeRec>(), 8);
    }

    #[test]
    fn flags_match_the_m1_bit_values() {
        // M1 values, kept stable (ADR-0005 §2: append-only).
        assert_eq!(NodeFlags::INCOMPLETE.bits(), 1 << 0);
        assert_eq!(NodeFlags::HARDLINK_SECONDARY.bits(), 1 << 1);
        assert_eq!(NodeFlags::EXTERNAL_LINKS.bits(), 1 << 2);
        assert_eq!(NodeFlags::MOUNT_BOUNDARY.bits(), 1 << 3);
        assert_eq!(NodeFlags::PSEUDO_SKIPPED.bits(), 1 << 4);
        assert_eq!(NodeFlags::AUTOMOUNT.bits(), 1 << 5);
        assert_eq!(NodeFlags::EXCLUDED.bits(), 1 << 6);
        assert_eq!(NodeFlags::DATALESS.bits(), 1 << 7);
        assert_eq!(NodeFlags::ALLOC_UNKNOWN.bits(), 1 << 8);
        assert_eq!(NodeFlags::BROKEN_SYMLINK.bits(), 1 << 9);
    }

    #[test]
    fn mtime_round_trips_unknown_epoch_and_negative() {
        let rec = |mtime| NodeRec {
            parent: NodeRec::NO_PARENT,
            subtree_len: 1,
            name: crate::names::NameArena::new()
                .push(std::ffi::OsStr::new(""))
                .unwrap(),
            flags: NodeFlags::EMPTY,
            kind: NodeKind::File.code(),
            error: 0,
            mtime,
            alloc_total: 0,
            apparent_total: 0,
            files: 1,
            dirs: 0,
            inodes: 1,
        };
        assert_eq!(rec(NodeRec::UNKNOWN_MTIME).mtime(), None);
        assert_eq!(rec(0).mtime(), Some(UNIX_EPOCH));
        assert_eq!(rec(42).mtime(), Some(UNIX_EPOCH + Duration::from_secs(42)));
        assert_eq!(rec(-42).mtime(), Some(UNIX_EPOCH - Duration::from_secs(42)));
    }
}
