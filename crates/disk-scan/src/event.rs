//! Events reported while a scan runs (spec SCAN-022).

use std::path::PathBuf;
use std::time::Duration;

use disk_core::ports::EntryErrorKind;

/// Phase of a running scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanState {
    /// Directories are being read.
    Scanning,
    /// The walk is over; results are being deduplicated and aggregated.
    Finalizing,
}

/// A coalesced snapshot of scan progress.
///
/// Counters are running tallies taken before hard-link deduplication and
/// exclusion of secondaries; the final numbers are in the
/// [`ScanSummary`](crate::ScanSummary).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanProgress {
    /// Directory most recently started by a worker (approximate; workers race).
    pub current_path: PathBuf,
    /// Non-directory entries seen so far.
    pub files: u64,
    /// Directories seen so far (including ones that could not be read).
    pub dirs: u64,
    /// Failures recorded so far (spec SCAN-030).
    pub errors: u64,
    /// Sum of apparent sizes seen so far.
    pub apparent_bytes: u64,
    /// Sum of known allocated sizes seen so far (unknown sizes add nothing).
    pub allocated_bytes: u64,
    /// Time since the scan started.
    pub elapsed: Duration,
    /// Current phase.
    pub state: ScanState,
}

/// Something noteworthy that is not an error of one entry (spec SCAN-016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanWarning {
    /// An entry disappeared or changed between listing and inspection.
    EntryVanished {
        /// Path of the entry.
        path: PathBuf,
        /// `NotFound` or `ChangedDuringScan`.
        kind: EntryErrorKind,
    },
    /// An entry has more than one hard link but no file identity, so it could
    /// not be deduplicated and was counted normally (ADR-0006).
    MissingFileId {
        /// Path of the entry.
        path: PathBuf,
        /// Reported link count.
        link_count: u64,
    },
    /// A mount token that is not in the mount list was met while the policy
    /// needed its filesystem; it was treated as a different filesystem.
    UnknownMount {
        /// Path of the mount point.
        path: PathBuf,
    },
}

impl ScanWarning {
    /// Deterministic sort key (path, variant) for result ordering.
    pub(crate) fn sort_key(&self) -> (&std::path::Path, u8) {
        match self {
            Self::EntryVanished { path, .. } => (path, 0),
            Self::MissingFileId { path, .. } => (path, 1),
            Self::UnknownMount { path } => (path, 2),
        }
    }
}

/// Final totals of a completed scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanSummary {
    /// Non-directory names counted (hard-link secondaries included).
    pub files: u64,
    /// Directories counted (the root included).
    pub dirs: u64,
    /// Number of recorded entry errors.
    pub errors: u64,
    /// Total apparent size.
    pub apparent_bytes: u64,
    /// Total allocated size; a lower bound if [`Self::allocated_unknown`].
    pub allocated_bytes: u64,
    /// Some contributing allocated size was unknown.
    pub allocated_unknown: bool,
    /// Some part of the tree could not be read; totals are lower bounds.
    pub incomplete: bool,
    /// Wall time of the whole scan, including `finalize`.
    pub elapsed: Duration,
}

/// Event delivered to the `on_event` callback of [`scan`](crate::scan).
///
/// There are no per-entry events. Progress is coalesced to at most one event
/// per 50 ms; `Started` and the first `Progress` are sent immediately.
/// `Warning` events are advisory and rate limited: the complete list is
/// [`ScanResult::warnings`](crate::ScanResult::warnings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanEvent {
    /// The scan began.
    Started,
    /// Coalesced progress.
    Progress(ScanProgress),
    /// A warning (rate limited).
    Warning(ScanWarning),
    /// The scan finished; final totals.
    Completed(ScanSummary),
}
