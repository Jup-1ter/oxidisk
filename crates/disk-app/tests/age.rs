//! Age statistics tests (testing.md §5, T6.4, T6.8).
//!
//! Covers: STAT-004, MAP-003, METR-032, METR-033.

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
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use disk_app::text;
use disk_app::{
    AgeHist, App, AppState, BUCKET_COUNT, Command, MAX_OLDER_THAN, Metric, Platform, ScanBackend,
    ScanStatus, SelectMode,
};
use disk_core::ports::MountInfo;
use disk_core::snapshot::{NodeId, NodeKind, NodePath, Snapshot};
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn path(parts: &[&str]) -> NodePath {
    NodePath::from_components(parts.iter().map(|part| OsString::from(*part)))
}

/// A tree with one file in several buckets, one unknown mtime and one future
/// mtime.
fn aged_fs() -> FakeFs {
    let now = now_secs();
    let mut builder = FakeFsBuilder::new();
    builder.dir("/recent");
    builder.file("/recent/now", 100, Some(100));
    builder.mtime("/recent/now", Some(now - 100));
    builder.file("/recent/week", 200, Some(200));
    builder.mtime("/recent/week", Some(now - 200_000));
    builder.file("/recent/months", 300, Some(300));
    builder.mtime("/recent/months", Some(now - 3_000_000));
    builder.file("/recent/years", 400, Some(400));
    builder.mtime("/recent/years", Some(now - 40_000_000));
    builder.dir("/old");
    builder.file("/old/deep", 4096, Some(4096));
    builder.mtime("/old/deep", Some(now - 200_000_000));
    builder.file("/unknown", 500, Some(500));
    builder.mtime("/unknown", None);
    builder.file("/future", 600, Some(600));
    builder.mtime("/future", Some(now + 3_600));
    builder.build().unwrap()
}

fn replacement_fs() -> FakeFs {
    let now = now_secs();
    let mut builder = FakeFsBuilder::new();
    builder.dir("/fresh");
    builder.file("/fresh/a", 7000, Some(7000));
    builder.mtime("/fresh/a", Some(now - 10));
    builder.file("/fresh/b", 10, Some(10));
    builder.mtime("/fresh/b", Some(now - 1_000_000));
    builder.build().unwrap()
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

// covers: STAT-004, METR-032, METR-033
#[test]
fn age_stats_match_the_view_root_histogram_and_carry_the_caveat() {
    let mut app = app_with(vec![aged_fs()]);
    scan(&mut app);

    let snapshot = app.state().snapshot.as_ref().unwrap();
    let root = snapshot.root();
    let histogram = snapshot.dir_age(root).expect("the root has a histogram");
    let stats = app.age_stats();

    assert_eq!(stats.root, Some(root));
    assert_eq!(stats.histogram.as_ref(), Some(histogram));
    assert_eq!(
        histogram.alloc,
        [700, 200, 0, 300, 0, 0, 400, 0, 4096],
        "allocated bytes per fixed bucket"
    );
    assert_eq!(
        histogram.files,
        [2, 1, 0, 1, 0, 0, 1, 0, 1],
        "file counts per fixed bucket"
    );
    assert_eq!(histogram.unknown_files, 1);
    assert_eq!(histogram.unknown_alloc, 500);
    assert_eq!(histogram.future_files, 1);
    assert_eq!(histogram.known_alloc(), 5696);
    assert_eq!(stats.mean, histogram.mean());
    assert_eq!(stats.median, histogram.median());
    assert_eq!(
        text::en(text::Msg::AgeCaveat),
        "Modification time is not the last-use time."
    );
}

// covers: STAT-004
#[test]
fn zooming_recomputes_age_stats_and_selection_keeps_them() {
    let mut app = app_with(vec![aged_fs()]);
    scan(&mut app);

    let snapshot = app.state().snapshot.clone().unwrap();
    let root = snapshot.root();
    let root_stats = app.age_stats().clone();
    assert_eq!(root_stats.root, Some(root));

    let file = id(&app, &["recent", "now"]);
    app.handle(Command::SelectId(file, SelectMode::Replace));
    assert_eq!(
        app.age_stats(),
        &root_stats,
        "a selection change does not recompute age statistics"
    );

    let child = id(&app, &["recent"]);
    app.handle(Command::ZoomTo(child));
    let child_histogram = snapshot.dir_age(child).unwrap().clone();
    assert_eq!(app.age_stats().root, Some(child));
    assert_eq!(app.age_stats().histogram.as_ref(), Some(&child_histogram));
    assert_ne!(app.age_stats(), &root_stats);

    let child_stats = app.age_stats().clone();
    app.handle(Command::SelectId(file, SelectMode::Replace));
    assert_eq!(app.age_stats(), &child_stats);

    app.handle(Command::Back);
    assert_eq!(app.age_stats(), &root_stats, "back restores the parent");

    app.handle(Command::ZoomTo(child));
    app.handle(Command::ZoomOut);
    assert_eq!(app.age_stats(), &root_stats, "zoom-out restores the parent");
}

// covers: STAT-004
#[test]
fn snapshot_replacement_recomputes_age_stats() {
    let mut app = app_with(vec![aged_fs(), replacement_fs()]);
    scan(&mut app);
    let first = app.age_stats().clone();

    let generation = app.state().layout_generation;
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| {
        state.scan == ScanStatus::Idle && state.layout_generation > generation
    });

    let snapshot = app.state().snapshot.as_ref().unwrap();
    let root = snapshot.root();
    let histogram = snapshot.dir_age(root).unwrap();
    assert_ne!(app.age_stats(), &first, "the old statistics are gone");
    assert_eq!(app.age_stats().root, Some(root));
    assert_eq!(app.age_stats().histogram.as_ref(), Some(histogram));
    assert_eq!(histogram.files.iter().sum::<u32>(), 2);
    assert_eq!(histogram.unknown_files, 0);
    assert_eq!(histogram.future_files, 0);
}

