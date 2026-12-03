# Disk Analyzer — Testing Strategy

Requirement IDs refer to [spec.md](spec.md). macOS verification is suspended (ADR-0016); the earlier manual procedure is kept in [macos/verification.md](macos/verification.md).

## 1. Principles

- Test at the lowest layer that can show the behavior. The headless design (architecture §1) moves most tests below the GUI.
- Tests name the requirement IDs they cover (`// covers: SCAN-011`).
- Real filesystem tests use temporary directories only. No test ever touches a path outside its temp root.
- Every bug fix lands with a regression test.

## 2. Layers

| Layer | What | Tooling |
|---|---|---|
| Unit | metrics, aggregation, filters, search, selection normalization, age histogram | `cargo test` |
| Fake-FS | scanner behavior against an in-memory `DirReader`: hard links, races, errors, deep and wide trees | `cargo test` |
| Real-FS integration | actual readdir/stat, symlinks, sparse files, permissions, cancel; on Linux and APFS | `cargo test` + `tempfile` |
| Oracle (differential) | scanner totals vs `du` | script + `cargo test` (skips if `du` is unavailable) |
| Property | layout geometry, aggregation, normalization | `proptest` |
| Mount/privileged | mount boundaries, bind mounts, Btrfs subvolumes, other filesystems; on macOS: disk images attached with `hdiutil` (no root expected, to verify) | `#[ignore]` locally; NixOS VM test (`nixosTest`) — to verify feasibility in M1 |
| App-level | scripted `Command` sequences on `disk-app` | `cargo test` |
| GUI smoke | window starts, a scenario renders | depends on ADR-0008 |
| Benchmarks | scan time, memory per node, layout time, frame time | `criterion` |

## 3. Scanner matrix (M1)

Empty directory · nested directories · huge and empty files · sparse files · hard links (inside tree, partly outside, across directories) · symlinks and broken symlinks · unreadable directories · non-UTF-8 and Unicode names · names with spaces and control characters · entries deleted or changed during the scan · mount boundaries · cancellation at random points · exclusion patterns · incomplete-flag propagation.

### Oracle

For each fixture tree and for at least one large real tree, compare with `du -s` and `du -s --apparent-size` (`du` counts a hard link once). The oracle is GNU `du` from the dev shell on both platforms, so flags and rounding are the same; BSD `du` on macOS is not used. Deviations (for example directory own sizes, METR-003) MUST be listed in the test, not tolerated silently.

#### Oracle implementation (M1, Linux)

`crates/disk-cli/tests/oracle.rs` runs the real `disk-cli scan --json` binary on fixture trees built in temp directories and compares it with GNU `du -s -x -B1` (allocated) and `du -s -x --apparent-size -B1` (apparent). `du` is taken from `PATH`; if it is not GNU coreutils the oracle tests print `SKIPPED: ...` and return. The permission fixture fails loudly when the process is root or `chmod 000` does not deny access. The fixture covers: empty directory, 40-level nesting, 2000 small files (hidden included), zero-byte, dense (1 MiB) and sparse (1 GiB apparent) files, hard links inside a directory, across directories and with names outside the scanned tree, symlinks (to file, to directory, broken, self-loop), FIFO and socket, names with space, newline, tab, non-UTF-8 bytes and CJK characters, and an unreadable directory. Further tests: counts against an independent `std::fs` walk, hard-link figures, identical results for 1/2/7/16 threads, name and path exclusions (SCAN-015, with `du --exclude`), mount policies, symlink root, exit codes, and SIGINT cancellation (exit 130 within 500 ms, no output, REL-004/PERF-005).

Deviations from `du`, each asserted explicitly in the tests:

| # | Deviation | Handling in the tests |
|---|---|---|
| 1 | GNU coreutils 9.12 `du --apparent-size` does not count the `st_size` of directories (observed: a tree with three files and two symlinks gives 11 bytes, the sum of the file and link sizes). The scanner counts every directory's own `st_size`, root included, like it counts directory blocks in the allocated metric (METR-003; ADR-0005 decides in M2). | Expected apparent = `du --apparent-size` + sum of `st_size` over all directories found by an independent walk. An empty-directory test asserts `du` = 0 and scan = `stat` size of the root. |
| 2 | Allocated size (`st_blocks × 512`): directories included on both sides. | Exact equality with `du -B1`. |
| 3 | Per-directory attribution of hard-link bytes may differ (ADR-0006: smallest path wins, `du`: first seen). | Only totals are compared. |
| 4 | `du` crosses mount points unless `-x`. | Oracle always uses `-x`; fixtures contain no mount point (mount tests need the privileged layer). |
| 5 | Broken and looping symlinks are recorded as `broken_symlink` errors; they do not make the scan incomplete. `du` does not report them. | Fixture asserts exactly 2 `broken_symlink` errors and `complete == true` without the unreadable directory. |
| 6 | An unreadable directory contributes its own size, not its content (same as `du`), but the scan is flagged incomplete and counts one `permission_denied` error. | Totals equal `du`; `complete == false`; error counts asserted. |
| 7 | `dirs` includes the scan root; `files` counts every non-directory name (hard-link secondaries, symlinks, FIFOs and sockets included). | Compared with the independent walk. |
| 8 | macOS 26 volume group: the system and data volumes share one `st_dev`, so `du -x` cannot stop at `/System/Volumes/Data`, and `du` walks the data volume twice (through the firmlink targets and through the data volume itself). The scanner skips the alias by design (C4). | The oracle never compares `/` on macOS; large-real-tree comparisons use a subtree (the data volume or `$HOME`). The `/` scan is checked structurally (C4). GNU `du` also aborts on `/` with an `fts_read` error while BSD `du` completes; the oracle stays GNU and the abort is recorded in C9. |

