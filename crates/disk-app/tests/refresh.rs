//! Partial rescan after cleanup tests (testing.md §5, ADR-0015, CLEAN-050).
//!
//! The backends wrap the real scanner over a swappable `disk_scan::fake`
//! filesystem, so a test can delete and add entries between the full scan and
//! the partial rescan without touching the real disk.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use disk_app::text::{self, Msg};
use disk_app::{App, AppState, Command, Platform, ScanBackend};
use disk_core::ports::{FsSpace, FsStats};
use disk_core::snapshot::{NodePath, Snapshot};
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

/// A backend whose fake filesystem a test can replace between scans.
struct RecordingBackend {
    fs: Arc<Mutex<FakeFs>>,
    scans: Arc<Mutex<Vec<ScanConfig>>>,
    block_refresh: bool,
    refresh_started: Arc<AtomicBool>,
}

impl RecordingBackend {
    fn new(fs: FakeFs) -> (Self, Shared) {
        let shared = Shared {
            fs: Arc::new(Mutex::new(fs)),
            scans: Arc::new(Mutex::new(Vec::new())),
            refresh_started: Arc::new(AtomicBool::new(false)),
        };
        let backend = Self {
            fs: Arc::clone(&shared.fs),
            scans: Arc::clone(&shared.scans),
            block_refresh: false,
            refresh_started: Arc::clone(&shared.refresh_started),
        };
        (backend, shared)
    }

    fn blocking(fs: FakeFs) -> (Self, Shared) {
        let (mut backend, shared) = Self::new(fs);
        backend.block_refresh = true;
        (backend, shared)
    }
}

impl ScanBackend for RecordingBackend {
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        self.scans.lock().unwrap().push(config.clone());
        if self.block_refresh && config.root != Path::new("/") {
            self.refresh_started.store(true, Ordering::SeqCst);
            while !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            return ScanOutcome::Cancelled;
        }
        let fs = self.fs.lock().unwrap();
        let mounts = fs.mounts().to_vec();
        disk_scan::scan(&*fs, &mounts, config, cancel, on_event)
    }
}

/// A backend whose first partial rescan waits for cancellation and whose
/// second one waits for `release`, so a test can observe a stale result
/// queued behind a live refresh.
struct SupersedingBackend {
    fs: Arc<Mutex<FakeFs>>,
    partials: Arc<AtomicUsize>,
    release: Arc<AtomicBool>,
}

impl SupersedingBackend {
    fn new(fs: FakeFs) -> (Self, Arc<Mutex<FakeFs>>, Arc<AtomicUsize>, Arc<AtomicBool>) {
        let fs = Arc::new(Mutex::new(fs));
        let partials = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(AtomicBool::new(false));
        (
            Self {
                fs: Arc::clone(&fs),
                partials: Arc::clone(&partials),
                release: Arc::clone(&release),
            },
            fs,
            partials,
            release,
        )
    }
}

impl ScanBackend for SupersedingBackend {
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        if config.root == Path::new("/") {
            let fs = self.fs.lock().unwrap();
            let mounts = fs.mounts().to_vec();
            return disk_scan::scan(&*fs, &mounts, config, cancel, on_event);
        }
        let ordinal = self.partials.fetch_add(1, Ordering::SeqCst) + 1;
        if ordinal == 1 {
            while !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            return ScanOutcome::Cancelled;
        }
        // Bounded so a regression that joins this handle cannot hang the
        // test suite; the elapsed-time assertion catches it.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.release.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        let fs = self.fs.lock().unwrap();
        let mounts = fs.mounts().to_vec();
        disk_scan::scan(&*fs, &mounts, config, cancel, on_event)
    }
}

#[derive(Clone)]
struct Shared {
    fs: Arc<Mutex<FakeFs>>,
    scans: Arc<Mutex<Vec<ScanConfig>>>,
    refresh_started: Arc<AtomicBool>,
}

