//! On-demand size distribution tests (testing.md §5, T6.3).
//!
//! Covers: STAT-003, CFG-001.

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

use disk_app::settings::{DEFAULT_FIXED_SIZE_BIN_WIDTH, MIN_SIZE_BIN_WIDTH};
use disk_app::{
    App, AppState, Command, Percentiles, Platform, ScanBackend, ScanStatus, SelectMode, SizeBin,
    SizeDistribution, SizeDistributionState,
};
use disk_core::ports::MountInfo;
use disk_core::snapshot::{NodeId, NodePath};
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

fn first_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a");
    builder.file("/a/zero", 0, Some(0));
    builder.file("/a/one", 1, Some(4096));
    builder.file("/a/two", 2, Some(4096));
    builder.dir("/b");
    builder.file("/b/big", 1000, Some(8192));
    builder.file("/top", 5000, Some(16_384));
    builder.build().unwrap()
}

fn second_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/c");
    builder.file("/c/new", 7000, Some(8000));
    builder.file("/tiny", 10, Some(512));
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

fn compute(app: &mut App) {
    app.handle(Command::ComputeSizeDistribution);
    wait_for(app, |state| {
        state.size_distribution.distribution.is_some()
            && !state.size_distribution.loading
            && state.size_distribution.error.is_none()
    });
}

const fn distribution(app: &App) -> &SizeDistribution {
    app.size_distribution()
        .distribution
        .as_ref()
        .expect("the distribution is computed")
}

fn id(app: &App, parts: &[&str]) -> NodeId {
    let snapshot = app.state().snapshot.as_ref().unwrap();
    snapshot.resolve(&path(parts)).unwrap()
}

// covers: STAT-003
#[test]
fn size_distribution_is_computed_on_demand_and_cached_across_selection() {
    let mut app = app_with(vec![first_fs(), second_fs()]);
    scan(&mut app);
    assert_eq!(
        app.size_distribution(),
        &SizeDistributionState::default(),
        "installing a snapshot does not compute the distribution"
    );

    app.handle(Command::ComputeSizeDistribution);
    assert!(
        app.size_distribution().loading,
        "the result is asynchronous"
    );
    assert!(
        app.size_distribution().distribution.is_none(),
        "no values are shown while the first computation runs"
    );
    wait_for(&mut app, |state| {
        state.size_distribution.distribution.is_some() && !state.size_distribution.loading
    });

    let first = distribution(&app).clone();
    assert_eq!(first.count, 5);
    assert_eq!(first.apparent, 6003);
    assert_eq!(first.allocated, 32_768);
    assert_eq!(first.min, Some(0));
    assert_eq!(first.max, Some(5000));
    assert_eq!(first.mean, Some(1200.6));
    assert_eq!(
        first.percentiles,
        Percentiles {
            p50: Some(2),
            p90: Some(5000),
            p95: Some(5000),
            p99: Some(5000),
        }
    );
    assert_eq!(first.median(), Some(2));
    assert_eq!(first.bin_width, None, "log2 is the default");
    assert_eq!(first.bins.len(), 14, "bin 0 through [4096..=8191]");
    assert_eq!(
        first.bins[0],
        SizeBin {
            lower: 0,
            upper: 0,
            count: 1,
            allocated: 0,
            apparent: 0,
        }
    );
    assert_eq!(
        first.bins[1],
        SizeBin {
            lower: 1,
            upper: 1,
            count: 1,
            allocated: 4096,
            apparent: 1,
        }
    );
    assert_eq!(first.bins[3].count, 0, "the empty [4..=7] bin is kept");
    assert_eq!(
        first.bins[10],
        SizeBin {
            lower: 512,
            upper: 1023,
            count: 1,
            allocated: 8192,
            apparent: 1000,
        }
    );
    assert_eq!(
        first.bins[13],
        SizeBin {
            lower: 4096,
            upper: 8191,
            count: 1,
            allocated: 16_384,
            apparent: 5000,
        }
    );

    // Selection and view navigation must not recompute or clear the cache.
    let file = id(&app, &["top"]);
    app.handle(Command::SelectId(file, SelectMode::Replace));
    app.handle(Command::ZoomTo(id(&app, &["a"])));
    assert_eq!(distribution(&app), &first);

    // A snapshot replacement invalidates the cached distribution, and the new
    // snapshot is not computed until it is requested.
    let generation = app.state().layout_generation;
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| {
        state.scan == ScanStatus::Idle && state.layout_generation > generation
    });
    assert_eq!(
        app.size_distribution(),
        &SizeDistributionState::default(),
        "the old snapshot's distribution is gone and the new one waits for Compute"
    );

    compute(&mut app);
    let replaced = distribution(&app);
    assert_eq!(replaced.count, 2);
    assert_eq!(replaced.apparent, 7010);
    assert_eq!(replaced.allocated, 8512);
    assert_eq!(replaced.min, Some(10));
    assert_eq!(replaced.max, Some(7000));
}

