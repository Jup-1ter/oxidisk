# Experiment log — `exp/tier1` (playbook T1.x, M2)

Maintained by the executing agent for the later full verification of this
experiment. It records decisions, deviations from the literal card text and
what is still unverified. Requirement IDs refer to [spec.md](spec.md).

- Branch: `exp/tier1`, based on `main` at `a0f0333` (2026-11-29).
- Executor: DeepSeek V4.1 Flash Free, Linux x86_64 sandbox, 2026-12-01.
- Nothing here is a substitute for the manual macOS run; no macOS behaviour is
  marked verified.

## Decisions and deviations

| Date | Card | Decision | Why |
|---|---|---|---|
| 2026-12-01 | T1.1 | `ScanSummary::elapsed` is taken in `scan` right after `finalize` returns; `finalize` no longer receives a duration. | Card text. The CLI already read `summary.elapsed`, so no CLI change was needed (card assumed a wall clock in `disk-cli`). |
| 2026-12-01 | T1.2 | JSON is serialized to memory before stdout is written; `ErrorKind::BrokenPipe` → exit 0, no stderr. | Keeps serializer errors distinct from I/O errors, so only real pipes are silenced. |
| 2026-12-01 | T1.3 | No `du_args()` per OS. | `testing.md` §3 mandates GNU coreutils `du` from the dev shell on both platforms; the flake dev shell provides it. The tests skip if `du` is not GNU. |
| 2026-12-01 | T1.3 | macOS oracle compiles; non-UTF-8 name, FIFO (`rustix` has no `mknodat` on apple) and SIGINT test (`/proc`) are `cfg(target_os = "linux")`. | `testing.md` §3: those cases are Linux-only/APFS-incompatible. |
| 2026-12-01 | G2 | Developer item 1 accepted; macOS runs (item 2/§9 checks) deferred; **ADR-0003 amendment accepted**; `plan.md` macOS-check line deferred with item 2. | Developer instruction 2026-12-01. Work continues per playbook §4 ("may continue while waiting"). |
| 2026-12-01 | T2.1 | `NodeSpec` carries final per-node values; `push_node(name, spec)` returns `NodeId`; the builder derives `Summary` and `error_counts` instead of trusting the caller. | One source of truth for derived totals; ADR-0005 §7. |
| 2026-12-01 | T2.1 | `build()` validates in this order: structure (preorder, subtree ranges, parents, child ranges), then side-table order/range, then consistency (child totals/counts, propagated flags, error record ↔ `errors` row, hard-link row ↔ flag and canonical, filesystem index bounds). | This order makes each test fail on the invariant it targets; no caller can build a tree the UI would misread. |
| 2026-12-01 | T2.1 | Extra invariants beyond the card: every directory and hard-link secondary needs a `file_ids` row (CLEAN-041); a hard-link canonical must exist, differ from the secondary and not itself be a secondary. | ADR-0005 §6 promises file identity for re-verification; chain canonicalisation would make cleanup re-checks ambiguous. |
| 2026-12-01 | T2.1 | Added `NameArena::reserve`; `SnapshotError::FileIdMissing`. `dir_age` (ADR-0007) is deferred to T2.5, when `AgeHist` exists. | Builder needs preallocation for large scans; no suitable age type yet. |
| 2026-12-01 | T2.1 | Warnings are not part of `Snapshot`: `ScanWarning` stays in `disk-scan`, but the CLI JSON report has a `warnings` key (oracle keys must not change). | ADR-0005 §7 does not list warnings. To resolve in T2.2, either move the warning type to `disk-core` or carry the list beside the snapshot; oracle keys stay unchanged either way. |
| 2026-12-01 | T2.1 | `Snapshot` has no `same_content_as` yet (M1 `ScanResult` has one; `disk-scan` tests and T5.6 use it). | Not in ADR-0005 §8; T2.2 adds it when `ScanResult` is removed. |
| 2026-12-01 | T2.2 | `ScanWarning` moved to `disk_core::snapshot` and is carried in `Snapshot`; the builder sorts by path/variant and deduplicates. `Summary` moved to core and is re-exported as `ScanSummary`. | ADR-0005 §7 header data; the complete warning list must survive the scan, and the CLI JSON keys stay unchanged. |
| 2026-12-01 | T2.2 | `Snapshot::with_elapsed` (const) and `same_content_as`; `elapsed` is measured in `scan` after `finalize` returns. | Keeps the T1.1 choice (SCAN-022) and restores the M1 determinism tests, ignoring `reference_time`/`elapsed`. |
| 2026-12-01 | T2.2 | `own_alloc` returns `None` when the node is `ALLOC_UNKNOWN` and all children are known; own sizes stay unstored (ADR-0005 §3). | SCAN-031: an entry whose metadata failed must not read as size 0. The scan never lists a directory after a metadata failure, so the rule is exact for scanner output. |
| 2026-12-01 | T2.2 | `file_ids` get rows for every directory and every hard-link candidate; `filesystems` gets a row for the root and each node whose fs token differs from its parent's; `fs` lists only mount-table entries the walk saw. | ADR-0005 §6; unknown tokens stay unknown (SCAN-031). |
| 2026-12-01 | T2.2 | Children are ordered by allocated total desc, then name bytes asc, then preorder; `inodes` counts non-directories with known metadata that are not hard-link secondaries. | ADR-0005 §5 and §4 (METR-012). |
| 2026-12-01 | T2.3 | `--json` gains a top-level `inodes`; human output gains `unique inodes:`. The value is the root's counter (unique non-directories with known metadata, secondaries excluded). | METR-012 keeps names, unique inodes and attributed bytes apart; the oracle keys are only added to, never changed. |
| 2026-12-01 | T2.3 | Attributed bytes stay `allocated_bytes` (the tree total); `hard_links.deduped_*` remain the per-name subtraction. | No new field needed; the oracle checks `inodes = files − secondary_names`. |
| 2026-12-01 | T2.4 | A dataless directory is recorded, counted with its own size, flagged `DATALESS` and never listed; the same applies when it is the scan root. | MAC-003; its contents are not on this device. This is not an error, so no `INCOMPLETE`. macOS runtime behavior still needs the §9 manual check. |
| 2026-12-01 | T2.5 | Age histograms count the same set as `inodes`: non-directories with known metadata that are not hard-link secondaries; unknown allocated size contributes 0 to bytes but still counts as a file. | ADR-0007 §4; keeps METR-032 additive and consistent with METR-012. |
| 2026-12-01 | T2.5 | Future mtimes (negative age) go to bucket 0 and to `future_files`; they add no `age_weighted` weight. Unknown mtimes go to `unknown_files`/`unknown_alloc`, never to a bucket. | ADR-0007 §3–§5; the two cases must stay distinguishable, and a negative age must not pull the mean down. |
| 2026-12-01 | T2.5 | Median interpolation uses the reached bucket's bounds and the fraction of bytes still needed; the unbounded last bucket returns `AgeEstimate::AtLeast(157_766_400)`. `older_than(i)` sums buckets above bound `i`. | METR-033; the value is approximate by construction, and the last bucket has no finite midpoint. |
| 2026-12-01 | T2.5 | `scan` keeps taking the wall clock; tests call the crate-private `scan_at(..., started_at)` with a fixed reference (`UNIX_EPOCH + 500 000 h`). `same_content_as` now also compares `dir_age`. | METR-031 determinism; age assertions must not race the clock, and two scans of the same tree must compare equal. |
| 2026-12-01 | T2.5 | Histograms are accumulated in a map keyed by preorder index: files add their entry directly to the parent's histogram, a finished directory merges its histogram into the parent's and keeps its row. No histogram is stored per node during finalize. | Keeps the transient cost at one histogram per directory instead of ~144 bytes per node; measured about 18% slower than T2.2 on the 1M synthetic bench. |
| 2026-12-01 | T2.6 | Tree lines are `name  alloc  apparent  N files  M dirs[+] [incomplete]  age: …`; directories show nonzero bucket shares of known+unknown allocated bytes, files their own bucket label. The root line prints the scan path. | One line must carry every figure the M2 exit asks for; shares use one denominator so unknown bytes are visible, and zero buckets would only add noise. |
| 2026-12-01 | T2.6 | `--depth N` counts the root as level 0; `--top K` keeps the first K children of each directory (snapshot order = allocated desc) and prints `… n more`; both require `--tree`, which conflicts with `--json`. | Predictable text output; truncation must say it happened. `--tree` writes only the tree, so its text has no timing fields and is testable exactly. |
| 2026-12-01 | T2.7 | `Snapshot::errors_of_kind` filters by error class, so the three permission variants match each other (as they do in the per-kind counts); CLI `--errors` groups rows by class in `ERROR_KINDS` order with `name (count)` headers and path lines. | SCAN-032 wants counting and navigation; grouping by class keeps the CLI text aligned with the JSON counts, and the stored hint stays available through `errors()`. |
| 2026-12-01 | T2.7 | `--errors` is exclusive with `--json` and `--tree` and prints only the listing (`errors: N` even when empty). | A listing mode must not mix with the totals or the tree; a stable empty output keeps scripts simple. |
| 2026-12-01 | T2.8 | A `Query` is a conjunction of the conditions that are set; an all-unset query matches every node. `min_size` compares the node's subtree `alloc_total`, so directories qualify through their contents. | FIND-001/002; a query without conditions filters nothing, and "size of a directory" in a disk analyzer is its subtree. |
| 2026-12-01 | T2.8 | Both the needle and every name are NFC-normalized and lowercased with `str::to_lowercase` unless `case_sensitive` is set. Non-UTF-8 names are matched on their lossy form. | FIND-001 (macOS stores decomposed names); one normalization path for needle and name avoids asymmetric matches. The per-name normalization cost is measured by the search bench. |
| 2026-12-01 | T2.8 | `MatchSet` keeps matches in preorder plus a separate ancestor bitset computed in one reverse pass. `is_ancestor_of_match` is true only when a match lies strictly below the node, so a matching directory is not marked as its own ancestor. | Views need the path to each match (FIND-003 read-only); the strict definition keeps "matched" and "on the path" distinguishable. O(n) time, one bit per node plus 4 bytes per match. |
| 2026-12-01 | T2.9 | `normalize` sorts and deduplicates the ids, then keeps an id only when it lies beyond the subtree end of the last kept id. Unknown ids are dropped. `total_of` sums the subtree totals of a normalized set and documents that precondition. | CLEAN-010: a marked directory dominates its marked descendants. Preorder makes dominance a range check, so O(n log n) with no tree walk; summing instead of unioning own sizes keeps totals exact for incomplete subtrees without recomputation. |
| 2026-12-01 | T2.10 | Memory is measured as `Vec::capacity × size_of` for each table, with `root_path` by length (no capacity accessor) and inline fields (summary, capabilities, error counts) excluded. `Snapshot::memory_usage` is public so the GUI can reuse it; the bench exits non-zero above 64 B/record or 150 MiB at 1M. | MEM-001 asks for a budget, not allocator accounting; capacities are the part the snapshot controls, and a lower bound is the honest reading. The measured 94.1 MiB at 1M leaves room for the future tables. |
| 2026-12-01 | T2.11 | No new property test was written: every item of testing.md §4 already has a proptest from an earlier card (table below). The card closes with the full Linux check and the M2 status line; the macOS part is gate G4. | Duplicating a property would add runtime without new coverage; the card asks for the setUp gaps, and there were none. The coverage map makes the claim checkable. |
| 2026-12-01 | G4 | The firmlink platform test asserts the invariants the scanner relies on (one token for `/`, the firmlink targets and `/System/Volumes/Data`; no mount-point flag; `FileId` = raw `(st_dev, ino)`) instead of asserting that `/` and `/Users` have different `st_dev`. | The first Mac run showed macOS 26 reports one `st_dev` for the whole volume group (probe in ADR-0003) while the merge still fires on the `statfs` fsid. The device inequality was an assumption, not the requirement; both layouts now satisfy the test. |
| 2026-12-01 | G4 | The two fixture-gated manual tests skip with a notice when `DISK_ANALYZER_TCC_DIR` / `DISK_ANALYZER_DATALESS_FILE` is unset instead of panicking. | testing.md §9 advertises `cargo test --workspace -- --ignored` as the mount-test run; failing it on a machine without the Mac fixtures makes that command useless. With the variable set the tests behave as before. |
| 2026-12-02 | G4 | Mac-only checks are no longer prepared ad hoc in a chat message: they are queued in `docs/pending-checks.md` (stable `C<n>` ids, exact commands, expected result, failure scenario) and a Mac agent appends results to `docs/macos-run-log.md`, committing that file alone. The Linux executor owns the queue and folds results into `plan.md` and the ADRs. | The developer asked for this practice; it makes the hand-off reproducible, keeps the failure scenarios next to the check, and leaves the experiment log with a durable record instead of a transcript. The queue and the log are the two files a Mac agent needs. |

