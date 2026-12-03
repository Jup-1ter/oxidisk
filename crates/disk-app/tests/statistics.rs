//! Extension and category statistics tests (testing.md §5, T6.2).
//!
//! Covers: STAT-002, MAP-008.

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

use disk_app::{
    App, AppState, Category, Command, Extensions, Platform, ScanBackend, ScanStatus, SelectMode,
    Stats,
};
use disk_core::ports::MountInfo;
use disk_core::snapshot::NodePath;
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

fn first_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a");
    builder.file("/a/alpha.RS", 1000, Some(1000));
    builder.file("/a/photo.JPG", 500, Some(500));
    builder.file("/a/other.txt", 100, Some(100));
    builder.dir("/b");
    builder.file("/b/big.tar.gz", 2000, Some(2000));
    builder.file("/top", 5000, Some(5000));
    builder.build().unwrap()
}

fn second_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/c");
    builder.file("/c/new.rs", 7000, Some(7000));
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

// covers: STAT-002
#[test]
fn statistics_are_cached_and_recomputed_on_snapshot_replacement() {
    let mut app = app_with(vec![first_fs(), second_fs()]);
    scan(&mut app);

    let extensions = app.extensions().clone();
    assert_eq!(
        extensions
            .entries
            .iter()
            .map(|entry| entry.extension.as_ref())
            .collect::<Vec<_>>(),
        [
            b"gz".as_slice(),
            b"rs".as_slice(),
            b"jpg".as_slice(),
            b"txt".as_slice()
        ],
        "allocated descending, then extension bytes"
    );
    assert_eq!(
        extensions.total,
        Stats {
            count: 5,
            allocated: 8600,
            apparent: 8600
        },
        "the extension-less file still counts in the total"
    );
    let categories = app.category_stats().clone();
    assert_eq!(
        categories
            .entries
            .iter()
            .map(|entry| entry.category)
            .collect::<Vec<_>>(),
        [
            Category::Archives,
            Category::Images,
            Category::Documents,
            Category::Source,
            Category::Other
        ]
    );
    assert_eq!(categories.entries[0].stats.allocated, 2000);

    // Selection and view navigation must not touch the cached statistics.
    let file = extensions.entries[0].file;
    app.handle(Command::SelectId(file, SelectMode::Replace));
    let a = app
        .state()
        .snapshot
        .as_ref()
        .unwrap()
        .resolve(&path(&["a"]))
        .unwrap();
    app.handle(Command::ZoomTo(a));
    assert_eq!(app.extensions(), &extensions);
    assert_eq!(app.category_stats(), &categories);

    let generation = app.state().layout_generation;
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| {
        state.scan == ScanStatus::Idle && state.layout_generation > generation
    });

    let replaced = app.extensions();
    assert_eq!(
        replaced
            .entries
            .iter()
            .map(|entry| entry.extension.as_ref())
            .collect::<Vec<_>>(),
        [b"rs".as_slice()],
        "the old snapshot's extensions are gone"
    );
    assert_eq!(replaced.total.count, 2);
    assert_eq!(replaced.total.allocated, 7010);
    assert_eq!(app.category_stats().entries[0].category, Category::Source);
    assert_eq!(app.category_stats().entries[0].stats.allocated, 7000);
}

// covers: STAT-002, MAP-008
#[test]
fn setting_a_category_recomputes_only_the_category_statistics() {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/d");
    builder.file("/d/x.foo", 1000, Some(1000));
    builder.file("/d/y.foo", 500, Some(500));
    builder.file("/d/main.rs", 200, Some(200));
    let mut app = app_with(vec![builder.build().unwrap()]);
    scan(&mut app);

    let extensions: Extensions = app.extensions().clone();
    assert_eq!(
        app.category_stats()
            .entries
            .iter()
            .map(|entry| (entry.category, entry.stats.allocated))
            .collect::<Vec<_>>(),
        [(Category::Source, 200), (Category::Other, 1500)]
    );

    assert!(app.set_category(".FOO", Category::Cache));
    let categories = app.category_stats();
    assert_eq!(
        categories
            .entries
            .iter()
            .map(|entry| (entry.category, entry.stats.allocated, entry.stats.count))
            .collect::<Vec<_>>(),
        [(Category::Source, 200, 1), (Category::Cache, 1500, 2),]
    );
    assert_eq!(
        categories.entries[1].stats.apparent, 1500,
        "apparent bytes follow the files"
    );
    assert_eq!(
        app.extensions(),
        &extensions,
        "the extension table does not depend on the category table"
    );
}
