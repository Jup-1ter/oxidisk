//! Builds a validated [`Snapshot`] from nodes in preorder (ADR-0005 §2–§8).
//!
//! The scanner, persistence and `with_subtrees_replaced` all build their
//! snapshots here, so every invariant is checked in one place. Nodes are
//! pushed in depth-first preorder; the name passed with each node becomes name
//! `i` in the arena, which keeps [`NameId`] and [`NodeId`] indices equal
//! (ADR-0005 §2). Side tables are set after the nodes and validated when the
//! snapshot is built.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::age::AgeHist;
use crate::names::NameArena;
use crate::ports::{Capabilities, EntryError, EntryErrorKind, FileId};
use crate::snapshot::node::{ERROR_KIND_COUNT, NodeFlags, NodeId, NodeKind, NodeRec, error_code};
use crate::snapshot::side::{SideTable, SideTableError};
use crate::snapshot::{FsInfo, ScanWarning, Snapshot, SnapshotError, Summary};

/// Final values of one node, as the builder stores them.
///
/// Every field is a final value: totals already include the subtree, flags are
/// already propagated. The builder only checks consistency; it never computes
/// anything from children except the summary and the error counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeSpec {
    /// Parent node; `None` for the root.
    pub parent: Option<NodeId>,
    /// Number of nodes in the subtree, including this node.
    pub subtree_len: u32,
    /// Kind of the entry.
    pub kind: NodeKind,
    /// Properties of the node, already propagated to this node.
    pub flags: NodeFlags,
    /// Error class of this very entry; the full error goes to
    /// [`SnapshotBuilder::set_errors`] and must agree.
    pub error: Option<EntryErrorKind>,
    /// Modification time, if known.
    pub mtime: Option<SystemTime>,
    /// Allocated bytes of the subtree, this node included.
    pub alloc_total: u64,
    /// Apparent bytes of the subtree, this node included.
    pub apparent_total: u64,
    /// Non-directory names in the subtree.
    pub files: u32,
    /// Directories in the subtree, this node included if it is one.
    pub dirs: u32,
    /// Non-directory entries in the subtree that carry a size.
    pub inodes: u32,
}

impl Default for NodeSpec {
    /// A counted regular file with no size and no error.
    fn default() -> Self {
        Self {
            parent: None,
            subtree_len: 1,
            kind: NodeKind::File,
            flags: NodeFlags::EMPTY,
            error: None,
            mtime: None,
            alloc_total: 0,
            apparent_total: 0,
            files: 1,
            dirs: 0,
            inodes: 1,
        }
    }
}

impl NodeSpec {
    /// A counted directory with no children yet.
    #[must_use]
    pub fn dir() -> Self {
        Self {
            kind: NodeKind::Dir,
            files: 0,
            dirs: 1,
            inodes: 0,
            ..Self::default()
        }
    }

    /// A counted regular file.
    #[must_use]
    pub fn file() -> Self {
        Self::default()
    }
}

/// Accumulates nodes and side tables, then validates them into a [`Snapshot`].
#[derive(Debug)]
pub struct SnapshotBuilder {
    nodes: Vec<NodeRec>,
    names: NameArena,
    symlinks: SideTable<Result<PathBuf, EntryError>>,
    errors: SideTable<EntryError>,
    hardlinks: SideTable<NodeId>,
    file_ids: SideTable<FileId>,
    dir_age: SideTable<AgeHist>,
    filesystems: SideTable<u32>,
    fs: Vec<FsInfo>,
    root_path: PathBuf,
    reference_time: SystemTime,
    capabilities: Capabilities,
    elapsed: Duration,
    warnings: Vec<ScanWarning>,
}

impl SnapshotBuilder {
    /// Creates an empty builder. `root_path` should already be canonical.
    #[must_use]
    pub const fn new(
        root_path: PathBuf,
        reference_time: SystemTime,
        capabilities: Capabilities,
    ) -> Self {
        Self {
            nodes: Vec::new(),
            names: NameArena::new(),
            symlinks: SideTable::new(),
            errors: SideTable::new(),
            hardlinks: SideTable::new(),
            file_ids: SideTable::new(),
            dir_age: SideTable::new(),
            filesystems: SideTable::new(),
            fs: Vec::new(),
            root_path,
            reference_time,
            capabilities,
            elapsed: Duration::ZERO,
            warnings: Vec::new(),
        }
    }

    /// Reserves room for `nodes` nodes and `name_bytes` name bytes.
    pub fn reserve(&mut self, nodes: usize, name_bytes: usize) {
        self.nodes.reserve(nodes);
        self.names.reserve(nodes, name_bytes);
    }