## Gate G2 status

- Linux side: `scripts/check.sh --quick` green, `cargo deny check` green,
  cross clippy for `aarch64-apple-darwin` green at commit `65d8bc9`.
- Mac side: **pending** (deferred by the developer). Checklist:
  1. `nix develop -c scripts/check.sh` (full, includes `nix flake check`).
  2. `nix develop -c cargo test --workspace -- --ignored`.
  3. `nix develop -c cargo test -p disk-cli` (testing.md §9.2 oracle).
  4. testing.md §9.1 manual items (firmlink probe, TCC, dataless, scan `/`,
     automount, disk image, hung mounts).
  5. PERF-001 vs `du -s` on a warm home directory (ADR-0014).
  6. Record `macOS check:` in `plan.md` and the ADR-0003 verification result.

## Card log

| Card | Commit | Result |
|---|---|---|
| T1.1 | `a86507d` | elapsed covers finalize; `disk-scan` 50 tests green. |
| T1.2 | `94c8432` | closed stdout exits 0 silently; `disk-cli` 18 tests green. |
| T1.3 | `65d8bc9` | macOS reader wired; oracle compiles cross-target; macOS run pending. |
| T1.4 | same docs commit as the G2 record | reminder added to `plan.md` open items; default unchanged. |
| T2.1 | `e164f2a` | `disk_core::snapshot` types and builder; 28 `disk-core` tests green, quick check green. |
| T2.2 | `2d296c5` | `finalize` emits `Snapshot`; warnings/summary moved to core; workspace tests green (49 `disk-scan`); 1M fake entries: 522–623 ms; quick check green. |
| T2.3 | `7a72f8e` | CLI prints `unique inodes:` and `--json` has `inodes`; oracle asserts `inodes = files − secondaries`; `disk-cli`/`disk-scan` green. |
| T2.4 | `3efc0bf` | dataless dirs are recorded, sized and never listed (root included); `disk-scan` 50 tests green. |
| T2.5 | `972e394` | `disk_core::age` (buckets, histogram, mean/median/older_than); `dir_age` side table from `finalize`; fixed-reference test helpers; `disk-core` 37 and `disk-scan` 54 tests green. |
| T2.6 | `48a1626` | `scan --tree [--depth N] [--top K]`; exact-text renderer tests on a built snapshot plus an end-to-end fixture test; `disk-cli` 7 unit + 14 oracle tests green. |
| T2.7 | `33a20c7` | `Snapshot::errors_of_kind`; `scan --errors` groups by kind with paths; `disk-cli` 9 unit + 15 oracle tests green. |
| T2.8 | `28a3589` | `disk_core::find` (`Query`, `matches`, `MatchSet` with ancestor bitset); normalization/case/non-UTF-8/min-size tests; search bench for 1M nodes recorded in `plan.md`. |
| T2.9 | `0894b7d` | `disk_core::selection` (`normalize`, `total_of`); unit tests plus a prop test that the result is a covering antichain whose total equals the union of the selected subtrees. |
| T2.10 | `62b3003` | `Snapshot::memory_usage` with a per-table breakdown; `cargo bench -p disk-scan --bench memory` reports 56 B/record and 94.1 MiB at 1M nodes, so MEM-001 is met; recorded in `plan.md`. |
| T2.11 | `d94ff59` | §4 coverage verified (no gaps left); full `scripts/check.sh` green on Linux; M2 ticked in `plan.md`; gate G4 (Mac run) pending. |

