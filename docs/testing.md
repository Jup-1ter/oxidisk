# Disk Analyzer — Testing Strategy

Status: draft v0.3 · Requirement IDs refer to [spec.md](spec.md).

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
- Tracked: scan wall time relative to `du` (PERF-001), bytes per node (MEM-001), layout time (PERF-004), frame time (PERF-002).
- Budgets are initial assumptions; after M1/M2 they are calibrated and a regression beyond the threshold fails CI (or a scheduled job where CI hardware is too noisy).

## 8. CI

No CI service is set up yet. `scripts/check.sh` runs the required checks locally: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `nix flake check`, the license/dependency check (`cargo-deny`), and on Linux additionally `cargo clippy --workspace --all-targets --target aarch64-apple-darwin -- -D warnings`. When CI is added it runs the same script on Linux and macOS. Scheduled later: benchmarks, privileged/VM tests.

## 9. macOS verification (manual, until CI)

Agents work on Linux and cannot run macOS code. The developer runs on an Apple Silicon Mac, from a clean checkout of the commit under test:

```sh
nix develop -c scripts/check.sh
nix develop -c cargo test --workspace -- --ignored   # mount tests on disk images, when present
```

plus the milestone's manual items (for example: scan `/` and compare with `du`, TCC hint on `~/Library/Mail`, Trash via the GUI). Triggers: every milestone exit, every change to `disk-platform-unix` or `disk-platform-macos`, and every ADR that depends on macOS behavior. The result is recorded in `plan.md` (`macOS check:` line). Agents prepare the exact command list for each run.
