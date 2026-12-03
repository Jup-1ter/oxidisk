//! Immutable scan snapshot (ADR-0005): compact node records, names in one
//! arena, sparse side tables.
//!
//! The snapshot is the single model every upper layer reads: the app, the
//! cleanup planner and the analytics views. It is built once by the scanner
//! through [`SnapshotBuilder`] and then never mutated; share it as
//! `Arc<Snapshot>`.
//!
//! Layout (ADR-0005 §2, §6): nodes are in depth-first preorder, so the subtree
//! of a node is the contiguous id range `id .. id + subtree_len`. Children are
//! sorted by allocated total descending, then by name bytes. Own sizes are
//! derived (`own_alloc`, `own_apparent`), not stored; a directory's own size
//! counts in its totals (METR-003).

mod builder;
mod memory;
mod node;
mod path;
mod replace;
mod side;
mod warnings;

#[cfg(test)]
mod tests;

pub use builder::{NodeSpec, SnapshotBuilder};
pub use memory::MemoryUsage;
pub use node::{ERROR_KIND_COUNT, NodeFlags, NodeId, NodeKind, NodeRec};
pub use path::NodePath;
pub use side::SideTable;
pub use warnings::ScanWarning;

use std::ffi::{OsStr, OsString};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::age::AgeHist;
use crate::names::{NameArena, NameId};
use crate::ports::{Capabilities, EntryError, EntryErrorKind, FileId, FsToken};

/// One filesystem seen during the scan (ADR-0005 §7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsInfo {
    /// Filesystem identity (several mounts may share it).
    pub token: FsToken,
    /// Where the filesystem was mounted when the scan ran.
    pub mount_point: PathBuf,
    /// Filesystem type as reported by the platform (`ext4`, `apfs`, …).
    pub fs_type: OsString,
}

/// Final totals of the scan that produced the snapshot (ADR-0005 §7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    /// Non-directory names counted (hard-link secondaries included).
    pub files: u64,
    /// Directories counted (the root included).
    pub dirs: u64,
    /// Number of recorded entry errors.
    pub errors: u64,
    /// Total apparent size.
    pub apparent_bytes: u64,
    /// Total allocated size; a lower bound if [`Self::allocated_unknown`].
    pub allocated_bytes: u64,
    /// Some contributing allocated size was unknown.
    pub allocated_unknown: bool,
    /// Some part of the tree could not be read; totals are lower bounds.
    pub incomplete: bool,
    /// Wall time of the whole scan, `finalize` included (SCAN-022).
    pub elapsed: Duration,
}

