//! Shared progress counters and the coalescing sampler thread (ADR-0002).

#![expect(
    clippy::redundant_pub_crate,
    reason = "conflicts with `unreachable_pub`: items are shared inside the crate only"
)]

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::event::{ScanEvent, ScanProgress, ScanState, ScanWarning};

/// Sampling period: at most 20 events per second (spec SCAN-022).
pub(crate) const SAMPLE_INTERVAL: Duration = Duration::from_millis(50);

/// Warning events waiting for the sampler; further ones are only kept in the result.
const MAX_PENDING_WARNINGS: usize = 256;

/// Locks a mutex, ignoring poisoning (the data is plain counters and lists).
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// State shared by workers (writers) and the sampler (reader).
#[derive(Debug, Default)]
pub(crate) struct Shared {
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub errors: AtomicU64,
    pub apparent: AtomicU64,
    pub allocated: AtomicU64,
    pub finalizing: AtomicBool,
    pub current: Mutex<PathBuf>,
    /// Every warning, for the result.
    all_warnings: Mutex<Vec<ScanWarning>>,
    /// Warnings not yet delivered as events.
    pending: Mutex<VecDeque<ScanWarning>>,
}

impl Shared {
    /// Records a warning for the result and queues it for an event.
    pub(crate) fn warn(&self, warning: ScanWarning) {
        {
            let mut pending = lock(&self.pending);
            if pending.len() < MAX_PENDING_WARNINGS {
                pending.push_back(warning.clone());
            }
        }
        lock(&self.all_warnings).push(warning);
    }

    pub(crate) fn take_warnings(&self) -> Vec<ScanWarning> {
        std::mem::take(&mut *lock(&self.all_warnings))
    }

    fn snapshot(&self, start: Instant) -> ScanProgress {
        ScanProgress {
            current_path: lock(&self.current).clone(),
            files: self.files.load(Ordering::Relaxed),
            dirs: self.dirs.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
            apparent_bytes: self.apparent.load(Ordering::Relaxed),
            allocated_bytes: self.allocated.load(Ordering::Relaxed),
            elapsed: start.elapsed(),
            state: if self.finalizing.load(Ordering::Relaxed) {
                ScanState::Finalizing
            } else {
                ScanState::Scanning
            },
        }
    }
}

/// One-shot stop signal that wakes the sampler immediately.
#[derive(Debug, Default)]
pub(crate) struct Stop {
    flag: Mutex<bool>,
    cv: Condvar,
}

impl Stop {
    pub(crate) fn signal(&self) {
        *lock(&self.flag) = true;
        self.cv.notify_all();
    }

    /// Waits up to `timeout`; returns true if stop was signalled.
    fn wait(&self, timeout: Duration) -> bool {
        let guard = lock(&self.flag);
        let (guard, _) = self
            .cv
            .wait_timeout_while(guard, timeout, |stopped| !*stopped)
            .unwrap_or_else(PoisonError::into_inner);
        *guard
    }
}

/// Signals [`Stop`] when dropped, so a panicking walk cannot hang the sampler scope.
pub(crate) struct StopOnDrop<'a>(pub(crate) &'a Stop);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.signal();
    }
}

/// Sampler loop: one event per period, the first one immediately. Warnings
/// take every second slot while any are queued, so the total stays within
/// the rate limit.
pub(crate) fn run_sampler(
    shared: &Shared,
    stop: &Stop,
    start: Instant,
    on_event: &(dyn Fn(ScanEvent) + Sync),
) {
    let mut last_was_progress = false;
    loop {
        let warning = if last_was_progress {
            lock(&shared.pending).pop_front()
        } else {
            None
        };
        if let Some(w) = warning {
            on_event(ScanEvent::Warning(w));
            last_was_progress = false;
        } else {
            on_event(ScanEvent::Progress(shared.snapshot(start)));
            last_was_progress = true;
        }
        if stop.wait(SAMPLE_INTERVAL) {
            break;
        }
    }
}
