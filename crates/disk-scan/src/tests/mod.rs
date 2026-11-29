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

use crate::fake::FakeFs;
use crate::{CancelToken, NodeId, ScanConfig, ScanOutcome, ScanResult, scan};

/// Config rooted at `/` with `workers` threads.
pub(super) fn config(workers: usize) -> ScanConfig {
    let mut c = ScanConfig::new("/");
    c.workers = NonZeroUsize::new(workers).unwrap_or(NonZeroUsize::MIN);
    c
}

/// Scans `fs` with `cfg`; panics unless the scan completes.
pub(super) fn run(fs: &FakeFs, cfg: &ScanConfig) -> ScanResult {
    let out = scan(fs, fs.mounts(), cfg, &CancelToken::new(), &|_| {});
    match out {
        ScanOutcome::Completed(r) => r,
        other => panic!("scan did not complete: {other:?}"),
    }
}

/// Finds the node at an absolute fake path.
pub(super) fn at(res: &ScanResult, path: impl AsRef<Path>) -> NodeId {
    let mut cur = NodeId::ROOT;
    for comp in path.as_ref().components() {
        if let std::path::Component::Normal(name) = comp {
            cur = res
                .children(cur)
                .find(|&c| res.name(c) == name)
                .unwrap_or_else(|| panic!("no node {:?}", path.as_ref()));
        }
    }
    cur
}

/// Whether the path exists in the result.
pub(super) fn exists(res: &ScanResult, path: impl AsRef<Path>) -> bool {
    let mut cur = NodeId::ROOT;
    for comp in path.as_ref().components() {
        if let std::path::Component::Normal(name) = comp {
            match res.children(cur).find(|&c| res.name(c) == name) {
                Some(c) => cur = c,
                None => return false,
            }
        }
    }
    true
}
