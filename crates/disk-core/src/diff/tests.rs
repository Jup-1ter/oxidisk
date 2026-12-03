//! Snapshot comparison tests (DIFF-001).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test fixtures unwrap known-good values and panic on a wrong result"
)]

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

use crate::ports::{Capabilities, FileId};
use crate::snapshot::{
    NodeFlags, NodeKind, NodePath, NodeSpec, SideTable, Snapshot, SnapshotBuilder,
};

use super::{Diff, DiffEntry, DiffEntryValues, DirectoryDelta, compare};

/// One hand-built node of a test snapshot, in preorder.
struct Node<'a> {
    name: &'a OsStr,
    parent: Option<usize>,
    kind: NodeKind,
    alloc: u64,
    apparent: u64,
    files: u32,
    dirs: u32,
}

fn node(name: &OsStr, parent: Option<usize>, kind: NodeKind, size: u64) -> Node<'_> {
    Node {
        name,
        parent,
        kind,
        alloc: size,
        apparent: size,
        files: u32::from(kind != NodeKind::Dir),
        dirs: u32::from(kind == NodeKind::Dir),
    }
}

fn snapshot(root: &str, nodes: &[Node<'_>]) -> Snapshot {
    let mut subtree = vec![1_u32; nodes.len()];
    for index in (1..nodes.len()).rev() {
        if let Some(parent) = nodes[index].parent {
            subtree[parent] = subtree[parent].saturating_add(subtree[index]);
        }
    }

    let mut builder =
        SnapshotBuilder::new(PathBuf::from(root), UNIX_EPOCH, Capabilities::default());
    let mut ids = Vec::with_capacity(nodes.len());
    for (index, node) in nodes.iter().enumerate() {
        let mut spec = match node.kind {
            NodeKind::Dir => NodeSpec::dir(),
            NodeKind::File => NodeSpec::file(),
            NodeKind::Symlink | NodeKind::Special => NodeSpec {
                kind: node.kind,
                ..NodeSpec::file()
            },
        };
        spec.parent = node.parent.map(|parent| ids[parent]);
        spec.subtree_len = subtree[index];
        spec.flags = NodeFlags::EMPTY;
        spec.alloc_total = node.alloc;
        spec.apparent_total = node.apparent;
        spec.files = node.files;
        spec.dirs = node.dirs;
        spec.inodes = node.files;
        ids.push(builder.push_node(node.name, spec).unwrap());
    }
    builder.set_file_ids(SideTable::from_rows(
        ids.iter()
            .enumerate()
            .map(|(index, id)| (*id, FileId::new(1, index as u64)))
            .collect(),
    ));
    builder.build().unwrap()
}

fn name(text: &str) -> &OsStr {
    OsStr::new(text)
}

fn path(parts: &[&str]) -> NodePath {
    NodePath::from_components(parts.iter().map(|part| OsString::from(*part)))
}

fn entry_paths(entries: &[DiffEntry]) -> Vec<NodePath> {
    entries.iter().map(|entry| entry.path.clone()).collect()
}

fn changed_paths(entries: &[DiffEntryValues]) -> Vec<NodePath> {
    entries.iter().map(|entry| entry.path.clone()).collect()
}

fn directory<'a>(diff: &'a Diff, parts: &[&str]) -> &'a DirectoryDelta {
    let wanted = path(parts);
    diff.directories
        .iter()
        .find(|entry| entry.path == wanted)
        .expect("the directory is in both snapshots")
}

/// ```text
/// root 130
/// ├── a 100
/// │   └── f 100
/// └── b 30
/// ```
fn base(root: &str) -> Snapshot {
    snapshot(
        root,
        &[
            Node {
                files: 2,
                dirs: 2,
                ..node(name(""), None, NodeKind::Dir, 130)
            },
            Node {
                files: 1,
                dirs: 1,
                ..node(name("a"), Some(0), NodeKind::Dir, 100)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("f"), Some(1), NodeKind::File, 100)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("b"), Some(0), NodeKind::File, 30)
            },
        ],
    )
}

