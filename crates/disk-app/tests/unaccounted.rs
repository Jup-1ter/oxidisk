//! On-demand unaccounted-space tests (testing.md §5, T6.5).
//!
//! Covers: FS-002, SCAN-031.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use disk_app::text;
use disk_app::{
    App, AppState, Command, Platform, ScanBackend, ScanStatus, SelectMode, Unaccounted,
    UnaccountedState,
};
use disk_core::ports::{EntryErrorKind, FsSpace, FsStats, MountInfo};
use disk_core::snapshot::{NodeId, NodePath};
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

/// Returns a different used value per call, blocking each call until its gate
/// opens, so a superseded result can be delivered after a replacement.
struct BlockingFsStats {
    calls: Arc<AtomicUsize>,
    entered: Arc<AtomicUsize>,
    gates: [Arc<(Mutex<bool>, Condvar)>; 2],
}

impl FsStats for BlockingFsStats {
    fn space(&self, _path: &Path) -> io::Result<FsSpace> {
        let index = self.calls.fetch_add(1, Ordering::SeqCst).min(1);
        self.entered.fetch_add(1, Ordering::SeqCst);
        if let Some((lock, condvar)) = self.gates.get(index).map(AsRef::as_ref) {
            let mut released = lock.lock().unwrap();
            while !*released {
                released = condvar.wait(released).unwrap();
            }
            drop(released);
        }
        Ok(space_with_used(1000_u64 + index as u64 * 1000))
    }
}

const fn space_with_used(used: u64) -> FsSpace {
    FsSpace {
        total: 10_000,
        used,
        free: 10_000 - used,
        available: 9_000,
        reserved: None,
    }
}

const fn space() -> FsSpace {
    space_with_used(1000)
}

fn tree() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a");
    builder.file("/a/f", 1000, Some(1000));
    builder.dir("/b");
    builder.file("/b/g", 500, Some(500));
    builder.build().unwrap()
}

fn app_with(fs: FakeFs, space: FsSpace, calls: Arc<AtomicUsize>) -> App {
    let mounts = fs.mounts().to_vec();
    App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts }))
            .with_fs_stats(Box::new(FakeFsStats { space, calls })),
        Arc::new(|| {}),
    )
}

fn app_blocking(
    fs: FakeFs,
    calls: Arc<AtomicUsize>,
    entered: Arc<AtomicUsize>,
    gates: [Arc<(Mutex<bool>, Condvar)>; 2],
) -> App {
    let mounts = fs.mounts().to_vec();
    App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts })).with_fs_stats(Box::new(
            BlockingFsStats {
                calls,
                entered,
                gates,
            },
        )),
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

fn wait_until(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for a worker");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn scan(app: &mut App, root: &str) {
    app.handle(Command::ChooseRoot(PathBuf::from(root)));
    app.handle(Command::StartScan);
    wait_for(app, |state| {
        state.snapshot.is_some() && state.scan == ScanStatus::Idle
    });
}

fn reselect_and_zoom(app: &mut App) {
    let snapshot = app.state().snapshot.clone().unwrap();
    let file = snapshot
        .resolve(&NodePath::from_components([
            OsString::from("a"),
            OsString::from("f"),
        ]))
        .unwrap();
    let dir = snapshot
        .resolve(&NodePath::from_components([OsString::from("a")]))
        .unwrap();
    app.handle(Command::SelectId(file, SelectMode::Replace));
    app.handle(Command::ZoomTo(dir));
}

fn root_id(app: &App) -> NodeId {
    app.state().snapshot.as_ref().unwrap().root()
}

fn scanned(app: &App) -> u64 {
    let snapshot = app.state().snapshot.as_ref().unwrap();
    snapshot.node(root_id(app)).unwrap().alloc_total()
}

fn notice(app: &App, msg: text::Msg) -> bool {
    app.state().messages.iter().any(|notice| notice.msg == msg)
}

// covers: FS-002
#[test]
fn unaccounted_is_computed_on_demand_and_cached_across_selection_and_zoom() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = app_with(tree(), space(), Arc::clone(&calls));
    scan(&mut app, "/");
    assert_eq!(app.unaccounted(), &UnaccountedState::default());
    assert!(app.unaccounted_available());

    app.handle(Command::ComputeUnaccounted);
    assert!(
        app.unaccounted().loading,
        "the result is asynchronous and the UI keeps running"
    );
    assert!(app.unaccounted().value.is_none());
    wait_for(&mut app, |state| {
        state.unaccounted.value.is_some() && !state.unaccounted.loading
    });

    let got = app.unaccounted().value.unwrap();
    let expected = Unaccounted {
        used: space().used,
        scanned: scanned(&app),
        difference: i128::from(space().used) - i128::from(scanned(&app)),
        incomplete: false,
    };
    assert_eq!(got, expected);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    reselect_and_zoom(&mut app);
    assert_eq!(
        app.unaccounted().value,
        Some(expected),
        "selection and view-root changes never clear the cache"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "nor do they refetch the space"
    );
}

