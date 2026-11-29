//! Scan configuration and cancellation.

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::exclude::Exclusions;

/// Upper bound of the default worker count (ADR-0002).
const DEFAULT_MAX_WORKERS: usize = 16;

/// How the scanner treats mount boundaries (spec SCAN-014).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MountPolicy {
    /// Do not enter a directory whose mount differs from the scan root's
    /// mount (default).
    #[default]
    StayOnMount,
    /// Enter other mounts only if they belong to the same filesystem as the
    /// scan root's mount (bind mounts, subvolumes). A mount that is missing
    /// from the mount list is treated as a different filesystem.
    StayOnFilesystem,
    /// Enter every mount. Pseudo filesystems still need
    /// [`ScanConfig::include_pseudo`]; automounts are never entered.
    CrossAll,
}

/// Parameters of one scan.
#[derive(Debug, Clone)]
pub struct ScanConfig {
    /// Directory (or file) to scan. Symbolic links are not followed, not even
    /// this one.
    pub root: PathBuf,
    /// Mount boundary policy.
    pub mount_policy: MountPolicy,
    /// Enter pseudo filesystems (proc, sysfs, …) that the mount policy allows.
    /// Without it they are recorded as skipped (spec SCAN-014).
    pub include_pseudo: bool,
    /// Entries to leave out (spec SCAN-015).
    pub exclusions: Exclusions,
    /// Number of worker threads (spec SCAN-020).
    pub workers: NonZeroUsize,
}

impl ScanConfig {
    /// A configuration with defaults: stay on the mount, skip pseudo
    /// filesystems, no exclusions, [`default_workers`] workers.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            mount_policy: MountPolicy::default(),
            include_pseudo: false,
            exclusions: Exclusions::default(),
            workers: default_workers(),
        }
    }
}

/// Available parallelism, capped at 16 (ADR-0002).
#[must_use]
pub fn default_workers() -> NonZeroUsize {
    let n = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    NonZeroUsize::new(n.min(DEFAULT_MAX_WORKERS)).unwrap_or(NonZeroUsize::MIN)
}

/// Cooperative cancellation flag shared between a scan and its controller.
///
/// Clones share the flag. Cancelling is irreversible for the token.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// A token that is not cancelled.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation of every scan observing this token.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Whether cancellation was requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}
