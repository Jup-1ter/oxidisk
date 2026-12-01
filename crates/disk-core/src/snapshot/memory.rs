//! Heap footprint of a snapshot, split by table (MEM-001).
//!
//! Counts capacities, not lengths: the capacity decides how much memory the
//! tables hold. Small fields stored inline in [`Snapshot`] (summary,
//! capabilities, error counts) are not counted, and `root_path` is counted by
//! length because `PathBuf` exposes no capacity.

use std::mem::size_of;

use super::{FsInfo, NodeRec, ScanWarning, Snapshot};

/// Bytes of heap held by each part of a snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryUsage {
    /// The preorder `Vec<NodeRec>`.
    pub node_records: usize,
    /// Name arena: encoded bytes plus one end offset per name.
    pub names: usize,
    /// Symlink target table.
    pub symlinks: usize,
    /// Error table.
    pub errors: usize,
    /// Hard-link secondary → canonical table.
    pub hardlinks: usize,
    /// File identity table.
    pub file_ids: usize,
    /// Per-directory age histograms.
    pub age_histograms: usize,
    /// Node → filesystem index table.
    pub filesystems: usize,
    /// Filesystem descriptors seen by the scan.
    pub mount_table: usize,
    /// Non-fatal scan warnings.
    pub warnings: usize,
    /// Scan root path (length, not capacity).
    pub root_path: usize,
}

impl MemoryUsage {
    /// Sum of all counted parts.
    #[must_use]
    pub const fn total(&self) -> usize {
        self.node_records
            + self.names
            + self.symlinks
            + self.errors
            + self.hardlinks
            + self.file_ids
            + self.age_histograms
            + self.filesystems
            + self.mount_table
            + self.warnings
            + self.root_path
    }

    /// Allocated bytes of the node table per stored node (capacity based);
    /// zero for an empty snapshot.
    #[must_use]
    pub const fn bytes_per_node(&self, nodes: usize) -> usize {
        if nodes == 0 {
            return 0;
        }
        self.node_records / nodes
    }
}

impl Snapshot {
    /// Heap footprint of this snapshot (MEM-001).
    ///
    /// One entry per table; see [`MemoryUsage`] for what is and is not
    /// included.
    #[must_use]
    pub fn memory_usage(&self) -> MemoryUsage {
        MemoryUsage {
            node_records: self.nodes.capacity() * size_of::<NodeRec>(),
            names: self.names.memory_usage(),
            symlinks: self.symlinks.memory_usage(),
            errors: self.errors.memory_usage(),
            hardlinks: self.hardlinks.memory_usage(),
            file_ids: self.file_ids.memory_usage(),
            age_histograms: self.dir_age.memory_usage(),
            filesystems: self.filesystems.memory_usage(),
            mount_table: self.fs.capacity() * size_of::<FsInfo>(),
            warnings: self.warnings.capacity() * size_of::<ScanWarning>(),
            root_path: self.root_path.as_os_str().len(),
        }
    }
}
