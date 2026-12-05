//! Search and minimum-size filter tests (testing.md §5, T4.5).
//!
//! Covers: FIND-001, FIND-002, FIND-003.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use disk_app::{App, AppState, Command, HiddenFilter, Platform, ScanBackend, SearchTarget};
use disk_core::snapshot::{NodeId, NodeKind, NodePath};
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

fn first_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a");
    builder.file("/a/alpha", 1000, Some(1000));
    builder.file("/a/other", 100, Some(100));
    builder.build().unwrap()
}

fn second_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a");
    builder.file("/a/beta", 2000, Some(2000));
    builder.build().unwrap()
}

fn filter_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a");
    builder.dir("/a/sub");
    builder.file("/a/report.TXT", 3000, Some(3000));
    builder.mtime("/a/report.TXT", Some(1000));
    builder.file("/a/notes.txt", 500, Some(500));
    builder.mtime("/a/notes.txt", Some(2000));
    builder.file("/a/.hidden.txt", 200, Some(200));
    builder.mtime("/a/.hidden.txt", None);
    builder.symlink("/a/link", "report.TXT", true);
    builder.mtime("/a/link", Some(1000));
    builder.build().unwrap()
}

/// Returns the next filesystem on each scan, so a snapshot replacement can be
/// observed without touching the real filesystem.
struct SwitchingBackend {
    filesystems: Mutex<Vec<Arc<FakeFs>>>,
    calls: AtomicUsize,
}

impl ScanBackend for SwitchingBackend {
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        let fs = {
            let filesystems = self.filesystems.lock().unwrap();
            let index = self
                .calls
                .fetch_add(1, Ordering::SeqCst)
                .min(filesystems.len() - 1);
            Arc::clone(&filesystems[index])
        };
        let mounts = fs.mounts().to_vec();
        disk_scan::scan(fs.as_ref(), &mounts, config, cancel, on_event)
    }
}

