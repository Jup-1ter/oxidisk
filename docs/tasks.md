# Disk Analyzer — Task cards

The **only** place where task state lives. `docs/plan.md` is the roadmap (goals, exit criteria); this file says what is done, running, blocked and next. `scripts/status.sh` reads it; `scripts/check-docs.sh` validates it.

**Card fields** (the first word after `Status:` is machine-read):

- `Status: todo | doing | blocked | done` — then ` — free text`. `doing` and `blocked` MUST carry a note: where the work is (branch, worktree, what is left) or the question for the developer.
- `Needs:` card ids that must be `done` first, comma-separated, or `-`.
- `Gate:` `-`, or the gate from coordinator.md §6 that applies.
- `Crates:` crates or paths the card touches. Two cards may run in parallel only if their `Crates:` are disjoint and neither needs the other (coordinator.md §5).

The coordinator edits `Status:` in the same commit as the work for `done`, and in a small `chore(tasks): …` commit for `doing` and `blocked`. Other agents never edit this file. Card order below is priority order: the first ready card wins.

Full text of the cards finished before 2026-12-03 is in git: `git show db81439:docs/playbook.md`.

## Active scope: Linux MVP (ADR-0016)

### T4.10 Close M4 on Linux
Status: done — 2026-12-03: full check green; Xvfb bench (3 runs) in measurements.md; G4 request in plan.md M4
Needs: -
Gate: G4 (developer, non-blocking)
Crates: docs/plan.md, disk-gui (bench only)

Do: (1) full `nix develop -c scripts/check.sh` green on `main`. (2) Under `nix develop .#spike -c xvfb-run …` run `disk-analyzer --bench` and record the PERF-002/003 numbers with `/proc/loadavg` in `docs/measurements.md` (software rendering: say so, the numbers prove nothing about real hardware). (3) Write the **G4 request** into `docs/plan.md` M4: the developer runs `cargo run --release -p disk-gui` on a real Linux desktop (Wayland or X11, real GPU) over a large tree (for example `/nix/store`), runs `--bench`, and records the numbers and a verdict on feel and text quality; this also picks the renderer (wgpu vs glow, ADR-0008). (4) Set M4 to "complete on Linux; G4 pending" in `plan.md`. Do not wait for G4: later cards may proceed. Stop if: the full check is red for a reason outside M4 code. (PERF-002, PERF-003)

### T9.1 Nix package and desktop entry (Linux)
Status: blocked — awaiting G5: developer approves merging the flake.nix change
Needs: T4.10
Gate: G5 (flake.nix edit; merge needs developer approval)
Crates: flake.nix

Do on branch `work/T9.1`: replace the `packages.default` stub with a real build of `disk-gui` (binary `disk-analyzer`) and `disk-cli`, with the runtime libraries wgpu/winit need on Wayland and X11 wrapped in; add `apps.default`, a `share/applications/disk-analyzer.desktop` entry and a placeholder icon. First read `flake.nix` and check which build helper it already uses before adding an input. Verify with `nix build` and `result/bin/disk-analyzer --bench` under xvfb. The devShell named `spike` provides Xvfb and Mesa for GUI checks; its name is historical, renaming is part of this card. Then set `Status: blocked — awaiting G5: developer approves merging the flake.nix change` and continue with other ready cards. Stop if: a dependency outside nixpkgs is needed.

Note (coordinator, 2026-12-03): the branch is ready at `work/T9.1` (commits `17978cf`, `dc9d123`): package builds, wrapper and desktop entry verified with `nix build`, `nix flake check` and `--quick` green, smoke bench under Xvfb. The new devShell is `gui`; after the merge, references to `.#spike` in `docs/coordinator.md`, `docs/plan.md`, `docs/measurements.md` and this file's T4.10 text must be updated and `meta.mainProgram` is `disk-analyzer`.

## M5 — cleanup (safety-critical, Linux)

Every M5 card ends with: work on a branch `work/<card>` in a worktree (coordinator.md §5), report, and **gate G3**: an independent review verdict file in `docs/reviews/` before the branch is merged to `main`. Read AGENTS.md "Safety-critical code" and testing.md §6 before each card. No destructive code path may be reachable in a macOS build while macOS is suspended.

### T5.1 Managed regions
Status: done — merged from work/T5.1, review docs/reviews/T5.1.md (approve)
Needs: T4.10
Gate: G3
Crates: disk-core, disk-platform-linux, disk-app

