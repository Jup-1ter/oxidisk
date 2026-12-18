//! Marks across rescans (CLEAN-010, CLEAN-012).
//!
//! A mark must never silently act on another entry than the one the user
//! marked: every new snapshot reconciles the marks against what was marked.

#![expect(clippy::unwrap_used, reason = "test fixtures unwrap known-good values")]

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use disk_app::text::Msg;
use disk_app::{App, AppState, Command, Platform, ScanBackend, ScanStatus};
use disk_core::snapshot::NodePath;
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};
use tempfile::TempDir;

/// Scans `fses[phase]`; blocks while `blocked` is set.
struct Backend {
    fses: Vec<FakeFs>,
    phase: Arc<AtomicUsize>,
    blocked: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
}

impl ScanBackend for Backend {
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        self.started.store(true, Ordering::SeqCst);
        while self.blocked.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let fs = &self.fses[self.phase.load(Ordering::SeqCst)];
        let mounts = fs.mounts().to_vec();
        disk_scan::scan(fs, &mounts, config, cancel, on_event)
    }
}

struct Rig {
    app: App,
    phase: Arc<AtomicUsize>,
    blocked: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
}

fn rig(fses: Vec<FakeFs>) -> Rig {
    let phase = Arc::new(AtomicUsize::new(0));
    let blocked = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicBool::new(false));
    let backend = Backend {
        fses,
        phase: Arc::clone(&phase),
        blocked: Arc::clone(&blocked),
        started: Arc::clone(&started),
    };
    let platform = Platform::new(Box::new(backend)).with_cleanup_enabled(true);
    let mut rig = Rig {
        app: App::new(platform, Arc::new(|| {})),
        phase,
        blocked,
        started,
    };
    rig.scan("/");
    rig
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
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(1));
    }
}

impl Rig {
    fn scan(&mut self, root: &str) {
        let before = self.app.state().messages.len();
        self.app.handle(Command::ChooseRoot(PathBuf::from(root)));
        self.app.handle(Command::StartScan);
        wait_for(&mut self.app, |state| {
            state.scan == ScanStatus::Idle
                && state.messages.len() > before
                && state.messages.iter().any(|n| n.msg == Msg::ScanComplete)
        });
    }

    /// Switches to scan `phase`, rescans `root` and returns the new notices.
    fn rescan(&mut self, phase: usize, root: &str) -> Vec<(Msg, Option<String>)> {
        self.phase.store(phase, Ordering::SeqCst);
        let before = self.app.state().messages.len();
        self.app.handle(Command::ChooseRoot(PathBuf::from(root)));
        self.app.handle(Command::StartScan);
        wait_for(&mut self.app, |state| {
            state.scan == ScanStatus::Idle && state.messages.len() > before
        });
        self.app.state().messages[before..]
            .iter()
            .map(|n| (n.msg, n.detail.clone()))
            .collect()
    }

    fn mark(&mut self, parts: &[&str]) {
        self.app.handle(Command::Mark(path(parts)));
        assert!(self.app.is_marked(&path(parts)), "{parts:?} must be marked");
    }
}

fn reconciled(notices: &[(Msg, Option<String>)]) -> Option<&str> {
    notices
        .iter()
        .find(|(msg, _)| *msg == Msg::MarksReconciled)
        .and_then(|(_, detail)| detail.as_deref())
}

fn tree(extra_first: bool, a_size: u64, b_size: u64, drop_a: bool) -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    if extra_first {
        // Shifts the inode numbers of everything created after it.
        builder.dir("/zzz");
    }
    // A dropped /a is replaced by /c so that /b keeps its inode numbers.
    let a = if drop_a { "/c" } else { "/a" };
    builder.dir(a).file(format!("{a}/f"), a_size, Some(a_size));
    builder.mtime(format!("{a}/f"), Some(1_000));
    builder.dir("/b").file("/b/f", b_size, Some(b_size));
    builder.mtime("/b/f", Some(2_000));
    builder.build().unwrap()
}

#[test]
fn unchanged_marks_survive_a_rescan_without_a_notice() {
    // covers: CLEAN-012
    let mut rig = rig(vec![
        tree(false, 1000, 2000, false),
        tree(false, 1000, 2000, false),
    ]);
    rig.mark(&["a"]);
    rig.mark(&["b", "f"]);
    let notices = rig.rescan(1, "/");
    assert!(rig.app.is_marked(&path(&["a"])));
    assert!(rig.app.is_marked(&path(&["b", "f"])));
    assert_eq!(reconciled(&notices), None);
}

#[test]
fn a_mark_whose_path_vanished_is_removed_and_reported() {
    // covers: CLEAN-012
    let mut rig = rig(vec![
        tree(false, 1000, 2000, false),
        tree(false, 1000, 2000, true),
    ]);
    rig.mark(&["a"]);
    rig.mark(&["b"]);
    let notices = rig.rescan(1, "/");
    assert!(!rig.app.is_marked(&path(&["a"])));
    assert!(rig.app.is_marked(&path(&["b"])));
    assert_eq!(
        reconciled(&notices),
        Some("Kept 1 mark, removed 1 (1 no longer exist)")
    );
}

