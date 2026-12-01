//! Cancelled and completed scans release their worker threads (REL-004).
//!
//! Lives in its own test binary so that no other test's scan threads are
//! alive while the thread list is inspected.

#![cfg(target_os = "linux")]

use std::fs;
use std::time::{Duration, Instant};

use disk_scan::fake::{CancelAfter, GenSpec, generate};
use disk_scan::{CancelToken, ScanConfig, ScanOutcome, scan};

/// Number of live threads of this process whose name starts with `dscan-w`.
fn scan_workers_alive() -> usize {
    let Ok(tasks) = fs::read_dir("/proc/self/task") else {
        return 0;
    };
    tasks
        .flatten()
        .filter_map(|t| fs::read_to_string(t.path().join("comm")).ok())
        .filter(|name| name.starts_with("dscan-w"))
        .count()
}

/// Asserts that the worker tasks are gone, allowing for the kernel to reap
/// them.
///
/// `scan` returns after every worker ran its exit handler, but the `/proc`
/// entry can outlive that by a scheduling interval when the machine is busy.
/// A short wait makes the test measure the guarantee instead of the reaping
/// latency.
fn assert_no_scan_workers(after: &str) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let alive = scan_workers_alive();
        if alive == 0 {
            return;
        }
        assert!(Instant::now() < deadline, "{after}: {alive} threads left");
        std::thread::sleep(Duration::from_millis(1));
    }
}

// covers: REL-004, SCAN-021
#[test]
fn no_worker_threads_survive_a_scan() {
    assert_no_scan_workers("before the first scan");
    let spec = GenSpec::wide(21, 4000);
    for (i, after) in [0_usize, 1, 5, 40, 120, usize::MAX].into_iter().enumerate() {
        let token = CancelToken::new();
        let reader = CancelAfter::new(generate(&spec), token.clone(), after);
        let mut cfg = ScanConfig::new("/");
        cfg.workers = std::num::NonZeroUsize::new(2 + i).unwrap_or(std::num::NonZeroUsize::MIN);
        let out = scan(&reader, generate(&spec).mounts(), &cfg, &token, &|_| {});
        if after == usize::MAX {
            assert!(matches!(out, ScanOutcome::Completed(_)));
        } else {
            assert!(matches!(out, ScanOutcome::Cancelled), "after {after}");
        }
        assert_no_scan_workers(&format!("after {after}"));
    }
}