Read: ADR-0011. Do: `disk_core::managed` types and matching; `builtin_managed_regions()` in `disk-platform-linux` (detection with a root-path parameter for tests; the macOS crate is frozen, see AGENTS.md "macOS is suspended"); config additions in settings. Tests per ADR-0011 Consequences. (CLEAN-043)

### T5.1a Wire managed regions into the app
Status: done — merged from work/T5.1a, review docs/reviews/T5.1a.md (approve)
Needs: T5.1
Gate: G3
Crates: disk-app, disk-gui

Do: `Platform` carries the effective `ManagedRegions` (empty default plus a builder, like its other services); the Linux composition root builds them from `builtin_managed_regions(Path::new("/"))` plus `Settings::user_managed_regions()`. Drop user regions whose prefix is empty or not absolute and report them as a notice instead of silently matching everything, and close the non-blocking items of the T5.1 review (`docs/reviews/T5.1.md`): the ordering contract stated plainly, all four built-in hints asserted, a negative settings test for a malformed `[[managed_region]]` table. Tests: built-ins come first and a user table cannot remove one; a bad user prefix is dropped with a notice; the bench platform has an empty list. (CLEAN-043, PKG-003)

### T5.2 `disk-cleanup` plan and guards
Status: done — merged from work/T5.2, review docs/reviews/T5.2.md (approve)
Needs: T5.1
Gate: G3
Crates: disk-cleanup (new)

Do: crate `crates/disk-cleanup` (deps: `disk-core`, `thiserror`). `Marks` (set of `NodePath`) → `Plan { items: Vec<PlanItem { node, path, method, estimate, warnings, refusal: Option<Refusal> }> }` via `selection::normalize`. Guards, each returning a `Refusal` with reason: scan root; filesystem root (node is a root of a `filesystems` entry or has `MOUNT_BOUNDARY`); mount point; outside tree (path does not resolve in the snapshot); managed region; inside a package (warning, not refusal, MAC-004). Estimates: measured `alloc_total`; warnings list per METR-021 (external links flag; dataless; same-filesystem trash; filesystem types with reflink/clone/snapshot/compression capability: btrfs, xfs, zfs, apfs → generic "shared blocks possible" warning). Tests: one positive and one negative test per guard and per warning. (CLEAN-010, CLEAN-011, CLEAN-040, CLEAN-043, METR-020, METR-021)

### T5.2a `FileId` volume identity on Linux (prerequisite for T5.3)
Status: done — merged from work/T5.2a, review docs/reviews/T5.2a.md (approve)
Needs: T4.10
Gate: G3
Crates: disk-core, disk-scan, disk-platform-linux, docs/decisions

Read: ADR-0005 item 10, `crates/disk-core/src/ports.rs` (`FileId`), `crates/disk-scan/src/walk.rs` (`note_links`). Do (Linux only, macOS part deferred by ADR-0016): add a test that on Linux `FileId.volume == st_dev` for scanned entries, and record in ADR-0005 item 10 (dated amendment, not a rewrite) that the macOS volume identity (`statfs` fsid) is deferred and that no destructive code path may be reachable on macOS while it is suspended. Do not change the `nlink > 1` condition, the snapshot format or the dedup algorithm. Why it stays a card: CLEAN-041 re-verifies this identity before deletion, so T5.3 must rest on a stated, tested identity. (METR-010, METR-011, CLEAN-041)

Coordinator decision 2026-12-03: the identity is produced by the Linux reader (already covered next to `dir_reader.rs`) and carried by the scanner, so the integration test belongs in `crates/disk-platform-linux/tests/`, Linux-gated, with `disk-scan` as a Linux dev-dependency there; `disk-platform-linux` was missing from this card's Crates and is added.

### T5.3 `Remover`
Status: done — merged from work/T5.3, review docs/reviews/T5.3.md (approve)
Needs: T5.2a
Gate: G3
Crates: disk-platform-unix, disk-platform-linux, disk-core (approved `RemoveError`)

Read: ADR-0010 (all). Do: `disk_platform_unix::remove::UnixRemover` exactly per ADR-0010 §1–7, including the approved `RemoveError` port change; re-export from `disk-platform-linux`; the macOS crate re-exports nothing while frozen. Tests: every case listed in ADR-0010 Consequences, all inside `TempDir`, `allowed_root` = the temp dir. Stop if: any test needs a real path outside a temp dir. (CLEAN-040, CLEAN-041, CLEAN-042)

### T5.4 Trash backend (Linux)
Status: done — merged from work/T5.4, review docs/reviews/T5.4.md (approve)
Needs: T4.10
Gate: G3
Crates: disk-platform-linux

