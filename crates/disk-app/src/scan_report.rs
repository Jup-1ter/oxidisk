//! What a finished scan found beyond the tree: totals, skipped entries,
//! hard-link accounting, per-kind errors and warnings (SCAN-030..032).
//!
//! The same facts the CLI prints with `scan --report` and `--errors`, as data
//! the interface can render.

use std::path::PathBuf;
use std::time::Duration;

use disk_core::ports::EntryErrorKind;
use disk_core::snapshot::{NodeFlags, NodeId, NodeKind, ScanWarning, Snapshot};

/// Error kinds in display order.
pub const ERROR_KINDS: [EntryErrorKind; 7] = [
    EntryErrorKind::PermissionDenied(None),
    EntryErrorKind::NotFound,
    EntryErrorKind::Io,
    EntryErrorKind::BrokenSymlink,
    EntryErrorKind::ChangedDuringScan,
    EntryErrorKind::MetadataUnavailable,
    EntryErrorKind::FilesystemUnavailable,
];

/// Entries recorded but neither entered nor counted.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Skipped {
    /// Other filesystems left alone by the mount policy.
    pub mount_boundary: u64,
    /// Pseudo filesystems.
    pub pseudo: u64,
    /// Automount triggers.
    pub automount: u64,
    /// Entries matched by an exclusion pattern.
    pub excluded: u64,
}

impl Skipped {
    /// Total number of skipped entries.
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.mount_boundary + self.pseudo + self.automount + self.excluded
    }
}

/// Nodes that failed with one kind of error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorGroup {
    /// The kind shared by the nodes.
    pub kind: EntryErrorKind,
    /// Affected nodes in snapshot order.
    pub nodes: Vec<NodeId>,
}

/// Facts about a finished scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanReport {
    /// Scanned root.
    pub root: PathBuf,
    /// Non-directory names, hard-link secondaries included.
    pub files: u64,
    /// Unique inodes behind those names.
    pub inodes: u64,
    /// Directories, the root included.
    pub dirs: u64,
    /// Sum of apparent sizes.
    pub apparent_bytes: u64,
    /// Sum of allocated sizes.
    pub allocated_bytes: u64,
    /// The allocated total is a lower bound.
    pub allocated_lower_bound: bool,
    /// Nothing was left unread.
    pub complete: bool,
    /// Names that carry no bytes because another name of the file does.
    pub hardlink_secondary_names: u64,
    /// Apparent bytes the hard-link deduplication avoided counting twice.
    pub hardlink_deduped_apparent: u64,
    /// Allocated bytes the hard-link deduplication avoided counting twice.
    pub hardlink_deduped_allocated: u64,
    /// Names of files with links outside the scan.
    pub external_link_names: u64,
    /// Skipped entries by reason.
    pub skipped: Skipped,
    /// Errors grouped by kind; empty groups are left out.
    pub errors: Vec<ErrorGroup>,
    /// Warnings in deterministic order.
    pub warnings: Vec<ScanWarning>,
    /// Wall-clock duration of the scan.
    pub elapsed: Duration,
}

impl ScanReport {
    /// Total number of errors.
    #[must_use]
    pub fn error_count(&self) -> usize {
        self.errors.iter().map(|group| group.nodes.len()).sum()
    }

    /// Whether the scan found anything worth a second look.
    #[must_use]
    pub const fn has_findings(&self) -> bool {
        !self.complete
            || self.skipped.total() > 0
            || !self.errors.is_empty()
            || !self.warnings.is_empty()
    }

