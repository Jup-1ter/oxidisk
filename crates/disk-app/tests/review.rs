//! Scripted Review-screen tests (testing.md §5, CLEAN-002, CLEAN-011,
//! CLEAN-030…032, CLEAN-050).
//!
//! The scanner is the real scanner over `disk_scan::fake`; the metadata,
//! trash and remover ports are fakes, so no test touches the real filesystem.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use disk_app::text::{self, Msg};
use disk_app::{
    App, AppState, Command, Method, Outcome, Platform, ScanBackend, ScanStatus, SkipReason, Warning,
};
use disk_core::managed::{ManagedRegion, ManagedRegions};
use disk_core::ports::{
    Details, EntryKind, ExpectedIdentity, MetadataReader, RemoveError, Remover, TrashBackend,
    TrashSupport,
};
use disk_core::snapshot::{NodeKind, NodePath, Snapshot};
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

/// A fixture with two unremarkable trees and one managed region.
fn fixture() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a").file("/a/f", 1000, Some(1000));
    builder.dir("/b").file("/b/f", 2000, Some(2000));
    builder.dir("/managed").file("/managed/f", 3000, Some(3000));
    builder.build().unwrap()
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

fn scan(app: &mut App) {
    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::StartScan);
    wait_for(app, |state| state.snapshot.is_some());
    assert_eq!(app.state().scan, ScanStatus::Idle);
}

/// Wraps the real scanner over a fake filesystem.
struct FakeBackend {
    fs: FakeFs,
}

impl ScanBackend for FakeBackend {
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        let mounts = self.fs.mounts().to_vec();
        disk_scan::scan(&self.fs, &mounts, config, cancel, on_event)
    }
}

/// A metadata reader over a fixed map.
#[derive(Clone, Default)]
struct FakeMetadata {
    entries: Arc<Mutex<HashMap<PathBuf, Details>>>,
}

impl FakeMetadata {
    fn fill(&self, snapshot: &Snapshot, paths: &[&[&str]]) {
        let mut entries = self.entries.lock().unwrap();
        for parts in paths {
            let Some(id) = snapshot.resolve(&path(parts)) else {
                continue;
            };
            let Some(node) = snapshot.node(id) else {
                continue;
            };
            let Some(path) = snapshot.path(id) else {
                continue;
            };
            entries.insert(
                path,
                Details {
                    kind: entry_kind(node.kind()),
                    apparent: node.apparent_total(),
                    allocated: Some(node.alloc_total()),
                    mtime: None,
                    birth: None,
                    ctime: None,
                    mode: None,
                    uid: None,
                    gid: None,
                    link_count: None,
                    file_id: snapshot.file_id(id),
                    symlink_target: None,
                },
            );
        }
    }
}

impl MetadataReader for FakeMetadata {
    fn details(&self, path: &Path) -> io::Result<Details> {
        self.entries
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    }
}

const fn entry_kind(kind: NodeKind) -> EntryKind {
    match kind {
        NodeKind::File => EntryKind::File,
        NodeKind::Dir => EntryKind::Dir,
        NodeKind::Symlink => EntryKind::Symlink,
        NodeKind::Special => EntryKind::Special,
    }
}

/// A trash backend that records calls and can report one item infeasible.
#[derive(Clone, Default)]
struct FakeTrash {
    trashed: Arc<Mutex<Vec<PathBuf>>>,
    same_filesystem: Arc<AtomicBool>,
    fail_probe: Arc<AtomicBool>,
    fail_trash: Arc<AtomicBool>,
}

impl TrashBackend for FakeTrash {
    fn probe(&self, _path: &Path) -> TrashSupport {
        if self.fail_probe.load(Ordering::SeqCst) {
            return TrashSupport::Infeasible {
                reason: "not supported".to_owned(),
            };
        }
        TrashSupport::Feasible {
            same_filesystem: self.same_filesystem.load(Ordering::SeqCst),
        }
    }

    fn trash(&self, path: &Path) -> io::Result<()> {
        if self.fail_trash.load(Ordering::SeqCst) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        self.trashed.lock().unwrap().push(path.to_path_buf());
        Ok(())
    }
}

/// A remover that records calls, optionally blocking the first one.
#[derive(Clone, Default)]
struct FakeRemover {
    removed: Arc<Mutex<Vec<PathBuf>>>,
    gate: Option<Arc<Gate>>,
}

#[derive(Default)]
struct Gate {
    started: AtomicBool,
    release: AtomicBool,
}

