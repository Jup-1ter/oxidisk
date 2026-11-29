//! Scan time over a 1M-entry in-memory tree (`cargo bench -p disk-scan`).
//!
//! Measures the scanner itself (walk + finalize) with the reader's cost
//! reduced to memory copies; real-disk numbers come from the platform
//! readers (PERF-001).

#![expect(
    missing_docs,
    reason = "`criterion_group!` generates an undocumented public function"
)]

use std::num::NonZeroUsize;
use std::time::Duration;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use disk_scan::fake::{GenSpec, generate};
use disk_scan::{CancelToken, ScanConfig, ScanOutcome, scan};

fn scan_fake(c: &mut Criterion) {
    let fs = generate(&GenSpec {
        max_depth: 8,
        dirs_per_dir: (2, 6),
        files_per_dir: (8, 60),
        ..GenSpec::wide(42, 1_000_000)
    });
    let entries = fs.entry_count() as u64;
    let mut group = c.benchmark_group("scan_fake");
    group.throughput(Throughput::Elements(entries));
    group.sample_size(10);
    group.measurement_time(Duration::from_secs(20));
    for workers in [1_usize, 4, 8, 16] {
        let mut cfg = ScanConfig::new("/");
        cfg.workers = NonZeroUsize::new(workers).unwrap_or(NonZeroUsize::MIN);
        group.bench_function(format!("{entries}_entries/{workers}_workers"), |b| {
            b.iter(|| {
                let out = scan(&fs, fs.mounts(), &cfg, &CancelToken::new(), &|_| {});
                assert!(matches!(out, ScanOutcome::Completed(_)));
            });
        });
    }
    group.finish();
}

criterion_group!(benches, scan_fake);
criterion_main!(benches);