## M2 property coverage (testing.md §4)

| §4 item | Where it is covered |
|---|---|
| Treemap: no overlaps, containment, non-negative size, proportional area, tiling, determinism, zero weights, LOD sums | `crates/disk-treemap/tests/treemap.rs` proptests (`geometry_invariants`, `deterministic_and_bounded`, `hit_test_matches_brute_force`, `ancestors_contain_descendants`) |
| Aggregation: totals over unique inodes, secondaries add zero, completeness propagates, counts consistent, scan-order independence | `crates/disk-scan/src/tests/props.rs`: `aggregation_invariants_and_scheduling_independence` and `hard_link_heavy_trees_are_deterministic_across_many_schedules`, through `check_aggregation` |
| Normalization: idempotent, antichain, exact union | `crates/disk-core/src/selection.rs::tests::normalized_selection_is_a_covering_antichain` |
| Age histogram: additive over subtrees, bucket sums equal file totals | `crates/disk-scan/src/tests/props.rs`: `check_age`, called by both aggregation proptests |
| Preorder layout: nested `subtree_len`, consistent parent/children | `crates/disk-scan/src/tests/props.rs`: `check_layout`, called by both aggregation proptests |

T2.11 found no uncovered item: the scanner properties landed with T2.2/T2.5, the treemap properties with M3, and the normalization property with T2.9. No test was duplicated.

