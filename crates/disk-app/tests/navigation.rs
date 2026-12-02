//! Navigation, selection and history tests (testing.md §5, T4.2).
//!
//! Covers: MAP-006, MAP-007, TREE-005, PERF-003.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use disk_app::{
    App, AppState, Command, Direction, Pane, Platform, ScanBackend, ScanStatus, SelectMode,
};
use disk_core::ports::MountInfo;
use disk_core::snapshot::{NodeId, NodePath};
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

fn nav_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a/sub");
    builder.file("/a/sub/f", 100, Some(100));
    builder.file("/a/f", 1000, Some(1000));
    builder.dir("/b");
    builder.file("/b/f", 2000, Some(2000));
    builder.build().unwrap()
}

fn path(parts: &[&str]) -> NodePath {
    NodePath::from_components(parts.iter().map(|part| OsString::from(*part)))
}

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
    let deadline = Instant::now() + Duration::from_secs(10);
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

fn scan(app: &mut App) {
    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::StartScan);
    wait_for(app, |state| state.snapshot.is_some());
}

fn id(app: &App, parts: &[&str]) -> NodeId {
    let snapshot = app.state().snapshot.as_ref().unwrap();
    snapshot.resolve(&path(parts)).unwrap()
}

#[test]
fn zoom_history_and_breadcrumbs() {
    let mut app = app_with(nav_fs());
    scan(&mut app);
    let root = app.state().view_root.unwrap();
    let a = id(&app, &["a"]);
    let sub = id(&app, &["a", "sub"]);

    let generation = app.state().layout_generation;
    app.handle(Command::ZoomTo(a));
    assert_eq!(app.state().view_root, Some(a));
    assert!(app.state().layout_generation > generation);
    assert_eq!(app.breadcrumbs().len(), 2);
    assert_eq!(app.breadcrumbs().last().unwrap().1, "a");

    app.handle(Command::ZoomTo(sub));
    assert_eq!(app.state().view_root, Some(sub));
    assert_eq!(app.breadcrumbs().len(), 3);
    assert_eq!(app.breadcrumbs().last().unwrap().1, "sub");

    app.handle(Command::Back);
    assert_eq!(app.state().view_root, Some(a));
    app.handle(Command::Back);
    assert_eq!(app.state().view_root, Some(root));
    app.handle(Command::Back);
    assert_eq!(app.state().view_root, Some(root));
    assert!(!app.can_go_back());

    assert!(app.can_go_forward());
    app.handle(Command::Forward);
    assert_eq!(app.state().view_root, Some(a));
    app.handle(Command::Forward);
    assert_eq!(app.state().view_root, Some(sub));

    app.handle(Command::ZoomOut);
    assert_eq!(app.state().view_root, Some(a));
}

#[test]
fn map_movement_uses_sibling_and_child_order() {
    let mut app = app_with(nav_fs());
    scan(&mut app);
    let root = app.state().view_root.unwrap();
    let a = id(&app, &["a"]);
    let b = id(&app, &["b"]);
    let sub = id(&app, &["a", "sub"]);

    app.handle(Command::SetFocus(Pane::Map));
    app.handle(Command::SelectId(root, SelectMode::Replace));
    app.handle(Command::MoveSelection(Direction::Down));
    assert_eq!(app.state().selection.primary(), Some(a));
    app.handle(Command::MoveSelection(Direction::Right));
    assert_eq!(app.state().selection.primary(), Some(b));
    app.handle(Command::MoveSelection(Direction::Left));
    assert_eq!(app.state().selection.primary(), Some(a));
    app.handle(Command::MoveSelection(Direction::Up));
    assert_eq!(app.state().selection.primary(), Some(root));
    app.handle(Command::MoveSelection(Direction::Down));
    assert_eq!(app.state().selection.primary(), Some(a));
    app.handle(Command::MoveSelection(Direction::Down));
    assert_eq!(app.state().selection.primary(), Some(sub));
    app.handle(Command::MoveSelection(Direction::Up));
    assert_eq!(app.state().selection.primary(), Some(a));
    app.handle(Command::MoveSelection(Direction::Left));
    assert_eq!(app.state().selection.primary(), Some(a));
}

