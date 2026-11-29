# 0007 — Age model

- Status: accepted
- Date: 2026-11-29
- Requirements: METR-030…033, STAT-004, MAP-002 (age colour), MAP-003
- Supersedes / superseded by: -

## Context

Age must be additive per directory (METR-032), deterministic (METR-031), and give mean, median and "bytes older than T" without combining children's means (METR-033).

## Decision

1. **Timestamp.** Age uses mtime only in the snapshot. Birth time is shown in the Details panel on demand where the platform provides it; it is not stored and not aggregated in v1. atime and ctime are never used for age.
2. **Reference time.** `Snapshot::reference_time` = wall clock at scan start, stored as seconds since the epoch. `age = reference_time − mtime` in whole seconds.
3. **Buckets** (upper bounds, exclusive), fixed constants in `disk_core::age`:

   | # | Label | Upper bound (seconds) |
   |---|---|---|
   | 0 | < 1 day | 86 400 |
   | 1 | < 1 week | 604 800 |
   | 2 | < 1 month | 2 592 000 (30 d) |
   | 3 | < 3 months | 7 862 400 (91 d) |
   | 4 | < 6 months | 15 724 800 (182 d) |
   | 5 | < 1 year | 31 536 000 (365 d) |
   | 6 | < 2 years | 63 072 000 (730 d) |
   | 7 | < 5 years | 157 766 400 (1826 d) |
   | 8 | ≥ 5 years | — |

   Negative age (mtime in the future) goes into bucket 0 and is counted in `future_files`. Unknown mtime goes into a separate `unknown` slot, not into any bucket.
4. **What is counted.** Only non-directory entries that carry bytes (the same set as `inodes` in ADR-0005). Directory own sizes are not in the histogram. So `Σ buckets.alloc + unknown.alloc = alloc_total − Σ own sizes of directories in the subtree`; this identity is a property test.
5. **`AgeHist`** (per directory, side table `dir_age`): `alloc: [u64; 9]`, `files: [u32; 9]`, `unknown_alloc: u64`, `unknown_files: u32`, `future_files: u32`, `age_weighted: u128` (Σ alloc × max(age, 0) over known entries). Additive: parent = Σ children + own files. About 128 bytes per directory.
6. **Derived values** (`disk_core::age`):
   - mean age = `age_weighted / Σ alloc` (known entries only); `None` if no bytes.
   - approximate median: find the bucket where cumulative allocated bytes reach half; interpolate linearly inside it; in bucket 8 return "≥ 5 years" (`AgeEstimate::AtLeast(bound)`), not a number.
   - bytes older than T: T is one of the 8 bounds; sum of buckets at or above it. Exact.
7. **Colour scheme "Age"** (M4) maps the file's own bucket to 9 colours; for directory cells the median bucket.

## Consequences

- Deterministic results from a saved scan (the reference time is saved).
- "Older than T" only on bucket boundaries; arbitrary T would need per-file data (not stored).
- Tests: additivity proptest, the identity in 4, median interpolation cases, future and unknown mtimes, fixed reference time in tests (never `SystemTime::now()` in assertions).

## Verification

Arithmetic and properties are verified by tests in M2.