// covers: DIFF-001
#[test]
fn identical_snapshots_have_no_added_removed_or_changed_nodes() {
    let old = base("/scan");
    let new = base("/scan");
    let diff = compare(&old, &new).unwrap();

    assert_eq!(diff.added.len(), 0);
    assert_eq!(diff.removed.len(), 0);
    assert_eq!(diff.changed.len(), 0);
    assert_eq!(
        diff.directories
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>(),
        [NodePath::new(), path(&["a"])]
    );
    assert!(diff.directories.iter().all(|entry| entry.alloc_delta == 0));
    assert_eq!(diff.totals.alloc_delta, 0);
    assert_eq!(diff.totals.apparent_delta, 0);
    assert_eq!(diff.totals.files_delta, 0);
    assert_eq!(diff.totals.dirs_delta, 0);
    assert_eq!(diff.totals.added_alloc_total, 0);
    assert_eq!(diff.totals.removed_alloc_total, 0);
}

// covers: DIFF-001
#[test]
fn an_added_file_is_listed_and_changes_its_ancestors() {
    let old = base("/scan");
    let new = snapshot(
        "/scan",
        &[
            Node {
                files: 3,
                dirs: 2,
                ..node(name(""), None, NodeKind::Dir, 140)
            },
            Node {
                files: 2,
                dirs: 1,
                ..node(name("a"), Some(0), NodeKind::Dir, 110)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("f"), Some(1), NodeKind::File, 100)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("g"), Some(1), NodeKind::File, 10)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("b"), Some(0), NodeKind::File, 30)
            },
        ],
    );
    let diff = compare(&old, &new).unwrap();

    assert_eq!(entry_paths(&diff.added), [path(&["a", "g"])]);
    assert_eq!(diff.added[0].kind, NodeKind::File);
    assert_eq!(diff.added[0].alloc_total, 10);
    assert_eq!(diff.removed.len(), 0);
    assert_eq!(
        changed_paths(&diff.changed),
        [NodePath::new(), path(&["a"])],
        "the changed file's ancestors are reported in preorder"
    );
    assert_eq!(diff.changed[0].alloc_delta, 10);
    assert_eq!(diff.changed[1].alloc_delta, 10);
    assert_eq!(diff.changed[1].files_delta, 1);
    assert_eq!(directory(&diff, &[]).alloc_delta, 10);
    assert_eq!(directory(&diff, &["a"]).files_delta, 1);
}

// covers: DIFF-001
#[test]
fn an_added_directory_covers_its_children() {
    let old = base("/scan");
    let new = snapshot(
        "/scan",
        &[
            Node {
                files: 4,
                dirs: 3,
                ..node(name(""), None, NodeKind::Dir, 150)
            },
            Node {
                files: 1,
                dirs: 1,
                ..node(name("a"), Some(0), NodeKind::Dir, 100)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("f"), Some(1), NodeKind::File, 100)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("b"), Some(0), NodeKind::File, 30)
            },
            Node {
                files: 2,
                dirs: 2,
                ..node(name("c"), Some(0), NodeKind::Dir, 20)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("x"), Some(4), NodeKind::File, 10)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("y"), Some(4), NodeKind::File, 10)
            },
        ],
    );
    let diff = compare(&old, &new).unwrap();

    assert_eq!(entry_paths(&diff.added), [path(&["c"])]);
    assert_eq!(diff.added[0].kind, NodeKind::Dir);
    assert_eq!(diff.added[0].alloc_total, 20);
    assert_eq!(diff.added[0].files, 2);
    assert_eq!(diff.added[0].dirs, 2);
    assert_eq!(diff.removed.len(), 0);
    assert_eq!(diff.totals.added_alloc_total, 20);
    assert_eq!(diff.totals.added_apparent_total, 20);
    assert!(
        !diff
            .directories
            .iter()
            .any(|entry| entry.path == path(&["c"]))
    );
}

