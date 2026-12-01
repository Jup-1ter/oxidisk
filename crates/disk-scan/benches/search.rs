//! Search time over a 1M-node in-memory snapshot (`cargo bench -p disk-scan`).
//!
//! Builds the snapshot once with the fake generator, then measures
//! `disk_core::find::matches` for a name substring (the normalization path)
//! and for a size filter alone (no name work).

#![expect(
    missing_docs,
    reason = "`criterion_group!` generates an undocumented public function"
)]

use std::num::NonZeroUsize;
use std::time::Duration;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use disk_core::find::{Query, matches};
use disk_scan::fake::{GenSpec, generate};
use disk_scan::{CancelToken, ScanConfig, ScanOutcome, scan};

fn search(c: &mut Criterion) {
    let fs = generate(&GenSpec {
        max_depth: 8,
        dirs_per_dir: (2, 6),
        files_per_dir: (8, 60),
        ..GenSpec::wide(42, 1_000_000)
    });
    let mut cfg = ScanConfig::new("/");
    cfg.workers = NonZeroUsize::new(8).unwrap_or(NonZeroUsize::MIN);
    let ScanOutcome::Completed(snapshot) =
        scan(&fs, fs.mounts(), &cfg, &CancelToken::new(), &|_| {})
    else {
        unreachable!("the fake scan completes");
    };
    let nodes = snapshot.len() as u64;

    let mut group = c.benchmark_group("find");
    group.sample_size(10);
    group.measurement_time(Duration::from_secs(20));
    group.throughput(Throughput::Elements(nodes));

    let name = Query {
        name_substring: Some("abc".to_owned()),
        ..Query::default()
    };
    group.bench_function("name_substring", |b| {
        b.iter(|| matches(&snapshot, &name).len());
    });

    let size = Query {
        min_size: Some(4096),
        ..Query::default()
    };
    group.bench_function("min_size", |b| {
        b.iter(|| matches(&snapshot, &size).len());
    });

    group.finish();
}

criterion_group!(benches, search);
criterion_main!(benches);