    /// Builds the report of `snapshot`.
    #[must_use]
    pub fn from_snapshot(snapshot: &Snapshot) -> Self {
        let summary = snapshot.summary();
        let mut report = Self {
            root: snapshot.root_path().to_path_buf(),
            files: summary.files,
            inodes: snapshot
                .node(snapshot.root())
                .map_or(0, |node| u64::from(node.inodes())),
            dirs: summary.dirs,
            apparent_bytes: summary.apparent_bytes,
            allocated_bytes: summary.allocated_bytes,
            allocated_lower_bound: summary.allocated_unknown,
            complete: !summary.incomplete,
            hardlink_secondary_names: 0,
            hardlink_deduped_apparent: 0,
            hardlink_deduped_allocated: 0,
            external_link_names: 0,
            skipped: Skipped::default(),
            errors: Vec::new(),
            warnings: snapshot.warnings().to_vec(),
            elapsed: summary.elapsed,
        };
        for (id, node) in snapshot.nodes() {
            let flags = node.flags();
            report.skipped.mount_boundary += u64::from(flags.contains(NodeFlags::MOUNT_BOUNDARY));
            report.skipped.pseudo += u64::from(flags.contains(NodeFlags::PSEUDO_SKIPPED));
            report.skipped.automount += u64::from(flags.contains(NodeFlags::AUTOMOUNT));
            report.skipped.excluded += u64::from(flags.contains(NodeFlags::EXCLUDED));
            if flags.intersects(NodeFlags::NOT_COUNTED) || node.kind() == NodeKind::Dir {
                continue;
            }
            report.external_link_names += u64::from(flags.contains(NodeFlags::EXTERNAL_LINKS));
            if flags.contains(NodeFlags::HARDLINK_SECONDARY) {
                report.hardlink_secondary_names += 1;
                if let Some(canonical) = snapshot.hardlink_canonical(id) {
                    report.hardlink_deduped_apparent +=
                        snapshot.own_apparent(canonical).unwrap_or(0);
                    report.hardlink_deduped_allocated += snapshot.own_alloc(canonical).unwrap_or(0);
                }
            }
        }
        for kind in ERROR_KINDS {
            let nodes: Vec<NodeId> = snapshot.errors_of_kind(kind).map(|(id, _)| id).collect();
            if !nodes.is_empty() {
                report.errors.push(ErrorGroup { kind, nodes });
            }
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::time::UNIX_EPOCH;

    use disk_core::ports::{Capabilities, EntryError, FileId};
    use disk_core::snapshot::{NodeSpec, SideTable, SnapshotBuilder};

    use super::*;

    // covers: SCAN-032
    #[test]
    fn groups_errors_and_counts_skips() {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/r"), UNIX_EPOCH, Capabilities::default());
        let root = builder
            .push_node(
                OsStr::new("r"),
                NodeSpec {
                    subtree_len: 3,
                    flags: NodeFlags::INCOMPLETE,
                    dirs: 3,
                    ..NodeSpec::dir()
                },
            )
            .expect("root");
        let denied = builder
            .push_node(
                OsStr::new("denied"),
                NodeSpec {
                    parent: Some(root),
                    flags: NodeFlags::INCOMPLETE,
                    error: Some(EntryErrorKind::PermissionDenied(None)),
                    ..NodeSpec::dir()
                },
            )
            .expect("denied");
        let proc = builder
            .push_node(
                OsStr::new("proc"),
                NodeSpec {
                    parent: Some(root),
                    flags: NodeFlags::PSEUDO_SKIPPED,
                    ..NodeSpec::dir()
                },
            )
            .expect("proc");
        builder.set_file_ids(SideTable::from_rows(vec![
            (root, FileId::new(1, 1)),
            (denied, FileId::new(1, 2)),
            (proc, FileId::new(1, 3)),
        ]));
        builder.set_errors(SideTable::from_rows(vec![(
            denied,
            EntryError {
                kind: EntryErrorKind::PermissionDenied(None),
                os_code: Some(13),
            },
        )]));
        let report = ScanReport::from_snapshot(&builder.build().expect("snapshot"));
        assert!(!report.complete);
        assert_eq!(report.skipped.pseudo, 1);
        assert_eq!(report.skipped.total(), 1);
        assert_eq!(report.error_count(), 1);
        assert_eq!(report.errors[0].nodes, vec![denied]);
        assert!(report.has_findings());
    }
}