// covers: DIFF-001
#[test]
fn a_removed_subtree_is_listed_once() {
    let old = snapshot(
        "/scan",
        &[
            Node {
                files: 2,
                dirs: 2,
                ..node(name(""), None, NodeKind::Dir, 70)
            },
            Node {
                files: 2,
                dirs: 2,
                ..node(name("gone"), Some(0), NodeKind::Dir, 70)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("x"), Some(1), NodeKind::File, 40)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("y"), Some(1), NodeKind::File, 30)
            },
        ],
    );
    let new = snapshot(
        "/scan",
        &[Node {
            files: 0,
            dirs: 1,
            ..node(name(""), None, NodeKind::Dir, 0)
        }],
    );
    let diff = compare(&old, &new).unwrap();

    assert_eq!(entry_paths(&diff.removed), [path(&["gone"])]);
    assert_eq!(diff.removed[0].kind, NodeKind::Dir);
    assert_eq!(diff.removed[0].alloc_total, 70);
    assert_eq!(diff.removed[0].files, 2);
    assert_eq!(diff.totals.removed_alloc_total, 70);
    assert_eq!(diff.totals.removed_apparent_total, 70);
    assert_eq!(diff.added.len(), 0);
}

// covers: DIFF-001
#[test]
fn a_changed_file_marks_its_ancestors_changed() {
    let old = base("/scan");
    let new = snapshot(
        "/scan",
        &[
            Node {
                files: 2,
                dirs: 2,
                ..node(name(""), None, NodeKind::Dir, 150)
            },
            Node {
                files: 1,
                dirs: 1,
                ..node(name("a"), Some(0), NodeKind::Dir, 120)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("f"), Some(1), NodeKind::File, 120)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("b"), Some(0), NodeKind::File, 30)
            },
        ],
    );
    let diff = compare(&old, &new).unwrap();

    assert_eq!(
        changed_paths(&diff.changed),
        [NodePath::new(), path(&["a"]), path(&["a", "f"])]
    );
    assert_eq!(diff.changed[2].kind, NodeKind::File);
    assert_eq!(diff.changed[2].alloc_delta, 20);
    assert_eq!(directory(&diff, &["a"]).alloc_delta, 20);
    assert_eq!(diff.totals.alloc_delta, 20);
}

// covers: DIFF-001
#[test]
fn directory_deltas_are_signed_and_include_counts() {
    let old = base("/scan");
    let new = snapshot(
        "/scan",
        &[
            Node {
                files: 1,
                dirs: 1,
                ..node(name(""), None, NodeKind::Dir, 30)
            },
            Node {
                files: 0,
                dirs: 1,
                ..node(name("a"), Some(0), NodeKind::Dir, 0)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("b"), Some(0), NodeKind::File, 30)
            },
        ],
    );
    let diff = compare(&old, &new).unwrap();

    let root = directory(&diff, &[]);
    assert_eq!(root.alloc_delta, -100);
    assert_eq!(root.apparent_delta, -100);
    assert_eq!(root.files_delta, -1);
    assert_eq!(root.dirs_delta, -1);

    let a = directory(&diff, &["a"]);
    assert_eq!(a.alloc_delta, -100);
    assert_eq!(a.files_delta, -1);
    assert_eq!(a.dirs_delta, 0);
    assert_eq!(
        changed_paths(&diff.changed),
        [NodePath::new(), path(&["a"])]
    );
    assert_eq!(diff.added.len(), 0);
    assert_eq!(entry_paths(&diff.removed), [path(&["a", "f"])]);
    assert_eq!(diff.removed[0].kind, NodeKind::File);
}

