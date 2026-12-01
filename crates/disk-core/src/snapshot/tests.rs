//! Builder validation and snapshot accessors (playbook T2.1).

// Test fixtures use short node names (`a`, `x`, …) because the assertions read
// like the tree diagram next to them; splitting the fixture would obscure that.
#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "the tree fixture and its assertions read as the diagram above them"
)]

use std::ffi::{OsStr, OsString};
use std::mem::size_of;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::age::AgeHist;
use crate::ports::{AccessHint, Capabilities, EntryError, EntryErrorKind, FileId, FsToken};
use crate::snapshot::node::{NodeFlags, NodeId};
use crate::snapshot::side::SideTable;
use crate::snapshot::{
    FsInfo, NodePath, NodeRec, NodeSpec, Snapshot, SnapshotBuilder, SnapshotError,
};

fn builder() -> SnapshotBuilder {
    SnapshotBuilder::new(
        PathBuf::from("/scan"),
        UNIX_EPOCH,
        Capabilities {
            allocated_size: true,
            ..Capabilities::default()
        },
    )
}

fn file_ids(ids: &[NodeId]) -> SideTable<FileId> {
    SideTable::from_rows(
        ids.iter()
            .enumerate()
            .map(|(index, id)| (*id, FileId::new(1, index as u64)))
            .collect(),
    )
}

/// A hand-built six-node tree used by most accessor tests.
///
/// ```text
/// root (dir)           130 alloc
/// ├── a (dir)          110
/// │   ├── x (file)     100
/// │   └── y (file)       0  hard-link secondary of x
/// ├── b (file)          10  error (permission denied)
/// └── c (dir)            5
/// ```
struct Tree {
    snapshot: Snapshot,
    root: NodeId,
    a: NodeId,
    x: NodeId,
    y: NodeId,
    b: NodeId,
    c: NodeId,
}