/// Deterministic generator for the differential test.
struct Random(u64);

impl Random {
    const fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    const fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    const fn below(&mut self, upper: u64) -> u64 {
        self.next() % upper
    }
}

fn random_fs(seed: u64) -> FakeFs {
    let now = now_secs();
    let mut random = Random::new(seed);
    let mut builder = FakeFsBuilder::new();
    let ages = [
        100_u64,
        200_000,
        1_000_000,
        3_000_000,
        10_000_000,
        20_000_000,
        40_000_000,
        100_000_000,
        200_000_000,
    ];
    let sizes = [0_u64, 1, 7, 64, 4096, 8192];
    for directory in 0..4_u64 {
        let directory_path = format!("/d{directory}");
        builder.dir(&directory_path);
        let files = 3 + random.below(6);
        for file in 0..files {
            let file_path = format!("{directory_path}/f{file}");
            let allocated = sizes[usize::try_from(random.below(sizes.len() as u64)).unwrap()];
            builder.file(&file_path, allocated, Some(allocated));
            let mtime = match random.below(12) {
                0 => None,
                1 => Some(now + 3_600),
                _ => {
                    let age = ages[usize::try_from(random.below(ages.len() as u64)).unwrap()];
                    Some(now - age)
                }
            };
            builder.mtime(&file_path, mtime);
        }
    }
    builder.build().unwrap()
}

/// Independently aggregates the age buckets by walking every counted file of
/// the snapshot, filling the [`AgeHist`] fields directly instead of going
/// through [`AgeHist::add_entry`] (the scanner's additive path).
///
/// The fake trees contain only regular files, so each counted non-directory
/// name is its own inode.
fn brute_force_age(snapshot: &Snapshot) -> AgeHist {
    use disk_core::age::{age_seconds, bucket_of};

    let mut expected = AgeHist::new();
    for (id, node) in snapshot.nodes() {
        if node.kind() == NodeKind::Dir || node.inodes() == 0 {
            continue;
        }
        let allocated = snapshot.own_alloc(id).unwrap_or(0);
        let Some(mtime) = node.mtime() else {
            expected.unknown_alloc = expected.unknown_alloc.saturating_add(allocated);
            expected.unknown_files = expected.unknown_files.saturating_add(1);
            continue;
        };
        let age = age_seconds(snapshot.reference_time(), mtime);
        let bucket = bucket_of(age);
        expected.alloc[bucket] = expected.alloc[bucket].saturating_add(allocated);
        expected.files[bucket] = expected.files[bucket].saturating_add(1);
        if age < 0 {
            expected.future_files = expected.future_files.saturating_add(1);
        } else {
            let weighted = u128::from(allocated).saturating_mul(u128::try_from(age).unwrap_or(0));
            expected.age_weighted = expected.age_weighted.saturating_add(weighted);
        }
    }
    expected
}