The first full check of T2.11 failed in `disk-scan/tests/cancel_threads.rs`: `scan` waits for every worker's exit handler, but `/proc/<pid>/task` can list the task for a scheduling interval longer than that. The test now polls for up to 2 s instead of asserting immediately; it still fails if a worker really leaks. Test-only change, no library behaviour touched.

## Gate G4: M2 exit (first Mac run 2026-12-01)

Linux side is done at `d94ff59` (code unchanged since `75c773a`; the
later `b6d14ab` touches only macOS-gated test code): full
`scripts/check.sh` green (fmt,
clippy for Linux and `aarch64-apple-darwin`, `cargo deny`, `nix flake
check`, all tests). `cargo test --workspace -- --list` reports 241 test
entries: `disk-core` 49, `disk-scan` 55 (54 unit + `cancel_threads`),
`disk-cli` 26 (9 unit + 2 `broken_pipe` + 15 oracle), `disk-treemap` 26,
`disk-platform-*` 85 (the macOS crate's 24 are portable unit tests;
`tests/macos.rs` is empty outside macOS).

Mac side, first run 2026-12-01 at `75c773a` (Apple Silicon, macOS 26).
Results, in the developer's words and output:

1. `scripts/check.sh` stopped in `cargo test --workspace`:
   `disk-platform-macos` ran 10 platform tests, 9 passed, and
   `firmlinked_directories_share_the_mount_of_the_system_volume` failed
   because it asserted that `/` and `/Users` cross devices
   (`left: 16777231, right: 16777231`). `cargo deny` and `nix flake
   check` did not run.