    /// Appends the next node in preorder and returns its id.
    ///
    /// # Errors
    /// [`SnapshotError::TooManyNodes`] past `u32::MAX` nodes,
    /// [`SnapshotError::NameArenaFull`] if the arena cannot hold the name.
    pub fn push_node(&mut self, name: &OsStr, spec: NodeSpec) -> Result<NodeId, SnapshotError> {
        let index = u32::try_from(self.nodes.len()).map_err(|_| SnapshotError::TooManyNodes)?;
        let name_id = self
            .names
            .push(name)
            .map_err(|_| SnapshotError::NameArenaFull)?;
        debug_assert_eq!(
            name_id.index(),
            index as usize,
            "ADR-0005: name id == node id"
        );
        self.nodes.push(NodeRec {
            parent: spec.parent.map_or(NodeRec::NO_PARENT, NodeId::raw),
            subtree_len: spec.subtree_len,
            name: name_id,
            flags: spec.flags,
            kind: spec.kind.code(),
            error: spec.error.map_or(0, error_code),
            mtime: mtime_field(spec.mtime),
            alloc_total: spec.alloc_total,
            apparent_total: spec.apparent_total,
            files: spec.files,
            dirs: spec.dirs,
            inodes: spec.inodes,
        });
        Ok(NodeId::from_index(index))
    }

    /// Appends the next node in preorder from encoded name bytes (ADR-0012).
    ///
    /// `name` must be exactly one name as produced by `OsStr::as_encoded_bytes`;
    /// persistence stores names this way and feeds them back unchanged. The
    /// conversion reuses the audited name-arena helper (ADR-0004).
    ///
    /// # Errors
    /// The same as [`Self::push_node`].
    pub fn push_node_encoded(
        &mut self,
        name: &[u8],
        spec: NodeSpec,
    ) -> Result<NodeId, SnapshotError> {
        self.push_node(crate::names::os_str_from_encoded(name), spec)
    }

    /// Sets the symlink side table (SCAN-011).
    pub fn set_symlinks(&mut self, table: SideTable<Result<PathBuf, EntryError>>) {
        self.symlinks = table;
    }

    /// Sets the error side table (SCAN-030); must agree with each node's
    /// `error` class.
    pub fn set_errors(&mut self, table: SideTable<EntryError>) {
        self.errors = table;
    }

    /// Sets the hard-link side table: secondary → canonical (METR-011).
    pub fn set_hardlinks(&mut self, table: SideTable<NodeId>) {
        self.hardlinks = table;
    }

    /// Sets the file-identity side table (CLEAN-041).
    pub fn set_file_ids(&mut self, table: SideTable<FileId>) {
        self.file_ids = table;
    }

    /// Sets the per-directory age histogram side table (METR-032).
    pub fn set_dir_age(&mut self, table: SideTable<AgeHist>) {
        self.dir_age = table;
    }

    /// Sets the filesystem-boundary side table: node → index into the `fs`
    /// list.
    pub fn set_filesystems(&mut self, table: SideTable<u32>) {
        self.filesystems = table;
    }

    /// Sets the filesystem list the `filesystems` table indexes into.
    pub fn set_fs(&mut self, fs: Vec<FsInfo>) {
        self.fs = fs;
    }

    /// Sets the wall time of the whole scan, `finalize` included (SCAN-022).
    pub const fn set_elapsed(&mut self, elapsed: Duration) {
        self.elapsed = elapsed;
    }

    /// Sets the non-fatal warnings; the builder sorts and deduplicates them.
    pub fn set_warnings(&mut self, warnings: Vec<ScanWarning>) {
        self.warnings = warnings;
    }