/// A snapshot that violates an invariant, or a side table that is not sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotError {
    /// No nodes: every snapshot has a root.
    #[error("snapshot has no root node")]
    Empty,
    /// `subtree_len` is zero, exceeds the node list, or is not the sum of the
    /// children's subtree lengths plus one.
    #[error("node {id} has an invalid subtree length")]
    BadSubtreeLen {
        /// Offending node.
        id: NodeId,
    },
    /// A node's parent is missing, precedes the child, or does not own the
    /// child's id range.
    #[error("node {id} has the wrong parent")]
    WrongParent {
        /// Offending node.
        id: NodeId,
    },
    /// A child's size total is larger than its parent's.
    #[error("node {id} has a child with a larger size total than itself")]
    ChildTotalExceedsParent {
        /// Offending parent.
        id: NodeId,
    },
    /// A child's count (files, dirs or inodes) is larger than its parent's.
    #[error("node {id} has a child with a larger count than itself")]
    CountExceedsParent {
        /// Offending parent.
        id: NodeId,
    },
    /// A propagating flag of a child is missing on its parent.
    #[error("node {id} is missing a propagating flag of a child")]
    FlagsNotPropagated {
        /// Offending parent.
        id: NodeId,
    },
    /// The error side table and the node's error class disagree.
    #[error("node {id} has inconsistent error data")]
    ErrorMismatch {
        /// Offending node.
        id: NodeId,
    },
    /// The hard-link side table and the node's secondary flag disagree.
    #[error("node {id} has inconsistent hard-link data")]
    HardlinkMismatch {
        /// Offending node.
        id: NodeId,
    },
    /// A filesystem row points outside the filesystem list.
    #[error("node {id} references an unknown filesystem")]
    BadFilesystem {
        /// Offending node.
        id: NodeId,
    },
    /// A directory or hard-link secondary has no file identity (CLEAN-041).
    #[error("node {id} has no file identity")]
    FileIdMissing {
        /// Offending node.
        id: NodeId,
    },
    /// The age side table has a row for a node that is not a directory
    /// (METR-032).
    #[error("node {id} has an age histogram but is not a directory")]
    AgeOnNonDirectory {
        /// Offending node.
        id: NodeId,
    },
    /// The snapshot has more than `u32::MAX` nodes.
    #[error("snapshot exceeds the supported node count")]
    TooManyNodes,
    /// The name arena is full.
    #[error("snapshot name arena is full")]
    NameArenaFull,
    /// A side table row points outside the node list.
    #[error("the {table} side table has a row for an unknown node")]
    SideTableOutOfRange {
        /// Name of the table (`errors`, `symlinks`, …).
        table: &'static str,
    },
    /// A side table is not sorted by node id.
    #[error("the {table} side table is not sorted by node id")]
    SideTableUnsorted {
        /// Name of the table.
        table: &'static str,
    },
    /// A side table has two rows for one node.
    #[error("the {table} side table has a duplicate row")]
    SideTableDuplicate {
        /// Name of the table.
        table: &'static str,
    },
}

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.index())
    }
}

/// Immutable result of one scan (ADR-0005).
///
/// `Snapshot` is `Send + Sync` and cheap to share through `Arc`. All ids in
/// its public API are ids of this snapshot; using an id from another snapshot
/// yields `None` or an empty iterator, never a panic.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub(crate) nodes: Vec<NodeRec>,
    pub(crate) names: NameArena,
    pub(crate) symlinks: SideTable<Result<PathBuf, EntryError>>,
    pub(crate) errors: SideTable<EntryError>,
    pub(crate) hardlinks: SideTable<NodeId>,
    pub(crate) file_ids: SideTable<FileId>,
    pub(crate) dir_age: SideTable<AgeHist>,
    pub(crate) filesystems: SideTable<u32>,
    pub(crate) fs: Vec<FsInfo>,
    pub(crate) root_path: PathBuf,
    pub(crate) reference_time: SystemTime,
    pub(crate) capabilities: Capabilities,
    pub(crate) summary: Summary,
    pub(crate) error_counts: [u64; ERROR_KIND_COUNT],
    pub(crate) warnings: Vec<ScanWarning>,
}

impl Snapshot {
    /// Number of nodes (at least 1: the root).
    #[must_use]
    pub const fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the snapshot has no nodes. Always `false`: a built snapshot
    /// contains at least the root; the method exists for the usual container
    /// API.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// The root node.
    #[must_use]
    pub const fn root(&self) -> NodeId {
        NodeId::ROOT
    }

