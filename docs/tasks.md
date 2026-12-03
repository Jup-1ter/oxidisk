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

Do: (1) full `nix develop -c scripts/check.sh` green on `main`. (2) Under `nix develop .#gui -c xvfb-run …` run `disk-analyzer --bench` and record the PERF-002/003 numbers with `/proc/loadavg` in `docs/measurements.md` (software rendering: say so, the numbers prove nothing about real hardware). (3) Write the **G4 request** into `docs/plan.md` M4: the developer runs `cargo run --release -p disk-gui` on a real Linux desktop (Wayland or X11, real GPU) over a large tree (for example `/nix/store`), runs `--bench`, and records the numbers and a verdict on feel and text quality; this also picks the renderer (wgpu vs glow, ADR-0008). (4) Set M4 to "complete on Linux; G4 pending" in `plan.md`. Do not wait for G4: later cards may proceed. Stop if: the full check is red for a reason outside M4 code. (PERF-002, PERF-003)

### T9.1 Nix package and desktop entry (Linux)
Status: done — merged from work/T9.1 (dc9d123)
Needs: T4.10
Gate: G5 (flake.nix edit; merge needs developer approval)
Crates: flake.nix

Do on branch `work/T9.1`: replace the `packages.default` stub with a real build of `disk-gui` (binary `disk-analyzer`) and `disk-cli`, with the runtime libraries wgpu/winit need on Wayland and X11 wrapped in; add `apps.default`, a `share/applications/disk-analyzer.desktop` entry and a placeholder icon. First read `flake.nix` and check which build helper it already uses before adding an input. Verify with `nix build` and `result/bin/disk-analyzer --bench` under xvfb. The devShell named `spike` provides Xvfb and Mesa for GUI checks; its name is historical, renaming is part of this card. Then set `Status: blocked — awaiting G5: developer approves merging the flake.nix change` and continue with other ready cards. Stop if: a dependency outside nixpkgs is needed.

Note (coordinator, 2026-12-03): merged with the developer's G5 approval. The package builds and wraps the wgpu/winit runtime libraries, `apps.default` points at `disk-analyzer`, the desktop entry and icon install under `share/`, and `meta.mainProgram` is `disk-analyzer`. The GUI devShell was renamed from `spike` to `gui`; all live references were updated when the merge landed.

## M5 — cleanup (safety-critical, Linux)

Every M5 card ends with: work on a branch `work/<card>` in a worktree (coordinator.md §5), report, and **gate G3**: an independent review verdict file in `docs/reviews/` before the branch is merged to `main`. Read AGENTS.md "Safety-critical code" and testing.md §6 before each card. No destructive code path may be reachable in a macOS build while macOS is suspended.

## M6 — analytics

Complete on Linux (T6.1–T6.8 merged); cards in the Done table.

## M7 — catalog and hand-off

Complete on Linux (T7.1–T7.4 merged); cards in the Done table. CAT-003 stays in the backlog until its Nix research is verified.

## M8 — persistence, export, comparison

Read ADR-0012. Tests: corrupted files (truncated, flipped bytes, wrong version) give errors, never panics (also a small `proptest` fuzz on random bytes). (SAVE-001, SAVE-002, DIFF-001) (SAVE-001, SAVE-002, DIFF-001)

### T8.1 `disk-persist` save and load
Status: done — merged from work/T8.1 (8b49233)
Needs: T5.6
Gate: -
Crates: disk-persist, disk-core, disk-app, disk-gui

crate `disk-persist` save/load with validation and the round-trip proptest (deps `serde`, `postcard`, `zstd` approved).

### T8.2 JSON and CSV export
Status: done — merged from work/T8.2 (4149c64)
Needs: T5.6
Gate: -
Crates: disk-persist, disk-core, disk-app, disk-gui

JSON/CSV export (`serde_json`, `csv` approved).

### T8.3 Snapshot diff and comparison view
Status: done — merged from work/T8.3 (b626078)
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

### T9.3 Nix package build with zstd
Status: blocked — awaiting G5: nixpkgs' Rust setup hook exports `ZSTD_SYS_USE_PKG_CONFIG=1`, so `zstd-sys` probes pkg-config, which the package build does not provide; add `pkg-config`/`zstd.dev` to the package inputs (and `zstd` to the wrapped runtime) or unset the variable in the package before `cargoBuildHook`
Needs: T9.1
Gate: G5
Crates: flake.nix

