//! Tree model tests (testing.md §5, T4.3).
//!
//! Covers: TREE-001, TREE-002, TREE-003.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use disk_app::{
    App, AppState, Column, Command, ExpandAll, Order, Platform, Row, ScanBackend, ScanStatus,
    SelectMode, TreeModel,
};
use disk_core::ports::MountInfo;
use disk_core::snapshot::{NodeId, NodePath, Snapshot};
use disk_scan::fake::{FakeFs, FakeFsBuilder, GenSpec, generate};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};
use proptest::prelude::*;

fn scan_fs(fs: &FakeFs) -> Snapshot {
    let config = ScanConfig::new("/");
    let outcome = disk_scan::scan(fs, fs.mounts(), &config, &CancelToken::new(), &|_| {});
    match outcome {
        ScanOutcome::Completed(snapshot) => snapshot,
        other => panic!("scan did not complete: {other:?}"),
    }
}

fn sample() -> Snapshot {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a/sub");
    builder.file("/a/sub/f", 100, Some(100));
    builder.file("/a/f", 1000, Some(1000));
    builder.dir("/b");
    builder.file("/b/f", 2000, Some(2000));
    scan_fs(&builder.build().unwrap())
}

fn id(snapshot: &Snapshot, parts: &[&str]) -> NodeId {
    let path = NodePath::from_components(parts.iter().map(|part| std::ffi::OsString::from(*part)));
    snapshot.resolve(&path).unwrap()
}

/// Visible rows recomputed from scratch: every expanded node contributes its
/// children in sort order (TREE-002, TREE-003).
fn naive_rows(snapshot: &Snapshot, view_root: NodeId, model: &TreeModel) -> Vec<Row> {
    let (column, order) = model.sort();
    let mut rows = vec![Row {
        id: view_root,
        depth: 0,
    }];
    naive_walk(snapshot, view_root, 1, model, column, order, &mut rows);
    rows
}

fn naive_walk(
    snapshot: &Snapshot,
    id: NodeId,
    depth: u32,
    model: &TreeModel,
    column: Column,
    order: Order,
    out: &mut Vec<Row>,
) {
    let mut children: Vec<NodeId> = snapshot.children(id).collect();
    children.sort_by(|&a, &b| {
        let name = || {
            snapshot
                .name_bytes(a)
                .unwrap_or_default()
                .cmp(snapshot.name_bytes(b).unwrap_or_default())
        };
        let primary = match column {
            Column::Name => name(),
            Column::Allocated => allocated(snapshot, a).cmp(&allocated(snapshot, b)),
            other => panic!("the naive reference does not sort by {other:?}"),
        };
        let primary = match order {
            Order::Ascending => primary,
            Order::Descending => primary.reverse(),
        };
        primary.then_with(name).then_with(|| a.cmp(&b))
    });
    for child in children {
        out.push(Row { id: child, depth });
        if model.is_expanded(child) {
            naive_walk(snapshot, child, depth + 1, model, column, order, out);
        }
    }
}

fn allocated(snapshot: &Snapshot, id: NodeId) -> u64 {
    snapshot.node(id).map_or(0, |node| node.alloc_total())
}

#[test]
fn rows_follow_expansion_and_collapse() {
    let snapshot = sample();
    let root = snapshot.root();
    let a = id(&snapshot, &["a"]);
    let sub = id(&snapshot, &["a", "sub"]);
    let mut model = TreeModel::default();
    model.rebuild(&snapshot, root);

    assert_eq!(
        model.rows(),
        &[
            Row { id: root, depth: 0 },
            Row { id: a, depth: 1 },
            Row {
                id: id(&snapshot, &["b"]),
                depth: 1
            },
        ]
    );

    assert!(model.expand(&snapshot, a));
    assert_eq!(model.row_of(a), Some(1));
    assert_eq!(model.rows()[2].id, sub);
    assert!(!model.expand(&snapshot, a), "expanding twice is a no-op");
    assert!(model.expand(&snapshot, sub));

    assert!(model.collapse(a));
    assert_eq!(model.rows().len(), 3);
    assert!(
        model.is_expanded(sub),
        "collapse keeps descendants expanded"
    );
    assert!(model.expand(&snapshot, a));
    assert_eq!(model.rows(), naive_rows(&snapshot, root, &model));
}

