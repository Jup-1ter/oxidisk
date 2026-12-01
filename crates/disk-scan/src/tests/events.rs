//! Progress events, coalescing and cancellation (SCAN-021/022, PERF-005, REL-004).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use disk_core::ports::EntryErrorKind;

use super::{config, run};
use crate::fake::{CancelAfter, FakeFs, FakeFsBuilder, GenSpec, Jittery, generate};
use crate::{CancelToken, ScanEvent, ScanOutcome, ScanState, scan};

fn collect(
    fs: &impl disk_core::ports::DirReader,
    mounts: &[disk_core::ports::MountInfo],
    cfg: &crate::ScanConfig,
    cancel: &CancelToken,
) -> (ScanOutcome, Vec<(Instant, ScanEvent)>, Instant) {
    let events = Mutex::new(Vec::new());
    let start = Instant::now();
    let out = scan(fs, mounts, cfg, cancel, &|e| {
        events.lock().map(|mut v| v.push((Instant::now(), e))).ok();
    });
    (out, events.into_inner().unwrap_or_default(), start)
}

fn dir_count(fs: &FakeFs) -> usize {
    fs.nodes.iter().filter(|n| n.is_dir()).count()
}

// covers: SCAN-022
#[test]
fn started_first_completed_last_with_matching_summary() {
    let fs = generate(&GenSpec::wide(1, 2000));
    let cfg = config(4);
    let (out, events, _) = collect(&fs, fs.mounts(), &cfg, &CancelToken::new());
    let ScanOutcome::Completed(r) = out else {
        panic!("not completed");
    };
    assert_eq!(events.first().map(|e| &e.1), Some(&ScanEvent::Started));
    let Some((_, ScanEvent::Completed(summary))) = events.last() else {
        panic!("last event is not Completed");
    };
    let expect = r.summary();
    assert_eq!(
        (
            summary.files,
            summary.dirs,
            summary.errors,
            summary.apparent_bytes,
            summary.allocated_bytes
        ),
        (
            expect.files,
            expect.dirs,
            expect.errors,
            expect.apparent_bytes,
            expect.allocated_bytes
        )
    );
    assert!(
        events
            .iter()
            .any(|(_, e)| matches!(e, ScanEvent::Progress(_)))
    );
    // No other Started/Completed in between.
    assert_eq!(
        events
            .iter()
            .filter(|(_, e)| matches!(e, ScanEvent::Started | ScanEvent::Completed(_)))
            .count(),
        2
    );
}

// covers: SCAN-022, PERF-005
#[test]
fn progress_is_coalesced_and_first_event_is_immediate() {
    let fs = Jittery::new(generate(&GenSpec::wide(2, 20_000)), 5, 4000);
    let cfg = config(2);
    let (out, events, start) = collect(&fs, fs.inner().mounts(), &cfg, &CancelToken::new());
    assert!(matches!(out, ScanOutcome::Completed(_)));
    let sampled: Vec<&(Instant, ScanEvent)> = events
        .iter()
        .filter(|(_, e)| matches!(e, ScanEvent::Progress(_) | ScanEvent::Warning(_)))
        .collect();
    let first = *sampled.first().expect("at least one sampled event");
    // First progress right at the start.
    assert!(first.0.duration_since(start) < Duration::from_millis(100));
    assert!(matches!(first.1, ScanEvent::Progress(_)));
    // At most ~20 per second: consecutive events are at least ~50 ms apart
    // (allow scheduling slack on the low side).
    for w in sampled.windows(2) {
        let gap = w[1].0.duration_since(w[0].0);
        assert!(gap >= Duration::from_millis(40), "gap {gap:?}");
    }
    let total = sampled
        .last()
        .map_or(Duration::ZERO, |l| l.0.duration_since(first.0));
    assert!(sampled.len() as u128 <= total.as_millis() / 40 + 1);
    // Counters never go backwards.
    let mut prev = (0, 0, 0);
    for (_, e) in &events {
        if let ScanEvent::Progress(p) = e {
            assert!(p.files >= prev.0 && p.dirs >= prev.1 && p.apparent_bytes >= prev.2);
            prev = (p.files, p.dirs, p.apparent_bytes);
            assert!(matches!(
                p.state,
                ScanState::Scanning | ScanState::Finalizing
            ));
        }
    }
    assert!(prev.0 > 0);
}

// covers: SCAN-016, SCAN-022
#[test]
fn warnings_are_also_delivered_as_events() {
    let mut b = FakeFsBuilder::new();
    b.file("/gone", 1, Some(4096));
    b.dir("/slow");
    b.meta_error("/gone", EntryErrorKind::NotFound);
    let base = b.build().unwrap();
    // Slow the scan down so that the sampler ticks at least twice.
    let slow = SlowReader(base, Duration::from_millis(120));
    let (out, events, _) = collect(&slow, slow.0.mounts(), &config(1), &CancelToken::new());
    let ScanOutcome::Completed(r) = out else {
        panic!("not completed");
    };
    assert_eq!(r.warnings().len(), 1);
    assert!(
        events
            .iter()
            .any(|(_, e)| matches!(e, ScanEvent::Warning(_)))
    );
}

