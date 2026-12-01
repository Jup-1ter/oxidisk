//! Result model of a completed scan (M1 shape).
//!
//! The M2 compact snapshot is built from this model; it is kept simple but
//! already has the final structure: nodes in depth-first preorder with
//! `parent` and `subtree_len`, names in one byte arena (ADR-0004).

use std::collections::HashMap;
use std::ffi::OsStr;
use std::ops::{BitOr, BitOrAssign};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use disk_core::names::NameArena;
use disk_core::ports::{EntryError, EntryErrorKind, EntryKind};

use crate::event::{ScanSummary, ScanWarning};

/// Index of a node in a [`ScanResult`]; valid for that result only.
///
/// Because nodes are in preorder, the subtree of `id` is the id range
/// `id .. id + subtree_len`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub(crate) u32);

impl NodeId {
    /// The root node.
    pub const ROOT: Self = Self(0);

    /// Position in the preorder node list.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Set of boolean node properties.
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
    /// `total_allocated` is a lower bound because a contributing allocated
    /// size was unknown (spec SCAN-031). Propagates to all ancestors.
    pub const ALLOC_UNKNOWN: Self = Self(1 << 8);
    /// A symbolic link whose target does not exist.
    pub const BROKEN_SYMLINK: Self = Self(1 << 9);

    /// Nodes with any of these flags are recorded but contribute nothing.
    pub const NOT_COUNTED: Self = Self(
        Self::MOUNT_BOUNDARY.0 | Self::PSEUDO_SKIPPED.0 | Self::AUTOMOUNT.0 | Self::EXCLUDED.0,
    );

    /// Flags that propagate from a child to its parent.
    pub(crate) const PROPAGATING: Self = Self(Self::INCOMPLETE.0 | Self::ALLOC_UNKNOWN.0);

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

/// One entry of the scanned tree.
///
/// *Own* values describe the entry itself as reported by the filesystem.
/// *Total* values aggregate the subtree and, for a directory, include the
/// directory's own size (like `du`; ADR-0005 may revisit this, METR-003).
/// Names that did not contribute (see [`NodeFlags::NOT_COUNTED`] and
/// [`NodeFlags::HARDLINK_SECONDARY`]) have zero totals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// Parent node; `None` for the root.
    pub parent: Option<NodeId>,
    /// Number of nodes in the subtree, including this node.
    pub subtree_len: u32,
    /// Kind of the entry.
    pub kind: EntryKind,
    /// Properties of the node.
    pub flags: NodeFlags,
    /// Kind of the failure recorded for this very entry, if any. Full details
    /// are in [`ScanResult::errors`].
    pub error: Option<EntryErrorKind>,
    /// Modification time, if known.
    pub mtime: Option<SystemTime>,
    /// Apparent size of the entry itself. For an entry whose metadata could
    /// not be read this is 0 and the node is [`NodeFlags::INCOMPLETE`]: the
    /// value is then a lower bound, not a measurement.
    pub own_apparent: u64,
    /// Allocated size of the entry itself; `None` if unknown.
    pub own_allocated: Option<u64>,
    /// Apparent size of the subtree (counted bytes only).
    pub total_apparent: u64,
    /// Allocated size of the subtree (counted bytes only); a lower bound if
    /// [`NodeFlags::ALLOC_UNKNOWN`] is set.
    pub total_allocated: u64,
    /// Non-directory names in the subtree, this node included if it is one.
    pub files: u32,
    /// Directories in the subtree, this node included if it is one.
    pub dirs: u32,
}

/// A recorded failure of one entry (spec SCAN-030).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanError {
    /// The affected node.
    pub node: NodeId,
    /// What went wrong.
    pub error: EntryError,
}

/// The complete outcome of a finished scan.
#[derive(Debug)]
pub struct ScanResult {
    pub(crate) nodes: Vec<Node>,
    /// Name of node `i` is name `i`.
    pub(crate) names: NameArena,
    /// Symlink targets, sorted by node.
    pub(crate) symlinks: Vec<(NodeId, Result<PathBuf, EntryError>)>,
    /// Sorted by node.
    pub(crate) errors: Vec<ScanError>,
    pub(crate) error_counts: HashMap<EntryErrorKind, u64>,
    pub(crate) warnings: Vec<ScanWarning>,
    pub(crate) root_path: PathBuf,
    pub(crate) started_at: SystemTime,
    pub(crate) elapsed: Duration,
}