#[test]
fn a_directory_replaced_by_another_one_loses_its_mark() {
    // covers: CLEAN-012
    // Same path, different directory identity (the inode numbers shift).
    let mut rig = rig(vec![
        tree(false, 1000, 2000, false),
        tree(true, 1000, 2000, false),
    ]);
    rig.mark(&["a"]);
    let notices = rig.rescan(1, "/");
    assert!(
        rig.app
            .state()
            .snapshot
            .as_ref()
            .unwrap()
            .resolve(&path(&["a"]))
            .is_some()
    );
    assert!(
        !rig.app.is_marked(&path(&["a"])),
        "another entry lies at the path now"
    );
    assert_eq!(
        reconciled(&notices),
        Some("Kept 0 marks, removed 1 (1 replaced by another entry)")
    );
}

#[test]
fn a_file_changed_after_marking_loses_its_mark_but_an_equal_one_keeps_it() {
    // covers: CLEAN-012
    let mut rig = rig(vec![
        tree(false, 1000, 2000, false),
        tree(false, 1000, 2001, false),
    ]);
    rig.mark(&["a", "f"]);
    rig.mark(&["b", "f"]);
    let notices = rig.rescan(1, "/");
    assert!(rig.app.is_marked(&path(&["a", "f"])), "same size and mtime");
    assert!(!rig.app.is_marked(&path(&["b", "f"])), "size differs");
    assert_eq!(
        reconciled(&notices),
        Some("Kept 1 mark, removed 1 (1 replaced by another entry)")
    );
}

#[test]
fn a_directory_that_changed_in_size_keeps_its_mark_and_says_so() {
    // covers: CLEAN-012
    let mut rig = rig(vec![
        tree(false, 1000, 2000, false),
        tree(false, 5000, 2000, false),
    ]);
    rig.mark(&["a"]);
    let notices = rig.rescan(1, "/");
    assert!(rig.app.is_marked(&path(&["a"])));
    assert_eq!(
        reconciled(&notices),
        Some("Kept 1 mark, removed 0; 1 changed in size since marking")
    );
}

#[test]
fn a_new_root_keeps_only_the_marks_inside_it_and_rekeys_them() {
    // covers: CLEAN-012
    let mut rig = rig(vec![
        tree(false, 1000, 2000, false),
        tree(false, 1000, 2000, false),
    ]);
    rig.mark(&["a", "f"]);
    rig.mark(&["b", "f"]);
    let notices = rig.rescan(1, "/a");
    assert_eq!(rig.app.marks().len(), 1);
    assert!(
        rig.app.is_marked(&path(&["f"])),
        "the mark is relative to the new root now"
    );
    assert_eq!(
        reconciled(&notices),
        Some("Kept 1 mark, removed 1 (1 outside the new root)")
    );
}

#[test]
fn a_mark_never_moves_to_the_same_relative_path_under_another_root() {
    // covers: CLEAN-012
    let mut rig = rig(vec![
        tree(false, 1000, 2000, false),
        tree(false, 1000, 2000, false),
    ]);
    rig.mark(&["a"]);
    // `/b` also holds an `f`, but no `a`; the mark `a` must not reappear.
    let _ = rig.rescan(1, "/b");
    assert!(rig.app.marks().is_empty());
}

#[test]
fn a_mark_made_while_a_scan_runs_is_reconciled_with_the_result() {
    // covers: CLEAN-012
    let mut rig = rig(vec![
        tree(false, 1000, 2000, false),
        tree(false, 1000, 2000, true),
    ]);
    rig.phase.store(1, Ordering::SeqCst);
    rig.blocked.store(true, Ordering::SeqCst);
    rig.started.store(false, Ordering::SeqCst);
    rig.app.handle(Command::StartScan);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !rig.started.load(Ordering::SeqCst) {
        rig.app.poll();
        assert!(Instant::now() < deadline, "scan did not start");
        std::thread::sleep(Duration::from_millis(1));
    }

    rig.mark(&["a"]);
    rig.app.handle(Command::OpenReview);
    assert!(rig.app.review().is_none(), "no Review while rescanning");
    assert_eq!(
        rig.app.state().messages.last().unwrap().msg,
        Msg::CannotReview
    );

    rig.blocked.store(false, Ordering::SeqCst);
    wait_for(&mut rig.app, |state| state.scan == ScanStatus::Idle);
    assert!(
        !rig.app.is_marked(&path(&["a"])),
        "/a is gone in the new scan"
    );
}

#[test]
fn loading_a_snapshot_clears_the_marks() {
    // covers: CLEAN-012
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("saved.oxscn");
    let mut rig = rig(vec![tree(false, 1000, 2000, false)]);
    rig.app.handle(Command::SaveSnapshot(file.clone()));
    wait_for(&mut rig.app, |state| {
        state.messages.iter().any(|n| n.msg == Msg::SnapshotSaved)
    });
    rig.mark(&["a"]);

    rig.app.handle(Command::LoadSnapshot(file));
    wait_for(&mut rig.app, |state| {
        state.messages.iter().any(|n| n.msg == Msg::SnapshotLoaded)
    });
    assert!(rig.app.marks().is_empty());
    assert_eq!(
        rig.app
            .state()
            .messages
            .iter()
            .filter(|n| n.msg == Msg::MarksCleared)
            .count(),
        1
    );
}

