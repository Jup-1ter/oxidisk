//! Snapshot comparison in the app (DIFF-001, ADR-0012 §5).
//!
//! A scan produces the current snapshot, a saved `.dascan` file is the old
//! baseline, and the comparison is stored on `AppState`.

#![expect(clippy::unwrap_used, reason = "test fixtures unwrap known-good values")]

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use disk_app::text::Msg;
use disk_app::{App, AppState, Command, Platform, ScanBackend, ScanStatus};
use disk_core::ports::MountInfo;
use disk_core::snapshot::NodePath;
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};
use tempfile::TempDir;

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

/// `root { a/f 1000; b/g 2000 }`.
fn first_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a").file("/a/f", 1000, Some(1000));
    builder.dir("/b").file("/b/g", 2000, Some(2000));
    builder.build().unwrap()
}

/// `root { a/f 1500; c/h 500 }`: `b` was removed, `c` added, `a/f` grew.
fn second_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a").file("/a/f", 1500, Some(1500));
    builder.dir("/c").file("/c/h", 500, Some(500));
    builder.build().unwrap()
}

fn test_app() -> App {
    App::new(
        Platform::new(Box::new(SwitchingBackend {
            filesystems: vec![Arc::new(first_fs()), Arc::new(second_fs())],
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

fn has_notice(app: &App, msg: Msg) -> bool {
    app.state().messages.iter().any(|notice| notice.msg == msg)
}

fn scan(app: &mut App) {
    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::StartScan);
    wait_for(app, |state| {
        state.snapshot.is_some() && state.scan == ScanStatus::Idle
    });
}

fn save_baseline(app: &mut App, path: &std::path::Path) {
    app.handle(Command::SaveSnapshot(path.to_path_buf()));
    wait_for(app, |state| {
        state
            .messages
            .iter()
            .any(|notice| notice.msg == Msg::SnapshotSaved)
    });
}

fn compare(app: &mut App, path: &std::path::Path) {
    app.handle(Command::CompareSnapshot(path.to_path_buf()));
    wait_for(app, |state| {
        state
            .messages
            .iter()
            .any(|notice| notice.msg == Msg::ComparisonReady)
    });
}

fn path(parts: &[&str]) -> NodePath {
    NodePath::from_components(parts.iter().map(|part| OsString::from(*part)))
}

// covers: DIFF-001
#[test]
fn comparison_matches_the_current_snapshot_against_a_saved_baseline() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("baseline.dascan");

    let mut app = test_app();
    scan(&mut app);
    save_baseline(&mut app, &file);
    scan(&mut app);
    compare(&mut app, &file);

    let comparison = app.comparison().expect("a successful compare is stored");
    assert_eq!(comparison.baseline, file);
    assert!(has_notice(&app, Msg::ComparisonReady));

    let added = comparison
        .diff
        .added
        .iter()
        .map(|entry| entry.path.clone())
        .collect::<Vec<_>>();
    assert_eq!(added, [path(&["c"])], "added entries are topmost");

    let removed = comparison
        .diff
        .removed
        .iter()
        .map(|entry| entry.path.clone())
        .collect::<Vec<_>>();
    assert_eq!(removed, [path(&["b"])], "removed entries are topmost");

    let changed = comparison
        .diff
        .changed
        .iter()
        .map(|entry| entry.path.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        changed,
        [NodePath::new(), path(&["a"]), path(&["a", "f"])],
        "changed nodes include their ancestors in preorder"
    );
    assert_eq!(
        comparison
            .diff
            .directories
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>(),
        [NodePath::new(), path(&["a"])]
    );
}

// covers: DIFF-001
#[test]
fn a_new_snapshot_clears_the_stored_comparison() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("baseline.dascan");

    let mut app = test_app();
    scan(&mut app);
    save_baseline(&mut app, &file);
    scan(&mut app);
    compare(&mut app, &file);
    assert!(app.comparison().is_some());

    scan(&mut app);
    assert!(
        app.comparison().is_none(),
        "installing a new snapshot drops the stale comparison"
    );
}

// covers: DIFF-001
#[test]
fn clear_comparison_drops_the_stored_diff() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("baseline.dascan");

    let mut app = test_app();
    scan(&mut app);
    save_baseline(&mut app, &file);
    scan(&mut app);
    compare(&mut app, &file);
    assert!(app.comparison().is_some());

    app.handle(Command::ClearComparison);
    assert!(app.comparison().is_none());
}

// covers: DIFF-001
#[test]
fn comparison_without_a_snapshot_is_refused() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("baseline.dascan");

    let mut app = test_app();
    app.handle(Command::CompareSnapshot(file));
    assert!(has_notice(&app, Msg::NoSnapshot));
    assert!(app.comparison().is_none());
}

// covers: DIFF-001
#[test]
fn comparison_is_refused_while_a_scan_runs() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("baseline.dascan");

    let mut app = test_app();
    scan(&mut app);
    save_baseline(&mut app, &file);
    app.handle(Command::StartScan);
    app.handle(Command::CompareSnapshot(file));
    assert!(has_notice(&app, Msg::CannotCompareSnapshot));
    assert!(app.comparison().is_none());
    wait_for(&mut app, |state| state.scan == ScanStatus::Idle);
}

// covers: DIFF-001
#[test]
fn failed_comparison_keeps_the_previous_snapshot_and_comparison() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("baseline.dascan");
    let invalid = dir.path().join("invalid.dascan");
    std::fs::write(&invalid, b"not a snapshot").unwrap();

    let mut app = test_app();
    scan(&mut app);
    save_baseline(&mut app, &file);
    scan(&mut app);
    compare(&mut app, &file);
    let before = app.comparison().cloned().unwrap();
    let snapshot = app.state().snapshot.clone().unwrap();

    app.handle(Command::CompareSnapshot(invalid));
    wait_for(&mut app, |state| {
        state
            .messages
            .iter()
            .any(|notice| notice.msg == Msg::ComparisonFailed)
    });
    assert_eq!(app.comparison(), Some(&before));
    assert!(Arc::ptr_eq(
        app.state().snapshot.as_ref().unwrap(),
        &snapshot
    ));
}