impl Shared {
    fn replace(&self, fs: FakeFs) {
        *self.fs.lock().unwrap() = fs;
    }

    fn scans(&self) -> Vec<ScanConfig> {
        self.scans.lock().unwrap().clone()
    }
}

/// Returns `before` on the first read and `after` on every later one.
struct SequenceStats {
    calls: Arc<AtomicUsize>,
    before: FsSpace,
    after: FsSpace,
}

impl FsStats for SequenceStats {
    fn space(&self, _path: &Path) -> io::Result<FsSpace> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(if call == 0 {
            self.before.clone()
        } else {
            self.after.clone()
        })
    }
}

const fn space(used: u64, free: u64, available: u64) -> FsSpace {
    FsSpace {
        total: 1000,
        used,
        free,
        available,
        reserved: Some(0),
    }
}

fn path(parts: &[&str]) -> NodePath {
    NodePath::from_components(parts.iter().map(OsString::from))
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

fn scan(app: &mut App) -> Snapshot {
    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::StartScan);
    wait_for(app, |state| state.snapshot.is_some());
    app.state().snapshot.as_ref().unwrap().as_ref().clone()
}

/// A full scan of `fs` at `/`, for comparing a replacement with ground truth.
fn full_scan(fs: &FakeFs) -> Snapshot {
    let mounts = fs.mounts().to_vec();
    let config = ScanConfig::new("/");
    let cancel = CancelToken::new();
    match disk_scan::scan(fs, &mounts, &config, &cancel, &|_| {}) {
        ScanOutcome::Completed(snapshot) => snapshot,
        other => panic!("full scan did not complete: {other:?}"),
    }
}

fn app_with_plain_fs() -> (App, Shared) {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a").file("/a/f", 100, Some(100));
    builder.dir("/b").file("/b/f", 200, Some(200));
    builder.dir("/c").file("/c/f", 300, Some(300));
    let fs = builder.build().unwrap();
    let (backend, shared) = RecordingBackend::new(fs);
    let app = App::new(Platform::new(Box::new(backend)), Arc::new(|| {}));
    (app, shared)
}

#[test]
fn only_the_distinct_parents_of_removed_paths_are_rescanned() {
    // covers: CLEAN-050
    let (mut app, shared) = app_with_plain_fs();
    scan(&mut app);
    let full = shared.scans().remove(0);

    app.handle(Command::RefreshAfterCleanup(vec![
        path(&["a", "f"]),
        path(&["b", "f"]),
        path(&["a", "also-gone"]),
        path(&["missing"]),
    ]));
    wait_for(&mut app, |_| shared.scans().len() == 3);

    let scans = shared.scans();
    let mut roots: Vec<PathBuf> = scans[1..].iter().map(|scan| scan.root.clone()).collect();
    roots.sort();
    assert_eq!(roots, [PathBuf::from("/a"), PathBuf::from("/b")]);
    for scan in &scans[1..] {
        assert_eq!(scan.mount_policy, full.mount_policy);
        assert_eq!(scan.include_pseudo, full.include_pseudo);
        assert_eq!(scan.exclusions, full.exclusions);
        assert_eq!(scan.workers, full.workers);
    }
}

#[test]
fn a_replacement_equals_a_full_rescan_after_deleting_and_adding_entries() {
    // covers: CLEAN-050, METR-012
    let mut old_builder = FakeFsBuilder::new();
    old_builder.dir("/a").file("/a/keep", 100, Some(100));
    old_builder.file("/a/obsolete", 50, Some(50));
    old_builder.dir("/b").file("/b/f", 200, Some(200));
    let old_fs = old_builder.build().unwrap();
    let (backend, shared) = RecordingBackend::new(old_fs);
    let mut app = App::new(Platform::new(Box::new(backend)), Arc::new(|| {}));
    scan(&mut app);

    let mut new_builder = FakeFsBuilder::new();
    new_builder.dir("/a").file("/a/keep", 120, Some(120));
    new_builder.file("/a/added", 70, Some(70));
    new_builder.dir("/b").file("/b/f", 200, Some(200));
    let new_fs = new_builder.build().unwrap();
    let expected = full_scan(&new_fs);
    shared.replace(new_fs);

    app.handle(Command::RefreshAfterCleanup(vec![path(&["a", "obsolete"])]));
    wait_for(&mut app, |state| {
        state.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.resolve(&path(&["a", "added"])).is_some()
                && snapshot.resolve(&path(&["a", "obsolete"])).is_none()
        })
    });

    let snapshot = app.state().snapshot.as_ref().unwrap();
    assert!(snapshot.same_content_as(&expected));
    assert_eq!(snapshot.summary().files, expected.summary().files);
    assert_eq!(
        snapshot.summary().allocated_bytes,
        expected.summary().allocated_bytes
    );
}

