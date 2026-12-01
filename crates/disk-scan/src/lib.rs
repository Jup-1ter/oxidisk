//! Parallel directory scanner (architecture §5). Generic over
//! [`disk_core::ports::DirReader`]; contains no OS-specific code.
//!
//! [`scan`] walks a tree on a dedicated thread pool (ADR-0002), reports
//! coalesced progress, and returns a [`Snapshot`]: nodes in depth-first
//! preorder with sizes aggregated per subtree. The result depends only on
//! the filesystem content, never on thread scheduling (ADR-0006).
//!
//! With the `fake-fs` feature, [`fake`] provides an in-memory filesystem for
//! tests.

mod config;
mod event;
mod exclude;
#[cfg(any(test, feature = "fake-fs"))]
pub mod fake;
mod finalize;
mod progress;
mod walk;

#[cfg(test)]
mod tests;

use std::time::{Instant, SystemTime};

use disk_core::ports::{DirReader, EntryError, EntryErrorKind, EntryKind, MountInfo};
use disk_core::snapshot::Snapshot;

pub use config::{CancelToken, MountPolicy, ScanConfig, default_workers};
pub use event::{ScanEvent, ScanProgress, ScanState, ScanSummary, ScanWarning};
pub use exclude::Exclusions;

/// Converts an index to `u32`. Callers have established that counts fit
/// (`finalize` rejects results with more than `u32::MAX` nodes); the
/// saturation only exists to avoid a lossy cast.
pub(crate) fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// How long [`scan`] waits for its worker threads to exit after the walk.
const POOL_EXIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Outcome of [`scan`].
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "one value per scan; boxing the result would only complicate callers"
)]
pub enum ScanOutcome {
    /// The scan finished; the result may still contain per-entry errors.
    Completed(Snapshot),
    /// The scan was cancelled; no partial data is returned (spec SCAN-021).
    Cancelled,
    /// The root itself is unusable (cannot be inspected, no metadata), or
    /// the result exceeds the supported size.
    Failed(EntryError),
}

/// Counts worker threads that have exited, so [`scan`] can return only after
/// the pool is really gone (spec REL-004).
#[derive(Debug, Default)]
struct ExitGate {
    exited: std::sync::Mutex<usize>,
    cv: std::sync::Condvar,
}

impl ExitGate {
    fn note_exit(&self) {
        *progress::lock(&self.exited) += 1;
        self.cv.notify_all();
    }

    fn wait_for(&self, workers: usize, timeout: std::time::Duration) {
        let guard = progress::lock(&self.exited);
        // The timeout only guards against a stuck platform thread join; the
        // result is valid either way.
        drop(
            self.cv
                .wait_timeout_while(guard, timeout, |n| *n < workers)
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }
}

const fn io_error() -> EntryError {
    EntryError {
        kind: EntryErrorKind::Io,
        os_code: None,
    }
}

/// Scans `config.root` through `reader`.
///
/// `mounts` is the mount table used by the mount policy (ADR-0003); entry
/// metadata carries only a token. `on_event` is called from the calling
/// thread (for [`ScanEvent::Started`] and [`ScanEvent::Completed`]) and from
/// a sampler thread (for progress and warnings), never concurrently. It
/// must return quickly.
///
/// The call blocks until the scan is finished or cancelled and all worker
/// threads are gone. A cancelled scan drops all partial data.
pub fn scan<R: DirReader>(
    reader: &R,
    mounts: &[MountInfo],
    config: &ScanConfig,
    cancel: &CancelToken,
    on_event: &(dyn Fn(ScanEvent) + Sync),
) -> ScanOutcome {
    scan_at(reader, mounts, config, cancel, on_event, SystemTime::now())
}

/// [`scan`] with the reference time of age values injected (ADR-0007).
///
/// Tests use this to make age assertions independent of the wall clock; the
/// public scanner always uses the wall clock at scan start.
pub(crate) fn scan_at<R: DirReader>(
    reader: &R,
    mounts: &[MountInfo],
    config: &ScanConfig,
    cancel: &CancelToken,
    on_event: &(dyn Fn(ScanEvent) + Sync),
    started_at: SystemTime,
) -> ScanOutcome {
    if cancel.is_cancelled() {
        return ScanOutcome::Cancelled;
    }
    let start = Instant::now();
    on_event(ScanEvent::Started);

    let (mut root_raw, root_dir) = match reader.root(&config.root) {
        Ok(r) => r,
        Err(e) => return ScanOutcome::Failed(e),
    };
    let root_mount = match &root_raw.meta {
        Ok(m) => m.mount,
        Err(e) => return ScanOutcome::Failed(e.clone()),
    };
    let root_is_dir = root_raw.kind == EntryKind::Dir;
    // MAC-003: a dataless root is recorded but never listed.
    let root_dataless = root_raw.meta.as_ref().is_ok_and(|meta| meta.flags.dataless);

    let shared = progress::Shared::default();
    let stop = progress::Stop::default();
    let walk = walk::Walk::new(reader, mounts, config, cancel, &shared, root_mount);
    let root_name = config.root.file_name().unwrap_or_default().to_os_string();
    root_raw.name = root_name;
    let root_rec = walk.root_rec(root_raw, root_dir.is_some());

    let finalized = std::thread::scope(|ts| {
        ts.spawn(|| progress::run_sampler(&shared, &stop, start, on_event));
        let _stop_on_exit = progress::StopOnDrop(&stop);

        let records = match (root_dir, root_is_dir) {
            (Some(dir), true) if !root_dataless => match run_pool(walk, dir, config, cancel) {
                Ok(Some(records)) => records,
                Ok(None) => return Ok(None),
                Err(e) => return Err(e),
            },
            _ => vec![None],
        };
        if cancel.is_cancelled() {
            return Ok(None);
        }
        shared
            .finalizing
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let mut result = finalize::finalize(
            root_rec,
            records,
            mounts,
            reader.capabilities(),
            config.root.clone(),
            started_at,
            shared.take_warnings(),
        )
        .map_err(|_| io_error())?;
        // Taken after `finalize` returns so that the reported wall time covers
        // the whole scan, aggregation included (spec SCAN-022).
        result = result.with_elapsed(start.elapsed());
        Ok(Some(result))
    });

    match finalized {
        Ok(Some(result)) => {
            on_event(ScanEvent::Completed(*result.summary()));
            ScanOutcome::Completed(result)
        }
        Ok(None) => ScanOutcome::Cancelled,
        Err(e) => ScanOutcome::Failed(e),
    }
}

/// Runs the walk on a dedicated pool and waits for the pool to be gone.
/// `Ok(None)` means cancelled.
fn run_pool<R: DirReader>(
    walk: walk::Walk<'_, R>,
    dir: R::Dir,
    config: &ScanConfig,
    cancel: &CancelToken,
) -> Result<Option<Vec<Option<walk::DirRecord>>>, EntryError> {
    let workers = config.workers.get();
    let gate = std::sync::Arc::new(ExitGate::default());
    let exit_gate = std::sync::Arc::clone(&gate);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
        .thread_name(|i| format!("dscan-w{i}"))
        .exit_handler(move |_| exit_gate.note_exit())
        .build()
        .map_err(|_| io_error())?;
    let records = walk::run(walk, &pool, dir, &config.root);
    drop(pool);
    gate.wait_for(workers, POOL_EXIT_TIMEOUT);
    if cancel.is_cancelled() {
        return Ok(None);
    }
    Ok(records)
}
