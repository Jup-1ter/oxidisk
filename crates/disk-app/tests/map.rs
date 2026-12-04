//! Treemap adapter and cell style tests (testing.md §5, T4.4).
//!
//! Covers: MAP-001, MAP-002, MAP-008.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use disk_app::map::{
    AGE_UNKNOWN_COLOUR, DEPTH_COLOURS, OTHER_CELL_COLOUR, age_colour, depth_colour,
};
use disk_app::{
    App, AppState, Category, CategoryTable, ColourScheme, Command, MAX_OLDER_THAN, Metric, Overlay,
    Platform, ScanBackend, ScanStatus, SelectMode,
};
use disk_core::ports::{EntryErrorKind, MountInfo};
use disk_core::snapshot::{NodeId, NodePath};
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};
use disk_treemap::Rect;

fn app_with(fs: FakeFs) -> App {
    let mounts = fs.mounts().to_vec();
    App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts })),
        Arc::new(|| {}),
    )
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
    let path = NodePath::from_components(parts.iter().map(|part| std::ffi::OsString::from(*part)));
    app.state()
        .snapshot
        .as_ref()
        .unwrap()
        .resolve(&path)
        .unwrap()
}

const fn bounds() -> Rect {
    Rect::from_xywh(0.0, 0.0, 800.0, 600.0)
}

fn cell_of(layout: &disk_treemap::Layout<NodeId>, node: NodeId) -> disk_treemap::Cell<NodeId> {
    let index = layout.index_of(node).expect("node has a cell");
    *layout.cell(index).unwrap()
}

#[test]
fn metric_switch_relayouts_and_colour_switch_does_not() {
    let mut builder = FakeFsBuilder::new();
    builder.file("/small", 5000, Some(100));
    builder.file("/large", 100, Some(5000));
    let mut app = app_with(builder.build().unwrap());
    assert!(
        app.map_layout(bounds()).is_none(),
        "no layout before a scan"
    );
    scan(&mut app);

    let allocated = app.map_layout(bounds()).unwrap();
    assert!(Arc::ptr_eq(&allocated, &app.map_layout(bounds()).unwrap()));
    let small = id(&app, &["small"]);
    assert_eq!(cell_of(&allocated, small).weight, 100);

    // The colour scheme is not a layout input (MAP-002).
    app.handle(Command::SetColourScheme(ColourScheme::Age));
    let recoloured = app.map_layout(bounds()).unwrap();
    assert!(Arc::ptr_eq(&allocated, &recoloured));

    // The metric is.
    app.handle(Command::SetMetric(Metric::Apparent));
    let apparent = app.map_layout(bounds()).unwrap();
    assert!(!Arc::ptr_eq(&recoloured, &apparent));
    assert_eq!(cell_of(&apparent, small).weight, 5000);

    // So are the bounds.
    let resized = app
        .map_layout(Rect::from_xywh(0.0, 0.0, 801.0, 600.0))
        .unwrap();
    assert!(!Arc::ptr_eq(&apparent, &resized));
}

#[test]
fn file_count_metric_counts_non_directories() {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/d");
    builder.file("/d/a", 10, Some(10));
    builder.file("/d/b", 10, Some(10));
    builder.file("/top", 10, Some(10));
    let mut app = app_with(builder.build().unwrap());
    scan(&mut app);
    app.handle(Command::SetMetric(Metric::Files));
    let layout = app.map_layout(bounds()).unwrap();
    let d = id(&app, &["d"]);
    assert_eq!(cell_of(&layout, d).weight, 2);
    assert_eq!(cell_of(&layout, id(&app, &["top"])).weight, 1);
}

#[test]
fn category_table_is_case_insensitive_and_extendable() {
    let table = CategoryTable::new();
    assert_eq!(table.category_of(b"photo.JPG"), Category::Images);
    assert_eq!(table.category_of(b"archive.tar.gz"), Category::Archives);
    assert_eq!(table.category_of(b"README"), Category::Other);
    assert_eq!(table.category_of(b".bashrc"), Category::Other);
    assert_eq!(table.category_of(b"trailing."), Category::Other);
    assert_eq!(table.category_of(b"unknown.xyzzy"), Category::Other);
    assert_eq!(Category::ALL.len(), 10);
    assert!(
        Category::ALL
            .iter()
            .all(|category| !category.label().is_empty())
    );

    let mut custom = CategoryTable::new();
    assert!(custom.set_extension(".JPG", Category::Cache));
    assert_eq!(custom.category_of(b"photo.jpg"), Category::Cache);
    assert!(custom.set_extension("rs", Category::Other));
    assert_eq!(custom.category_of(b"main.rs"), Category::Other);
    assert!(!custom.set_extension("", Category::Images));
    assert!(!custom.set_extension("toolongextension12", Category::Images));
    assert!(!custom.set_extension("é", Category::Images));
}