#[test]
fn rows_in_clamps_to_the_visible_rows() {
    let snapshot = sample();
    let mut model = TreeModel::default();
    model.rebuild(&snapshot, snapshot.root());
    assert_eq!(model.rows_in(1..2).len(), 1);
    assert_eq!(model.rows_in(0..99), model.rows());
    assert_eq!(model.rows_in(99..100), &[]);
}

#[test]
fn sort_by_every_column() {
    let mut builder = FakeFsBuilder::new();
    builder.file("/big_alloc", 10, Some(9000));
    builder.file("/big_apparent", 9000, Some(10));
    builder.dir("/many/sub");
    builder.file("/many/a", 1, Some(1));
    builder.file("/many/b", 1, Some(1));
    builder.special("/special", 1);
    builder.mtime("/special", None);
    builder.mtime("/big_alloc", Some(100));
    builder.mtime("/big_apparent", Some(300));
    builder.mtime("/many", Some(200));
    let snapshot = scan_fs(&builder.build().unwrap());
    let root = snapshot.root();
    let many = id(&snapshot, &["many"]);
    let mut model = TreeModel::default();
    model.rebuild(&snapshot, root);

    let order_of = |model: &TreeModel| -> Vec<&[u8]> {
        model
            .rows()
            .iter()
            .skip(1)
            .map(|row| snapshot.name_bytes(row.id).unwrap_or_default())
            .collect()
    };

    model.set_sort(&snapshot, root, Column::Name, Order::Ascending);
    assert_eq!(
        order_of(&model),
        [
            b"big_alloc".as_slice(),
            b"big_apparent",
            b"many",
            b"special"
        ]
    );
    model.set_sort(&snapshot, root, Column::Name, Order::Descending);
    assert_eq!(
        order_of(&model),
        [
            b"special".as_slice(),
            b"many",
            b"big_apparent",
            b"big_alloc"
        ]
    );

    // Files before directories before special entries (NodeKind order).
    model.set_sort(&snapshot, root, Column::Type, Order::Ascending);
    assert_eq!(
        order_of(&model),
        [
            b"big_alloc".as_slice(),
            b"big_apparent",
            b"many",
            b"special"
        ]
    );

    model.set_sort(&snapshot, root, Column::Apparent, Order::Descending);
    assert_eq!(
        order_of(&model),
        [
            b"big_apparent".as_slice(),
            b"many",
            b"big_alloc",
            b"special"
        ]
    );

    model.set_sort(&snapshot, root, Column::Files, Order::Descending);
    assert_eq!(order_of(&model)[..2], [b"many".as_slice(), b"big_alloc"]);

    model.set_sort(&snapshot, root, Column::Directories, Order::Descending);
    assert_eq!(order_of(&model)[0], b"many");

    model.set_sort(&snapshot, root, Column::Modified, Order::Descending);
    assert_eq!(
        order_of(&model)[..3],
        [b"big_apparent".as_slice(), b"many", b"big_alloc"]
    );
    // `special` has no mtime and sorts last in both directions (SCAN-031).
    assert_eq!(order_of(&model)[3], b"special");
    model.set_sort(&snapshot, root, Column::Modified, Order::Ascending);
    assert_eq!(order_of(&model)[0], b"big_alloc");
    assert_eq!(order_of(&model)[3], b"special");

    model.set_sort(&snapshot, root, Column::Allocated, Order::Descending);
    assert_eq!(order_of(&model)[..2], [b"big_alloc".as_slice(), b"many"]);

    model.expand(&snapshot, many);
    assert_eq!(model.rows_in(0..1), &[Row { id: root, depth: 0 }]);
    assert_eq!(model.row_of(id(&snapshot, &["many", "a"])), Some(4));
}

