//! The plan built from marks (CLEAN-010, CLEAN-011, CLEAN-040, METR-020,
//! METR-021).
//!
//! [`plan`] resolves every mark against the snapshot, normalizes the resolved
//! ids so an ancestor dominates its descendants, and applies the guards. A
//! path that does not resolve is refused as [`Refusal::OutsideTree`]. The
//! first guard that matches wins, in the order documented on [`Refusal`].

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use disk_core::managed::ManagedRegions;
use disk_core::ports::{TrashBackend, TrashSupport};
use disk_core::selection;
use disk_core::snapshot::{NodeFlags, NodeId, Snapshot};

use crate::Marks;

/// A deletion method (CLEAN-030, CLEAN-032).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    /// Move the item to the platform trash (CLEAN-030).
    Trash,
    /// Delete the item permanently (CLEAN-032).
    Permanent,
}

/// Why an item may not be deleted (CLEAN-040, CLEAN-043).
///
/// The guards run on every resolved mark in this order and the first match
/// wins: scan root, filesystem root, mount point, managed region.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// The path is the scan root.
    #[error("the scan root cannot be deleted")]
    ScanRoot,
    /// The path is a filesystem root or a mount boundary that was not entered.
    #[error("a filesystem root cannot be deleted")]
    FilesystemRoot,
    /// The path is a mount point (including a bind mount of the same
    /// filesystem, which is not a new filesystem entry in the snapshot).
    #[error("a mount point cannot be deleted")]
    MountPoint,
    /// The path does not resolve in the snapshot (it is outside the scanned
    /// tree or has vanished).
    #[error("the path is outside the scanned tree")]
    OutsideTree,
    /// A package manager owns the path (CLEAN-043, ADR-0011).
    #[error("{owner} manages this path; {hint}")]
    ManagedRegion {
        /// Owner named in the UI.
        owner: String,
        /// Suggested action, empty when the region has none.
        hint: String,
    },
}

/// A caveat on the estimate of releasable space (METR-021).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Warning {
    /// The item lies strictly inside a package (MAC-004).
    #[error("the item is inside a package; deleting part of it can break the package")]
    InsidePackage,
    /// The file has hard links outside the scanned tree (METR-021).
    #[error("the file has hard links outside the scan; deleting it frees less than measured")]
    ExternalLinks,
    /// The content is not on local disk (MAC-003, METR-021).
    #[error("the content is not on local disk; deleting it frees less than measured")]
    Dataless,
    /// Move to Trash on the same filesystem frees nothing until the trash is
    /// emptied (CLEAN-031, METR-021).
    #[error("a move to the trash on the same filesystem frees nothing until the trash is emptied")]
    TrashFreesNothing,
    /// The filesystem may share blocks (METR-021).
    #[error(
        "the filesystem may share blocks (reflinks, clones, snapshots or compression); deleting can free less than measured"
    )]
    SharedBlocksPossible,
}

/// Measured and estimated bytes, kept apart (METR-020).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Estimate {
    /// Allocated bytes measured in the snapshot (METR-020 quantity 1).
    ///
    /// This is never labelled "will free".
    pub measured: u64,
    /// Estimated bytes the method frees (METR-020 quantity 2).
    ///
    /// `Some(0)` for Move to Trash on the same filesystem (CLEAN-031);
    /// `None` when the method cannot be estimated or the item is refused.
    pub releasable: Option<u64>,
}

/// One planned item (CLEAN-011).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem {
    /// Snapshot node; `None` when the mark does not resolve.
    pub node: Option<NodeId>,
    /// Absolute path as the scanner produced it below the canonical scan root.
    pub path: PathBuf,
    /// Method the plan is for.
    pub method: Method,
    /// Measured size and estimate of releasable space.
    pub estimate: Estimate,
    /// Warnings that qualify the estimate.
    pub warnings: Vec<Warning>,
    /// The guard that refused this item, if any.
    pub refusal: Option<Refusal>,
}