#[test]
fn age_scheme_uses_the_median_bucket_of_a_directory() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut builder = FakeFsBuilder::new();
    builder.file("/d/old1", 1000, Some(1000));
    builder.file("/d/old2", 1000, Some(1000));
    builder.file("/d/new", 1000, Some(1000));
    builder.mtime("/d/old1", Some(now - 6 * 365 * 86_400));
    builder.mtime("/d/old2", Some(now - 6 * 365 * 86_400));
    builder.mtime("/d/new", Some(now - 3_600));
    let mut app = app_with(builder.build().unwrap());
    scan(&mut app);
    app.handle(Command::SetColourScheme(ColourScheme::Age));
    let layout = app.map_layout(bounds()).unwrap();
    let d = id(&app, &["d"]);

    let snapshot = app.state().snapshot.as_ref().unwrap();
    let bucket = disk_app::map::median_bucket(snapshot.dir_age(d).unwrap()).unwrap();
    assert_eq!(bucket, 8, "two old files outweigh one new one");
    assert_eq!(app.cell_style(&cell_of(&layout, d)).fill, age_colour(8));

    let new = id(&app, &["d", "new"]);
    assert_eq!(app.cell_style(&cell_of(&layout, new)).fill, age_colour(0));
    let old = id(&app, &["d", "old1"]);
    assert_eq!(app.cell_style(&cell_of(&layout, old)).fill, age_colour(8));
}

#[test]
fn age_scheme_marks_unknown_mtimes() {
    let mut builder = FakeFsBuilder::new();
    builder.file("/unknown", 10, Some(10));
    builder.mtime("/unknown", None);
    let mut app = app_with(builder.build().unwrap());
    scan(&mut app);
    app.handle(Command::SetColourScheme(ColourScheme::Age));
    let layout = app.map_layout(bounds()).unwrap();
    let unknown = id(&app, &["unknown"]);
    assert_eq!(
        app.cell_style(&cell_of(&layout, unknown)).fill,
        AGE_UNKNOWN_COLOUR
    );
}

#[test]
fn type_and_depth_schemes_colour_cells() {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/d");
    builder.file("/d/photo.jpg", 10, Some(10));
    let mut app = app_with(builder.build().unwrap());
    scan(&mut app);
    let layout = app.map_layout(bounds()).unwrap();
    let root = app.state().view_root.unwrap();
    let d = id(&app, &["d"]);
    let photo = id(&app, &["d", "photo.jpg"]);

    let root_cell = cell_of(&layout, root);
    let d_cell = cell_of(&layout, d);
    let photo_cell = cell_of(&layout, photo);
    assert_eq!(
        app.cell_style(&d_cell).fill,
        disk_app::map::DIRECTORY_COLOUR
    );
    assert_eq!(
        app.cell_style(&photo_cell).fill,
        disk_app::map::category_colour(Category::Images)
    );

    app.handle(Command::SetColourScheme(ColourScheme::Depth));
    assert_eq!(app.cell_style(&root_cell).fill, depth_colour(0));
    assert_eq!(app.cell_style(&d_cell).fill, depth_colour(1));
    assert_eq!(app.cell_style(&photo_cell).fill, depth_colour(2));
    assert_ne!(DEPTH_COLOURS[0], DEPTH_COLOURS[1]);
    assert_eq!(
        app.cell_style(&disk_treemap::Cell {
            node: None,
            rect: d_cell.rect,
            depth: 1,
            weight: 0,
            kind: disk_treemap::CellKind::Other,
        })
        .fill,
        OTHER_CELL_COLOUR
    );
}

#[test]
fn an_explicit_palette_recolours_cells_without_a_new_layout() {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/d");
    builder.file("/d/photo.jpg", 10, Some(10));
    let mut app = app_with(builder.build().unwrap());
    scan(&mut app);
    let layout = app.map_layout(bounds()).unwrap();
    let photo = id(&app, &["d", "photo.jpg"]);
    let photo_cell = cell_of(&layout, photo);

    let palette = disk_app::map::MapPalette::light();
    assert_eq!(
        app.cell_style_with(palette, &photo_cell).fill,
        palette.category(Category::Images)
    );
    assert_ne!(
        palette.category(Category::Images),
        disk_app::map::category_colour(Category::Images)
    );
}