fn app_with(filesystems: Vec<FakeFs>) -> App {
    App::new(
        Platform::new(Box::new(SwitchingBackend {
            filesystems: Mutex::new(filesystems.into_iter().map(Arc::new).collect()),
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
    wait_for(app, |state| state.snapshot.is_some());
}

fn id(app: &App, parts: &[&str]) -> NodeId {
    let path = NodePath::from_components(parts.iter().map(std::ffi::OsString::from));
    app.state()
        .snapshot
        .as_ref()
        .unwrap()
        .resolve(&path)
        .unwrap()
}

#[test]
fn name_search_marks_matches_and_their_ancestors() {
    // covers: FIND-001, FIND-003
    let mut app = app_with(vec![first_fs()]);
    scan(&mut app);
    let alpha = id(&app, &["a", "alpha"]);
    let other = id(&app, &["a", "other"]);
    let a = id(&app, &["a"]);

    app.handle(Command::SetSearch("ALPHA".to_owned()));
    let search = &app.state().search;
    assert!(search.is_active());
    assert!(search.is_match(alpha), "case-insensitive by default");
    assert!(!search.is_match(other));
    assert!(search.is_ancestor_of_match(a));
    assert!(search.is_ancestor_of_match(NodeId::ROOT));
    assert!(!search.is_ancestor_of_match(alpha));

    app.handle(Command::SetSearch(String::new()));
    assert!(!app.state().search.is_active());
    assert!(!app.state().search.is_match(alpha));
}

#[test]
fn minimum_size_filters_by_subtree_total() {
    // covers: FIND-002
    let mut app = app_with(vec![first_fs()]);
    scan(&mut app);
    let alpha = id(&app, &["a", "alpha"]);
    let other = id(&app, &["a", "other"]);

    app.handle(Command::SetMinSize(Some(500)));
    let search = &app.state().search;
    assert!(search.is_match(alpha));
    assert!(!search.is_match(other));
    assert!(
        search.is_match(NodeId::ROOT),
        "the root total includes alpha"
    );

    // A name and a size condition are a conjunction.
    app.handle(Command::SetSearch("alpha".to_owned()));
    assert!(app.state().search.is_match(alpha));
    app.handle(Command::SetMinSize(Some(2000)));
    assert!(!app.state().search.is_match(alpha));

    app.handle(Command::SetSearch(String::new()));
    app.handle(Command::SetMinSize(None));
    assert!(!app.state().search.is_active());
}

#[test]
fn matches_are_recomputed_when_the_snapshot_is_replaced() {
    // covers: FIND-003
    let mut app = app_with(vec![first_fs(), second_fs()]);
    scan(&mut app);
    app.handle(Command::SetSearch("alpha".to_owned()));
    assert!(app.state().search.is_active());
    assert_eq!(app.state().search.matches.as_ref().unwrap().len(), 1);

    let generation = app.state().layout_generation;
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| state.layout_generation > generation);

    // The text is still "alpha", but the new snapshot only contains "beta".
    let search = &app.state().search;
    assert!(search.is_active());
    assert!(search.matches.as_ref().unwrap().is_empty());

    app.handle(Command::SetSearch("beta".to_owned()));
    let beta = id(&app, &["a", "beta"]);
    assert!(app.state().search.is_match(beta));
}

#[test]
fn searching_does_not_mutate_the_snapshot() {
    // covers: FIND-003
    let mut app = app_with(vec![first_fs()]);
    scan(&mut app);
    let before: Vec<_> = {
        let snapshot = app.state().snapshot.as_ref().unwrap();
        snapshot.nodes().map(|(id, node)| (id, *node)).collect()
    };

    app.handle(Command::SetSearch("alpha".to_owned()));
    app.handle(Command::SetMinSize(Some(1)));
    app.handle(Command::SetSearch("other".to_owned()));
    app.handle(Command::SetMinSize(None));

    let after: Vec<_> = {
        let snapshot = app.state().snapshot.as_ref().unwrap();
        snapshot.nodes().map(|(id, node)| (id, *node)).collect()
    };
    assert_eq!(before, after);
}

#[test]
fn path_and_extension_search_follow_the_selected_target() {
    // covers: FIND-001, FIND-003
    let mut app = app_with(vec![filter_fs()]);
    scan(&mut app);
    let report = id(&app, &["a", "report.TXT"]);
    let notes = id(&app, &["a", "notes.txt"]);

    // The default target is still the name.
    app.handle(Command::SetSearchTarget(SearchTarget::Name));
    app.handle(Command::SetSearch("report".to_owned()));
    assert!(app.state().search.is_match(report));
    assert!(!app.state().search.is_match(notes));

    app.handle(Command::SetSearchTarget(SearchTarget::Path));
    app.handle(Command::SetSearch("A/REPORT".to_owned()));
    assert!(app.state().search.is_match(report));
    assert!(!app.state().search.is_match(notes));

    app.handle(Command::SetSearchTarget(SearchTarget::Extension));
    app.handle(Command::SetSearch("TXT".to_owned()));
    assert!(app.state().search.is_match(report));
    assert!(app.state().search.is_match(notes));

    app.handle(Command::SetSearch(String::new()));
    assert!(!app.state().search.is_active());
}

#[test]
fn full_filters_update_matches_without_mutating_the_snapshot() {
    // covers: FIND-002, FIND-003
    let mut app = app_with(vec![filter_fs()]);
    scan(&mut app);
    let report = id(&app, &["a", "report.TXT"]);
    let notes = id(&app, &["a", "notes.txt"]);
    let hidden = id(&app, &["a", ".hidden.txt"]);
    let link = id(&app, &["a", "link"]);
    let before: Vec<_> = {
        let snapshot = app.state().snapshot.as_ref().unwrap();
        snapshot.nodes().map(|(id, node)| (id, *node)).collect()
    };

    app.handle(Command::SetMaxSize(Some(1000)));
    let search = &app.state().search;
    assert!(!search.is_match(report));
    assert!(search.is_match(notes));
    assert!(search.is_match(hidden));

    app.handle(Command::SetMaxSize(None));
    app.handle(Command::SetExtensionFilter(Some(".TXT".to_owned())));
    let search = &app.state().search;
    assert!(search.is_match(report));
    assert!(search.is_match(notes));
    assert!(search.is_match(hidden));
    assert!(!search.is_match(link));

    app.handle(Command::SetExtensionFilter(Some("rs".to_owned())));
    assert!(app.state().search.matches.as_ref().unwrap().is_empty());
    app.handle(Command::SetExtensionFilter(None));

    app.handle(Command::SetKind(Some(NodeKind::Symlink)));
    assert!(app.state().search.is_match(link));
    assert!(!app.state().search.is_match(report));
    app.handle(Command::SetKind(None));

    app.handle(Command::SetHiddenFilter(HiddenFilter::Hidden));
    assert!(app.state().search.is_match(hidden));
    assert!(!app.state().search.is_match(report));
    app.handle(Command::SetHiddenFilter(HiddenFilter::Any));

    let cutoff = SystemTime::UNIX_EPOCH + Duration::from_mins(25);
    app.handle(Command::SetMtimeAfter(Some(cutoff)));
    let search = &app.state().search;
    assert!(search.is_match(notes));
    assert!(!search.is_match(report), "mtime 1000 < 1500");
    assert!(!search.is_match(hidden), "unknown mtime is excluded");
    app.handle(Command::SetMtimeAfter(None));
    assert!(!app.state().search.is_active());

    let after: Vec<_> = {
        let snapshot = app.state().snapshot.as_ref().unwrap();
        snapshot.nodes().map(|(id, node)| (id, *node)).collect()
    };
    assert_eq!(before, after, "filters never mutate the snapshot");
}

#[test]
fn size_bounds_stay_ordered_in_both_directions() {
    // covers: FIND-002
    let mut app = app_with(vec![first_fs()]);
    scan(&mut app);

    app.handle(Command::SetMaxSize(Some(1000)));
    app.handle(Command::SetMinSize(Some(2000)));
    assert_eq!(app.state().filter.min_size, Some(2000));
    assert_eq!(
        app.state().filter.max_size,
        Some(2000),
        "raising the minimum pushes the maximum up"
    );

    app.handle(Command::SetMaxSize(Some(500)));
    assert_eq!(
        app.state().filter.min_size,
        Some(500),
        "lowering the maximum pulls the minimum down"
    );
    assert_eq!(app.state().filter.max_size, Some(500));

    app.handle(Command::SetMinSize(None));
    assert_eq!(app.state().filter.min_size, None);
    assert_eq!(
        app.state().filter.max_size,
        Some(500),
        "an unset minimum does not constrain the maximum"
    );
}

#[test]
fn clear_filters_resets_every_filter_but_keeps_the_search_text() {
    // covers: FIND-002
    let mut app = app_with(vec![filter_fs()]);
    scan(&mut app);
    app.handle(Command::SetSearch("report".to_owned()));
    app.handle(Command::SetMinSize(Some(100)));
    app.handle(Command::SetMaxSize(Some(5000)));
    app.handle(Command::SetExtensionFilter(Some("txt".to_owned())));
    app.handle(Command::SetKind(Some(NodeKind::File)));
    app.handle(Command::SetHiddenFilter(HiddenFilter::Hidden));
    let cutoff = SystemTime::UNIX_EPOCH + Duration::from_mins(25);
    app.handle(Command::SetMtimeAfter(Some(cutoff)));

    app.handle(Command::ClearFilters);

    assert_eq!(app.state().filter, disk_app::Filter::default());
    assert_eq!(app.state().search.text, "report");
    assert!(
        app.state().search.is_active(),
        "the search text survives clearing the filters"
    );
}

#[test]
fn mtime_bounds_stay_ordered_in_both_directions() {
    // covers: FIND-002
    let mut app = app_with(vec![first_fs()]);
    scan(&mut app);

    let early = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
    let late = SystemTime::UNIX_EPOCH + Duration::from_secs(2000);

    app.handle(Command::SetMtimeBefore(Some(early)));
    app.handle(Command::SetMtimeAfter(Some(late)));
    assert_eq!(app.state().filter.mtime_after, Some(late));
    assert_eq!(
        app.state().filter.mtime_before,
        Some(late),
        "raising the lower bound pushes the upper bound up"
    );

    app.handle(Command::SetMtimeBefore(Some(early)));
    assert_eq!(
        app.state().filter.mtime_after,
        Some(early),
        "lowering the upper bound pulls the lower bound down"
    );
    assert_eq!(app.state().filter.mtime_before, Some(early));

    app.handle(Command::SetMtimeAfter(None));
    app.handle(Command::SetMtimeBefore(None));
    assert_eq!(app.state().filter.mtime_after, None);
    assert_eq!(app.state().filter.mtime_before, None);
}