impl ScanResult {
    /// Number of nodes (never 0).
    #[must_use]
    #[expect(
        clippy::len_without_is_empty,
        reason = "a result always contains at least the root"
    )]
    pub const fn len(&self) -> usize {
        self.nodes.len()
    }

    /// All nodes in preorder.
    #[must_use]
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// The node with the given id.
    ///
    /// # Panics
    /// Panics if `id` does not belong to this result.
    #[must_use]
    #[expect(
        clippy::indexing_slicing,
        reason = "ids are produced by this crate for this result"
    )]
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    /// The root node.
    #[must_use]
    pub fn root(&self) -> &Node {
        self.node(NodeId::ROOT)
    }

    /// File name of a node (for the root: the name it has in its parent
    /// directory, possibly empty).
    #[must_use]
    pub fn name(&self, id: NodeId) -> &OsStr {
        self.names.get_at(id.index()).unwrap_or_default()
    }

    /// Encoded name bytes (see `OsStr::as_encoded_bytes`).
    #[must_use]
    pub fn name_bytes(&self, id: NodeId) -> &[u8] {
        self.name(id).as_encoded_bytes()
    }

    /// The scan root as configured.
    #[must_use]
    pub fn root_path(&self) -> &std::path::Path {
        &self.root_path
    }

    /// Full path of a node: the root path plus the names down to the node.
    #[must_use]
    pub fn path(&self, id: NodeId) -> PathBuf {
        let mut chain = Vec::new();
        let mut cur = id;
        while let Some(parent) = self.node(cur).parent {
            chain.push(cur);
            cur = parent;
        }
        let mut path = self.root_path.clone();
        for n in chain.iter().rev() {
            path.push(self.name(*n));
        }
        path
    }

    /// Children of a node in result order (allocated total descending, then
    /// apparent total descending, then name bytes).
    #[must_use]
    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children {
            result: self,
            next: id.0.saturating_add(1),
            end: id.0.saturating_add(self.nodes_len_of(id)),
        }
    }

    fn nodes_len_of(&self, id: NodeId) -> u32 {
        self.nodes.get(id.index()).map_or(0, |n| n.subtree_len)
    }

    /// Target of a symbolic link node (spec SCAN-011); `None` for other nodes.
    #[must_use]
    pub fn symlink_target(&self, id: NodeId) -> Option<&Result<PathBuf, EntryError>> {
        self.symlinks
            .binary_search_by_key(&id, |(n, _)| *n)
            .ok()
            .and_then(|i| self.symlinks.get(i))
            .map(|(_, t)| t)
    }

    /// Recorded entry failures, sorted by node.
    #[must_use]
    pub fn errors(&self) -> &[ScanError] {
        &self.errors
    }

    /// Number of recorded failures per kind.
    #[must_use]
    pub const fn error_counts(&self) -> &HashMap<EntryErrorKind, u64> {
        &self.error_counts
    }

    /// Warnings, sorted by path.
    #[must_use]
    pub fn warnings(&self) -> &[ScanWarning] {
        &self.warnings
    }

    /// When the scan started.
    #[must_use]
    pub const fn started_at(&self) -> SystemTime {
        self.started_at
    }

    /// Wall time of the whole scan, including `finalize` (spec SCAN-022).
    #[must_use]
    pub const fn elapsed(&self) -> Duration {
        self.elapsed
    }

    /// Final totals (taken from the root node).
    #[must_use]
    pub fn summary(&self) -> ScanSummary {
        let root = self.root();
        ScanSummary {
            files: u64::from(root.files),
            dirs: u64::from(root.dirs),
            errors: self.errors.len() as u64,
            apparent_bytes: root.total_apparent,
            allocated_bytes: root.total_allocated,
            allocated_unknown: root.flags.contains(NodeFlags::ALLOC_UNKNOWN),
            incomplete: root.flags.contains(NodeFlags::INCOMPLETE),
            elapsed: self.elapsed,
        }
    }

    /// Whether two results describe the same tree, ignoring timing
    /// (`started_at`, `elapsed`). Scan results are deterministic, so this
    /// holds for the same input under any worker count or scheduling.
    #[must_use]
    pub fn same_content_as(&self, other: &Self) -> bool {
        self.nodes == other.nodes
            && self.root_path == other.root_path
            && self.symlinks == other.symlinks
            && self.errors == other.errors
            && self.error_counts == other.error_counts
            && self.warnings == other.warnings
            && self.names.len() == other.names.len()
            && (0..self.names.len()).all(|i| self.names.encoded_at(i) == other.names.encoded_at(i))
    }
}

/// Iterator over the children of a node.
#[derive(Debug, Clone)]
pub struct Children<'a> {
    result: &'a ScanResult,
    next: u32,
    end: u32,
}

impl Iterator for Children<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        if self.next >= self.end {
            return None;
        }
        let id = NodeId(self.next);
        self.next = self
            .next
            .saturating_add(self.result.nodes_len_of(id).max(1));
        Some(id)
    }
}

/// Converts an index to `u32`. Callers have established that counts fit
/// (`finalize` rejects results with more than `u32::MAX` nodes); the
/// saturation only exists to avoid a lossy cast.
#[expect(
    clippy::redundant_pub_crate,
    reason = "conflicts with `unreachable_pub`: shared inside the crate only"
)]
pub(crate) fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}
