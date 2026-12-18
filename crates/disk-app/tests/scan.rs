//! App-level scan tests (testing.md §5, ADR-0015).
//!
//! The backends below wrap the real scanner over `disk_scan::fake`, so the
//! app sees the same events as it would in production. No test touches the
//! real filesystem.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use disk_app::text::Msg;
use disk_app::{App, AppState, Command, Platform, ScanBackend, ScanStatus};
use disk_core::ports::MountInfo;
use disk_core::snapshot::NodeId;
use disk_scan::fake::{FakeFs, FakeFsBuilder, GenSpec, Jittery, generate};
use disk_scan::{CancelToken, MountPolicy, ScanConfig, ScanEvent, ScanOutcome};

fn small_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a").file("/a/f", 1000, Some(1000));
    builder.dir("/b").file("/b/f", 2000, Some(2000));
    builder.build().unwrap()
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

/// Wraps the real scanner over a fake filesystem.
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

#[test]
fn scan_completes_and_installs_a_snapshot() {
    // covers: GUI-002, SCAN-021
    let fs = small_fs();
    let mounts = fs.mounts().to_vec();
    let mut app = App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts })),
        Arc::new(|| {}),
    );

    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| state.snapshot.is_some());

    let state = app.state();
    let snapshot = state.snapshot.as_ref().unwrap();
    assert_eq!(snapshot.summary().files, 2);
    assert_eq!(snapshot.summary().dirs, 3);
    assert_eq!(snapshot.summary().allocated_bytes, 3 * 4096 + 1000 + 2000);
    assert_eq!(state.view_root, Some(NodeId::ROOT));
    assert_eq!(state.scan, ScanStatus::Idle);
    assert!(state.messages.iter().any(|n| n.msg == Msg::ScanComplete));
}

/// Blocks until cancelled, so the test controls when the scan ends.
struct BlockingBackend;

impl ScanBackend for BlockingBackend {
    fn scan(
        &self,
        _config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        on_event(ScanEvent::Started);
        while !cancel.is_cancelled() {
            std::thread::sleep(Duration::from_millis(1));
        }
        ScanOutcome::Cancelled
    }
}

#[test]
fn cancelled_scan_produces_no_snapshot() {
    // covers: SCAN-021
    let mut app = App::new(Platform::new(Box::new(BlockingBackend)), Arc::new(|| {}));

    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| {
        matches!(state.scan, ScanStatus::Running { .. })
    });

    app.handle(Command::CancelScan);
    wait_for(&mut app, |state| state.scan == ScanStatus::Idle);

    assert!(app.state().snapshot.is_none());
    assert!(
        app.state()
            .messages
            .iter()
            .any(|n| n.msg == Msg::ScanCancelled)
    );
}

/// Cancels the first scan, then runs the real scanner on the second.
struct SequenceBackend {
    starts: Arc<AtomicUsize>,
    outcomes: Arc<Mutex<Vec<&'static str>>>,
    fs: FakeFs,
    mounts: Vec<MountInfo>,
}

impl ScanBackend for SequenceBackend {
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        if self.starts.fetch_add(1, Ordering::SeqCst) == 0 {
            while !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.outcomes.lock().unwrap().push("cancelled");
            ScanOutcome::Cancelled
        } else {
            let outcome = disk_scan::scan(&self.fs, &self.mounts, config, cancel, on_event);
            self.outcomes.lock().unwrap().push("completed");
            outcome
        }
    }
}

#[test]
fn second_start_cancels_the_first_and_starts_a_new_scan() {
    // covers: SCAN-021
    let starts = Arc::new(AtomicUsize::new(0));
    let outcomes = Arc::new(Mutex::new(Vec::new()));
    let fs = small_fs();
    let mounts = fs.mounts().to_vec();
    let mut app = App::new(
        Platform::new(Box::new(SequenceBackend {
            starts: Arc::clone(&starts),
            outcomes: Arc::clone(&outcomes),
            fs,
            mounts,
        })),
        Arc::new(|| {}),
    );

    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| {
        matches!(state.scan, ScanStatus::Running { .. }) && starts.load(Ordering::SeqCst) == 1
    });

    app.handle(Command::StartScan);
    wait_for(&mut app, |state| state.snapshot.is_some());

    assert_eq!(starts.load(Ordering::SeqCst), 2);
    assert_eq!(*outcomes.lock().unwrap(), vec!["cancelled", "completed"]);
}

/// A scanner slowed down by `Jittery`, recording progress timestamps.
struct SlowBackend {
    reader: Jittery<FakeFs>,
    mounts: Vec<MountInfo>,
    times: Arc<Mutex<Vec<Instant>>>,
}

impl ScanBackend for SlowBackend {
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        let mut config = config.clone();
        config.workers = NonZeroUsize::MIN;
        let times = Arc::clone(&self.times);
        let on_event = move |event: ScanEvent| {
            if matches!(event, ScanEvent::Progress(_)) {
                times.lock().unwrap().push(Instant::now());
            }
            on_event(event);
        };
        disk_scan::scan(&self.reader, &self.mounts, &config, cancel, &on_event)
    }
}