// covers: STAT-003, CFG-001
#[test]
fn changing_the_bin_width_invalidates_and_selects_fixed_width_bins() {
    let mut app = app_with(vec![first_fs()]);
    scan(&mut app);
    compute(&mut app);
    assert!(distribution(&app).bin_width.is_none());

    app.handle(Command::SetSizeBinWidth(Some(2)));
    assert_eq!(app.state().settings.size_bin_width, Some(2));
    assert_eq!(
        app.size_distribution(),
        &SizeDistributionState::default(),
        "a bin-width change invalidates the cached distribution"
    );

    compute(&mut app);
    let fixed = distribution(&app);
    assert_eq!(fixed.bin_width, Some(2));
    assert_eq!(fixed.bins.len(), 2501);
    assert_eq!(
        fixed.bins[0],
        SizeBin {
            lower: 0,
            upper: 1,
            count: 2,
            allocated: 4096,
            apparent: 1,
        }
    );
    assert_eq!(
        fixed.bins[1],
        SizeBin {
            lower: 2,
            upper: 3,
            count: 1,
            allocated: 4096,
            apparent: 2,
        }
    );
    assert_eq!(fixed.bins[2].count, 0, "the empty [4..=5] bin is kept");

    // Width zero is not a valid fixed width; it clamps to one.
    app.handle(Command::SetSizeBinWidth(Some(0)));
    assert_eq!(
        app.state().settings.size_bin_width,
        Some(MIN_SIZE_BIN_WIDTH)
    );
    assert_eq!(
        app.size_distribution(),
        &SizeDistributionState::default(),
        "the effective width changed, so the cache is invalidated"
    );
    compute(&mut app);
    assert_eq!(
        distribution(&app).bin_width,
        Some(2),
        "the 4096-bin cap widens width one for the 5000-byte maximum"
    );

    // Returning to log2 is also a change.
    app.handle(Command::SetSizeBinWidth(None));
    assert_eq!(app.state().settings.size_bin_width, None);
    assert_eq!(app.size_distribution(), &SizeDistributionState::default());
    compute(&mut app);
    assert_eq!(distribution(&app).bin_width, None);

    // Switching to the same mode again is a no-op for the cache.
    let cached = distribution(&app).clone();
    app.handle(Command::SetSizeBinWidth(None));
    assert_eq!(distribution(&app), &cached);
    assert_eq!(DEFAULT_FIXED_SIZE_BIN_WIDTH, 1024);
}

// covers: STAT-003
#[test]
fn computing_without_a_snapshot_is_refused() {
    let mut app = app_with(vec![first_fs()]);
    app.handle(Command::ComputeSizeDistribution);

    assert_eq!(
        app.size_distribution(),
        &SizeDistributionState::default(),
        "nothing is computed and no worker starts"
    );
    assert!(
        app.state()
            .messages
            .iter()
            .any(|notice| notice.msg == disk_app::text::Msg::NoSnapshot),
        "the refusal is explained in a notice"
    );
}