/// Sleeps in every listing, deterministically.
struct SlowReader(FakeFs, Duration);

impl disk_core::ports::DirReader for SlowReader {
    type Dir = <FakeFs as disk_core::ports::DirReader>::Dir;
    fn root(
        &self,
        path: &std::path::Path,
    ) -> Result<(disk_core::ports::RawEntry, Option<Self::Dir>), disk_core::ports::EntryError> {
        self.0.root(path)
    }
    fn read_dir(
        &self,
        dir: &Self::Dir,
    ) -> Result<Vec<disk_core::ports::RawEntry>, disk_core::ports::EntryError> {
        std::thread::sleep(self.1);
        self.0.read_dir(dir)
    }
    fn open_child(
        &self,
        parent: &Self::Dir,
        name: &std::ffi::OsStr,
    ) -> Result<Self::Dir, disk_core::ports::EntryError> {
        self.0.open_child(parent, name)
    }
    fn capabilities(&self) -> disk_core::ports::Capabilities {
        self.0.capabilities()
    }
}

// covers: SCAN-022
#[test]
fn reported_elapsed_covers_the_scan_call_including_finalize() {
    let fs = generate(&GenSpec::wide(3, 2000));
    let cfg = config(4);
    let start = Instant::now();
    let out = scan(&fs, fs.mounts(), &cfg, &CancelToken::new(), &|_| {});
    let measured = start.elapsed();
    let ScanOutcome::Completed(r) = out else {
        panic!("not completed");
    };
    let elapsed = r.summary().elapsed;
    assert!(
        elapsed + Duration::from_millis(5) >= measured,
        "reported {elapsed:?} is more than 5 ms below the measured {measured:?}"
    );
}

// covers: SCAN-021, REL-004
#[test]
fn cancellation_at_any_point_returns_no_result() {
    let fs = generate(&GenSpec::wide(3, 3000));
    let dirs = dir_count(&fs);
    assert!(dirs > 50);
    for workers in [1, 4, 8] {
        for after in [0, 1, 2, 3, 7, 19, dirs / 3, dirs / 2, dirs - 1] {
            let token = CancelToken::new();
            let reader = CancelAfter::new(generate(&GenSpec::wide(3, 3000)), token.clone(), after);
            let (out, events, _) = collect(&reader, fs.mounts(), &config(workers), &token);
            assert!(
                matches!(out, ScanOutcome::Cancelled),
                "workers {workers}, after {after}: {out:?}"
            );
            assert!(
                !events
                    .iter()
                    .any(|(_, e)| matches!(e, ScanEvent::Completed(_))),
                "no Completed event after cancel"
            );
        }
    }
}

// covers: SCAN-021
#[test]
fn a_token_cancelled_after_the_last_listing_is_still_honoured_and_late_cancel_is_not_needed() {
    let fs = generate(&GenSpec::wide(4, 500));
    let dirs = dir_count(&fs);
    // Cancelling "after" the last listing never fires: the scan completes.
    let token = CancelToken::new();
    let reader = CancelAfter::new(generate(&GenSpec::wide(4, 500)), token.clone(), dirs + 10);
    let out = scan(&reader, fs.mounts(), &config(3), &token, &|_| {});
    assert!(matches!(out, ScanOutcome::Completed(_)));
}

// covers: SCAN-021
#[test]
fn pre_cancelled_token_returns_at_once_without_events() {
    let fs = generate(&GenSpec::wide(5, 100));
    let token = CancelToken::new();
    token.cancel();
    let clone = token.clone();
    assert!(clone.is_cancelled());
    let (out, events, _) = collect(&fs, fs.mounts(), &config(2), &token);
    assert!(matches!(out, ScanOutcome::Cancelled));
    assert_eq!(events, []);
    assert_eq!(fs.list_calls(), 0);
}

// covers: PERF-005, SCAN-021
#[test]
fn cancel_from_another_thread_takes_effect_quickly() {
    let fs = Jittery::new(generate(&GenSpec::wide(6, 40_000)), 9, 4000);
    let token = CancelToken::new();
    let cancel_at = Mutex::new(None);
    let out = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(30));
            if let Ok(mut g) = cancel_at.lock() {
                *g = Some(Instant::now());
            }
            token.cancel();
        });
        scan(&fs, fs.inner().mounts(), &config(4), &token, &|_| {})
    });
    let done = Instant::now();
    assert!(matches!(out, ScanOutcome::Cancelled));
    let at = cancel_at.lock().ok().and_then(|g| *g);
    let latency = at.map_or(Duration::ZERO, |t| done.duration_since(t));
    assert!(latency < Duration::from_millis(500), "latency {latency:?}");
}

// covers: SCAN-020
#[test]
fn single_worker_and_many_workers_both_complete() {
    let fs = generate(&GenSpec::wide(8, 1000));
    let a = run(&fs, &config(1));
    let b = run(&fs, &config(16));
    assert!(a.same_content_as(&b));
}