#[test]
fn deleting_canonical_hard_link_names_matches_a_full_rescan() {
    // covers: CLEAN-050, METR-011
    let mut old_builder = FakeFsBuilder::new();
    old_builder.dir("/a");
    old_builder.dir("/b");
    old_builder.dir("/c");
    old_builder.file("/b/link1", 40, Some(40));
    old_builder.hard_link("/a/doomed1", "/b/link1");
    old_builder.file("/a/keep2", 30, Some(30));
    old_builder.hard_link("/c/link2", "/a/keep2");
    old_builder.hard_link("/a/doomed2", "/a/keep2");
    let old_fs = old_builder.build().unwrap();
    let (backend, shared) = RecordingBackend::new(old_fs);
    let mut app = App::new(Platform::new(Box::new(backend)), Arc::new(|| {}));
    scan(&mut app);

    // The surviving names stay in the same creation order, so their file ids
    // match the old snapshot exactly as on a real filesystem.
    let mut new_builder = FakeFsBuilder::new();
    new_builder.dir("/a");
    new_builder.dir("/b");
    new_builder.dir("/c");
    new_builder.file("/b/link1", 40, Some(40));
    new_builder.file("/a/keep2", 30, Some(30));
    new_builder.hard_link("/c/link2", "/a/keep2");
    let new_fs = new_builder.build().unwrap();
    let expected = full_scan(&new_fs);
    shared.replace(new_fs);

    app.handle(Command::RefreshAfterCleanup(vec![
        path(&["a", "doomed1"]),
        path(&["a", "doomed2"]),
    ]));
    wait_for(&mut app, |state| {
        state.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.resolve(&path(&["a", "doomed1"])).is_none()
                && snapshot.resolve(&path(&["a", "doomed2"])).is_none()
        })
    });

    let snapshot = app.state().snapshot.as_ref().unwrap();
    assert!(snapshot.same_content_as(&expected));
    let link1 = snapshot.resolve(&path(&["b", "link1"])).unwrap();
    assert_eq!(snapshot.hardlink_canonical(link1), None);
    let link2 = snapshot.resolve(&path(&["c", "link2"])).unwrap();
    let keep2 = snapshot.resolve(&path(&["a", "keep2"])).unwrap();
    assert_eq!(snapshot.hardlink_canonical(link2), Some(keep2));
}

#[test]
fn cancelling_the_refresh_keeps_the_previous_snapshot() {
    // covers: CLEAN-050
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a").file("/a/f", 100, Some(100));
    let fs = builder.build().unwrap();
    let (backend, shared) = RecordingBackend::blocking(fs);
    let mut app = App::new(Platform::new(Box::new(backend)), Arc::new(|| {}));
    let old = scan(&mut app);

    app.handle(Command::RefreshAfterCleanup(vec![path(&["a", "f"])]));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !shared.refresh_started.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "partial rescan did not start");
        std::thread::sleep(Duration::from_millis(1));
    }
    app.handle(Command::CancelScan);
    wait_for(&mut app, |state| {
        state
            .messages
            .iter()
            .any(|n| n.msg == Msg::RefreshCancelled)
    });

    let snapshot = app.state().snapshot.as_ref().unwrap();
    assert!(snapshot.same_content_as(&old));
}