2. `cargo test -p disk-platform-macos` failed on the same test only.
3. `probe_firmlink_facts` printed the facts now recorded in ADR-0003:
   every member of the volume group reports `st_dev = 0x100000f`, `/`
   and `/System/Volumes/Data` differ only in their `statfs` fsid
   (`0x1000014` versus `0x100000f`).
4. TCC: passes for `~/Library/Mail` and `~/Library/Safari`. Fails for
   `~/Desktop`, which this terminal has already been granted access to
   (the listing returned `.DS_Store` and `.localized`); that is a
   property of the test terminal, not of the classification.
5. Dataless: passes on an evicted iCloud file, and `ls -lO` still shows
   `dataless` afterwards (nothing was materialised).
6. `cargo test --workspace -- --ignored` failed only because the two
   fixture-gated tests have no variable set on a machine without the
   TCC directory and the evicted file.
7. `cargo test -p disk-cli`: 9 unit + 2 broken-pipe + 14 oracle tests
   pass on APFS.
8. `disk-cli scan $HOME`: 770 447 files, 752 422 unique inodes,
   81 107 directories, 667 647 014 545 B apparent, 181 388 029 952 B
   allocated, 8.5 s; `du -s $HOME` printed 354 275 576 blocks
   (181 389 094 912 B at 512 B/block) in 15.1 s, so allocated agrees
   within 0.0006%. Apparent exceeds allocated because of dataless and
   compressed files.