// covers: FS-002
#[test]
fn a_snapshot_replacement_invalidates_the_cached_value() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = app_with(tree(), space(), Arc::clone(&calls));
    scan(&mut app, "/");
    app.handle(Command::ComputeUnaccounted);
    wait_for(&mut app, |state| state.unaccounted.value.is_some());
    assert_eq!(app.unaccounted().value.unwrap().used, 1000);

    let generation = app.state().layout_generation;
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| {
        state.scan == ScanStatus::Idle && state.layout_generation > generation
    });
    assert_eq!(
        app.unaccounted(),
        &UnaccountedState::default(),
        "the old snapshot's value is gone until Compute is pressed again"
    );

    app.handle(Command::ComputeUnaccounted);
    wait_for(&mut app, |state| state.unaccounted.value.is_some());
    assert_eq!(app.unaccounted().value.unwrap().used, 1000);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

// covers: FS-002
#[test]
fn computing_without_a_snapshot_is_refused_with_a_notice() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = app_with(tree(), space(), Arc::clone(&calls));
    app.handle(Command::ComputeUnaccounted);

    assert_eq!(app.unaccounted(), &UnaccountedState::default());
    assert!(notice(&app, text::Msg::NoSnapshot));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "no worker opens the filesystem"
    );
}

// covers: FS-002
#[test]
fn a_non_mount_root_is_refused_with_an_explanation() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = app_with(tree(), space(), Arc::clone(&calls));
    scan(&mut app, "/a");
    assert!(
        !app.unaccounted_available(),
        "the scan root is a subdirectory, not the mount point"
    );

    app.handle(Command::ComputeUnaccounted);
    assert_eq!(app.unaccounted(), &UnaccountedState::default());
    assert!(notice(&app, text::Msg::UnaccountedNotMountPoint));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "the filesystem is not queried for a subdirectory scan"
    );
}

// covers: FS-002, SCAN-031
#[test]
fn an_incomplete_scan_keeps_the_value_and_marks_it_as_a_lower_bound() {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a");
    builder.file("/a/f", 1000, Some(1000));
    builder.list_error("/a", EntryErrorKind::PermissionDenied(None));
    let fs = builder.build().unwrap();
    assert!(
        fs.mounts()
            .iter()
            .any(|mount| mount.mount_point == Path::new("/"))
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = app_with(fs, space(), Arc::clone(&calls));
    scan(&mut app, "/");
    app.handle(Command::ComputeUnaccounted);
    wait_for(&mut app, |state| state.unaccounted.value.is_some());

    let got = app.unaccounted().value.unwrap();
    assert!(got.incomplete, "the partial scan is marked incomplete");
    assert_eq!(
        got.scanned,
        scanned(&app),
        "the partial total is still shown"
    );
}

// covers: FS-002
#[test]
fn a_stale_result_from_a_replaced_snapshot_is_dropped() {
    let calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(AtomicUsize::new(0));
    let first_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let second_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let gates = [Arc::clone(&first_gate), Arc::clone(&second_gate)];
    let mut app = app_blocking(tree(), Arc::clone(&calls), Arc::clone(&entered), gates);
    scan(&mut app, "/");

    app.handle(Command::ComputeUnaccounted);
    wait_until(|| entered.load(Ordering::SeqCst) >= 1);

    let generation = app.state().layout_generation;
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| {
        state.scan == ScanStatus::Idle && state.layout_generation > generation
    });
    assert_eq!(app.unaccounted(), &UnaccountedState::default());

    app.handle(Command::ComputeUnaccounted);
    wait_until(|| entered.load(Ordering::SeqCst) >= 2);

    // The first worker returns 1000 for the old generation. Let it deliver
    // while the second (current) request is still loading, and poll for long
    // enough that an incorrectly applied stale result would be visible.
    release(&first_gate);
    let deadline = Instant::now() + Duration::from_millis(50);
    while Instant::now() < deadline {
        app.poll();
        assert!(
            app.unaccounted().value.is_none() && app.unaccounted().loading,
            "the old snapshot's result must never be applied"
        );
        std::thread::sleep(Duration::from_millis(1));
    }

    release(&second_gate);
    wait_for(&mut app, |state| {
        state.unaccounted.value.is_some() && !state.unaccounted.loading
    });
    assert_eq!(
        app.unaccounted().value.unwrap().used,
        2000,
        "the current request's value wins"
    );
}

fn release(gate: &Arc<(Mutex<bool>, Condvar)>) {
    let (lock, condvar) = gate.as_ref();
    let mut released = lock.lock().unwrap();
    *released = true;
    drop(released);
    condvar.notify_all();
}
