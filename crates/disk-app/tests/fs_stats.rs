//! Filesystem statistics tests (testing.md §5, T4.5).
//!
//! Covers: FS-001.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use disk_app::{App, AppState, Command, FsState, Platform, ScanBackend, SelectMode};
use disk_core::ports::{FsSpace, FsStats, FsToken, MountClass, MountInfo, MountToken};
use disk_core::snapshot::NodeId;
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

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

struct FakeFsStats {
    space: FsSpace,
    calls: Arc<AtomicUsize>,
}

impl FsStats for FakeFsStats {
    fn space(&self, _path: &Path) -> io::Result<FsSpace> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.space.clone())
    }
}

const fn space() -> FsSpace {
    FsSpace {
        total: 1000,
        used: 400,
        free: 600,
        available: 500,
        reserved: Some(100),
    }
}

fn fs_with_a_mount() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a").file("/a/f", 1000, Some(1000));
    builder.mount(
        "/mnt",
        MountToken::new(2),
        FsToken::new(2),
        MountClass::Regular,
        "xfs",
    );
    builder.build().unwrap()
}

fn app_with(calls: Arc<AtomicUsize>) -> App {
    let fs = fs_with_a_mount();
    let mounts = fs.mounts().to_vec();
    App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts })).with_fs_stats(Box::new(FakeFsStats {
            space: space(),
            calls,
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
    wait_for(app, |state| state.snapshot.is_some());
}

fn id(app: &App, parts: &[&str]) -> NodeId {
    let path =
        disk_core::snapshot::NodePath::from_components(parts.iter().map(std::ffi::OsString::from));
    app.state()
        .snapshot
        .as_ref()
        .unwrap()
        .resolve(&path)
        .unwrap()
}

#[test]
fn selecting_a_node_fetches_the_statistics_of_its_filesystem() {
    // covers: FS-001
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = app_with(Arc::clone(&calls));
    scan(&mut app);
    assert_eq!(app.state().fs, FsState::default());

    let file = id(&app, &["a", "f"]);
    app.handle(Command::SelectId(file, SelectMode::Replace));
    wait_for(&mut app, |state| state.fs.space.is_some());

    let fs = &app.state().fs;
    assert_eq!(fs.node, Some(file));
    assert_eq!(fs.space.as_ref(), Some(&space()));
    assert_eq!(fs.info.as_ref().unwrap().mount_point, PathBuf::from("/"));
    assert_eq!(fs.info.as_ref().unwrap().fs_type, "ext4");
    assert!(fs.distinguishes_available(), "free and available differ");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn another_node_on_the_same_filesystem_does_not_refetch() {
    // covers: FS-001
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = app_with(Arc::clone(&calls));
    scan(&mut app);
    let file = id(&app, &["a", "f"]);
    app.handle(Command::SelectId(file, SelectMode::Replace));
    wait_for(&mut app, |state| state.fs.space.is_some());

    let dir = id(&app, &["a"]);
    app.handle(Command::SelectId(dir, SelectMode::Replace));
    assert_eq!(app.state().fs.node, Some(dir));
    assert!(app.state().fs.space.is_some());
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Toggling the only selected node off clears the panel.
    app.handle(Command::SelectId(dir, SelectMode::Toggle));
    assert_eq!(app.state().fs, FsState::default());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn a_second_filesystem_is_fetched_separately() {
    // covers: FS-001
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = app_with(Arc::clone(&calls));
    scan(&mut app);
    let file = id(&app, &["a", "f"]);
    app.handle(Command::SelectId(file, SelectMode::Replace));
    wait_for(&mut app, |state| state.fs.space.is_some());
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let mount = id(&app, &["mnt"]);
    app.handle(Command::SelectId(mount, SelectMode::Replace));
    wait_for(&mut app, |state| {
        state.fs.space.is_some() && state.fs.node == Some(mount)
    });
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        app.state().fs.info.as_ref().unwrap().mount_point,
        PathBuf::from("/mnt")
    );
    assert_eq!(app.state().fs.info.as_ref().unwrap().fs_type, "xfs");
}
