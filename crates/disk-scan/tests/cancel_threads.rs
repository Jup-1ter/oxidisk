//! Cancelled and completed scans release their worker threads (REL-004).
//!
//! Lives in its own test binary so that no other test's scan threads are
//! alive while the thread list is inspected.

#![cfg(target_os = "linux")]

use std::fs;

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

// covers: REL-004, SCAN-021
#[test]
fn no_worker_threads_survive_a_scan() {
    assert_eq!(scan_workers_alive(), 0);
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
        assert_eq!(scan_workers_alive(), 0, "after {after}: threads left");
    }
}