/// Everything outside the snapshot that the guards and estimates need
/// (CLEAN-043, MAC-004, CLEAN-031).
pub struct PlanContext<'a> {
    /// Effective managed regions in matching order (ADR-0011).
    pub managed_regions: &'a ManagedRegions,
    /// Method the plan is for.
    pub method: Method,
    /// Trash backend used to probe the same-filesystem relation; `None` when
    /// the platform has no backend (CLEAN-030).
    pub trash: Option<&'a dyn TrashBackend>,
    /// Package predicate by directory name; `None` when no table is loaded
    /// (MAC-004).
    pub package: Option<&'a dyn Fn(&OsStr) -> bool>,
}

/// The result of planning a mark set (CLEAN-011).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// One item per normalized mark, the refused ones included.
    pub items: Vec<PlanItem>,
}

impl Plan {
    /// Whether the plan has no items.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Number of items.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.items.len()
    }

    /// Number of items that no guard refused.
    #[must_use]
    pub fn allowed(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.refusal.is_none())
            .count()
    }
}

/// Builds a plan from `marks` (CLEAN-010, CLEAN-011, CLEAN-040, CLEAN-043,
/// METR-020, METR-021).
///
/// Resolved marks are normalized so a marked ancestor dominates its marked
/// descendants; the result keeps the normalized preorder, followed by the
/// marks that did not resolve, in path order.
#[must_use]
pub fn plan(snapshot: &Snapshot, marks: &Marks, context: &PlanContext<'_>) -> Plan {
    let mut resolved = Vec::with_capacity(marks.len());
    let mut unresolved = Vec::new();
    for path in marks.iter() {
        match snapshot.resolve(path) {
            Some(node) => resolved.push(node),
            None => unresolved.push(path),
        }
    }

    let normalized = selection::normalize(snapshot, &resolved);
    let mut items = Vec::with_capacity(normalized.len().saturating_add(unresolved.len()));
    for node in normalized {
        items.push(item_for(snapshot, node, context));
    }
    for path in unresolved {
        let mut full = snapshot.root_path().to_path_buf();
        for component in path.components() {
            full.push(component);
        }
        items.push(PlanItem {
            node: None,
            path: full,
            method: context.method,
            estimate: Estimate {
                measured: 0,
                releasable: None,
            },
            warnings: Vec::new(),
            refusal: Some(Refusal::OutsideTree),
        });
    }

    Plan { items }
}

/// Builds one item for a resolved node.
fn item_for(snapshot: &Snapshot, node: NodeId, context: &PlanContext<'_>) -> PlanItem {
    let path = snapshot.path(node).unwrap_or_default();
    let refusal = refuse(snapshot, node, &path, context);
    let measured = snapshot.node(node).map_or(0, |record| record.alloc_total());
    let trash = if context.method == Method::Trash {
        context.trash.map(|backend| backend.probe(&path))
    } else {
        None
    };
    let releasable = if refusal.is_some() {
        None
    } else {
        match context.method {
            Method::Permanent => Some(measured),
            Method::Trash => match trash.as_ref() {
                Some(TrashSupport::Feasible {
                    same_filesystem: true,
                }) => Some(0),
                Some(TrashSupport::Feasible {
                    same_filesystem: false,
                }) => Some(measured),
                Some(TrashSupport::Infeasible { .. }) | None => None,
            },
        }
    };
    let warnings = warnings(snapshot, node, context, trash.as_ref());

    PlanItem {
        node: Some(node),
        path,
        method: context.method,
        estimate: Estimate {
            measured,
            releasable,
        },
        warnings,
        refusal,
    }
}

/// Runs the guards in their documented order (CLEAN-040, CLEAN-043).
#[expect(
    clippy::redundant_pub_crate,
    reason = "the sibling execute module re-runs the same guards"
)]
pub(crate) fn refuse(
    snapshot: &Snapshot,
    node: NodeId,
    path: &Path,
    context: &PlanContext<'_>,
) -> Option<Refusal> {
    if node == snapshot.root() {
        return Some(Refusal::ScanRoot);
    }
    let mount_boundary = snapshot
        .node(node)
        .is_some_and(|record| record.flags().contains(NodeFlags::MOUNT_BOUNDARY));
    if mount_boundary || snapshot.filesystems().get(node).is_some() {
        return Some(Refusal::FilesystemRoot);
    }
    if snapshot.fs().iter().any(|fs| fs.mount_point == path) {
        return Some(Refusal::MountPoint);
    }
    context
        .managed_regions
        .owner_of(path)
        .map(|region| Refusal::ManagedRegion {
            owner: region.owner.clone(),
            hint: region.hint.clone(),
        })
}

