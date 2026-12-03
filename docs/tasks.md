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

## M6 — analytics

Each view navigates to the object via `SelectId` + `ZoomTo`. Tests: each statistic against a brute-force computation on random fake trees. (STAT-001…004, FS-002, FIND-001/002, TREE-004, MAP-003)

### T6.1 Largest files and directories
Status: done — merged from work/T6.1 (beb3073)
Needs: T5.7
Gate: -
Crates: disk-core, disk-app, disk-gui

Largest files/dirs (top N with a bounded heap over the preorder slice).

### T6.2 Extension and category stats
Status: done — merged from work/T6.2 (bd43653)
Needs: T5.7
Gate: -
Crates: disk-core, disk-app, disk-gui

Extension and category stats (one pass, `HashMap<lowercased extension, Stats>`).

### T6.3 Size distribution
Status: done — merged from work/T6.3 (b47bc62)
Needs: T5.7
Gate: -
Crates: disk-core, disk-app, disk-gui

Size distribution (log2 bins default, configurable bins, exact percentiles from a sorted `Vec<u64>` of file sizes, computed on demand on a background thread).

### T6.4 Age stats
Status: done — merged from work/T6.4 (e6e64d3)
Needs: T5.7
Gate: -
Crates: disk-core, disk-app, disk-gui

Age stats from `dir_age` of the view root.

### T6.5 Unaccounted space
Status: doing — branch work/T6.5, worktree .worktrees/T6.5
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
| T5.1 | `869deb5` | Managed regions (Linux) |
| T5.1a | `de09b1c` | Managed regions wired into the app |
| T5.2 | `dc5541f` | `disk-cleanup` plan and guards |
| T5.2a | `1fd111d` | `FileId` volume identity on Linux |
| T5.3 | `a4e8331` | `Remover` per ADR-0010 |
| T5.4 | `2f56f32` | Freedesktop trash backend (Linux) |
| T5.5 | `933f085` | Executor with per-item outcomes |
| T5.6 | `946fd76` | Partial rescan and snapshot replacement |
| T5.7 | `2d69616` | Review UI and report |