`nix flake check` is red on Linux while `cargo`/`clippy`/tests are green. Fix
the package derivation only; do not weaken the dev shell or the cross clippy.

## M10 — GUI redesign (developer review, 2026-12-03)

Read `docs/architecture.md` §7 and the spec sections named by each card. The
MVP is functionally complete; this milestone is visual and interaction work
from the developer's hands-on review. Rendering and input stay in `disk-gui`;
anything that needs state or policy goes through `disk-app`.

### T10.1 Design foundation and shell
Status: done — 2026-12-03: theme tokens, app/navigation/filter bars, explicit pre-scan banner and focus strip; `scripts/check.sh --quick` green
Needs: -
Gate: -
Crates: disk-gui, disk-app

One visual language (spacing, typography, surfaces, accent, radii, light and
dark), a real app bar with grouped primary actions, a navigation/filter bar,
pane headers and a status bar. Give an explicit pre-scan state when a root is
chosen but no snapshot exists (#12). The pane focus indicator must not paint
over headers or text (#13). (UX-001, TREE-001)

### T10.2 Non-blocking persistence dialogs
Status: done — 2026-12-03: async pickers polled per frame, controls disabled while pending, 250 ms post-dialog cooldown; `scripts/check.sh --quick` green
Needs: T10.1
Gate: -
Crates: disk-gui, disk-app

File dialogs run on a worker so the event loop keeps pumping: no "application
not responding" while the picker is open (#2), and a cancelled dialog never
reopens from the queued click (#3). Disable the initiating control while a
dialog is pending and keep save/load/compare/export notices unchanged.
(SAVE-001/002)

### T10.3 Treemap legibility
Status: done — 2026-12-03: gutters and per-node tint, bounded tooltips, cache keyed on label colour and DPI; `scripts/check.sh --quick` green
Needs: T10.1
Gate: -
Crates: disk-gui, disk-app

Hover text that wraps paths at component boundaries instead of one character
per line (#4). Distinct fills and visible gutters in Type, Age and Depth so
adjacent cells never merge (#5), including cells at the same depth. Invalidate
cached galleys on theme and DPI changes so labels survive a theme switch
(#11). (MAP-002, MAP-005, UX-001)

### T10.4 Window responsiveness and catalog speed
Status: done — 2026-12-03: statistics scrolls with the window, catalog rows cached per snapshot and virtualized; `scripts/check.sh --quick` green
Needs: T10.1
Gate: -
Crates: disk-gui, disk-app

Statistics adapts to resizing with scrolling and a responsive layout (#6).
Catalog matches is computed once per snapshot and the table is virtualized, so
opening or scrolling it is not O(nodes × rules) per frame (#7). (STAT-002,
CAT-001/002)

### T10.5 Navigation and search feedback
Status: done — 2026-12-03: mouse 4/5 Back/Forward, reveal-in-tree with ancestor expansion and scroll, 250 ms search debounce with count; `scripts/check.sh --quick` green
Needs: T10.1
Gate: -
Crates: disk-gui, disk-app

Mouse buttons 4/5 drive Back/Forward (#8). "Reveal in tree" expands ancestors
and scrolls the selected file into view (#9). Search shows that it is running
and reports a result count; typing is debounced so large snapshots stay
responsive (#10). (MAP-006/007, TREE-002, FIND-001/003)

### T10.6 Tree view rendering stability
Status: done — 2026-12-03: 24 pt rows and 28 pt headers clear the body font and sort buttons, focus strip starts below the header; `scripts/check.sh --quick` green
Needs: T10.1
Gate: -
Crates: disk-gui

Stable row and header metrics; no clipped glyphs or fragments while scrolling
a fully expanded tree (#11), and no focus outline overlapping column titles
(#13). Keep the table virtualized. (TREE-001/003)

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
| T6.1 | `beb3073` | Largest files and directories |
| T6.2 | `bd43653` | Extension and category stats |
| T6.3 | `b47bc62` | Size distribution |
| T6.4 | `e6e64d3` | Age stats |
| T6.5 | `12ceb0e` | Unaccounted space |
| T6.6 | `1a387c5` | Full filters |
| T6.7 | `89005ee` | Column reordering and visibility |
| T6.8 | `77d3377` | "Bytes older than T" area metric |
| T7.1 | `065e044` | `disk-catalog` rule format and matcher |
| T7.2 | `644c1e3` | Built-in catalog rules |
| T7.3 | `b431e5c` | Catalog panel |
| T7.4 | `519897b` | Hand-off execution |
