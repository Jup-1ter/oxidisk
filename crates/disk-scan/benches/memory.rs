//! Heap footprint of 100k and 1M node snapshots (MEM-001).
//!
//! Run with `cargo bench -p disk-scan --bench memory`. Builds the snapshots
//! from the fake generator and prints the capacity-based size of every table,
//! then fails if the node record or the 1M total exceeds the MEM-001 limits.
//! No allocator instrumentation is used, so the numbers are lower bounds
//! (allocator overhead and inline fields are not counted).

use std::mem::size_of;
use std::num::NonZeroUsize;
use std::process::ExitCode;

use disk_core::snapshot::{MemoryUsage, NodeRec};
use disk_scan::fake::{GenSpec, generate};
use disk_scan::{CancelToken, ScanConfig, ScanOutcome, scan};

/// MEM-001: at most 64 bytes per node record.
const MAX_RECORD: usize = 64;
/// MEM-001: about 150 MB for a 1M-node snapshot, including names and tables.
const MAX_TOTAL: usize = 150 * 1024 * 1024;

fn main() -> ExitCode {
    let record = size_of::<NodeRec>();
    println!("node record: {record} B (limit {MAX_RECORD} B)");
    let mut ok = record <= MAX_RECORD;

    for requested in [100_000_usize, 1_000_000] {
        let fs = generate(&GenSpec {
            max_depth: 8,
            dirs_per_dir: (2, 6),
            files_per_dir: (8, 60),
            ..GenSpec::wide(42, requested)
        });
        let mut cfg = ScanConfig::new("/");
        cfg.workers = NonZeroUsize::new(8).unwrap_or(NonZeroUsize::MIN);
        let ScanOutcome::Completed(snapshot) =
            scan(&fs, fs.mounts(), &cfg, &CancelToken::new(), &|_| {})
        else {
            unreachable!("the fake scan completes");
        };
        report(requested, snapshot.len(), snapshot.memory_usage(), &mut ok);
    }

    if ok {
        ExitCode::SUCCESS
    } else {
        eprintln!("MEM-001 exceeded");
        ExitCode::FAILURE
    }
}

/// Prints the breakdown of one snapshot and updates the verdict.
fn report(requested: usize, nodes: usize, usage: MemoryUsage, ok: &mut bool) {
    println!("{requested} requested entries: {nodes} nodes");
    println!(
        "  node records  {:>12} B  ({} B/record, {} B/node allocated)",
        usage.node_records,
        size_of::<NodeRec>(),
        usage.bytes_per_node(nodes)
    );
    println!("  names         {:>12} B", usage.names);
    println!("  file_ids      {:>12} B", usage.file_ids);
    println!("  age           {:>12} B", usage.age_histograms);
    println!("  symlinks      {:>12} B", usage.symlinks);
    println!("  errors        {:>12} B", usage.errors);
    println!("  hardlinks     {:>12} B", usage.hardlinks);
    println!("  filesystems   {:>12} B", usage.filesystems);
    println!("  mount table   {:>12} B", usage.mount_table);
    println!("  warnings      {:>12} B", usage.warnings);
    println!("  root path     {:>12} B", usage.root_path);
    println!(
        "  total         {:>12} B  ({}, {} B/node)",
        usage.total(),
        mib(usage.total()),
        usage.total() / nodes.max(1)
    );
    if requested >= 1_000_000 && usage.total() > MAX_TOTAL {
        println!("  over the {} limit", mib(MAX_TOTAL));
        *ok = false;
    }
}

/// Bytes as MiB with one decimal, using integer arithmetic.
fn mib(bytes: usize) -> String {
    const MIB: usize = 1024 * 1024;
    format!("{}.{} MiB", bytes / MIB, (bytes % MIB) * 10 / MIB)
}