Result on this Linux sandbox (`du` 9.12): all tests equal `du` within these deviations.

### Pitfalls to design for

- Permission tests pass vacuously when running as root. The harness MUST detect root and fail loudly instead of skipping.
- Nix build sandboxes and CI containers change which mounts and users exist; mount tests belong in the VM/privileged layer.
- Sparse files make apparent ≫ allocated; assert both.
- macOS: temp dirs live under `/var/folders`, and `/var` is a symlink to `/private/var`. Canonicalize the temp root once; a guard test that passes only because of the symlink is a bug.
- macOS (APFS, default case-insensitive): fixtures with names differing only by case or by Unicode normalization collide. Such cases are separate tests that assert the collision, not silent skips.
- Non-UTF-8 names cannot be created on APFS; those tests are `cfg(target_os = "linux")`.
- macOS TCC: tests never touch protected locations (`~/Documents`, `~/Desktop`, …). The TCC hint (MAC-002) is checked manually (§9).

## 4. Property tests (M2, M3)

- **Treemap:** no overlaps; every child inside its parent; non-negative size; area proportional to weight within rounding; sum of child areas equals parent area minus declared gaps; deterministic; zero weights omitted; LOD never drops weight silently (merged cells carry the sum).
- **Aggregation:** totals equal the sum over unique inodes; secondaries add zero; completeness propagates to all ancestors; counts are consistent with the tree; results are identical for any scan order of the same fake FS.
- **Normalization:** idempotent; no result is an ancestor of another; output covers exactly the union of the input.
- **Age histogram:** additive over subtrees; bucket sums equal file totals.
- **Preorder layout:** `subtree_len` ranges nest correctly; parent/children relations are consistent.

### Coverage map (checked at T2.11, 2026-12-02)

| §4 item | Where it is covered |
|---|---|
| Treemap: no overlaps, containment, non-negative size, proportional area, tiling, determinism, zero weights, LOD sums | `crates/disk-treemap/tests/treemap.rs` proptests (`geometry_invariants`, `deterministic_and_bounded`, `hit_test_matches_brute_force`, `ancestors_contain_descendants`) |
| Aggregation: totals over unique inodes, secondaries add zero, completeness propagates, counts consistent, scan-order independence | `crates/disk-scan/src/tests/props.rs`: `aggregation_invariants_and_scheduling_independence` and `hard_link_heavy_trees_are_deterministic_across_many_schedules`, through `check_aggregation` |
| Normalization: idempotent, antichain, exact union | `crates/disk-core/src/selection.rs::tests::normalized_selection_is_a_covering_antichain` |
| Age histogram: additive over subtrees, bucket sums equal file totals | `crates/disk-scan/src/tests/props.rs`: `check_age`, called by both aggregation proptests |
| Preorder layout: nested `subtree_len`, consistent parent/children | `crates/disk-scan/src/tests/props.rs`: `check_layout`, called by both aggregation proptests |

## 5. App-level and GUI tests (M4)

- Scripted commands on `disk-app`: scan, select, zoom, filter, mark, review. Assertions on state and emitted events.
- Selection synchronization (TREE-005) and no-relayout-on-selection (PERF-003) are asserted at this layer.
- GUI smoke tests only prove the shell works; strategy is finalized with ADR-0008.

## 6. Cleanup tests (M5)

Safety-critical; every guard has a positive and a negative test.

- Scan root, filesystem root, mount points, outside-tree and managed-region targets are refused.
- Symlink swapped in place of a directory between scan and delete: not followed, item reported.
- Identity changed after scan (inode/type): item skipped (CLEAN-041).
- Nested marks are not double-counted; nested mount not descended.
- Trash: feasible, infeasible, and unavailable-backend paths; no silent fallback to permanent deletion.
- Executor `allowed_root` rejects everything outside the temp root.
- Review-screen estimates include the "frees nothing" case for same-filesystem trash.

## 7. Performance gates

- Synthetic generator (configurable depth, fan-out, hard-link ratio, name lengths) plus one real corpus (for example a large source checkout; `/nix/store` as a hard-link-heavy case).
- First sandbox numbers for PERF-001 on `/nix/store` (scan vs `du`, 1/4/16 threads) are in [plan.md](plan.md) under M1; they are not a gate yet. Tracked: scan wall time relative to `du` (PERF-001), bytes per node (MEM-001), layout time (PERF-004), frame time (PERF-002).
- Budgets are initial assumptions; after M1/M2 they are calibrated and a regression beyond the threshold fails CI (or a scheduled job where CI hardware is too noisy).

## 8. CI

No CI service is set up yet. `scripts/check.sh` runs the required checks locally: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `nix flake check`, the license/dependency check (`cargo-deny`), and on Linux additionally `cargo clippy --workspace --all-targets --target aarch64-apple-darwin -- -D warnings`. The Linux cross lint has no macOS C toolchain or SDK, so it asks `pkg-config` for the host zstd metadata (`ZSTD_SYS_USE_PKG_CONFIG=1`) instead of compiling `zstd-sys`'s bundled C; clippy does not link, and the Rust code is still type-checked for the target. When CI is added it runs the same script on Linux and macOS. Scheduled later: benchmarks, privileged/VM tests. It also runs `scripts/check-docs.sh` (links and paths in the docs, `covers:` IDs that exist in the spec, the structure of `docs/tasks.md`, ADR status lines). While macOS is suspended, the darwin cross clippy is the only macOS check.

## 9. macOS verification (suspended)

Suspended by ADR-0016: no macOS checks are run or queued. The procedure, the check queue and the run log from before the suspension are in [`docs/macos/`](macos/README.md); resuming is described there.