#[test]
fn sort_ties_keep_name_order_and_return_to_stored_order() {
    let mut builder = FakeFsBuilder::new();
    builder.file("/c", 10, Some(10));
    builder.file("/a", 10, Some(10));
    builder.file("/b", 10, Some(10));
    let snapshot = scan_fs(&builder.build().unwrap());
    let root = snapshot.root();
    let mut model = TreeModel::default();
    model.rebuild(&snapshot, root);
    let names = |model: &TreeModel| -> Vec<&[u8]> {
        model
            .rows()
            .iter()
            .skip(1)
            .map(|row| snapshot.name_bytes(row.id).unwrap_or_default())
            .collect()
    };

    // The stored order already breaks allocated ties by name bytes.
    assert_eq!(names(&model), [b"a".as_slice(), b"b", b"c"]);
    model.set_sort(&snapshot, root, Column::Name, Order::Ascending);
    assert_eq!(names(&model), [b"a".as_slice(), b"b", b"c"]);
    model.set_sort(&snapshot, root, Column::Allocated, Order::Ascending);
    assert_eq!(names(&model), [b"a".as_slice(), b"b", b"c"]);
    model.set_sort(&snapshot, root, Column::Allocated, Order::Descending);
    assert_eq!(names(&model), [b"a".as_slice(), b"b", b"c"]);
}

#[test]
fn expand_all_respects_the_limit() {
    let snapshot = sample();
    let root = snapshot.root();
    let a = id(&snapshot, &["a"]);
    let mut model = TreeModel::default();
    model.rebuild(&snapshot, root);
    let before = model.rows().to_vec();

    assert_eq!(
        model.expand_all(&snapshot, root, a, 0),
        ExpandAll::TooLarge { rows: 3 }
    );
    assert_eq!(model.rows(), before, "a refused expansion changes nothing");

    assert_eq!(
        model.expand_all(&snapshot, root, a, usize::MAX),
        ExpandAll::Expanded
    );
    assert!(model.is_expanded(a));
    assert!(model.is_expanded(id(&snapshot, &["a", "sub"])));
    assert!(!model.is_expanded(id(&snapshot, &["b"])));
    assert_eq!(model.rows(), naive_rows(&snapshot, root, &model));
}

#[test]
#[expect(
    clippy::cast_precision_loss,
    reason = "the expected value mirrors the display-only percentage"
)]
fn percent_of_parent_uses_the_parent_total() {
    let snapshot = sample();
    let root = snapshot.root();
    let a = id(&snapshot, &["a"]);
    let node = snapshot.node(a).unwrap();
    let parent = snapshot.node(root).unwrap();
    let expected = node.alloc_total() as f64 / parent.alloc_total() as f64 * 100.0;
    let actual = disk_app::tree::percent_of_parent(&snapshot, a).unwrap();
    assert!((actual - expected).abs() < 1e-9, "{actual} != {expected}");
    assert_eq!(disk_app::tree::percent_of_parent(&snapshot, root), None);

    let mut builder = FakeFsBuilder::new();
    builder.dir_size("/", 0, Some(0));
    builder.file("/empty", 0, Some(0));
    let empty = scan_fs(&builder.build().unwrap());
    let file = id(&empty, &["empty"]);
    assert_eq!(disk_app::tree::percent_of_parent(&empty, file), None);
}

#[test]
fn reset_forgets_expansion_and_sort_state() {
    let snapshot = sample();
    let root = snapshot.root();
    let a = id(&snapshot, &["a"]);
    let mut model = TreeModel::default();
    model.rebuild(&snapshot, root);
    model.expand(&snapshot, a);
    model.set_sort(&snapshot, root, Column::Name, Order::Ascending);
    model.reset();
    assert_eq!(model.rows().len(), 0);
    assert!(!model.is_expanded(a));
    assert_eq!(model.sort(), (Column::Name, Order::Ascending));
    model.rebuild(&snapshot, root);
    assert_eq!(model.rows().len(), 3);
    assert!(model.is_expanded(root));
}

#[test]
fn rebuild_rejects_unknown_view_roots() {
    let big = sample();
    let foreign = id(&big, &["b"]);
    let mut builder = FakeFsBuilder::new();
    builder.file("/only", 1, Some(1));
    let small = scan_fs(&builder.build().unwrap());
    let mut model = TreeModel::default();
    model.rebuild(&big, big.root());
    model.rebuild(&small, foreign);
    assert_eq!(model.rows().len(), 0);
}

// --- App integration -------------------------------------------------------

struct FakeBackend {
    fs: FakeFs,
    mounts: Vec<MountInfo>,
}

impl ScanBackend for FakeBackend {
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        disk_scan::scan(&self.fs, &self.mounts, config, cancel, on_event)
    }
}

fn app_with(fs: FakeFs) -> App {
    let mounts = fs.mounts().to_vec();
    App::new(
        Platform {
            scan: Box::new(FakeBackend { fs, mounts }),
        },
        Arc::new(|| {}),
    )
}

