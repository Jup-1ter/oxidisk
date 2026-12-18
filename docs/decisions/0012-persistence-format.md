# 0012 — Persistence and export format

- Status: accepted
- Date: 2026-11-29
- Requirements: SAVE-001, SAVE-002, DIFF-001, PLAT-003
- Supersedes / superseded by: -

Amendment (2026-12, before the first release): the extension is `.oxscn` and the magic `b"OXSCN\0\0\0"` (was `.dascan`/`DASCAN`), named after the program. The `file_ids` table now holds the identity of every entry (ADR-0005 item 6). The format version stays 1: no version of this program has been released, and files with the old magic are not read.

## Decision

1. **Saved scan file** (`.oxscn`): 16-byte header `b"OXSCN\0\0\0"` + `u32` format version (little endian) + `u32` flags (0), then a zstd-compressed (level 3) `postcard` encoding of `SavedSnapshotV1`, a serde DTO in a new crate `disk-persist` (depends on `disk-core`, `serde`, `postcard`, `zstd`). The DTO is separate from the in-memory types; `disk-core` gets no serde dependency.
2. **Content:** everything in the snapshot (ADR-0005): node records field by field, names as raw encoded bytes (`OsStr::as_encoded_bytes`; on load, bytes that are not valid for the platform are rejected only on Windows, which is not a target), side tables, `reference_time`, root path bytes, filesystems, summary, capabilities, the producing app version string.
3. **Loading** validates every invariant before building the `Snapshot` through the `SnapshotBuilder` (preorder ranges, parent links, sums, sorted side tables). Invalid file → `PersistError::Corrupt(reason)`, never a panic. Unknown newer version → `PersistError::UnsupportedVersion(n)`. Older versions are migrated by explicit `fn migrate_vN_to_vN1` functions; v1 has none.
4. **Export (SAVE-002):** `disk-persist::export` writes JSON (`serde_json`, one object per node in preorder: `path`, `kind`, `alloc_total`, `apparent_total`, `files`, `dirs`, `mtime`, `flags` as strings) and CSV (`csv` crate, same columns, header row). Non-UTF-8 paths: JSON and CSV carry the lossy string plus a `path_bytes_hex` column/field only when lossy.
5. **Comparison (DIFF-001)** works on two loaded snapshots by `NodePath`, in `disk-core::diff`; no format involvement.

## Consequences

Snapshot field changes require a version bump and a migration test. Round-trip property test: random snapshot → save → load → `same_content_as`.