    /// The record of `id`, if it belongs to this snapshot.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&NodeRec> {
        self.nodes.get(id.index())
    }

    /// All nodes in preorder.
    pub fn nodes(&self) -> impl Iterator<Item = (NodeId, &NodeRec)> {
        self.nodes.iter().enumerate().filter_map(|(index, node)| {
            u32::try_from(index)
                .ok()
                .map(|i| (NodeId::from_index(i), node))
        })
    }

    /// Parent of `id`; `None` for the root or an id of another snapshot.
    #[must_use]
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.parent()
    }

    /// Children of `id` in stored order (allocated total descending, ties by
    /// name bytes). Empty for a leaf or an unknown id.
    #[must_use]
    pub fn children(&self, id: NodeId) -> Children<'_> {
        let (next, end) = self.node(id).map_or((0, 0), |node| {
            (
                id.raw().saturating_add(1),
                id.raw().saturating_add(node.subtree_len),
            )
        });
        Children {
            snapshot: self,
            next,
            end,
        }
    }

    /// Id range of the subtree of `id` (including `id`). Empty range for an
    /// unknown id.
    #[must_use]
    pub fn subtree(&self, id: NodeId) -> Range<u32> {
        let Some(node) = self.node(id) else {
            return 0..0;
        };
        let start = id.raw();
        start..start.saturating_add(node.subtree_len)
    }

    /// Whether `ancestor` is `descendant` or one of its ancestors (O(1)).
    ///
    /// `false` if either id does not belong to this snapshot.
    #[must_use]
    pub fn is_ancestor(&self, ancestor: NodeId, descendant: NodeId) -> bool {
        let Some(node) = self.node(ancestor) else {
            return false;
        };
        let start = ancestor.raw();
        let end = start.saturating_add(node.subtree_len);
        descendant.index() < self.nodes.len() && descendant.raw() >= start && descendant.raw() < end
    }

    /// Name of `id` (the root carries the basename it was scanned as); `None`
    /// for an unknown id.
    #[must_use]
    pub fn name(&self, id: NodeId) -> Option<&OsStr> {
        self.names.get(self.node(id)?.name_id())
    }

    /// Encoded name bytes (see `OsStr::as_encoded_bytes`).
    #[must_use]
    pub fn name_bytes(&self, id: NodeId) -> Option<&[u8]> {
        self.name(id).map(OsStr::as_encoded_bytes)
    }

    /// Name id of `id`, for persistence.
    #[must_use]
    pub fn name_id(&self, id: NodeId) -> Option<NameId> {
        Some(self.node(id)?.name_id())
    }

    /// Full path: the scan root plus the names down to `id`.
    #[must_use]
    pub fn path(&self, id: NodeId) -> Option<PathBuf> {
        let node_path = self.node_path(id)?;
        let mut path = self.root_path.clone();
        for name in node_path.as_os_strings() {
            path.push(name);
        }
        Some(path)
    }

    /// Path of `id` below the scan root (empty for the root).
    #[must_use]
    pub fn node_path(&self, id: NodeId) -> Option<NodePath> {
        self.node(id)?;
        let mut names = Vec::new();
        let mut current = id;
        while let Some(parent) = self.parent(current) {
            names.push(self.name(current)?.to_os_string());
            current = parent;
        }
        names.reverse();
        Some(NodePath::from_components(names))
    }

    /// Resolves a path below the root by walking children by name.
    ///
    /// O(depth × fan-out). An empty path is the root.
    #[must_use]
    pub fn resolve(&self, path: &NodePath) -> Option<NodeId> {
        let mut current = NodeId::ROOT;
        for component in path.components() {
            current = self
                .children(current)
                .find(|&child| self.name(child) == Some(component))?;
        }
        Some(current)
    }

    /// Target of the symbolic link at `id`, if it has one (SCAN-011).
    #[must_use]
    pub fn symlink_target(&self, id: NodeId) -> Option<&Result<PathBuf, EntryError>> {
        self.symlinks.get(id)
    }

    /// Full entry error of `id`, including the access hint (SCAN-030).
    #[must_use]
    pub fn error(&self, id: NodeId) -> Option<&EntryError> {
        self.errors.get(id)
    }

    /// Canonical name of a hard-link secondary (METR-011).
    #[must_use]
    pub fn hardlink_canonical(&self, id: NodeId) -> Option<NodeId> {
        self.hardlinks.get(id).copied()
    }

    /// File identity of nodes with `link_count > 1` and of every directory
    /// (CLEAN-041).
    #[must_use]
    pub fn file_id(&self, id: NodeId) -> Option<FileId> {
        self.file_ids.get(id).copied()
    }

    /// Additive age histogram of a directory subtree (METR-032, ADR-0007).
    ///
    /// Only directories have a row; a directory whose scan could not finish
    /// still carries the empty histogram of the part that was read.
    #[must_use]
    pub fn dir_age(&self, id: NodeId) -> Option<&AgeHist> {
        self.dir_age.get(id)
    }

    /// All directory age rows in ascending node order, for persistence
    /// (ADR-0012).
    #[must_use]
    pub fn dir_age_rows(&self) -> &[(NodeId, AgeHist)] {
        self.dir_age.rows()
    }

    /// Index into [`Self::fs`] of the filesystem holding `id`: the nearest
    /// ancestor-or-self with a row in the `filesystems` side table.
    #[must_use]
    pub fn filesystem_index(&self, id: NodeId) -> Option<u32> {
        let mut current = Some(id);
        while let Some(node) = current {
            if let Some(index) = self.filesystems.get(node) {
                return Some(*index);
            }
            current = self.parent(node);
        }
        None
    }

    /// Filesystem holding `id`, if known.
    #[must_use]
    pub fn filesystem(&self, id: NodeId) -> Option<&FsInfo> {
        let index = usize::try_from(self.filesystem_index(id)?).ok()?;
        self.fs.get(index)
    }

    /// Filesystems seen by the scan.
    #[must_use]
    pub fn fs(&self) -> &[FsInfo] {
        &self.fs
    }

    /// The scan root as configured.
    #[must_use]
    pub fn root_path(&self) -> &Path {
        &self.root_path
    }

    /// Reference time for age values: when the scan started (ADR-0007).
    #[must_use]
    pub const fn reference_time(&self) -> SystemTime {
        self.reference_time
    }

    /// Optional platform features of the reader that produced the snapshot.
    #[must_use]
    pub const fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    /// Final totals of the scan.
    #[must_use]
    pub const fn summary(&self) -> &Summary {
        &self.summary
    }

    /// Returns this snapshot with the wall time of the whole scan recorded
    /// (SCAN-022).
    ///
    /// The scanner measures the time after the snapshot is built; the
    /// snapshot is immutable otherwise, so only the producer calls this once.
    #[must_use]
    pub const fn with_elapsed(mut self, elapsed: Duration) -> Self {
        self.summary.elapsed = elapsed;
        self
    }

    /// Non-fatal warnings, sorted by path and deduplicated (SCAN-016).
    #[must_use]
    pub fn warnings(&self) -> &[ScanWarning] {
        &self.warnings
    }

    /// Whether two snapshots describe the same tree, ignoring timing
    /// (`reference_time` and `summary.elapsed`).
    ///
    /// The scan is deterministic (ADR-0006, SCAN-020), so this holds for the
    /// same input under any worker count or scheduling.
    #[must_use]
    pub fn same_content_as(&self, other: &Self) -> bool {
        self.nodes == other.nodes
            && self.names.len() == other.names.len()
            && (0..self.names.len()).all(|i| self.names.encoded_at(i) == other.names.encoded_at(i))
            && self.symlinks == other.symlinks
            && self.errors == other.errors
            && self.hardlinks == other.hardlinks
            && self.file_ids == other.file_ids
            && self.dir_age == other.dir_age
            && self.filesystems == other.filesystems
            && self.fs == other.fs
            && self.root_path == other.root_path
            && self.warnings == other.warnings
            && self.capabilities == other.capabilities
            && self.summary.files == other.summary.files
            && self.summary.dirs == other.summary.dirs
            && self.summary.errors == other.summary.errors
            && self.summary.apparent_bytes == other.summary.apparent_bytes
            && self.summary.allocated_bytes == other.summary.allocated_bytes
            && self.summary.allocated_unknown == other.summary.allocated_unknown
            && self.summary.incomplete == other.summary.incomplete
            && self.error_counts == other.error_counts
    }

    /// Recorded errors per [`crate::ports::EntryErrorKind`] class, indexed by
    /// the class order (`permission_denied`, `not_found`, `io`,
    /// `broken_symlink`, `changed_during_scan`, `metadata_unavailable`,
    /// `filesystem_unavailable`).
    #[must_use]
    pub const fn error_counts(&self) -> &[u64; ERROR_KIND_COUNT] {
        &self.error_counts
    }

    /// All symlink side-table rows.
    #[must_use]
    pub const fn symlinks(&self) -> &SideTable<Result<PathBuf, EntryError>> {
        &self.symlinks
    }

    /// All error side-table rows.
    #[must_use]
    pub const fn errors(&self) -> &SideTable<EntryError> {
        &self.errors
    }

    /// Errors of the same class as `kind`, in preorder, with their node
    /// (SCAN-032).
    ///
    /// The permission variants (plain, permissions hint, privacy-protection
    /// hint) form one class, matching the per-kind counts.
    pub fn errors_of_kind(
        &self,
        kind: EntryErrorKind,
    ) -> impl Iterator<Item = (NodeId, &EntryError)> {
        let code = node::error_code(kind);
        self.errors
            .iter()
            .filter(move |(_, error)| node::error_code(error.kind) == code)
    }

    /// All hard-link side-table rows (secondary → canonical).
    #[must_use]
    pub const fn hardlinks(&self) -> &SideTable<NodeId> {
        &self.hardlinks
    }

    /// All file-identity side-table rows.
    #[must_use]
    pub const fn file_ids(&self) -> &SideTable<FileId> {
        &self.file_ids
    }

    /// All filesystem-boundary side-table rows (node → index into
    /// [`Self::fs`]).
    #[must_use]
    pub const fn filesystems(&self) -> &SideTable<u32> {
        &self.filesystems
    }

    /// Allocated bytes of the entry itself, derived from the subtree totals
    /// (ADR-0005 §3): directory own sizes included, O(children).
    ///
    /// Returns `None` when the entry's *own* allocated size is unknown
    /// (spec SCAN-031). Own sizes are not stored, so this is derived: a node
    /// flagged [`NodeFlags::ALLOC_UNKNOWN`] whose children are all known had
    /// its own size unknown. A node with an unknown child has a known own
    /// size (the scan cannot list a directory whose metadata failed).
    #[must_use]
    pub fn own_alloc(&self, id: NodeId) -> Option<u64> {
        let node = self.node(id)?;
        let mut children = 0_u64;
        let mut unknown_child = false;
        for child in self.children(id).filter_map(|child| self.node(child)) {
            children = children.saturating_add(child.alloc_total);
            unknown_child |= child.flags().contains(NodeFlags::ALLOC_UNKNOWN);
        }
        if node.flags().contains(NodeFlags::ALLOC_UNKNOWN) && !unknown_child {
            return None;
        }
        Some(node.alloc_total.saturating_sub(children))
    }

    /// Apparent bytes of the entry itself, derived like [`Self::own_alloc`].
    #[must_use]
    pub fn own_apparent(&self, id: NodeId) -> Option<u64> {
        let node = self.node(id)?;
        let children = self
            .children(id)
            .filter_map(|child| self.node(child))
            .fold(0_u64, |sum, child| sum.saturating_add(child.apparent_total));
        Some(node.apparent_total.saturating_sub(children))
    }
}

/// Iterator over the children of a node (ADR-0005 §8).
///
/// Implemented with `id + 1` and `id + subtree_len`; no per-node child lists.
#[derive(Debug, Clone)]
pub struct Children<'a> {
    snapshot: &'a Snapshot,
    next: u32,
    end: u32,
}

impl Iterator for Children<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        if self.next >= self.end {
            return None;
        }
        let id = NodeId::from_index(self.next);
        let len = self
            .snapshot
            .nodes
            .get(self.next as usize)
            .map_or(1, |node| node.subtree_len.max(1));
        self.next = self.next.saturating_add(len);
        Some(id)
    }
}