    /// Validates all invariants and freezes the snapshot.
    ///
    /// Validation order is structural (`subtree_len`, parents), then side
    /// tables (order and range), then consistency between records and tables
    /// (SCAN-031, SCAN-032, METR-010…012).
    ///
    /// # Errors
    /// [`SnapshotError`] naming the first violated invariant.
    pub fn build(self) -> Result<Snapshot, SnapshotError> {
        let Self {
            nodes,
            names,
            symlinks,
            errors,
            hardlinks,
            file_ids,
            dir_age,
            filesystems,
            fs,
            root_path,
            reference_time,
            capabilities,
            elapsed,
            warnings,
        } = self;

        validate_structure(&nodes)?;
        validate_tables(
            &nodes,
            &symlinks,
            &errors,
            &hardlinks,
            &file_ids,
            &filesystems,
            &fs,
        )?;
        let error_counts = validate_consistency(&nodes, &errors, &hardlinks, &file_ids, &dir_age)?;

        let mut warnings = warnings;
        warnings.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
        warnings.dedup();

        let root = nodes.first().copied().ok_or(SnapshotError::Empty)?;
        let summary = Summary {
            files: u64::from(root.files()),
            dirs: u64::from(root.dirs()),
            errors: errors.len() as u64,
            apparent_bytes: root.apparent_total(),
            allocated_bytes: root.alloc_total(),
            allocated_unknown: root.flags().contains(NodeFlags::ALLOC_UNKNOWN),
            incomplete: root.flags().contains(NodeFlags::INCOMPLETE),
            elapsed,
        };

        Ok(Snapshot {
            nodes,
            names,
            symlinks,
            errors,
            hardlinks,
            file_ids,
            dir_age,
            filesystems,
            fs,
            root_path,
            reference_time,
            capabilities,
            summary,
            error_counts,
            warnings,
        })
    }
}

/// Converts a modification time to the stored seconds (ADR-0005 §2).
fn mtime_field(mtime: Option<SystemTime>) -> i64 {
    let Some(mtime) = mtime else {
        return NodeRec::UNKNOWN_MTIME;
    };
    match mtime.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
        // Keep `UNKNOWN_MTIME` free for "unknown": dates before the epoch that
        // would saturate onto it are stored one second later.
        Err(before) => {
            let seconds = i64::try_from(before.duration().as_secs()).unwrap_or(i64::MAX);
            seconds.saturating_neg().max(NodeRec::UNKNOWN_MTIME + 1)
        }
    }
}

/// Id of the node at `index`. Callers have checked the node count against
/// `u32::MAX`, so the cast is lossless.
#[expect(
    clippy::cast_possible_truncation,
    reason = "validate_structure checks the node count against u32::MAX first"
)]
const fn id_at(index: usize) -> NodeId {
    NodeId::from_index(index as u32)
}

/// Structural invariants: preorder, subtree ranges, parents (ADR-0005 §5).
fn validate_structure(nodes: &[NodeRec]) -> Result<(), SnapshotError> {
    if u32::try_from(nodes.len()).is_err() {
        return Err(SnapshotError::TooManyNodes);
    }
    let Some(root) = nodes.first() else {
        return Err(SnapshotError::Empty);
    };
    if root.parent().is_some() {
        return Err(SnapshotError::WrongParent { id: NodeId::ROOT });
    }

    let node_count = nodes.len() as u64;
    if u64::from(root.subtree_len()) != node_count {
        return Err(SnapshotError::BadSubtreeLen { id: NodeId::ROOT });
    }

    for (index, node) in nodes.iter().enumerate().skip(1) {
        let id = id_at(index);
        match node.parent() {
            Some(parent) if parent.raw() < id.raw() => {}
            _ => return Err(SnapshotError::WrongParent { id }),
        }
    }

    for (index, node) in nodes.iter().enumerate() {
        let id = id_at(index);
        let subtree_len = u64::from(node.subtree_len());
        if subtree_len == 0 || index as u64 + subtree_len > node_count {
            return Err(SnapshotError::BadSubtreeLen { id });
        }
    }

    // Every parent's range must consist of its direct children's ranges.
    for (index, node) in nodes.iter().enumerate() {
        let id = id_at(index);
        let end = index + node.subtree_len() as usize;
        let mut next = index + 1;
        let mut sum = 1_u64;
        while next < end {
            let child = nodes[next];
            let child_id = id_at(next);
            if child.parent() != Some(id) {
                return Err(SnapshotError::WrongParent { id: child_id });
            }
            sum += u64::from(child.subtree_len());
            next += child.subtree_len() as usize;
        }
        if sum != u64::from(node.subtree_len()) {
            return Err(SnapshotError::BadSubtreeLen { id });
        }
    }

    Ok(())
}

