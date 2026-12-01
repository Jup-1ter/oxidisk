//! Events reported while a scan runs (spec SCAN-022).

use std::path::PathBuf;
use std::time::Duration;

pub use disk_core::snapshot::{ScanWarning, Summary as ScanSummary};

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

/// Event delivered to the `on_event` callback of [`scan`](crate::scan).
///
/// There are no per-entry events. Progress is coalesced to at most one event
/// per 50 ms; `Started` and the first `Progress` are sent immediately.
/// `Warning` events are advisory and rate limited: the complete list is
/// [`Snapshot::warnings`](disk_core::snapshot::Snapshot::warnings).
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