#[test]
fn progress_events_stay_within_the_rate_limit() {
    // covers: SCAN-022
    let mut spec = GenSpec::wide(42, 8000);
    spec.hardlink_percent = 0;
    spec.symlink_percent = 0;
    spec.special_percent = 0;
    spec.error_percent = 0;
    spec.unknown_alloc_percent = 0;
    let fs = generate(&spec);
    let mounts = fs.mounts().to_vec();
    let reader = Jittery::new(fs, 7, 40_000);
    let times = Arc::new(Mutex::new(Vec::new()));
    let mut app = App::new(
        Platform::new(Box::new(SlowBackend {
            reader,
            mounts,
            times: Arc::clone(&times),
        })),
        Arc::new(|| {}),
    );

    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| state.snapshot.is_some());

    let times = times.lock().unwrap();
    assert!(
        times.len() >= 10,
        "only {} progress events; the fake scan is too fast to test coalescing",
        times.len()
    );
    for pair in times.windows(2) {
        let delta = pair[1].duration_since(pair[0]);
        assert!(
            delta >= Duration::from_millis(45),
            "progress events only {delta:?} apart"
        );
    }
    for window in times.windows(21) {
        let span = window
            .last()
            .unwrap()
            .duration_since(*window.first().unwrap());
        assert!(
            span >= Duration::from_secs(1),
            "21 progress events within {span:?}"
        );
    }
}

/// Records the mount policy of the scan it receives, then cancels it.
struct PolicyBackend(Arc<Mutex<Vec<MountPolicy>>>);

impl ScanBackend for PolicyBackend {
    fn scan(
        &self,
        config: &ScanConfig,
        _cancel: &CancelToken,
        _on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        self.0.lock().unwrap().push(config.mount_policy);
        ScanOutcome::Cancelled
    }
}

#[test]
fn the_mount_policy_reaches_the_next_scan() {
    // covers: SCAN-014, GUI-002
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut app = App::new(
        Platform::new(Box::new(PolicyBackend(Arc::clone(&seen)))),
        Arc::new(|| {}),
    );

    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::SetMountPolicy(MountPolicy::CrossAll));
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| {
        !matches!(state.scan, ScanStatus::Running { .. })
    });
    assert_eq!(app.state().mount_policy, MountPolicy::CrossAll);
    assert_eq!(*seen.lock().unwrap(), vec![MountPolicy::CrossAll]);

    app.handle(Command::SetMountPolicy(MountPolicy::StayOnFilesystem));
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| {
        !matches!(state.scan, ScanStatus::Running { .. })
    });
    assert_eq!(
        *seen.lock().unwrap(),
        vec![MountPolicy::CrossAll, MountPolicy::StayOnFilesystem]
    );
}

/// Records the configuration of every scan and returns an empty outcome.
struct Recording(Arc<Mutex<Vec<ScanConfig>>>);

impl ScanBackend for Recording {
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        _on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        self.0.lock().unwrap().push(config.clone());
        let _ = cancel;
        ScanOutcome::Cancelled
    }
}

#[test]
fn scan_options_reach_the_scan_configuration() {
    // covers: SCAN-014, SCAN-015, SCAN-020
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut app = App::new(
        Platform::new(Box::new(Recording(Arc::clone(&seen)))),
        Arc::new(|| {}),
    );
    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::SetScanOptions(disk_app::ScanOptions {
        workers: NonZeroUsize::new(500),
        include_pseudo: true,
        exclude_names: vec![
            " node_modules ".into(),
            String::new(),
            "node_modules".into(),
        ],
        exclude_paths: vec!["a/b".into()],
    }));
    let options = &app.state().scan_options;
    assert_eq!(
        options.workers,
        NonZeroUsize::new(disk_app::MAX_SCAN_WORKERS)
    );
    assert_eq!(options.exclude_names, vec!["node_modules".to_owned()]);
    assert_eq!(options.changed(), 4);

    app.handle(Command::StartScan);
    let deadline = Instant::now() + Duration::from_secs(10);
    while seen.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the scan never started");
        std::thread::sleep(Duration::from_millis(1));
    }
    let config = seen.lock().unwrap().first().cloned().expect("a scan ran");
    assert_eq!(config.workers.get(), disk_app::MAX_SCAN_WORKERS);
    assert!(config.include_pseudo);
    assert!(!config.exclusions.is_empty());
}

#[test]
fn default_scan_options_leave_the_configuration_alone() {
    // covers: SCAN-020
    assert!(disk_app::ScanOptions::default().is_default());
    let config = ScanConfig::new("/x");
    let applied = disk_app::ScanOptions::default().apply(config.clone());
    assert_eq!(applied.workers, config.workers);
    assert!(applied.exclusions.is_empty());
    assert!(!applied.include_pseudo);
}