impl Remover for FakeRemover {
    fn remove(
        &self,
        _allowed_root: &Path,
        path: &Path,
        _expected: &ExpectedIdentity,
    ) -> Result<(), RemoveError> {
        if let Some(gate) = &self.gate {
            gate.started.store(true, Ordering::SeqCst);
            while !gate.release.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        self.removed.lock().unwrap().push(path.to_path_buf());
        Ok(())
    }
}

/// The parts a test inspects after driving the app.
#[derive(Clone)]
struct Services {
    metadata: FakeMetadata,
    trash: FakeTrash,
    remover: FakeRemover,
}

fn app(trash: bool, remover: FakeRemover) -> (App, Services) {
    let metadata = FakeMetadata::default();
    let trash_backend = FakeTrash::default();
    let mut platform = Platform::new(Box::new(FakeBackend { fs: fixture() }))
        .with_metadata(Box::new(metadata.clone()))
        .with_remover(Arc::new(remover.clone()))
        .with_cleanup_enabled(true)
        .with_managed_regions(ManagedRegions::from_iter([ManagedRegion::new(
            "/managed",
            "Nix",
            "use nix-collect-garbage",
            Vec::new(),
        )]));
    if trash {
        platform = platform.with_trash(Arc::new(trash_backend.clone()));
    }
    let services = Services {
        metadata,
        trash: trash_backend,
        remover,
    };
    (App::new(platform, Arc::new(|| {})), services)
}

fn setup(trash: bool) -> (App, Services) {
    let (mut app, services) = app(trash, FakeRemover::default());
    scan(&mut app);
    let snapshot = app.state().snapshot.as_ref().unwrap().clone();
    services
        .metadata
        .fill(&snapshot, &[&["a"], &["b"], &["managed"]]);
    (app, services)
}

fn absolute(app: &App, parts: &[&str]) -> PathBuf {
    let snapshot = app.state().snapshot.as_deref().unwrap();
    let id = snapshot.resolve(&path(parts)).unwrap();
    snapshot.path(id).unwrap()
}

#[test]
fn managed_and_unresolved_paths_cannot_be_marked() {
    // covers: CLEAN-010, CLEAN-043
    let (mut app, _services) = setup(true);

    app.handle(Command::Mark(path(&["a"])));
    assert!(app.is_marked(&path(&["a"])));

    app.handle(Command::Mark(path(&["managed"])));
    assert!(!app.is_marked(&path(&["managed"])));
    let notice = app.state().messages.last().unwrap();
    assert_eq!(notice.msg, Msg::CannotMark);
    assert!(
        notice.detail.as_deref().unwrap().contains("Nix"),
        "the notice names the owner: {:?}",
        notice.detail
    );

    app.handle(Command::Mark(path(&["missing"])));
    assert!(!app.is_marked(&path(&["missing"])));
    assert_eq!(
        app.state().messages.last().unwrap().msg,
        Msg::MarkUnresolved
    );

    app.handle(Command::Unmark(path(&["a"])));
    assert!(!app.is_marked(&path(&["a"])));
}

#[test]
fn review_lists_both_methods_filesystems_and_warnings() {
    // covers: CLEAN-011, CLEAN-031
    let (mut app, services) = setup(true);
    services.trash.same_filesystem.store(true, Ordering::SeqCst);
    app.handle(Command::Mark(path(&["a"])));
    app.handle(Command::Mark(path(&["b"])));
    app.handle(Command::OpenReview);

    let review = app.review().expect("review opens");
    let trash = review.trash.as_ref().expect("trash backend is available");
    assert_eq!(trash.items.len(), 2);
    assert_eq!(review.permanent.items.len(), 2);
    assert_eq!(review.method, Method::Trash);
    assert_eq!(review.filesystems.len(), 2);
    for filesystem in &review.filesystems {
        let filesystem = filesystem.as_ref().expect("every item has a filesystem");
        assert_eq!(filesystem.mount_point, PathBuf::from("/"));
    }
    assert!(
        trash
            .items
            .iter()
            .all(|item| item.warnings.contains(&Warning::TrashFreesNothing)),
        "same-filesystem trash carries the CLEAN-031 caveat"
    );
    assert!(
        text::en(Msg::MoveToTrash).contains("Trash"),
        "the method has a user-facing label"
    );
}

#[test]
fn opening_review_without_marks_is_refused() {
    // covers: CLEAN-011
    let (mut app, _services) = setup(true);
    app.handle(Command::OpenReview);
    assert!(app.review().is_none());
    assert_eq!(app.state().messages.last().unwrap().msg, Msg::NoMarks);
}

#[test]
fn confirm_trash_executes_only_the_trash_plan_and_removes_done_marks() {
    // covers: CLEAN-002, CLEAN-030, CLEAN-031, CLEAN-050
    let (mut app, services) = setup(true);
    services.trash.same_filesystem.store(true, Ordering::SeqCst);
    app.handle(Command::Mark(path(&["a"])));
    app.handle(Command::Mark(path(&["b"])));
    app.handle(Command::OpenReview);
    app.handle(Command::ConfirmTrash);

    wait_for(&mut app, |state| {
        state
            .review
            .as_ref()
            .is_some_and(|review| review.report.is_some())
    });

    let report = app.review().unwrap().report.as_ref().unwrap();
    assert_eq!(report.items.len(), 2);
    assert!(
        report
            .items
            .iter()
            .all(|item| matches!(item.outcome, Outcome::Done)),
        "both items are trashed: {:?}",
        report.items
    );
    assert!(!report.cancelled);
    assert_eq!(services.trash.trashed.lock().unwrap().len(), 2);
    assert!(
        services.remover.removed.lock().unwrap().is_empty(),
        "trash never falls back to permanent deletion"
    );
    assert!(app.marks().is_empty(), "done marks are removed");
    assert_eq!(
        app.state().messages.last().unwrap().msg,
        Msg::CleanupComplete
    );
}

#[test]
fn permanent_deletion_lists_the_paths_before_the_second_confirmation() {
    // covers: CLEAN-032
    let (mut app, services) = setup(true);
    app.handle(Command::Mark(path(&["a"])));
    app.handle(Command::OpenReview);
    let expected = absolute(&app, &["a"]);

    app.handle(Command::ConfirmPermanent);
    let review = app.review().expect("review stays open for confirmation");
    assert_eq!(review.confirming.len(), 1);
    assert_eq!(review.confirming[0], expected);
    assert!(
        services.remover.removed.lock().unwrap().is_empty(),
        "the first confirmation only lists the paths"
    );

    app.handle(Command::CancelReview);
    let review = app
        .review()
        .expect("cancelling the confirmation keeps the screen");
    assert_eq!(review.confirming.len(), 0);
    assert!(services.remover.removed.lock().unwrap().is_empty());

    app.handle(Command::ConfirmPermanent);
    app.handle(Command::ConfirmPermanent);
    wait_for(&mut app, |state| {
        state
            .review
            .as_ref()
            .is_some_and(|review| review.report.is_some())
    });

    assert_eq!(*services.remover.removed.lock().unwrap(), [expected]);
    assert!(
        services.trash.trashed.lock().unwrap().is_empty(),
        "permanent deletion does not use the trash backend"
    );
    assert!(app.marks().is_empty());
}

#[test]
fn cancelling_a_running_cleanup_keeps_the_report_for_the_remaining_items() {
    // covers: CLEAN-011, REL-002
    let gate = Arc::new(Gate::default());
    let remover = FakeRemover {
        gate: Some(Arc::clone(&gate)),
        ..FakeRemover::default()
    };
    let (mut app, services) = app(true, remover);
    scan(&mut app);
    let snapshot = app.state().snapshot.as_ref().unwrap().clone();
    services
        .metadata
        .fill(&snapshot, &[&["a"], &["b"], &["managed"]]);
    // The fixture has `/a` first in preorder and `/b` second.
    app.handle(Command::Mark(path(&["a"])));
    app.handle(Command::Mark(path(&["b"])));
    app.handle(Command::OpenReview);
    app.handle(Command::ConfirmPermanent);
    app.handle(Command::ConfirmPermanent);

    let deadline = Instant::now() + Duration::from_secs(10);
    while !gate.started.load(Ordering::SeqCst) {
        app.poll();
        assert!(Instant::now() < deadline, "cleanup did not start");
        std::thread::sleep(Duration::from_millis(1));
    }
    app.handle(Command::CancelReview);
    gate.release.store(true, Ordering::SeqCst);

    wait_for(&mut app, |state| {
        state
            .review
            .as_ref()
            .is_some_and(|review| review.report.is_some())
    });
    let report = app.review().unwrap().report.as_ref().unwrap();
    assert!(report.cancelled);
    let done = report
        .items
        .iter()
        .filter(|item| matches!(item.outcome, Outcome::Done))
        .count();
    let cancelled = report
        .items
        .iter()
        .find(|item| matches!(item.outcome, Outcome::Skipped(SkipReason::Cancelled)))
        .expect("the second item is reported as cancelled");
    assert_eq!(done, 1);
    assert_eq!(
        app.marks().len(),
        1,
        "the cancelled item stays marked; report={:?} marks={:?}",
        report,
        app.marks()
    );
    let remaining = cancelled
        .node
        .and_then(|node| snapshot.node_path(node))
        .expect("the cancelled item has a node");
    assert!(
        app.is_marked(&remaining),
        "the cancelled item stays marked; report={report:?} marks={:?}",
        app.marks()
    );
}

#[test]
fn marks_are_frozen_while_a_cleanup_runs() {
    // covers: CLEAN-011, CLEAN-030
    let gate = Arc::new(Gate::default());
    let remover = FakeRemover {
        gate: Some(Arc::clone(&gate)),
        ..FakeRemover::default()
    };
    let (mut app, services) = app(true, remover);
    scan(&mut app);
    let snapshot = app.state().snapshot.as_ref().unwrap().clone();
    services
        .metadata
        .fill(&snapshot, &[&["a"], &["b"], &["managed"]]);
    app.handle(Command::Mark(path(&["a"])));
    app.handle(Command::OpenReview);
    app.handle(Command::ConfirmPermanent);
    app.handle(Command::ConfirmPermanent);

    let deadline = Instant::now() + Duration::from_secs(10);
    while !gate.started.load(Ordering::SeqCst) {
        app.poll();
        assert!(Instant::now() < deadline, "cleanup did not start");
        std::thread::sleep(Duration::from_millis(1));
    }

    app.handle(Command::Mark(path(&["b"])));
    assert!(!app.is_marked(&path(&["b"])));
    assert_eq!(
        app.state().messages.last().unwrap().msg,
        Msg::CleanupRunning
    );
    app.handle(Command::Unmark(path(&["a"])));
    assert!(
        app.is_marked(&path(&["a"])),
        "a mark in the running plan cannot be removed"
    );
    assert_eq!(
        app.state().messages.last().unwrap().msg,
        Msg::CleanupRunning
    );

    gate.release.store(true, Ordering::SeqCst);
    wait_for(&mut app, |state| {
        state
            .review
            .as_ref()
            .is_some_and(|review| review.report.is_some())
    });
    assert!(app.marks().is_empty());
}

#[test]
fn starting_a_scan_closes_a_stale_review() {
    // covers: CLEAN-011
    let (mut app, _services) = setup(true);
    app.handle(Command::Mark(path(&["a"])));
    app.handle(Command::OpenReview);
    assert!(app.review().is_some());

    app.handle(Command::StartScan);
    assert!(app.review().is_none(), "a new scan invalidates the plans");
    assert!(
        app.is_marked(&path(&["a"])),
        "the mark survives and can be reviewed again"
    );
    wait_for(&mut app, |state| {
        state.snapshot.is_some() && state.scan == ScanStatus::Idle
    });
}

#[test]
fn a_failed_trash_never_becomes_permanent_deletion() {
    // covers: CLEAN-030
    let (mut app, services) = setup(true);
    services.trash.fail_trash.store(true, Ordering::SeqCst);
    app.handle(Command::Mark(path(&["a"])));
    app.handle(Command::OpenReview);
    app.handle(Command::ConfirmTrash);

    wait_for(&mut app, |state| {
        state
            .review
            .as_ref()
            .is_some_and(|review| review.report.is_some())
    });

    let report = app.review().unwrap().report.as_ref().unwrap();
    assert!(matches!(report.items[0].outcome, Outcome::Failed(_)));
    assert!(
        services.remover.removed.lock().unwrap().is_empty(),
        "a trash failure is reported, never retried as permanent deletion"
    );
    assert!(app.is_marked(&path(&["a"])));
}

#[test]
fn cleanup_is_unreachable_when_the_platform_disables_it() {
    // covers: PLAT-004
    let mut platform = Platform::new(Box::new(FakeBackend { fs: fixture() }));
    platform = platform.with_cleanup_enabled(false);
    let mut app = App::new(platform, Arc::new(|| {}));
    scan(&mut app);

    assert!(!app.cleanup_available());
    assert!(!app.trash_available());
    app.handle(Command::Mark(path(&["a"])));
    assert!(app.marks().is_empty());
    assert_eq!(
        app.state().messages.last().unwrap().msg,
        Msg::CleanupUnavailable
    );
    app.handle(Command::OpenReview);
    assert!(app.review().is_none());
    assert_eq!(
        app.state().messages.last().unwrap().msg,
        Msg::CleanupUnavailable
    );
}