Both failures were test-side and are fixed in `b6d14ab`: the firmlink
test now asserts the invariant the scanner needs (one token, no
mount-point flag, `FileId` on the raw device) and accepts both device
layouts; the fixture-gated tests skip with a notice when their variable
is unset instead of panicking.

Still open, and the reason M2's `macOS check:` is not a pass yet. The
whole list is now a queue with stable ids, exact commands and failure
scenarios in [`pending-checks.md`](pending-checks.md): C1 (full suite),
C2 (`--ignored`), C3 (device/fsid facts), C4 (scan `/` versus `du`),
C5 (hard-link identity), C6 (automount), C7 (disk image), C8 (hung
mount, blocked until such a mount exists). A Mac agent runs the queue and
appends to [`macos-run-log.md`](macos-run-log.md); this section then gets
the `macOS check:` lines. Summary:

1. Rerun `nix develop -c scripts/check.sh` and
   `nix develop -c cargo test --workspace -- --ignored` on the current
   head (`4fd431b` or later; `b6d14ab` contains the two test fixes).
2. `scan /` versus `du -sx /` and `du -sx /System/Volumes/Data`, then
   record whether `/Users` is entered and the data volume is not
   counted twice (MAC-001).
3. The remaining §9.1 items not yet run: automount (`/net`, `/home`),
   disk image boundary, hung mounts.
4. Open question from the probe: whether two files on different
   volumes of the group can share `(st_dev, ino)` now that all report
   the data volume's device. See the risk section below.

MEM-001 and the search/scan benches are fake-FS numbers and do not need
a Mac rerun; only the CLI oracle and platform checks do.

## Risks flagged for the reviewer

**REVIEWER:** this section is addressed to the model that writes the
experiment report. Please state an opinion on each item (blocking or
not, and why) instead of only citing it.

1. **Hard-link identity across the macOS volume group.** `FileId` is
   `(st_dev, ino)` (ADR-0005 §4) and `disk-scan` uses it to mark a
   repeated name as a hard-link secondary with zero size (METR-010,
   METR-011). The first Mac run showed that on macOS 26 the system and
   data volumes report the same `st_dev` (`0x100000f`), while their
   `statfs` fsids differ (`0x1000014` and `0x100000f`). If APFS inode
   numbers are still allocated per volume, a system-volume file and a
   data-volume file can share `(st_dev, ino)`; the scanner would then
   count the second one as a secondary, silently dropping its bytes.
   This is a hypothesis, not a confirmed defect: no collision was
   observed (within `$HOME` all files are on one volume, and that scan
   reported `files - secondary_names = unique inodes` exactly). It
   matters only for a scan of `/`, which has not run yet. Checks that
   would settle it: the probe's new `/usr` and `/nix` lines (a
   per-volume `st_dev` outside the group means the group is a special
   case, not a global loss of device identity), and
   `stat -f '%d %i %l %N' /usr/bin/true /bin/ls "$HOME"` on the Mac.
   If inode numbers are per volume, the fix is to take `FileId.volume`
   from the directory's `statfs` fsid on macOS (one `fstatfs` per
   directory, no per-file syscall) — a port-level change that needs
   ADR-0005 §4 approval, so it was not made unsolicited. The reviewer
   should say whether this blocks M2 or belongs to the M1/M4 follow-up.
2. **Mount boundaries outside the volume group on macOS 26.** The same
   shared-`st_dev` observation, applied to `/nix` (a separate APFS
   volume, mount token `16777235`), would make entry tokens from
   `st_dev` collapse to the group token and hide that boundary. The
   probe's `/nix` line tests it. If it collapses, mount detection needs
   the same `statfs` fsid source as item 1, and the "stay on mount"
   policy (SCAN-017, MAC-001) is affected for scans of `/`.

## Full-verification checklist

- [ ] `git log main..exp/tier1` matches the card order, one commit per card
      (plus docs/gate commits).
- [ ] Each commit's `scripts/check.sh --quick` is green (logs in the report).
- [ ] Milestone exit: full `scripts/check.sh` on Linux.
- [ ] macOS run (G2 checklist above) and `macOS check:` lines in `plan.md`.
- [ ] `docs/plan.md` status matches the actual state.
- [ ] The reviewer states a position on both items in "Risks flagged for
      the reviewer".
