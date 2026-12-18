# 0005 — Snapshot layout and metric semantics

- Status: accepted (item 10 added 2026-12-02; its macOS part is deferred, ADR-0016)
- Date: 2026-11-29
- Requirements: METR-003, METR-004, METR-010…012, MAC-003, SCAN-031, SCAN-032, MEM-001, PERF-003
- Supersedes / superseded by: -

## Context

M1 produces `disk_scan::ScanResult`: nodes in preorder with `parent`/`subtree_len`, names in a `NameArena`, own and total sizes, side lists for errors and symlinks. Node size is about 80 bytes with `Option`s. M2 needs the compact, immutable `Snapshot` of architecture §4 that every upper layer (app, cleanup, analytics, persistence) reads. The `du` oracle (M1) showed that counting directory own sizes matches `du` for allocated size exactly and deviates from `du --apparent-size` by exactly the directory sizes.

## Options

| Option | Pros | Cons | Cost of changing later |
|---|---|---|---|
| Keep `ScanResult` as the model | no work | 80+ bytes/node, `Option` per field, lives in `disk-scan` (cleanup and app would depend on the scanner's model) | high once M4 code uses it |
| Compact `Snapshot` in `disk-core`, own sizes derived | ≤ 64 bytes/node; one model for all crates | finalize rewrite | low (internal) |
| Compact `Snapshot`, own sizes stored | O(1) own size | +16 bytes/node | low |

## Decision

1. **Location.** `Snapshot`, `NodeId`, `NodeFlags`, `NodeKind` move to a new module `disk_core::snapshot`. `disk-scan::finalize` builds a `disk_core::snapshot::Snapshot` through a `SnapshotBuilder` that also lives in `disk-core` (so persistence and `with_subtrees_replaced` reuse it). `ScanResult` is removed; `ScanOutcome::Completed` carries `Snapshot`. `disk-cli` is adapted in the same change.
2. **Node record** (`#[repr(C)]`, private fields, accessor methods):

   | Field | Type | Meaning |
   |---|---|---|
   | `parent` | `u32` | `u32::MAX` for the root |
   | `subtree_len` | `u32` | nodes in subtree incl. self |
   | `name` | `NameId` (u32) | index into the arena; name of node `i` is arena entry `i` |
   | `flags` | `u16` | `NodeFlags` (current M1 set; add new bits only at the end) |
   | `kind` | `u8` | `File`, `Dir`, `Symlink`, `Special` |
   | `error` | `u8` | `0` = none, else `EntryErrorKind as u8 + 1` |
   | `mtime` | `i64` | seconds since the Unix epoch; `i64::MIN` = unknown |
   | `alloc_total` | `u64` | counted allocated bytes of the subtree |
   | `apparent_total` | `u64` | counted apparent bytes of the subtree |
   | `files` | `u32` | non-directory names in the subtree |
   | `dirs` | `u32` | directories in the subtree, self included |
   | `inodes` | `u32` | non-directory entries that carry bytes (not `HARDLINK_SECONDARY`, not `NOT_COUNTED`) |

   Size 56 bytes (checked by a `const _: () = assert!(size_of::<NodeRec>() <= 64)`). Counters are `u32`; finalize fails with `EntryErrorKind::Io` "too many entries" past `u32::MAX - 1` nodes (already the M1 behaviour).
3. **Metric semantics (METR-003).** A directory's own size counts in its totals (as in M1 and `du` allocated). Own size is not stored: `own_alloc(id) = alloc_total(id) − Σ alloc_total(children)` (same for apparent), O(children). Names: "total" always means subtree, "own" means the entry itself; no unqualified `size`.
4. **METR-012.** names = `files`; unique inodes attributed to the subtree = `inodes`; bytes attributed = `alloc_total`. A secondary name adds 1 to `files`, 0 to `inodes` and bytes. `EXTERNAL_LINKS` as in M1.
5. **Order.** Children are sorted by `alloc_total` descending, ties by name bytes ascending, then preorder. Deterministic for equal input.
6. **Side tables** (each a `Vec<(NodeId, T)>` sorted by `NodeId`, lookup by binary search): `symlinks` (target as raw bytes or the error), `errors` (`EntryError`), `hardlinks` (secondary → canonical `NodeId`), `file_ids` (`FileId` of every entry whose reader reports one; amended 2026-12: it was only for directories and nodes with `link_count > 1`, which left plain files without an identity for CLEAN-041 re-verification and CLEAN-012 marks), `dir_age` (`AgeHist` per directory, ADR-0007), `filesystems` (`NodeId` of each subtree root whose filesystem differs from its parent's → index into `fs: Vec<FsInfo>`; filesystem of a node = nearest ancestor-or-self entry). Error counts per kind are a fixed array, not a `HashMap`.
7. **Header data.** `root_path: PathBuf` (canonicalized once at scan start), `reference_time` (scan start, ADR-0007), `fs: Vec<FsInfo { token: FsToken, mount_point, fs_type }>`, `summary` (counts, elapsed including finalize, completeness), `capabilities`.
8. **API.** `Snapshot: Send + Sync`, shared as `Arc<Snapshot>`. Navigation: `root()`, `parent(id)`, `children(id)` (iterator via `id+1` and `+subtree_len`), `subtree(id) -> Range<u32>`, `is_ancestor(a, b)` O(1), `path(id)`, `name(id) -> &OsStr`, `node_path(id) -> NodePath`, `resolve(&NodePath) -> Option<NodeId>` (walks children by name, O(depth × fan-out)). `NodePath` = `Vec<OsString>` of names below the root (empty = root).
9. **Replacement.** `Snapshot::with_subtrees_replaced(&self, replacements: Vec<(NodePath, Option<Snapshot>)>) -> Snapshot` rebuilds the whole node vector in one O(N) pass (`None` = subtree removed), re-runs hard-link canonical choice for affected groups, re-aggregates ancestors, re-sorts the affected sibling lists. Implemented in M5, but the builder is designed for it now.
10. **File identity (METR-010; amendment 2026-12-02).** `FileId` is `(volume, index)`: `index` is `st_ino`, and `volume` is the platform volume identity — what METR-010 calls the device. Linux uses `st_dev`. macOS uses the `statfs` fsid (`f_fsid`) of the directory that contains the entry, because on macOS 26 every member of an APFS volume group reports the same `st_dev` (`0x100000f`), so `st_dev` cannot separate the system and data volumes. The volume is taken from the containing directory (one `fstatfs` per opened directory, cached), not from the entry's `st_dev`. Hard-link dedup and the CLEAN-041 re-verification compare the whole `FileId` and therefore follow this definition without further changes. Mount-boundary logic is unaffected: it uses `MountToken` and `st_dev` to answer a different question (has the walk crossed a mount?).

   **Amendment 2026-12-03 (T5.2a).** The Linux part is tested: a scanned entry's `FileId` equals `FileId::new(st_dev, st_ino)` from `lstat` (`crates/disk-platform-linux/tests/file_id_scan.rs`). The macOS volume identity (`statfs` fsid) stays as decided above but is **deferred** under ADR-0016 while macOS development is suspended; it is neither implemented nor verified, and the darwin cross clippy is the only macOS check. While macOS is suspended, **no destructive code path may be reachable in a macOS build**: the macOS composition root provides no `Remover` and no trash backend, so the cleanup UI is hidden there (PLAT-004). CLEAN-041 re-verification therefore rests on the stated, tested Linux identity `(st_dev, st_ino)`.

## Consequences

- One model for app, cleanup, analytics, persistence; `disk-scan` stays the only producer.
- Own sizes cost O(children); the Details panel and the Tree View column for directories call it only for visible rows.
- Adding a field means a persistence format bump (ADR-0012).
- Must be tested: property tests in testing.md §4 (sum of children + own = total; flags propagate; preorder ranges); `du` oracle tests keep passing unchanged; MEM-001 benchmark.

## Verification

Design checked against the M1 model and oracle results. MEM-001 numbers are recorded in `docs/plan.md` when the M2 benchmark runs.
