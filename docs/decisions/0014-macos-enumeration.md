# 0014 — macOS directory enumeration

- Status: proposed (decided for implementation; acceptance after the Mac benchmark, which is suspended, ADR-0016)
- Date: 2026-11-29
- Requirements: PERF-001, MAC-003, SCAN-010
- Supersedes / superseded by: -

## Decision

v1 uses `readdir` + `fstatat` through `disk-platform-unix` (implemented in M1, `MacDirReader`). `getattrlistbulk(2)` is not implemented unless the Mac benchmark (`disk-cli scan` vs `du -s` on a warm home directory, testing.md §9) exceeds the PERF-001 gate (1.5×). If it does, a new task adds a `getattrlistbulk` path behind the same `DirReader`, chosen at runtime, with the `readdir` path kept as fallback and for comparison tests.

## Verification

Pending: the developer runs the PERF-001 comparison on the Mac and records it in `docs/plan.md`.