#[test]
fn selection_and_incompleteness_are_overlays() {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/locked");
    builder.list_error(
        "/locked",
        EntryErrorKind::PermissionDenied(Some(disk_core::ports::AccessHint::Permissions)),
    );
    builder.file("/file", 10, Some(10));
    let mut app = app_with(builder.build().unwrap());
    scan(&mut app);
    let layout = app.map_layout(bounds()).unwrap();
    let file = id(&app, &["file"]);
    let locked = id(&app, &["locked"]);

    assert_eq!(
        app.cell_style(&cell_of(&layout, file)).overlay,
        Overlay::None
    );
    app.handle(Command::SelectId(file, SelectMode::Replace));
    assert_eq!(
        app.cell_style(&cell_of(&layout, file)).overlay,
        Overlay::Selection
    );
    assert_eq!(
        app.cell_style(&cell_of(&layout, locked)).overlay,
        Overlay::Incomplete
    );

    // Selection wins over the incomplete overlay.
    app.handle(Command::SelectId(locked, SelectMode::Replace));
    assert_eq!(
        app.cell_style(&cell_of(&layout, locked)).overlay,
        Overlay::Selection
    );
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// A tree with a recent, an old, an ancient, a future, an unknown-age and an
/// empty file, plus one nested directory (MAP-003).
fn aged_fs() -> FakeFs {
    let now = now_secs();
    let mut builder = FakeFsBuilder::new();
    builder.dir("/d");
    builder.file("/d/recent", 100, Some(100));
    builder.mtime("/d/recent", Some(now - 100));
    builder.file("/d/old", 200, Some(200));
    builder.mtime("/d/old", Some(now - 2 * 86_400));
    builder.file("/d/ancient", 300, Some(300));
    builder.mtime("/d/ancient", Some(now - 200_000_000));
    builder.file("/d/future", 400, Some(400));
    builder.mtime("/d/future", Some(now + 3_600));
    builder.file("/d/unknown", 500, Some(500));
    builder.mtime("/d/unknown", None);
    builder.file("/d/empty", 0, Some(0));
    builder.mtime("/d/empty", Some(now - 200_000_000));
    builder.dir("/d/sub");
    builder.file("/d/sub/old", 700, Some(700));
    builder.mtime("/d/sub/old", Some(now - 40_000_000));
    builder.build().unwrap()
}

// covers: MAP-003, METR-032, METR-033
#[test]
fn older_than_metric_omits_recent_unknown_future_and_empty_files() {
    let mut app = app_with(aged_fs());
    scan(&mut app);
    let snapshot = app.state().snapshot.clone().unwrap();
    let weight = |parts: &[&str], bound: usize| {
        Metric::OlderThan.weight_with(&snapshot, id(&app, parts), bound)
    };

    assert_eq!(weight(&["d", "recent"], 0), 0, "recent files are too young");
    assert_eq!(
        weight(&["d", "future"], 0),
        0,
        "future mtimes are too young"
    );
    assert_eq!(
        weight(&["d", "unknown"], 0),
        0,
        "unknown age is not counted"
    );
    assert_eq!(weight(&["d", "empty"], 0), 0, "zero bytes stay zero");
    assert_eq!(weight(&["d", "old"], 0), 200);
    assert_eq!(weight(&["d", "old"], 1), 0, "two days is below one week");
    assert_eq!(weight(&["d"], 0), 1200);
    assert_eq!(weight(&["d"], 5), 1000, "default threshold is one year");
    assert_eq!(weight(&["d"], 7), 300, "five years and older");
}

// covers: MAP-003, METR-032
#[test]
fn older_than_threshold_relayouts_the_treemap_and_is_clamped() {
    let mut app = app_with(aged_fs());
    scan(&mut app);
    let root = app.state().snapshot.as_ref().unwrap().root();

    app.handle(Command::SetMetric(Metric::OlderThan));
    let default = app.map_layout(bounds()).unwrap();
    assert_eq!(cell_of(&default, root).weight, 1000);
    assert!(Arc::ptr_eq(&default, &app.map_layout(bounds()).unwrap()));

    app.handle(Command::SetOlderThan(0));
    let all = app.map_layout(bounds()).unwrap();
    assert!(
        !Arc::ptr_eq(&default, &all),
        "the threshold is a layout input"
    );
    assert_eq!(cell_of(&all, root).weight, 1200);
    assert!(Arc::ptr_eq(&all, &app.map_layout(bounds()).unwrap()));

    app.handle(Command::SetOlderThan(usize::MAX));
    assert_eq!(app.state().map.older_than, MAX_OLDER_THAN);
    assert_eq!(app.state().settings.older_than, MAX_OLDER_THAN);
    let oldest = app.map_layout(bounds()).unwrap();
    assert!(!Arc::ptr_eq(&all, &oldest));
    assert_eq!(cell_of(&oldest, root).weight, 300);
}
