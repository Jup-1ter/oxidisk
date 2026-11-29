# 0002 — Scan concurrency model

- Status: accepted
- Date: 2026-11-29
- Requirements: SCAN-020, SCAN-021, SCAN-022, PERF-001, PERF-005, REL-004
- Supersedes / superseded by: -

## Context

Scanning is blocking metadata I/O (`getdents`/`readdir` + `stat` per entry). Parallelism helps on SSDs and warm caches because the kernel serves several directories at once. The number of workers must be bounded and configurable (SCAN-020), cancellation must take effect within 500 ms (PERF-005), and open OS resources must stay bounded.

## Options

| Option | Pros | Cons | Cost of changing later |
|---|---|---|---|
| Dedicated `rayon::ThreadPool`, one task per directory (`scope`/`spawn`) | Work stealing balances wide and deep trees; small code; well-known crate (MIT/Apache) | Tasks queue unboundedly in memory (one small handle per pending directory) | Low: confined to `disk-scan::walk` |
| Hand-written thread pool + shared queue | Full control | More code, own balancing bugs | Low |
| Async runtime (tokio) | — | File metadata I/O is blocking anyway; adds a runtime for nothing | Low |

## Decision

A dedicated `rayon::ThreadPool` with `workers` threads (default: available parallelism, capped at 16), created per scan and dropped at its end. One task per directory: the task reads the directory through `DirReader::read_dir`, records its entries, and spawns a task per child directory. Directory handles held by pending tasks must not pin OS resources: platform implementations open a directory only inside `read_dir` (path-based handles) and close it before returning.

Cancellation: a shared `AtomicBool` checked at task start and every 256 entries. A cancelled scan returns `Cancelled` and drops all partial results (SCAN-021).

Progress: workers update relaxed atomic counters (entries, files, dirs, errors, bytes) and the current path in a cheap slot (a `Mutex<PathBuf>` updated at most once per directory, with `try_lock`). A coalescer thread samples them every 50 ms and emits at most ~20 events per second (SCAN-022). The first event is sent at scan start (PERF-005).

## Consequences

- No async runtime in M1–M4. The GUI receives events over a channel from the scan thread.
- Result order depends on scheduling; determinism comes from `finalize` (ADR-0006, architecture §4.1), never from traversal order.
- Benchmarks must compare worker counts (1, 2, 4, 8, 16) on the reference trees before the default is final.

## Verification

Pending: M1 benchmark of scan time vs `du` (PERF-001) and cancel latency (PERF-005) on Linux and on the Mac.