#[test]
fn tree_movement_follows_visible_rows() {
    let mut app = app_with(nav_fs());
    scan(&mut app);
    let root = app.state().view_root.unwrap();
    let a = id(&app, &["a"]);
    let sub = id(&app, &["a", "sub"]);
    let sub_file = id(&app, &["a", "sub", "f"]);

    app.handle(Command::SetFocus(Pane::Tree));
    app.handle(Command::SelectId(root, SelectMode::Replace));
    app.handle(Command::MoveSelection(Direction::Down));
    assert_eq!(app.state().selection.primary(), Some(a));

    // Right on a collapsed directory expands it and stays on it (TREE-002).
    app.handle(Command::MoveSelection(Direction::Right));
    assert!(app.state().tree.is_expanded(a));
    assert_eq!(app.state().selection.primary(), Some(a));
    app.handle(Command::MoveSelection(Direction::Right));
    assert_eq!(app.state().selection.primary(), Some(sub));
    app.handle(Command::MoveSelection(Direction::Right));
    assert!(app.state().tree.is_expanded(sub));
    app.handle(Command::MoveSelection(Direction::Right));
    assert_eq!(app.state().selection.primary(), Some(sub_file));

    // Left on an expanded directory collapses it and stays on it.
    app.handle(Command::MoveSelection(Direction::Left));
    assert_eq!(app.state().selection.primary(), Some(sub));
    app.handle(Command::MoveSelection(Direction::Left));
    assert!(!app.state().tree.is_expanded(sub));
    assert_eq!(app.state().selection.primary(), Some(sub));
    app.handle(Command::MoveSelection(Direction::Left));
    assert_eq!(app.state().selection.primary(), Some(a));
    app.handle(Command::MoveSelection(Direction::Left));
    assert!(!app.state().tree.is_expanded(a));
    app.handle(Command::MoveSelection(Direction::Left));
    assert_eq!(app.state().selection.primary(), Some(root));

    // Up/Down skip rows hidden by a collapsed ancestor.
    app.handle(Command::MoveSelection(Direction::Down));
    app.handle(Command::MoveSelection(Direction::Down));
    assert_eq!(app.state().selection.primary(), Some(id(&app, &["b"])));
    app.handle(Command::MoveSelection(Direction::Up));
    assert_eq!(app.state().selection.primary(), Some(a));
}

#[test]
fn hidden_selection_moves_to_the_nearest_visible_ancestor() {
    let mut app = app_with(nav_fs());
    scan(&mut app);
    let a = id(&app, &["a"]);
    let sub_file = id(&app, &["a", "sub", "f"]);

    app.handle(Command::SetFocus(Pane::Tree));
    app.handle(Command::SelectId(sub_file, SelectMode::Replace));
    app.handle(Command::Collapse(a));
    assert!(!app.state().tree.is_expanded(a));

    app.handle(Command::MoveSelection(Direction::Down));
    assert_eq!(app.state().selection.primary(), Some(a));
}

#[test]
fn selection_survives_snapshot_replacement() {
    let mut app = app_with(nav_fs());
    scan(&mut app);
    let file = id(&app, &["a", "f"]);
    app.handle(Command::SelectId(file, SelectMode::Replace));
    assert_eq!(app.state().selection.paths(), &[path(&["a", "f"])]);
    let generation = app.state().layout_generation;

    app.handle(Command::StartScan);
    wait_for(&mut app, |state| {
        state.scan == ScanStatus::Idle && state.layout_generation > generation
    });

    assert_eq!(app.state().selection.paths(), &[path(&["a", "f"])]);
    let ids = app.state().selection.ids();
    assert_eq!(ids.len(), 1);
    assert!(
        app.state()
            .snapshot
            .as_ref()
            .unwrap()
            .node(ids[0])
            .is_some()
    );
}

#[test]
fn selection_does_not_invalidate_the_layout() {
    let mut app = app_with(nav_fs());
    scan(&mut app);
    let a = id(&app, &["a"]);
    let b = id(&app, &["b"]);
    let sub = id(&app, &["a", "sub"]);
    let generation = app.state().layout_generation;

    app.handle(Command::SelectId(a, SelectMode::Replace));
    app.handle(Command::SelectId(b, SelectMode::Toggle));
    app.handle(Command::SetFocus(Pane::Map));
    app.handle(Command::MoveSelection(Direction::Left));
    assert_eq!(app.state().layout_generation, generation);

    app.handle(Command::ZoomTo(a));
    assert_eq!(app.state().layout_generation, generation + 1);
    let after_zoom = app.state().layout_generation;
    app.handle(Command::SelectId(sub, SelectMode::Replace));
    assert_eq!(app.state().layout_generation, after_zoom);
}

#[test]
fn toggle_and_extend_modes() {
    let mut app = app_with(nav_fs());
    scan(&mut app);
    let a = id(&app, &["a"]);
    let b = id(&app, &["b"]);

    app.handle(Command::SetFocus(Pane::Map));
    app.handle(Command::SelectId(a, SelectMode::Replace));
    app.handle(Command::SelectId(b, SelectMode::Toggle));
    assert_eq!(app.state().selection.ids().len(), 2);

    app.handle(Command::SelectId(a, SelectMode::Toggle));
    assert_eq!(app.state().selection.paths(), &[path(&["b"])]);

    app.handle(Command::SelectId(a, SelectMode::Extend));
    assert_eq!(app.state().selection.ids().len(), 2);
    assert!(app.state().selection.contains(a));
    assert!(app.state().selection.contains(b));
}