// covers: STAT-004, METR-032, METR-033
#[test]
fn age_stats_match_an_independent_aggregation_on_random_trees() {
    for seed in 0..16_u64 {
        let mut app = app_with(vec![random_fs(seed)]);
        scan(&mut app);

        let snapshot = app.state().snapshot.clone().unwrap();
        let expected = brute_force_age(&snapshot);
        let stats = app.age_stats();

        assert_eq!(stats.root, Some(snapshot.root()), "seed {seed}");
        let histogram = stats
            .histogram
            .as_ref()
            .unwrap_or_else(|| panic!("seed {seed}: no histogram"));
        assert_eq!(histogram, &expected, "seed {seed}: bucket aggregation");
        assert_eq!(
            stats.mean,
            expected.mean(),
            "seed {seed}: size-weighted mean"
        );
        assert_eq!(
            stats.median,
            expected.median(),
            "seed {seed}: approximate median"
        );

        // The mean is Σ allocated × age / Σ allocated, recomputed here without
        // `AgeHist`'s derived helpers.
        let known = expected.known_alloc();
        if known == 0 {
            assert_eq!(stats.mean, None, "seed {seed}");
        } else {
            let mean = u64::try_from(expected.age_weighted / u128::from(known)).unwrap();
            assert_eq!(stats.mean, Some(mean), "seed {seed}: independent mean");
        }

        // Every counted file lands in exactly one bucket or the unknown row.
        let counted: u32 = expected.files.iter().sum();
        assert_eq!(
            counted.saturating_add(expected.unknown_files),
            snapshot
                .node(snapshot.root())
                .map_or(0, |node| node.files()),
            "seed {seed}: every file counted once"
        );
        for index in 0..BUCKET_COUNT {
            assert_eq!(
                histogram.files[index], expected.files[index],
                "seed {seed}: bucket {index} files"
            );
            assert_eq!(
                histogram.alloc[index], expected.alloc[index],
                "seed {seed}: bucket {index} allocated bytes"
            );
        }
    }
}

/// Sum of the buckets strictly older than the threshold bound, directly over
/// the histogram array (METR-032).
fn older_sum(hist: &AgeHist, bound: usize) -> u64 {
    hist.alloc
        .iter()
        .skip(bound.saturating_add(1))
        .copied()
        .fold(0_u64, u64::saturating_add)
}

// covers: MAP-003, METR-032, METR-033
#[test]
fn older_than_weights_match_direct_age_histogram_sums() {
    for seed in 0..16_u64 {
        let mut app = app_with(vec![random_fs(seed)]);
        scan(&mut app);
        let snapshot = app.state().snapshot.clone().unwrap();

        for bound in 0..=MAX_OLDER_THAN {
            for (id, node) in snapshot.nodes() {
                let expected = if node.kind() == NodeKind::Dir {
                    snapshot
                        .dir_age(id)
                        .map_or(0, |histogram| older_sum(histogram, bound))
                } else if node.inodes() == 1 {
                    // Rebuild the file's one-entry histogram independently of
                    // the metric and sum its older buckets.
                    let mut histogram = AgeHist::new();
                    histogram.add_entry(
                        snapshot.own_alloc(id),
                        node.mtime(),
                        snapshot.reference_time(),
                    );
                    older_sum(&histogram, bound)
                } else {
                    0
                };
                assert_eq!(
                    Metric::OlderThan.weight_with(&snapshot, id, bound),
                    expected,
                    "seed {seed}, bound {bound}: weight"
                );
                assert_eq!(
                    Metric::OlderThan.weight(&snapshot, id),
                    Metric::OlderThan.weight_with(&snapshot, id, disk_app::DEFAULT_OLDER_THAN,),
                    "seed {seed}, bound {bound}: threshold-free default"
                );
            }

            // The metric is additive: a directory weighs exactly what its
            // children weigh together, with no own directory size mixed in.
            for (id, node) in snapshot.nodes() {
                if node.kind() != NodeKind::Dir {
                    continue;
                }
                let children = snapshot
                    .children(id)
                    .map(|child| Metric::OlderThan.weight_with(&snapshot, child, bound))
                    .fold(0_u64, u64::saturating_add);
                assert_eq!(
                    Metric::OlderThan.weight_with(&snapshot, id, bound),
                    children,
                    "seed {seed}, bound {bound}: additivity"
                );
            }
        }
    }
}
