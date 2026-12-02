//! Expand-all cost over a 1M-entry tree (`cargo bench -p disk-app`).
//!
//! Records the release-mode cost of expanding every directory of the view
//! (TREE-002, TREE-003). Building the snapshot is part of the setup, not the
//! measured routine.

#![expect(
    missing_docs,
    reason = "`criterion_group!` generates an undocumented public function"
)]
#![expect(
    clippy::panic,
    reason = "bench setup fails loudly when the fake scan does not complete"
)]

use std::time::Duration;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use disk_app::{ExpandAll, TreeModel};
use disk_core::snapshot::Snapshot;
use disk_scan::fake::{GenSpec, generate};
use disk_scan::{CancelToken, ScanConfig, ScanOutcome};

fn snapshot() -> Snapshot {
    let fs = generate(&GenSpec {
        max_depth: 8,
        dirs_per_dir: (2, 6),
        files_per_dir: (8, 60),
        ..GenSpec::wide(42, 1_000_000)
    });
    let config = ScanConfig::new("/");
    match disk_scan::scan(&fs, fs.mounts(), &config, &CancelToken::new(), &|_| {}) {
        ScanOutcome::Completed(snapshot) => snapshot,
        other => panic!("scan did not complete: {other:?}"),
    }
}

fn tree_model(c: &mut Criterion) {
    let snapshot = snapshot();
    let root = snapshot.root();
    let rows = snapshot.len();
    let mut group = c.benchmark_group("tree_model");
    group.sample_size(10);
    group.measurement_time(Duration::from_secs(20));
    group.bench_function(format!("expand_all/{rows}_rows"), |b| {
        b.iter_batched(
            || {
                let mut model = TreeModel::default();
                model.rebuild(&snapshot, root);
                model
            },
            |mut model| {
                let result = model.expand_all(&snapshot, root, root, usize::MAX);
                assert_eq!(result, ExpandAll::Expanded);
                assert_eq!(model.rows().len(), rows);
            },
            BatchSize::SmallInput,
        );
    });
    group.finish();
}

criterion_group!(benches, tree_model);
criterion_main!(benches);