/// Collects the METR-021 warnings that apply to the item.
fn warnings(
    snapshot: &Snapshot,
    node: NodeId,
    context: &PlanContext<'_>,
    trash: Option<&TrashSupport>,
) -> Vec<Warning> {
    let mut warnings = Vec::new();
    let Some(record) = snapshot.node(node) else {
        return warnings;
    };
    let flags = record.flags();
    if flags.contains(NodeFlags::EXTERNAL_LINKS) {
        warnings.push(Warning::ExternalLinks);
    }
    if flags.contains(NodeFlags::DATALESS) {
        warnings.push(Warning::Dataless);
    }
    if matches!(
        trash,
        Some(TrashSupport::Feasible {
            same_filesystem: true
        })
    ) {
        warnings.push(Warning::TrashFreesNothing);
    }
    if snapshot
        .filesystem(node)
        .is_some_and(|fs| shares_blocks(&fs.fs_type))
    {
        warnings.push(Warning::SharedBlocksPossible);
    }
    if inside_package(snapshot, node, context.package) {
        warnings.push(Warning::InsidePackage);
    }
    warnings
}

/// Filesystem types whose blocks may be shared (METR-021).
///
/// Reflinks and deduplication (btrfs, XFS), clones (APFS), snapshots (btrfs,
/// ZFS, APFS) and transparent compression (btrfs, ZFS, APFS) all mean that the
/// measured allocated size is an upper bound on what deleting frees.
fn shares_blocks(fs_type: &OsStr) -> bool {
    let type_bytes = fs_type.as_encoded_bytes();
    ["btrfs", "xfs", "zfs", "apfs"]
        .iter()
        .any(|known| type_bytes.eq_ignore_ascii_case(known.as_bytes()))
}

