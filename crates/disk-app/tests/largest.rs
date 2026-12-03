//! Largest files and directories tests (testing.md §5, T6.1).
//!
//! Covers: STAT-001, CFG-001.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use disk_app::settings::{MAX_TOP_N, MIN_TOP_N};
use disk_app::{App, AppState, Command, Platform, ScanBackend, ScanStatus, SelectMode};
use disk_core::ports::MountInfo;
use disk_core::snapshot::{NodeId, NodePath};
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

fn first_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a");
    builder.file("/a/alpha", 1000, Some(1000));
    builder.file("/a/other", 100, Some(100));
    builder.dir("/b");
    builder.file("/b/big", 2000, Some(2000));
    builder.file("/top", 5000, Some(5000));
    builder.build().unwrap()
}

fn second_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/c");
    builder.file("/c/new", 7000, Some(7000));
    builder.file("/tiny", 10, Some(10));
    builder.build().unwrap()
}

fn path(parts: &[&str]) -> NodePath {
    NodePath::from_components(parts.iter().map(|part| OsString::from(*part)))
}

/// A backend that returns a different fake filesystem for each scan, so a
/// snapshot replacement can be observed without touching the real disk.
struct SwitchingBackend {
    filesystems: Vec<Arc<FakeFs>>,
    calls: AtomicUsize,
}

impl ScanBackend for SwitchingBackend {
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        let index = self
            .calls
            .fetch_add(1, Ordering::SeqCst)
            .min(self.filesystems.len() - 1);
        let fs = &self.filesystems[index];
        let mounts: Vec<MountInfo> = fs.mounts().to_vec();
        disk_scan::scan(fs.as_ref(), &mounts, config, cancel, on_event)
    }
}

fn app_with(filesystems: Vec<FakeFs>) -> App {
    App::new(
        Platform::new(Box::new(SwitchingBackend {
            filesystems: filesystems.into_iter().map(Arc::new).collect(),
            calls: AtomicUsize::new(0),
        })),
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
    wait_for(app, |state| {
        state.snapshot.is_some() && state.scan == ScanStatus::Idle
    });
}

fn id(app: &App, parts: &[&str]) -> NodeId {
    let snapshot = app.state().snapshot.as_ref().unwrap();
    snapshot.resolve(&path(parts)).unwrap()
}

// covers: STAT-001
#[test]
fn largest_lists_are_cached_and_recomputed_on_snapshot_replacement() {
    let mut app = app_with(vec![first_fs(), second_fs()]);
    scan(&mut app);

    let paths = |entries: &[disk_core::stats::LargestEntry]| {
        entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>()
    };
    let first_files = paths(&app.largest().files);
    let first_dirs = paths(&app.largest().dirs);
    assert_eq!(first_files[0], path(&["top"]));
    assert_eq!(first_dirs[0], NodePath::new(), "the root leads the dirs");

    // Selection and view navigation must not touch the cached lists.
    app.handle(Command::SelectId(
        app.largest().files[0].id,
        SelectMode::Replace,
    ));
    app.handle(Command::ZoomTo(id(&app, &["a"])));
    assert_eq!(paths(&app.largest().files), first_files);
    assert_eq!(paths(&app.largest().dirs), first_dirs);

    let generation = app.state().layout_generation;
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| {
        state.scan == ScanStatus::Idle && state.layout_generation > generation
    });

    let files = paths(&app.largest().files);
    assert_eq!(files[0], path(&["c", "new"]));
    assert!(!files.contains(&path(&["top"])), "the old snapshot is gone");
    assert_eq!(
        app.state().settings.top_n,
        disk_app::settings::DEFAULT_TOP_N,
        "the replacement keeps N"
    );
}

// covers: STAT-001, CFG-001
#[test]
fn top_n_is_clamped_and_recomputes_both_lists() {
    let mut app = app_with(vec![first_fs()]);
    scan(&mut app);
    assert_eq!(
        app.state().settings.top_n,
        disk_app::settings::DEFAULT_TOP_N
    );

    app.handle(Command::SetTopN(2));
    assert_eq!(app.state().settings.top_n, 2);
    assert_eq!(app.largest().files.len(), 2);
    assert_eq!(app.largest().dirs.len(), 2);

    app.handle(Command::SetTopN(0));
    assert_eq!(app.state().settings.top_n, MIN_TOP_N);
    assert_eq!(app.largest().files.len(), 1);
    assert_eq!(app.largest().dirs.len(), 1);

    app.handle(Command::SetTopN(usize::MAX));
    assert_eq!(app.state().settings.top_n, MAX_TOP_N);
    assert_eq!(app.largest().files.len(), 4, "N beyond the population");
    assert_eq!(app.largest().dirs.len(), 3, "root included");
}

// covers: STAT-001
#[test]
fn clicking_a_largest_entry_selects_it_and_zooms_only_directories() {
    let mut app = app_with(vec![first_fs()]);
    scan(&mut app);
    let root = app.state().view_root.unwrap();
    let a = id(&app, &["a"]);

    let file = app.largest().files[0].id;
    app.handle(Command::SelectId(file, SelectMode::Replace));
    app.handle(Command::ZoomTo(file));
    assert_eq!(app.state().selection.primary(), Some(file));
    assert_eq!(
        app.state().view_root,
        Some(root),
        "a file cannot be a view root"
    );

    let dir = app
        .largest()
        .dirs
        .iter()
        .find(|entry| entry.id == a)
        .expect("the directory is listed")
        .id;
    app.handle(Command::SelectId(dir, SelectMode::Replace));
    app.handle(Command::ZoomTo(dir));
    assert_eq!(app.state().selection.primary(), Some(dir));
    assert_eq!(app.state().view_root, Some(dir));
}