fn select(rig: &mut Rig, parts: &[&[&str]]) {
    let snapshot = rig.app.state().snapshot.clone().unwrap();
    for (index, parts) in parts.iter().enumerate() {
        let id = snapshot.resolve(&path(parts)).unwrap();
        let mode = if index == 0 {
            disk_app::SelectMode::Replace
        } else {
            disk_app::SelectMode::Toggle
        };
        rig.app.handle(Command::SelectId(id, mode));
    }
}

#[test]
fn toggling_marks_the_whole_selection_and_then_unmarks_all_of_it() {
    // covers: CLEAN-010, CLEAN-013
    let mut rig = rig(vec![tree(false, 1000, 2000, false)]);
    select(&mut rig, &[&["a"], &["b", "f"]]);
    rig.app.handle(Command::ToggleMarkSelection);
    assert!(rig.app.is_marked(&path(&["a"])));
    assert!(rig.app.is_marked(&path(&["b", "f"])));

    rig.app.handle(Command::ToggleMarkSelection);
    assert!(rig.app.marks().is_empty(), "all marked: the toggle unmarks");
}

#[test]
fn toggling_a_partly_marked_selection_marks_the_rest() {
    // covers: CLEAN-010, CLEAN-013
    let mut rig = rig(vec![tree(false, 1000, 2000, false)]);
    rig.mark(&["a"]);
    select(&mut rig, &[&["a"], &["b"]]);
    rig.app.handle(Command::ToggleMarkSelection);
    assert!(rig.app.is_marked(&path(&["a"])));
    assert!(
        rig.app.is_marked(&path(&["b"])),
        "a mixed selection is marked"
    );
    assert_eq!(rig.app.marks().len(), 2);
}

#[test]
fn toggling_an_empty_selection_does_nothing() {
    // covers: CLEAN-010
    let mut rig = rig(vec![tree(false, 1000, 2000, false)]);
    rig.app.handle(Command::SelectId(
        rig.app
            .state()
            .snapshot
            .as_ref()
            .unwrap()
            .resolve(&path(&["a"]))
            .unwrap(),
        disk_app::SelectMode::Replace,
    ));
    rig.app.handle(Command::SelectId(
        rig.app
            .state()
            .snapshot
            .as_ref()
            .unwrap()
            .resolve(&path(&["a"]))
            .unwrap(),
        disk_app::SelectMode::Toggle,
    ));
    assert!(rig.app.state().selection.is_empty());
    rig.app.handle(Command::ToggleMarkSelection);
    assert!(rig.app.marks().is_empty());
}

#[test]
fn mark_many_and_unmark_many_work_on_several_paths_at_once() {
    // covers: CLEAN-010, CLEAN-013
    let mut rig = rig(vec![tree(false, 1000, 2000, false)]);
    rig.app.handle(Command::MarkMany(vec![
        path(&["a"]),
        path(&["b"]),
        path(&["b", "f"]),
    ]));
    assert_eq!(rig.app.marks().len(), 3);
    rig.app
        .handle(Command::UnmarkMany(vec![path(&["a"]), path(&["b", "f"])]));
    assert!(rig.app.is_marked(&path(&["b"])));
    assert_eq!(rig.app.marks().len(), 1);
}

#[test]
fn an_unmarkable_path_does_not_stop_the_others_and_is_reported_once() {
    // covers: CLEAN-010, CLEAN-043
    let mut rig = rig(vec![tree(false, 1000, 2000, false)]);
    let before = rig.app.state().messages.len();
    rig.app.handle(Command::MarkMany(vec![
        path(&["a"]),
        path(&["nothing"]),
        path(&["also", "nothing"]),
        path(&["b"]),
    ]));
    assert!(rig.app.is_marked(&path(&["a"])));
    assert!(rig.app.is_marked(&path(&["b"])));
    assert_eq!(rig.app.marks().len(), 2);
    let unresolved = rig.app.state().messages[before..]
        .iter()
        .filter(|notice| notice.msg == Msg::MarkUnresolved)
        .count();
    assert_eq!(unresolved, 1, "one notice for all unresolved paths");
}

#[test]
fn marking_many_rebuilds_an_open_review_once_with_all_of_them() {
    // covers: CLEAN-010, CLEAN-011
    let mut rig = rig(vec![tree(false, 1000, 2000, false)]);
    rig.mark(&["a"]);
    rig.app.handle(Command::OpenReview);
    assert!(rig.app.review().is_some());
    rig.app
        .handle(Command::MarkMany(vec![path(&["b"]), path(&["b", "f"])]));
    let review = rig.app.review().expect("review stays open");
    assert_eq!(
        review.permanent.items.len() + review.trash.as_ref().map_or(0, |plan| plan.items.len()),
        2,
        "a and b; b/f is covered by its marked ancestor"
    );
}