Read: ADR-0009. Do: Linux backend per ADR-0009 (tests with `XDG_DATA_HOME` in a temp dir; the env var is set only in a child process or with a constructor parameter, never globally in the test process). macOS backend: deferred (ADR-0016). The macOS composition root must report trash and remover as unavailable so the cleanup UI is hidden there (PLAT-004). (CLEAN-030, CLEAN-031)

### T5.5 Executor
Status: done — merged from work/T5.5, review docs/reviews/T5.5.md (approve)
Needs: T5.2, T5.3, T5.4
Gate: G3
Crates: disk-cleanup

Do: `disk_cleanup::execute(plan, method, platform, cancel, on_progress) -> Report` with per-item outcome `Done | Skipped(reason) | Failed(reason)` (REL-002): re-run guards, re-verify identity through `Remover` (CLEAN-041), trash or remove, never fall back from trash to permanent; cancel between items. `allowed_root` = canonicalized scan root. Tests: mixed plan in a temp dir (done, refused, identity changed, failed due to read-only dir); cancel mid-plan. (CLEAN-002, CLEAN-030, CLEAN-041, REL-002, UX-002)

### T5.6 Partial rescan and snapshot replacement
Status: done — merged from work/T5.6 (d534bb9), review docs/reviews/T5.6.md (approve)
Needs: T5.5
Gate: G3
Crates: disk-core, disk-app

Read: ADR-0005 §9. Do: `Snapshot::with_subtrees_replaced`; app rescans the parents of done items with the same `ScanConfig` restricted to them; free-space delta via `FsStats` before/after with the METR-020 caveat. Tests: replacement equals a full rescan of the same fake tree (`same_content_as`) after deleting and adding entries, including hard-link groups whose canonical name was deleted. (CLEAN-050, METR-020)

### T5.7 Review UI
Status: done — merged from work/T5.7 (1843b49), review docs/reviews/T5.7.md (approve)
Needs: T5.5, T5.6
Gate: G3
Crates: disk-app, disk-gui

Do: app commands `Mark`, `Unmark`, `OpenReview`, `ConfirmTrash`, `ConfirmPermanent` (second confirmation listing paths, CLEAN-032), `CancelReview`; GUI Review screen per CLEAN-011, marks overlay on the treemap, report screen. Tests: scripted app tests; GUI by screenshot. (CLEAN-002, CLEAN-011, CLEAN-031, CLEAN-032)

## M6 — analytics

Each view navigates to the object via `SelectId` + `ZoomTo`. Tests: each statistic against a brute-force computation on random fake trees. (STAT-001…004, FS-002, FIND-001/002, TREE-004, MAP-003)

### T6.1 Largest files and directories
Status: todo
Needs: T5.7
Gate: -
Crates: disk-core, disk-app, disk-gui

Largest files/dirs (top N with a bounded heap over the preorder slice).

### T6.2 Extension and category stats
Status: todo
Needs: T5.7
Gate: -
Crates: disk-core, disk-app, disk-gui

Extension and category stats (one pass, `HashMap<lowercased extension, Stats>`).

### T6.3 Size distribution
Status: todo
Needs: T5.7
Gate: -
Crates: disk-core, disk-app, disk-gui

Size distribution (log2 bins default, configurable bins, exact percentiles from a sorted `Vec<u64>` of file sizes, computed on demand on a background thread).

### T6.4 Age stats
Status: todo
Needs: T5.7
Gate: -
Crates: disk-core, disk-app, disk-gui

Age stats from `dir_age` of the view root.

### T6.5 Unaccounted space
Status: todo
Needs: T5.7
Gate: -
Crates: disk-core, disk-app, disk-gui

Unaccounted space (FS-002) when the scan root is a mount point: `fs.used − alloc_total(root)` with the explanation list.

### T6.6 Full filters
Status: todo
Needs: T5.7
Gate: -
Crates: disk-core, disk-app, disk-gui

Full filters (FIND-001/002 M6 parts) extending `Query`.

### T6.7 Column reordering and visibility
Status: todo
Needs: T5.7
Gate: -
Crates: disk-core, disk-app, disk-gui

Column reordering/visibility (TREE-004) in settings.

### T6.8 "Bytes older than T" area metric
Status: todo
Needs: T5.7
Gate: -
Crates: disk-core, disk-app, disk-gui

"Bytes older than T" area metric (MAP-003).

## M7 — catalog and hand-off

Read ADR-0013 (all). Do not write CAT-003 rules. (CAT-001, CAT-002, PKG-002)