fn build_tree() -> Tree {
    let mut builder = builder();
    let root = builder
        .push_node(
            OsStr::new(""),
            NodeSpec {
                parent: None,
                subtree_len: 6,
                flags: NodeFlags::INCOMPLETE,
                alloc_total: 130,
                apparent_total: 240,
                files: 3,
                dirs: 3,
                inodes: 2,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    let a = builder
        .push_node(
            OsStr::new("a"),
            NodeSpec {
                parent: Some(root),
                subtree_len: 3,
                alloc_total: 110,
                apparent_total: 210,
                files: 2,
                dirs: 1,
                inodes: 1,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    let x = builder
        .push_node(
            OsStr::new("x"),
            NodeSpec {
                parent: Some(a),
                mtime: Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
                alloc_total: 100,
                apparent_total: 200,
                ..NodeSpec::file()
            },
        )
        .unwrap();
    let y = builder
        .push_node(
            OsStr::new("y"),
            NodeSpec {
                parent: Some(a),
                flags: NodeFlags::HARDLINK_SECONDARY,
                files: 1,
                inodes: 0,
                ..NodeSpec::file()
            },
        )
        .unwrap();
    let b = builder
        .push_node(
            OsStr::new("b"),
            NodeSpec {
                parent: Some(root),
                flags: NodeFlags::INCOMPLETE,
                error: Some(EntryErrorKind::PermissionDenied(None)),
                alloc_total: 10,
                apparent_total: 20,
                ..NodeSpec::file()
            },
        )
        .unwrap();
    let c = builder
        .push_node(
            OsStr::new("c"),
            NodeSpec {
                parent: Some(root),
                alloc_total: 5,
                apparent_total: 5,
                ..NodeSpec::dir()
            },
        )
        .unwrap();

    builder.set_symlinks(SideTable::from_rows(vec![(
        b,
        Ok(PathBuf::from("missing-target")),
    )]));
    builder.set_errors(SideTable::from_rows(vec![(
        b,
        EntryError {
            kind: EntryErrorKind::PermissionDenied(Some(AccessHint::PrivacyProtection)),
            os_code: Some(13),
        },
    )]));
    builder.set_hardlinks(SideTable::from_rows(vec![(y, x)]));
    builder.set_file_ids(SideTable::from_rows(vec![
        (root, FileId::new(1, 0)),
        (a, FileId::new(1, 1)),
        (x, FileId::new(1, 7)),
        (y, FileId::new(1, 7)),
        (c, FileId::new(1, 2)),
    ]));
    builder.set_filesystems(SideTable::from_rows(vec![(root, 0), (a, 1)]));
    builder.set_fs(vec![
        FsInfo {
            token: FsToken::new(1),
            mount_point: PathBuf::from("/"),
            fs_type: OsString::from("ext4"),
        },
        FsInfo {
            token: FsToken::new(2),
            mount_point: PathBuf::from("/mnt/a"),
            fs_type: OsString::from("xfs"),
        },
    ]);
    builder.set_elapsed(Duration::from_millis(250));

    Tree {
        snapshot: builder.build().unwrap(),
        root,
        a,
        x,
        y,
        b,
        c,
    }
}

/// Root (dir) plus one file child, no side tables set yet.
fn two_nodes() -> (SnapshotBuilder, NodeId, NodeId) {
    let mut builder = builder();
    let root = builder
        .push_node(
            OsStr::new(""),
            NodeSpec {
                parent: None,
                subtree_len: 2,
                alloc_total: 30,
                apparent_total: 40,
                files: 1,
                dirs: 1,
                inodes: 1,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    let child = builder
        .push_node(
            OsStr::new("child"),
            NodeSpec {
                parent: Some(root),
                alloc_total: 10,
                apparent_total: 20,
                ..NodeSpec::file()
            },
        )
        .unwrap();
    (builder, root, child)
}

#[test]
fn accessors_on_a_six_node_tree() {
    let Tree {
        snapshot,
        root,
        a,
        x,
        ..
    } = build_tree();

    assert_eq!(snapshot.len(), 6);
    assert!(!snapshot.is_empty());
    assert_eq!(snapshot.root(), NodeId::ROOT);
    assert_eq!(snapshot.node(root).unwrap().subtree_len(), 6);
    assert_eq!(snapshot.parent(root), None);
    assert_eq!(snapshot.parent(a), Some(root));
    assert_eq!(snapshot.parent(x), Some(a));
    assert_eq!(snapshot.node(NodeId::from_index(99)), None);

    let nodes = snapshot
        .nodes()
        .map(|(_, node)| node.subtree_len())
        .collect::<Vec<_>>();
    assert_eq!(nodes, [6, 3, 1, 1, 1, 1]);

    assert_eq!(snapshot.name(root), Some(OsStr::new("")));
    assert_eq!(snapshot.name(x), Some(OsStr::new("x")));
    assert_eq!(snapshot.name_bytes(x), Some(&b"x"[..]));
    assert_eq!(snapshot.name(NodeId::from_index(99)), None);

    assert_eq!(snapshot.node_path(root).unwrap(), NodePath::new());
    assert_eq!(
        snapshot
            .node_path(x)
            .unwrap()
            .components()
            .collect::<Vec<_>>(),
        [OsStr::new("a"), OsStr::new("x")]
    );
    assert_eq!(snapshot.path(root), Some(PathBuf::from("/scan")));
    assert_eq!(snapshot.path(x), Some(PathBuf::from("/scan/a/x")));
    assert_eq!(snapshot.path(NodeId::from_index(99)), None);
}

#[test]
fn children_follow_preorder_ranges() {
    let Tree {
        snapshot,
        root,
        a,
        x,
        y,
        b,
        c,
    } = build_tree();

    assert_eq!(snapshot.children(root).collect::<Vec<_>>(), [a, b, c]);
    assert_eq!(snapshot.children(a).collect::<Vec<_>>(), [x, y]);
    assert!(snapshot.children(x).next().is_none());
    assert!(snapshot.children(NodeId::from_index(99)).next().is_none());

    assert_eq!(snapshot.subtree(a), 1..4);
    assert_eq!(snapshot.subtree(NodeId::from_index(99)), 0..0);
}

#[test]
fn is_ancestor_is_reflexive_and_uses_ranges() {
    let Tree {
        snapshot,
        root,
        a,
        x,
        y,
        b,
        ..
    } = build_tree();

    assert!(snapshot.is_ancestor(root, root));
    assert!(snapshot.is_ancestor(root, y));
    assert!(snapshot.is_ancestor(a, x));
    assert!(!snapshot.is_ancestor(x, a));
    assert!(!snapshot.is_ancestor(a, b));
    assert!(!snapshot.is_ancestor(NodeId::from_index(99), x));
    assert!(!snapshot.is_ancestor(a, NodeId::from_index(99)));
}

#[test]
fn resolve_walks_children_by_name() {
    let Tree {
        snapshot,
        root,
        x,
        b,
        ..
    } = build_tree();

    assert_eq!(snapshot.resolve(&NodePath::new()), Some(root));
    assert_eq!(snapshot.resolve(&snapshot.node_path(x).unwrap()), Some(x));
    assert_eq!(
        snapshot.resolve(&NodePath::from_components([OsString::from("b")])),
        Some(b)
    );
    assert_eq!(
        snapshot.resolve(&NodePath::from_components([
            OsString::from("a"),
            OsString::from("nope")
        ])),
        None
    );
}

#[test]
fn own_sizes_are_derived_from_subtree_totals() {
    let Tree {
        snapshot,
        root,
        a,
        c,
        ..
    } = build_tree();

    assert_eq!(snapshot.own_alloc(root), Some(5));
    assert_eq!(snapshot.own_alloc(a), Some(10));
    assert_eq!(snapshot.own_alloc(c), Some(5));
    assert_eq!(snapshot.own_apparent(root), Some(5));
    assert_eq!(snapshot.own_apparent(a), Some(10));
    assert_eq!(snapshot.own_alloc(NodeId::from_index(99)), None);
}

#[test]
fn own_alloc_is_unknown_where_the_own_size_was_unknown() {
    let mut builder = builder();
    let root = builder
        .push_node(
            OsStr::new(""),
            NodeSpec {
                parent: None,
                subtree_len: 2,
                flags: NodeFlags::ALLOC_UNKNOWN | NodeFlags::INCOMPLETE,
                alloc_total: 0,
                apparent_total: 0,
                files: 1,
                dirs: 1,
                inodes: 0,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    let bad = builder
        .push_node(
            OsStr::new("bad"),
            NodeSpec {
                parent: Some(root),
                flags: NodeFlags::ALLOC_UNKNOWN | NodeFlags::INCOMPLETE,
                error: Some(EntryErrorKind::MetadataUnavailable),
                inodes: 0,
                ..NodeSpec::file()
            },
        )
        .unwrap();
    builder.set_file_ids(file_ids(&[root]));
    builder.set_errors(SideTable::from_rows(vec![(
        bad,
        EntryError {
            kind: EntryErrorKind::MetadataUnavailable,
            os_code: None,
        },
    )]));
    let snapshot = builder.build().unwrap();
    // The failed entry's own size is unknown, not zero.
    assert_eq!(snapshot.own_alloc(bad), None);
    // The root's own size is known; only the child is unknown.
    assert_eq!(snapshot.own_alloc(root), Some(0));
    assert_eq!(snapshot.own_apparent(bad), Some(0));
}

#[test]
fn dir_age_rows_must_reference_directories() {
    let (mut builder, root, file) = two_nodes();
    builder.set_file_ids(file_ids(&[root]));
    let hist = AgeHist::new();
    builder.set_dir_age(SideTable::from_rows(vec![(file, hist.clone())]));
    assert_eq!(
        builder.build().unwrap_err(),
        SnapshotError::AgeOnNonDirectory { id: file }
    );

    let (mut builder, root, _) = two_nodes();
    builder.set_file_ids(file_ids(&[root]));
    builder.set_dir_age(SideTable::from_rows(vec![(root, hist.clone())]));
    let snapshot = builder.build().unwrap();
    assert_eq!(snapshot.dir_age(root), Some(&hist));
    assert_eq!(snapshot.dir_age(NodeId::from_index(99)), None);
}

#[test]
fn errors_of_kind_groups_the_permission_hints_into_one_class() {
    let Tree { snapshot, b, .. } = build_tree();
    let rows: Vec<_> = snapshot
        .errors_of_kind(EntryErrorKind::PermissionDenied(None))
        .collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, b);
    assert_eq!(
        rows[0].1.kind,
        EntryErrorKind::PermissionDenied(Some(AccessHint::PrivacyProtection))
    );
    assert_eq!(snapshot.errors_of_kind(EntryErrorKind::Io).count(), 0);
}

#[test]
fn memory_usage_counts_capacity_of_the_tables() {
    let Tree { snapshot, .. } = build_tree();
    let usage = snapshot.memory_usage();
    let node_bytes = snapshot.len() * size_of::<NodeRec>();
    assert!(
        usage.node_records >= node_bytes,
        "capacity must hold at least the stored records"
    );
    assert_eq!(
        usage.bytes_per_node(snapshot.len()),
        usage.node_records / snapshot.len()
    );
    let name_bytes: usize = snapshot
        .nodes()
        .filter_map(|(id, _)| snapshot.name_bytes(id))
        .map(<[u8]>::len)
        .sum();
    assert!(
        usage.names >= name_bytes,
        "the arena holds at least the encoded names"
    );
    assert!(usage.total() >= usage.node_records + usage.names);
}

#[test]
fn side_tables_are_reachable_through_accessors() {
    let Tree {
        snapshot,
        root,
        x,
        y,
        b,
        ..
    } = build_tree();

    assert_eq!(
        snapshot.symlink_target(b),
        Some(&Ok(PathBuf::from("missing-target")))
    );
    assert_eq!(snapshot.symlink_target(x), None);

    let error = snapshot.error(b).unwrap();
    assert_eq!(
        error.kind,
        EntryErrorKind::PermissionDenied(Some(AccessHint::PrivacyProtection))
    );
    assert_eq!(error.os_code, Some(13));
    assert_eq!(
        snapshot.node(b).unwrap().error(),
        Some(EntryErrorKind::PermissionDenied(None))
    );
    assert_eq!(snapshot.error(x), None);

    assert_eq!(snapshot.hardlink_canonical(y), Some(x));
    assert_eq!(snapshot.hardlink_canonical(x), None);

    assert_eq!(snapshot.file_id(x), Some(FileId::new(1, 7)));
    assert_eq!(snapshot.file_id(y), Some(FileId::new(1, 7)));
    assert_eq!(snapshot.file_id(root), Some(FileId::new(1, 0)));

    assert_eq!(snapshot.filesystem_index(x), Some(1));
    assert_eq!(snapshot.filesystem_index(b), Some(0));
    assert_eq!(snapshot.filesystem(x).unwrap().fs_type, "xfs");
    assert_eq!(snapshot.fs().len(), 2);
    assert_eq!(snapshot.filesystem(NodeId::from_index(99)), None);
    assert_eq!(snapshot.filesystem_index(NodeId::from_index(99)), None);
}

#[test]
fn header_summary_and_error_counts() {
    let Tree { snapshot, x, .. } = build_tree();

    let summary = snapshot.summary();
    assert_eq!(summary.files, 3);
    assert_eq!(summary.dirs, 3);
    assert_eq!(summary.errors, 1);
    assert_eq!(summary.apparent_bytes, 240);
    assert_eq!(summary.allocated_bytes, 130);
    assert!(!summary.allocated_unknown);
    assert!(summary.incomplete);
    assert_eq!(summary.elapsed, Duration::from_millis(250));

    assert_eq!(snapshot.error_counts(), &[1, 0, 0, 0, 0, 0, 0]);
    assert_eq!(snapshot.root_path(), PathBuf::from("/scan"));
    assert_eq!(snapshot.reference_time(), UNIX_EPOCH);
    assert!(snapshot.capabilities().allocated_size);

    let expected = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    assert_eq!(snapshot.node(x).unwrap().mtime(), Some(expected));
    assert_eq!(snapshot.node(NodeId::ROOT).unwrap().mtime(), None);

    let _: &SideTable<EntryError> = snapshot.errors();
    let _: &SideTable<NodeId> = snapshot.hardlinks();
    let _: &SideTable<FileId> = snapshot.file_ids();
    assert_eq!(snapshot.symlinks().len(), 1);
    assert_eq!(snapshot.filesystems().len(), 2);
}

#[test]
fn snapshot_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Snapshot>();
}

#[test]
fn empty_snapshot_is_rejected() {
    assert_eq!(builder().build().unwrap_err(), SnapshotError::Empty);
}

#[test]
fn bad_subtree_lengths_are_rejected() {
    let mut only_root = builder();
    let root = only_root
        .push_node(
            OsStr::new(""),
            NodeSpec {
                parent: None,
                subtree_len: 2,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    assert_eq!(
        only_root.build().unwrap_err(),
        SnapshotError::BadSubtreeLen { id: root }
    );

    let mut zero = builder();
    let root = zero
        .push_node(
            OsStr::new(""),
            NodeSpec {
                parent: None,
                subtree_len: 0,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    assert_eq!(
        zero.build().unwrap_err(),
        SnapshotError::BadSubtreeLen { id: root }
    );

    // A child whose claimed subtree runs past the node list.
    let mut b = builder();
    let root = b
        .push_node(
            OsStr::new(""),
            NodeSpec {
                parent: None,
                subtree_len: 3,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    let child = b
        .push_node(
            OsStr::new("child"),
            NodeSpec {
                parent: Some(root),
                subtree_len: 3,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    b.push_node(
        OsStr::new("third"),
        NodeSpec {
            parent: Some(child),
            ..NodeSpec::file()
        },
    )
    .unwrap();
    assert_eq!(
        b.build().unwrap_err(),
        SnapshotError::BadSubtreeLen { id: child }
    );
}

#[test]
fn wrong_parents_are_rejected() {
    // The child of the root claims no parent.
    let mut b = builder();
    b.push_node(
        OsStr::new(""),
        NodeSpec {
            parent: None,
            subtree_len: 2,
            ..NodeSpec::dir()
        },
    )
    .unwrap();
    let child = b
        .push_node(
            OsStr::new("child"),
            NodeSpec {
                parent: None,
                ..NodeSpec::file()
            },
        )
        .unwrap();
    assert_eq!(
        b.build().unwrap_err(),
        SnapshotError::WrongParent { id: child }
    );

    // The stray node is inside `a`'s range but names the root as parent.
    let mut b = builder();
    let root = b
        .push_node(
            OsStr::new(""),
            NodeSpec {
                parent: None,
                subtree_len: 3,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    let a = b
        .push_node(
            OsStr::new("a"),
            NodeSpec {
                parent: Some(root),
                subtree_len: 2,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    let stray = b
        .push_node(
            OsStr::new("stray"),
            NodeSpec {
                parent: Some(root),
                ..NodeSpec::file()
            },
        )
        .unwrap();
    assert_eq!(
        b.build().unwrap_err(),
        SnapshotError::WrongParent { id: stray }
    );
    assert_eq!(a.index(), 1);
}

#[test]
fn side_table_order_and_range_are_checked() {
    let (builder, root, child) = two_nodes();
    let mut unsorted = builder;
    unsorted.set_file_ids(SideTable::from_rows(vec![
        (child, FileId::new(1, 1)),
        (root, FileId::new(1, 0)),
    ]));
    assert_eq!(
        unsorted.build().unwrap_err(),
        SnapshotError::SideTableUnsorted { table: "file_ids" }
    );

    let (mut duplicate, root, _) = two_nodes();
    duplicate.set_file_ids(SideTable::from_rows(vec![
        (root, FileId::new(1, 0)),
        (root, FileId::new(1, 1)),
    ]));
    assert_eq!(
        duplicate.build().unwrap_err(),
        SnapshotError::SideTableDuplicate { table: "file_ids" }
    );

    let (mut out_of_range, _, _) = two_nodes();
    out_of_range.set_errors(SideTable::from_rows(vec![(
        NodeId::from_index(2),
        EntryError {
            kind: EntryErrorKind::NotFound,
            os_code: None,
        },
    )]));
    assert_eq!(
        out_of_range.build().unwrap_err(),
        SnapshotError::SideTableOutOfRange { table: "errors" }
    );
}

#[test]
fn child_totals_and_counts_may_not_exceed_the_parent() {
    let (mut totals, _, _) = two_nodes();
    totals.set_file_ids(file_ids(&[NodeId::ROOT]));
    let mut b = builder();
    let root = b
        .push_node(
            OsStr::new(""),
            NodeSpec {
                parent: None,
                subtree_len: 2,
                alloc_total: 5,
                apparent_total: 5,
                files: 1,
                dirs: 1,
                inodes: 1,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    b.push_node(
        OsStr::new("big"),
        NodeSpec {
            parent: Some(root),
            alloc_total: 10,
            apparent_total: 10,
            ..NodeSpec::file()
        },
    )
    .unwrap();
    assert_eq!(
        b.build().unwrap_err(),
        SnapshotError::ChildTotalExceedsParent { id: root }
    );
    assert!(totals.build().is_ok());

    let mut b = builder();
    let root = b
        .push_node(
            OsStr::new(""),
            NodeSpec {
                parent: None,
                subtree_len: 2,
                alloc_total: 10,
                apparent_total: 10,
                files: 0,
                dirs: 1,
                inodes: 0,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    b.push_node(
        OsStr::new("many"),
        NodeSpec {
            parent: Some(root),
            files: 5,
            ..NodeSpec::file()
        },
    )
    .unwrap();
    assert_eq!(
        b.build().unwrap_err(),
        SnapshotError::CountExceedsParent { id: root }
    );
}

#[test]
fn propagating_flags_must_reach_ancestors() {
    let mut b = builder();
    let root = b
        .push_node(
            OsStr::new(""),
            NodeSpec {
                parent: None,
                subtree_len: 2,
                files: 1,
                dirs: 1,
                inodes: 1,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    let child = b
        .push_node(
            OsStr::new("child"),
            NodeSpec {
                parent: Some(root),
                flags: NodeFlags::INCOMPLETE,
                error: Some(EntryErrorKind::MetadataUnavailable),
                ..NodeSpec::file()
            },
        )
        .unwrap();
    b.set_errors(SideTable::from_rows(vec![(
        child,
        EntryError {
            kind: EntryErrorKind::MetadataUnavailable,
            os_code: None,
        },
    )]));
    assert_eq!(
        b.build().unwrap_err(),
        SnapshotError::FlagsNotPropagated { id: root }
    );
}

#[test]
fn errors_must_agree_between_record_and_side_table() {
    // Error class on the record, but no row: the access hint would be lost.
    let mut b = builder();
    let root = b
        .push_node(
            OsStr::new("root"),
            NodeSpec {
                error: Some(EntryErrorKind::NotFound),
                ..NodeSpec::file()
            },
        )
        .unwrap();
    assert_eq!(
        b.build().unwrap_err(),
        SnapshotError::ErrorMismatch { id: root }
    );

    // Row of a different class.
    let mut b = builder();
    let root = b
        .push_node(
            OsStr::new("root"),
            NodeSpec {
                error: Some(EntryErrorKind::NotFound),
                ..NodeSpec::file()
            },
        )
        .unwrap();
    b.set_errors(SideTable::from_rows(vec![(
        root,
        EntryError {
            kind: EntryErrorKind::Io,
            os_code: None,
        },
    )]));
    assert_eq!(
        b.build().unwrap_err(),
        SnapshotError::ErrorMismatch { id: root }
    );

    // Row without a class on the record.
    let mut b = builder();
    let root = b.push_node(OsStr::new("root"), NodeSpec::file()).unwrap();
    b.set_errors(SideTable::from_rows(vec![(
        root,
        EntryError {
            kind: EntryErrorKind::Io,
            os_code: None,
        },
    )]));
    assert_eq!(
        b.build().unwrap_err(),
        SnapshotError::ErrorMismatch { id: root }
    );
}

#[test]
fn hardlink_rows_must_match_the_secondary_flag() {
    let mut b = builder();
    let root = b
        .push_node(
            OsStr::new(""),
            NodeSpec {
                parent: None,
                subtree_len: 2,
                files: 1,
                dirs: 1,
                inodes: 0,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    let secondary = b
        .push_node(
            OsStr::new("second"),
            NodeSpec {
                parent: Some(root),
                flags: NodeFlags::HARDLINK_SECONDARY,
                files: 1,
                inodes: 0,
                ..NodeSpec::file()
            },
        )
        .unwrap();
    assert_eq!(
        b.build().unwrap_err(),
        SnapshotError::HardlinkMismatch { id: secondary }
    );

    let mut b = builder();
    let root = b
        .push_node(
            OsStr::new(""),
            NodeSpec {
                parent: None,
                subtree_len: 2,
                files: 1,
                dirs: 1,
                inodes: 0,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    let this = b
        .push_node(
            OsStr::new("second"),
            NodeSpec {
                parent: Some(root),
                flags: NodeFlags::HARDLINK_SECONDARY,
                files: 1,
                inodes: 0,
                ..NodeSpec::file()
            },
        )
        .unwrap();
    b.set_hardlinks(SideTable::from_rows(vec![(this, this)]));
    b.set_file_ids(file_ids(&[root, this]));
    assert_eq!(
        b.build().unwrap_err(),
        SnapshotError::HardlinkMismatch { id: this }
    );
}

#[test]
fn directories_and_secondaries_need_file_identities() {
    let mut b = builder();
    let root = b.push_node(OsStr::new(""), NodeSpec::dir()).unwrap();
    assert_eq!(
        b.build().unwrap_err(),
        SnapshotError::FileIdMissing { id: root }
    );
}

#[test]
fn filesystem_rows_must_index_the_filesystem_list() {
    let mut b = builder();
    let root = b
        .push_node(
            OsStr::new(""),
            NodeSpec {
                parent: None,
                subtree_len: 1,
                ..NodeSpec::dir()
            },
        )
        .unwrap();
    b.set_file_ids(file_ids(&[root]));
    b.set_filesystems(SideTable::from_rows(vec![(root, 0)]));
    assert_eq!(
        b.build().unwrap_err(),
        SnapshotError::BadFilesystem { id: root }
    );
}
