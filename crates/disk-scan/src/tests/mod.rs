//! Fake-FS and property tests of the scanner (docs/testing.md §3, §4).

#![expect(
    clippy::redundant_pub_crate,
    reason = "shared test helpers; conflicts with `unreachable_pub`"
)]

mod events;
mod matrix;
mod mounts;
mod props;

use std::num::NonZeroUsize;
use std::path::Path;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use disk_core::ports::{DirReader, EntryErrorKind, MountInfo};
use disk_core::snapshot::{NodeId, NodeRec, Snapshot};

use crate::fake::FakeFs;
use crate::{CancelToken, ScanConfig, ScanOutcome, scan_at};

/// Config rooted at `/` with `workers` threads.
pub(super) fn config(workers: usize) -> ScanConfig {
    let mut c = ScanConfig::new("/");
    c.workers = NonZeroUsize::new(workers).unwrap_or(NonZeroUsize::MIN);
    c
}

/// Fixed reference time for age values, so tests never depend on the clock
/// (ADR-0007).
pub(super) fn reference() -> SystemTime {
    UNIX_EPOCH + Duration::from_hours(500_000)
}

/// Scans `fs` with `cfg`; panics unless the scan completes.
pub(super) fn run(fs: &FakeFs, cfg: &ScanConfig) -> Snapshot {
    run_at(fs, cfg, reference())
}

/// Scans `fs` with an injected reference time.
pub(super) fn run_at(fs: &FakeFs, cfg: &ScanConfig, reference: SystemTime) -> Snapshot {
    run_reader(fs, fs.mounts(), cfg, reference)
}

/// Scans any reader with an injected reference time.
pub(super) fn run_reader<R: DirReader>(
    reader: &R,
    mounts: &[MountInfo],
    cfg: &ScanConfig,
    reference: SystemTime,
) -> Snapshot {
    let out = scan_at(reader, mounts, cfg, &CancelToken::new(), &|_| {}, reference);
    match out {
        ScanOutcome::Completed(r) => r,
        other => panic!("scan did not complete: {other:?}"),
    }
}

/// The record of `id`; panics if it does not belong to the snapshot.
pub(super) fn node(res: &Snapshot, id: NodeId) -> &NodeRec {
    res.node(id)
        .unwrap_or_else(|| panic!("node {id} is not in the snapshot"))
}

/// The root record.
pub(super) fn root(res: &Snapshot) -> &NodeRec {
    node(res, NodeId::ROOT)
}

/// Number of errors of one class (the snapshot stores a fixed array).
pub(super) fn error_count(res: &Snapshot, kind: EntryErrorKind) -> u64 {
    let index = match kind {
        EntryErrorKind::PermissionDenied(_) => 0,
        EntryErrorKind::NotFound => 1,
        EntryErrorKind::Io => 2,
        EntryErrorKind::BrokenSymlink => 3,
        EntryErrorKind::ChangedDuringScan => 4,
        EntryErrorKind::MetadataUnavailable => 5,
        EntryErrorKind::FilesystemUnavailable => 6,
    };
    res.error_counts().get(index).copied().unwrap_or(0)
}

/// Finds the node at an absolute fake path.
pub(super) fn at(res: &Snapshot, path: impl AsRef<Path>) -> NodeId {
    let mut cur = NodeId::ROOT;
    for comp in path.as_ref().components() {
        if let std::path::Component::Normal(name) = comp {
            cur = res
                .children(cur)
                .find(|&c| res.name(c) == Some(name))
                .unwrap_or_else(|| panic!("no node {:?}", path.as_ref()));
        }
    }
    cur
}

/// Whether the path exists in the result.
pub(super) fn exists(res: &Snapshot, path: impl AsRef<Path>) -> bool {
    let mut cur = NodeId::ROOT;
    for comp in path.as_ref().components() {
        if let std::path::Component::Normal(name) = comp {
            match res.children(cur).find(|&c| res.name(c) == Some(name)) {
                Some(c) => cur = c,
                None => return false,
            }
        }
    }
    true
}