#[test]
fn the_refresh_reports_the_observed_free_space_change_with_a_caveat() {
    // covers: CLEAN-050, METR-020
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a").file("/a/f", 100, Some(100));
    let fs = builder.build().unwrap();
    let (backend, _shared) = RecordingBackend::new(fs);
    let calls = Arc::new(AtomicUsize::new(0));
    let stats = SequenceStats {
        calls: Arc::clone(&calls),
        before: space(400, 600, 500),
        after: space(700, 300, 200),
    };
    let mut app = App::new(
        Platform::new(Box::new(backend)).with_fs_stats(Box::new(stats)),
        Arc::new(|| {}),
    );
    scan(&mut app);

    app.capture_space_before(&[path(&["a", "f"])]);
    app.handle(Command::RefreshAfterCleanup(vec![path(&["a", "f"])]));
    wait_for(&mut app, |state| state.observed_space.is_some());

    let observed = app.state().observed_space.as_ref().unwrap();
    assert_eq!(observed.filesystems.len(), 1);
    let change = &observed.filesystems[0];
    assert_eq!(change.info.mount_point, PathBuf::from("/"));
    assert_eq!(change.before, space(400, 600, 500));
    assert_eq!(change.after, space(700, 300, 200));
    assert_eq!(change.observed_free_change, -300);
    assert_eq!(change.observed_available_change, -300);
    assert_eq!(change.observed_used_change, 300);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(
        text::en(Msg::FreeSpaceMayIncludeUnrelatedActivity).contains("unrelated activity"),
        "the caveat must name unrelated activity"
    );
}

#[test]
fn a_second_refresh_supersedes_the_first_without_blocking_poll() {
    // covers: CLEAN-050, METR-020
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a").file("/a/f", 100, Some(100));
    builder.dir("/b").file("/b/f", 200, Some(200));
    let fs = builder.build().unwrap();
    let (backend, fs, partials, release) = SupersedingBackend::new(fs);
    let mut app = App::new(Platform::new(Box::new(backend)), Arc::new(|| {}));
    let old = scan(&mut app);

    app.handle(Command::RefreshAfterCleanup(vec![path(&["a", "f"])]));
    let deadline = Instant::now() + Duration::from_secs(10);
    while partials.load(Ordering::SeqCst) < 1 {
        assert!(
            Instant::now() < deadline,
            "first partial rescan did not start"
        );
        std::thread::sleep(Duration::from_millis(1));
    }

    let mut new_builder = FakeFsBuilder::new();
    new_builder.dir("/a").file("/a/f", 100, Some(100));
    new_builder.file("/a/added", 70, Some(70));
    new_builder.dir("/b").file("/b/f", 200, Some(200));
    *fs.lock().unwrap() = new_builder.build().unwrap();

    // The second command cancels and joins the first rescan, then starts the
    // second one; its stale cancellation result is already queued.
    app.handle(Command::RefreshAfterCleanup(vec![path(&["a", "f"])]));
    let deadline = Instant::now() + Duration::from_secs(10);
    while partials.load(Ordering::SeqCst) < 2 {
        assert!(
            Instant::now() < deadline,
            "second partial rescan did not start"
        );
        std::thread::sleep(Duration::from_millis(1));
    }

    let notices = app.state().messages.len();
    let start = Instant::now();
    app.poll();
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(1),
        "poll joined the live second refresh: {elapsed:?}"
    );
    assert_eq!(
        app.state().messages.len(),
        notices,
        "the stale first result must be dropped silently"
    );
    assert!(
        app.state()
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.same_content_as(&old)),
        "the stale first result must not replace the snapshot"
    );

    release.store(true, Ordering::SeqCst);
    wait_for(&mut app, |state| {
        state
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.resolve(&path(&["a", "added"])).is_some())
    });
    assert_eq!(partials.load(Ordering::SeqCst), 2);
}