fn wait_for(app: &mut App, mut done: impl FnMut(&AppState) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        app.poll();
        if done(app.state()) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out; state: {:?}",
            app.state()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn expand_all_needs_confirmation_above_the_limit() {
    let fs = generate(&GenSpec::wide(7, 120_000));
    let mut app = app_with(fs);
    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| {
        state.snapshot.is_some() && state.scan == ScanStatus::Idle
    });
    let root = app.state().view_root.unwrap();
    let total = app.state().snapshot.as_ref().unwrap().len();

    app.handle(Command::ExpandAll(root));
    let notice = app.state().messages.last().unwrap();
    assert_eq!(notice.msg, disk_app::text::Msg::ExpandAllConfirm);
    assert!(app.state().tree.rows().len() < total);

    app.handle(Command::ExpandAll(root));
    assert_eq!(app.state().tree.rows().len(), total);

    app.handle(Command::SelectId(root, SelectMode::Replace));
    app.handle(Command::SortBy(Column::Name, Order::Ascending));
    assert_eq!(app.state().tree.sort(), (Column::Name, Order::Ascending));
}

// --- Property test ---------------------------------------------------------

/// A random tree: `(parent, is_dir, allocated)` per entry, where a parent
/// index equal to the entry index means the scan root.
fn tree_spec() -> impl Strategy<Value = Vec<(usize, bool, u64)>> {
    prop::collection::vec((any::<usize>(), any::<bool>(), 0u64..4096), 1..40)
}

fn build_fs(spec: &[(usize, bool, u64)]) -> (FakeFs, Vec<NodePath>) {
    let n = spec.len();
    let mut parents = vec![0; n];
    let mut is_dir = vec![false; n];
    for (i, &(raw, dir, _)) in spec.iter().enumerate() {
        parents[i] = raw % (i + 1);
        is_dir[i] = dir;
    }
    for i in 0..n {
        if parents[i] != i {
            is_dir[parents[i]] = true;
        }
    }
    let mut paths: Vec<PathBuf> = Vec::with_capacity(n);
    for i in 0..n {
        let base = if parents[i] == i {
            PathBuf::from("/")
        } else {
            paths[parents[i]].clone()
        };
        paths.push(base.join(format!("n{i}")));
    }
    let mut builder = FakeFsBuilder::new();
    for i in 0..n {
        if is_dir[i] {
            builder.dir(&paths[i]);
        } else {
            let size = spec[i].2;
            builder.file(&paths[i], size, Some(size));
        }
    }
    let node_paths = paths
        .iter()
        .map(|path| {
            NodePath::from_components(
                path.strip_prefix("/")
                    .unwrap_or(path)
                    .iter()
                    .map(std::ffi::OsString::from),
            )
        })
        .collect();
    (builder.build().unwrap(), node_paths)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 32, ..ProptestConfig::default() })]

    #[test]
    fn random_expand_collapse_matches_a_naive_recomputation(
        spec in tree_spec(),
        ops in prop::collection::vec((any::<usize>(), 0u8..4, 0u8..4), 0..25),
    ) {
        let (fs, paths) = build_fs(&spec);
        let snapshot = scan_fs(&fs);
        let root = snapshot.root();
        let mut model = TreeModel::default();
        model.rebuild(&snapshot, root);
        let expected = naive_rows(&snapshot, root, &model);
        prop_assert_eq!(model.rows(), expected.as_slice());

        for (node, action, key) in ops {
            let target = snapshot.resolve(&paths[node % paths.len()]).unwrap();
            match action {
                0 => { model.expand(&snapshot, target); }
                1 => { model.collapse(target); }
                2 => { model.toggle(&snapshot, target); }
                _ => {
                    let (column, order) = match key % 4 {
                        0 => (Column::Name, Order::Ascending),
                        1 => (Column::Name, Order::Descending),
                        2 => (Column::Allocated, Order::Ascending),
                        _ => (Column::Allocated, Order::Descending),
                    };
                    model.set_sort(&snapshot, root, column, order);
                }
            }
            let expected = naive_rows(&snapshot, root, &model);
            prop_assert_eq!(model.rows(), expected.as_slice());
            let mut seen = std::collections::HashSet::new();
            for row in model.rows() {
                prop_assert!(seen.insert(row.id), "row {:?} is duplicated", row.id);
            }
        }
    }
}