/// Side-table invariants: sorted rows for known nodes (ADR-0005 §6).
fn validate_tables(
    nodes: &[NodeRec],
    symlinks: &SideTable<Result<PathBuf, EntryError>>,
    errors: &SideTable<EntryError>,
    hardlinks: &SideTable<NodeId>,
    file_ids: &SideTable<FileId>,
    filesystems: &SideTable<u32>,
    fs: &[FsInfo],
) -> Result<(), SnapshotError> {
    let count = |table: &'static str, result: Result<(), SideTableError>| match result {
        Ok(()) => Ok(()),
        Err(SideTableError::OutOfRange) => Err(SnapshotError::SideTableOutOfRange { table }),
        Err(SideTableError::Unsorted) => Err(SnapshotError::SideTableUnsorted { table }),
        Err(SideTableError::Duplicate) => Err(SnapshotError::SideTableDuplicate { table }),
    };

    count("symlinks", symlinks.validate(nodes.len()))?;
    count("errors", errors.validate(nodes.len()))?;
    count("hardlinks", hardlinks.validate(nodes.len()))?;
    count("file_ids", file_ids.validate(nodes.len()))?;
    count("filesystems", filesystems.validate(nodes.len()))?;

    for (id, index) in filesystems.iter() {
        if usize::try_from(*index).map_or(true, |index| index >= fs.len()) {
            return Err(SnapshotError::BadFilesystem { id });
        }
    }

    Ok(())
}

/// Consistency between records, side tables and propagated properties.
fn validate_consistency(
    nodes: &[NodeRec],
    errors: &SideTable<EntryError>,
    hardlinks: &SideTable<NodeId>,
    file_ids: &SideTable<FileId>,
    dir_age: &SideTable<AgeHist>,
) -> Result<[u64; ERROR_KIND_COUNT], SnapshotError> {
    // The age table is validated here rather than in `validate_tables` to keep
    // that function within clippy's argument limit; the checks are the same.
    match dir_age.validate(nodes.len()) {
        Ok(()) => {}
        Err(SideTableError::OutOfRange) => {
            return Err(SnapshotError::SideTableOutOfRange { table: "dir_age" });
        }
        Err(SideTableError::Unsorted) => {
            return Err(SnapshotError::SideTableUnsorted { table: "dir_age" });
        }
        Err(SideTableError::Duplicate) => {
            return Err(SnapshotError::SideTableDuplicate { table: "dir_age" });
        }
    }
    for (index, node) in nodes.iter().enumerate() {
        let id = id_at(index);
        if let Some(parent_id) = node.parent() {
            let parent = nodes
                .get(parent_id.index())
                .ok_or(SnapshotError::WrongParent { id })?;
            if node.alloc_total() > parent.alloc_total()
                || node.apparent_total() > parent.apparent_total()
            {
                return Err(SnapshotError::ChildTotalExceedsParent { id: parent_id });
            }
            if node.files() > parent.files()
                || node.dirs() > parent.dirs()
                || node.inodes() > parent.inodes()
            {
                return Err(SnapshotError::CountExceedsParent { id: parent_id });
            }
            if !parent
                .flags()
                .contains(node.flags().masked(NodeFlags::PROPAGATING))
            {
                return Err(SnapshotError::FlagsNotPropagated { id: parent_id });
            }
        }
    }

    let mut error_counts = [0_u64; ERROR_KIND_COUNT];
    for (index, node) in nodes.iter().enumerate() {
        let id = id_at(index);
        let row = errors.get(id);
        match (node.raw_error_code(), row) {
            (0, None) => {}
            (code, Some(error)) if code == error_code(error.kind) => {
                let slot = usize::from(code).saturating_sub(1);
                if let Some(counter) = error_counts.get_mut(slot) {
                    *counter += 1;
                }
            }
            _ => return Err(SnapshotError::ErrorMismatch { id }),
        }
    }

    for (index, node) in nodes.iter().enumerate() {
        let id = id_at(index);
        let row = hardlinks.get(id).copied();
        if node.flags().contains(NodeFlags::HARDLINK_SECONDARY) != row.is_some() {
            return Err(SnapshotError::HardlinkMismatch { id });
        }
        if let Some(canonical) = row {
            let valid = canonical != id
                && nodes
                    .get(canonical.index())
                    .is_some_and(|node| !node.flags().contains(NodeFlags::HARDLINK_SECONDARY));
            if !valid {
                return Err(SnapshotError::HardlinkMismatch { id });
            }
        }
    }

    for (index, node) in nodes.iter().enumerate() {
        let id = id_at(index);
        if (node.kind() == NodeKind::Dir || node.flags().contains(NodeFlags::HARDLINK_SECONDARY))
            && node.raw_error_code() == 0
            && file_ids.get(id).is_none()
        {
            return Err(SnapshotError::FileIdMissing { id });
        }
    }

    for (id, _) in dir_age.iter() {
        if !nodes
            .get(id.index())
            .is_some_and(|node| node.kind() == NodeKind::Dir)
        {
            return Err(SnapshotError::AgeOnNonDirectory { id });
        }
    }

    Ok(error_counts)
}