### T7.1 `disk-catalog` crate
Status: todo
Needs: T5.7
Gate: -
Crates: disk-catalog, disk-app, disk-gui

crate `disk-catalog`: schema, parsing with errors, matching.

### T7.2 Built-in rules
Status: todo
Needs: T7.1
Gate: -
Crates: disk-catalog, disk-app, disk-gui

Built-in rules: `target` + `Cargo.toml`, `node_modules` + `package.json`, `.gradle/caches` (in home), `build` + `build.gradle(.kts)`, `__pycache__`, `.venv` + `pyproject.toml` (risk `regenerable`; description says it holds installed packages), `~/.cache` (`cache`), `/nix/store` (hand-off `nix-collect-garbage`) (macOS-only rules such as `~/Library/Caches` are deferred, ADR-0016).

### T7.3 Catalog panel
Status: todo
Needs: T7.2
Gate: -
Crates: disk-catalog, disk-app, disk-gui

UI: catalog panel listing matches with size and action; mark goes through normal Review.

### T7.4 Hand-off execution
Status: todo
Needs: T7.3
Gate: -
Crates: disk-catalog, disk-app, disk-gui

Hand-off execution per ADR-0013 §4 with confirmation showing the exact argv.

## M8 — persistence, export, comparison

Read ADR-0012. Tests: corrupted files (truncated, flipped bytes, wrong version) give errors, never panics (also a small `proptest` fuzz on random bytes). (SAVE-001, SAVE-002, DIFF-001) (SAVE-001, SAVE-002, DIFF-001)

### T8.1 `disk-persist` save and load
Status: todo
Needs: T5.6
Gate: -
Crates: disk-persist, disk-core, disk-app, disk-gui

crate `disk-persist` save/load with validation and the round-trip proptest (deps `serde`, `postcard`, `zstd` approved).

### T8.2 JSON and CSV export
Status: todo
Needs: T5.6
Gate: -
Crates: disk-persist, disk-core, disk-app, disk-gui

JSON/CSV export (`serde_json`, `csv` approved).

### T8.3 Snapshot diff and comparison view
Status: todo
Needs: T8.1
Gate: -
Crates: disk-persist, disk-core, disk-app, disk-gui

`disk_core::diff` by `NodePath` (added, removed, changed, per-directory deltas, totals) and a comparison view.

## M9 — packaging (rest)

### T9.2 Packaging beyond the Linux Nix package
Status: blocked — macOS `.app` bundle needs the macOS track (ADR-0016); other formats are not planned
Needs: T9.1
Gate: G5
Crates: flake.nix, packaging

Resume only when the developer says so. Scope per `docs/plan.md` M9.

## Done

Commit hashes are from the experiment card log (M1–M2) and the commit subjects (M4). Plan and measurements: `docs/plan.md`, `docs/measurements.md`.

| Card | Commit | What |
|---|---|---|
| T1.1 | `a86507d` | Elapsed time includes finalize |
| T1.2 | `94c8432` | Quiet broken pipe |
| T1.3 | `65d8bc9` | macOS reader wired into `disk-cli` (frozen, ADR-0016) |
| T1.4 | - | Worker-count default: reminder in plan, default unchanged |
| T2.1 | `e164f2a` | `disk_core::snapshot` types and builder |
| T2.2 | `2d296c5` | Scanner emits `Snapshot` |
| T2.3 | `7a72f8e` | External links and METR-012 output |
| T2.4 | `3efc0bf` | Dataless flag carried |
| T2.5 | `972e394` | Age histogram |
| T2.6 | `48a1626` | CLI tree print |
| T2.7 | `33a20c7` | Error navigation |
| T2.8 | `28a3589` | Search and filter engine |
| T2.9 | `0894b7d` | Selection and mark normalization |
| T2.10 | `62b3003` | Memory benchmark |
| T2.11 | `d94ff59` | Property tests per testing.md §4 |
| T4.1 | `28c6487` | `disk-app` skeleton |
| T4.2 | `17584fb` | Navigation and selection |
| T4.3 | `24d34ab` | Tree model |
| T4.4 | `a30ab43` | Treemap adapter and styles |
| T4.5 | `2266f64` | Details, search, filter, fs stats, settings |
| T4.6 | `9ff8155` | `disk-gui` shell |
| T4.7 | `e4f647c` | Tree view and treemap rendering |
| T4.8 | `3bea539` | macOS specifics (frozen, ADR-0016) |
| T4.9 | `0650ac0` | Themes, HiDPI, strings |