/// Whether `node` lies strictly inside a package (MAC-004).
fn inside_package(
    snapshot: &Snapshot,
    node: NodeId,
    package: Option<&dyn Fn(&OsStr) -> bool>,
) -> bool {
    let Some(package) = package else {
        return false;
    };
    let mut current = snapshot.parent(node);
    while let Some(ancestor) = current {
        if snapshot.name(ancestor).is_some_and(package) {
            return true;
        }
        current = snapshot.parent(ancestor);
    }
    false
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::time::UNIX_EPOCH;

    use disk_core::managed::ManagedRegion;
    use disk_core::ports::{Capabilities, FileId};
    use disk_core::snapshot::{FsInfo, NodePath, NodeSpec, SideTable, SnapshotBuilder};

    use super::*;

    /// `/scan` with one node for every guard and warning.
    ///
    /// Children: `a/` (btrfs, has `a/f`), `pkg.app/` (ext4, has `pkg.app/x`),
    /// `fsroot/` (its own filesystem row), `mnt/` (a mount point without a
    /// filesystem row), and the files `ext` (external links), `cloud`
    /// (dataless) and `plain` (no caveat).
    #[expect(
        clippy::too_many_lines,
        reason = "one tree with every guard and warning reads better in one place"
    )]
    fn fixture() -> Snapshot {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/scan"), UNIX_EPOCH, Capabilities::default());
        let mut push = |name: &str, parent: Option<NodeId>, spec: NodeSpec| {
            let mut spec = spec;
            spec.parent = parent;
            builder.push_node(OsStr::new(name), spec).unwrap()
        };
        // Parent first; ids are assigned in preorder.
        let root = push(
            "scan",
            None,
            NodeSpec {
                subtree_len: 11,
                files: 5,
                dirs: 6,
                inodes: 5,
                alloc_total: 2_000,
                apparent_total: 2_000,
                ..NodeSpec::dir()
            },
        );
        let a = push(
            "a",
            Some(root),
            NodeSpec {
                subtree_len: 2,
                files: 1,
                dirs: 1,
                inodes: 1,
                alloc_total: 420,
                apparent_total: 420,
                ..NodeSpec::dir()
            },
        );
        let _a_file = push(
            "f",
            Some(a),
            NodeSpec {
                alloc_total: 400,
                apparent_total: 400,
                ..NodeSpec::file()
            },
        );
        let package = push(
            "pkg.app",
            Some(root),
            NodeSpec {
                subtree_len: 2,
                files: 1,
                dirs: 1,
                inodes: 1,
                alloc_total: 220,
                apparent_total: 220,
                ..NodeSpec::dir()
            },
        );
        let _package_file = push(
            "x",
            Some(package),
            NodeSpec {
                alloc_total: 200,
                apparent_total: 200,
                ..NodeSpec::file()
            },
        );
        let fsroot = push(
            "fsroot",
            Some(root),
            NodeSpec {
                files: 0,
                dirs: 1,
                inodes: 0,
                alloc_total: 50,
                apparent_total: 50,
                ..NodeSpec::dir()
            },
        );
        let mnt = push(
            "mnt",
            Some(root),
            NodeSpec {
                files: 0,
                dirs: 1,
                inodes: 0,
                ..NodeSpec::dir()
            },
        );
        let boundary = push(
            "boundary",
            Some(root),
            NodeSpec {
                files: 0,
                dirs: 1,
                inodes: 0,
                flags: NodeFlags::MOUNT_BOUNDARY,
                ..NodeSpec::dir()
            },
        );
        let _ext = push(
            "ext",
            Some(root),
            NodeSpec {
                flags: NodeFlags::EXTERNAL_LINKS,
                alloc_total: 60,
                apparent_total: 60,
                ..NodeSpec::file()
            },
        );
        let _cloud = push(
            "cloud",
            Some(root),
            NodeSpec {
                flags: NodeFlags::DATALESS,
                ..NodeSpec::file()
            },
        );
        let _plain = push(
            "plain",
            Some(root),
            NodeSpec {
                alloc_total: 10,
                apparent_total: 10,
                ..NodeSpec::file()
            },
        );

        builder.set_file_ids(SideTable::from_rows(vec![
            (root, FileId::new(1, 1)),
            (a, FileId::new(2, 1)),
            (package, FileId::new(1, 2)),
            (fsroot, FileId::new(4, 1)),
            (mnt, FileId::new(1, 3)),
            (boundary, FileId::new(2, 2)),
        ]));
        builder.set_filesystems(SideTable::from_rows(vec![(root, 0), (a, 1), (fsroot, 3)]));
        builder.set_fs(vec![
            FsInfo {
                token: disk_core::ports::FsToken::new(1),
                mount_point: PathBuf::from("/scan"),
                fs_type: OsString::from("ext4"),
            },
            FsInfo {
                token: disk_core::ports::FsToken::new(2),
                mount_point: PathBuf::from("/scan/a"),
                fs_type: OsString::from("btrfs"),
            },
            FsInfo {
                token: disk_core::ports::FsToken::new(3),
                mount_point: PathBuf::from("/scan/mnt"),
                fs_type: OsString::from("ext4"),
            },
            FsInfo {
                token: disk_core::ports::FsToken::new(5),
                mount_point: PathBuf::from("/scan/fsroot"),
                fs_type: OsString::from("zfs"),
            },
        ]);
        builder.build().unwrap()
    }

    fn path(components: &[&str]) -> NodePath {
        NodePath::from_components(components.iter().map(OsString::from))
    }

    fn marks(components: &[&[&str]]) -> Marks {
        components
            .iter()
            .map(|components| path(components))
            .collect()
    }

    fn context(managed: &ManagedRegions) -> PlanContext<'_> {
        PlanContext {
            managed_regions: managed,
            method: Method::Permanent,
            trash: None,
            package: None,
        }
    }

    // covers: CLEAN-010, CLEAN-040
    #[test]
    fn the_scan_root_dominates_and_is_refused() {
        let snapshot = fixture();
        let managed = ManagedRegions::new();
        let result = plan(&snapshot, &marks(&[&[], &["plain"]]), &context(&managed));
        assert_eq!(result.len(), 1, "the root dominates the mark below it");
        assert_eq!(result.items[0].refusal, Some(Refusal::ScanRoot));
        assert_eq!(result.items[0].node, Some(NodeId::ROOT));

        let result = plan(&snapshot, &marks(&[&["plain"]]), &context(&managed));
        assert_eq!(result.items[0].refusal, None);
        assert_eq!(result.items[0].path, PathBuf::from("/scan/plain"));
        assert_eq!(result.allowed(), 1);
    }

    // covers: CLEAN-040
    #[test]
    fn a_filesystem_root_or_mount_boundary_is_refused() {
        let snapshot = fixture();
        let managed = ManagedRegions::new();
        let result = plan(
            &snapshot,
            &marks(&[&["fsroot"], &["mnt"], &["boundary"], &["plain"]]),
            &context(&managed),
        );
        assert_eq!(result.items[0].refusal, Some(Refusal::FilesystemRoot));
        assert_eq!(
            result.items[1].refusal,
            Some(Refusal::MountPoint),
            "a mount point without a filesystem row is caught by the mount guard"
        );
        assert_eq!(
            result.items[2].refusal,
            Some(Refusal::FilesystemRoot),
            "a mount boundary that was not entered is refused too"
        );
        assert_eq!(result.items[3].refusal, None);
    }

    // covers: CLEAN-040
    #[test]
    fn a_filesystem_entry_is_refused_before_the_mount_guard() {
        let snapshot = fixture();
        let managed = ManagedRegions::new();
        let result = plan(&snapshot, &marks(&[&["a"]]), &context(&managed));
        assert_eq!(
            result.items[0].refusal,
            Some(Refusal::FilesystemRoot),
            "the row makes it a filesystem root first"
        );
        assert_eq!(result.items[0].path, PathBuf::from("/scan/a"));
    }

    // covers: CLEAN-040
    #[test]
    fn a_path_outside_the_tree_is_refused() {
        let snapshot = fixture();
        let managed = ManagedRegions::new();
        let result = plan(
            &snapshot,
            &marks(&[&["missing"], &["plain"]]),
            &context(&managed),
        );
        assert_eq!(result.len(), 2);
        assert_eq!(result.items[0].path, PathBuf::from("/scan/plain"));
        assert_eq!(result.items[0].refusal, None);
        assert_eq!(result.items[1].refusal, Some(Refusal::OutsideTree));
        assert_eq!(result.items[1].node, None);
        assert_eq!(result.items[1].path, PathBuf::from("/scan/missing"));
        assert_eq!(result.items[1].estimate.measured, 0);
    }

    // covers: CLEAN-043
    #[test]
    fn a_managed_region_is_refused_with_owner_and_hint() {
        let snapshot = fixture();
        let managed = ManagedRegions::from_iter([ManagedRegion::new(
            "/scan/plain",
            "Nix",
            "use nix-collect-garbage",
            Vec::new(),
        )]);
        let result = plan(&snapshot, &marks(&[&["plain"]]), &context(&managed));
        assert_eq!(
            result.items[0].refusal,
            Some(Refusal::ManagedRegion {
                owner: "Nix".to_owned(),
                hint: "use nix-collect-garbage".to_owned(),
            })
        );
        assert!(result.items[0].estimate.releasable.is_none());

        let result = plan(&snapshot, &marks(&[&["pkg.app", "x"]]), &context(&managed));
        assert_eq!(result.items[0].refusal, None);
    }

    // covers: METR-021
    #[test]
    fn external_links_and_dataless_are_warnings_not_refusals() {
        let snapshot = fixture();
        let managed = ManagedRegions::new();
        let result = plan(
            &snapshot,
            &marks(&[&["ext"], &["cloud"], &["plain"]]),
            &context(&managed),
        );
        assert_eq!(result.items[0].refusal, None);
        assert_eq!(result.items[0].warnings, [Warning::ExternalLinks]);
        assert_eq!(result.items[1].refusal, None);
        assert_eq!(result.items[1].warnings, [Warning::Dataless]);
        assert_eq!(result.items[2].warnings, Vec::new());
    }

    // covers: METR-021
    #[test]
    fn shared_blocks_follow_the_filesystem_type() {
        let snapshot = fixture();
        let managed = ManagedRegions::new();
        let result = plan(
            &snapshot,
            &marks(&[&["a", "f"], &["pkg.app", "x"]]),
            &context(&managed),
        );
        assert!(
            result.items[0]
                .warnings
                .contains(&Warning::SharedBlocksPossible)
        );
        assert!(
            !result.items[1]
                .warnings
                .contains(&Warning::SharedBlocksPossible)
        );
    }

    // covers: MAC-004
    #[test]
    fn inside_a_package_is_a_warning_not_a_refusal() {
        let snapshot = fixture();
        let managed = ManagedRegions::new();
        let package = |name: &OsStr| name == OsStr::new("pkg.app");
        let plan_context = PlanContext {
            package: Some(&package),
            ..context(&managed)
        };
        let result = plan(&snapshot, &marks(&[&["pkg.app", "x"]]), &plan_context);
        assert_eq!(result.items[0].refusal, None);
        assert_eq!(result.items[0].warnings, [Warning::InsidePackage]);

        let result = plan(&snapshot, &marks(&[&["pkg.app"]]), &plan_context);
        assert_eq!(result.items[0].refusal, None);
        assert!(
            !result.items[0].warnings.contains(&Warning::InsidePackage),
            "the package itself is not inside a package"
        );
    }

    /// A backend whose probe always returns the same support.
    struct FakeTrash(TrashSupport);

    impl TrashBackend for FakeTrash {
        fn probe(&self, _path: &Path) -> TrashSupport {
            self.0.clone()
        }

        fn trash(&self, _path: &Path) -> std::io::Result<()> {
            Err(std::io::Error::other("the fake backend never trashes"))
        }
    }

    // covers: METR-020
    #[test]
    fn estimates_keep_measured_and_releasable_apart() {
        let snapshot = fixture();
        let managed = ManagedRegions::new();
        let result = plan(&snapshot, &marks(&[&["a", "f"]]), &context(&managed));
        let item = &result.items[0];
        assert_eq!(item.estimate.measured, 400);
        assert_eq!(item.estimate.releasable, Some(400));

        let trash = FakeTrash(TrashSupport::Feasible {
            same_filesystem: true,
        });
        let plan_context = PlanContext {
            trash: Some(&trash),
            method: Method::Trash,
            ..context(&managed)
        };
        let result = plan(&snapshot, &marks(&[&["a", "f"]]), &plan_context);
        assert_eq!(result.items[0].estimate.measured, 400);
        assert_eq!(result.items[0].estimate.releasable, Some(0));
    }

    // covers: CLEAN-031, METR-021
    #[test]
    fn a_same_filesystem_trash_warns_that_nothing_is_freed() {
        let snapshot = fixture();
        let managed = ManagedRegions::new();
        let same = FakeTrash(TrashSupport::Feasible {
            same_filesystem: true,
        });
        let plan_context = PlanContext {
            trash: Some(&same),
            method: Method::Trash,
            ..context(&managed)
        };
        let result = plan(&snapshot, &marks(&[&["pkg.app", "x"]]), &plan_context);
        assert_eq!(result.items[0].warnings, [Warning::TrashFreesNothing]);

        // The warning is specific to the same-filesystem trash; a permanent
        // delete does not carry it even when a backend is present.
        let permanent = PlanContext {
            trash: Some(&same),
            method: Method::Permanent,
            ..context(&managed)
        };
        let result = plan(&snapshot, &marks(&[&["a", "f"]]), &permanent);
        assert!(
            !result.items[0]
                .warnings
                .contains(&Warning::TrashFreesNothing)
        );
    }

    // covers: CLEAN-010
    #[test]
    fn nested_marks_are_counted_once() {
        let snapshot = fixture();
        let managed = ManagedRegions::new();
        let result = plan(
            &snapshot,
            &marks(&[&["a"], &["a", "f"], &["plain"]]),
            &context(&managed),
        );
        assert_eq!(result.len(), 2);
        assert_eq!(result.items[0].path, PathBuf::from("/scan/a"));
        assert_eq!(result.items[1].path, PathBuf::from("/scan/plain"));
    }
}