// covers: DIFF-001
#[test]
fn a_kind_change_is_a_removal_and_an_addition() {
    let old = base("/scan");
    let new = snapshot(
        "/scan",
        &[
            Node {
                files: 2,
                dirs: 3,
                ..node(name(""), None, NodeKind::Dir, 130)
            },
            Node {
                files: 1,
                dirs: 1,
                ..node(name("a"), Some(0), NodeKind::Dir, 100)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("f"), Some(1), NodeKind::File, 100)
            },
            Node {
                files: 0,
                dirs: 1,
                ..node(name("b"), Some(0), NodeKind::Dir, 30)
            },
        ],
    );
    let diff = compare(&old, &new).unwrap();

    assert_eq!(
        diff.removed
            .iter()
            .map(|entry| (entry.path.clone(), entry.kind))
            .collect::<Vec<_>>(),
        [(path(&["b"]), NodeKind::File)]
    );
    assert_eq!(
        diff.added
            .iter()
            .map(|entry| (entry.path.clone(), entry.kind))
            .collect::<Vec<_>>(),
        [(path(&["b"]), NodeKind::Dir)]
    );
}

// covers: DIFF-001
#[test]
fn totals_cover_the_root_delta_and_the_topmost_sums() {
    let old = base("/scan");
    let new = snapshot(
        "/scan",
        &[
            Node {
                files: 3,
                dirs: 3,
                ..node(name(""), None, NodeKind::Dir, 200)
            },
            Node {
                files: 1,
                dirs: 1,
                ..node(name("a"), Some(0), NodeKind::Dir, 100)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("f"), Some(1), NodeKind::File, 100)
            },
            Node {
                files: 2,
                dirs: 2,
                ..node(name("c"), Some(0), NodeKind::Dir, 100)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("x"), Some(3), NodeKind::File, 60)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("y"), Some(3), NodeKind::File, 40)
            },
        ],
    );
    let diff = compare(&old, &new).unwrap();

    assert_eq!(diff.totals.old.alloc_total, 130);
    assert_eq!(diff.totals.new.alloc_total, 200);
    assert_eq!(diff.totals.alloc_delta, 70);
    assert_eq!(diff.totals.added_alloc_total, 100);
    assert_eq!(diff.totals.added_apparent_total, 100);
    assert_eq!(diff.totals.removed_alloc_total, 30);
    assert_eq!(diff.totals.removed_apparent_total, 30);
    assert_eq!(diff.totals.files_delta, 1);
    assert_eq!(diff.totals.dirs_delta, 1);
}

// covers: DIFF-001
#[test]
fn relative_structure_is_compared_across_different_absolute_roots() {
    let old = base("/old/root");
    let new = base("/another/place");
    let diff = compare(&old, &new).unwrap();

    assert_eq!(diff.added.len(), 0);
    assert_eq!(diff.removed.len(), 0);
    assert_eq!(diff.changed.len(), 0);
    assert_eq!(diff.directories.len(), 2);
    assert!(diff.directories.iter().all(|entry| entry.alloc_delta == 0));
}

#[cfg(unix)]
#[test]
fn non_utf8_paths_are_preserved() {
    // covers: DIFF-001
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    let odd = OsString::from_vec(b"bad\xff\xfe".to_vec());
    let old = base("/scan");
    let new = snapshot(
        "/scan",
        &[
            Node {
                files: 3,
                dirs: 2,
                ..node(name(""), None, NodeKind::Dir, 140)
            },
            Node {
                files: 2,
                dirs: 1,
                ..node(name("a"), Some(0), NodeKind::Dir, 110)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("f"), Some(1), NodeKind::File, 100)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(odd.as_os_str(), Some(1), NodeKind::File, 10)
            },
            Node {
                files: 1,
                dirs: 0,
                ..node(name("b"), Some(0), NodeKind::File, 30)
            },
        ],
    );
    let diff = compare(&old, &new).unwrap();

    assert_eq!(diff.added.len(), 1);
    assert_eq!(
        diff.added[0].path.as_os_strings(),
        [OsString::from("a"), odd]
    );
    assert_eq!(
        diff.added[0]
            .path
            .components()
            .last()
            .expect("the path has a name")
            .as_bytes(),
        b"bad\xff\xfe"
    );
}
