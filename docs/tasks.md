# oxidisk — Task cards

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

Do: (1) full `nix develop -c scripts/check.sh` green on `main`. (2) Under `nix develop .#gui -c xvfb-run …` run `oxidisk --bench` and record the PERF-002/003 numbers with `/proc/loadavg` in `docs/measurements.md` (software rendering: say so, the numbers prove nothing about real hardware). (3) Write the **G4 request** into `docs/plan.md` M4: the developer runs `cargo run --release -p disk-gui` on a real Linux desktop (Wayland or X11, real GPU) over a large tree (for example `/nix/store`), runs `--bench`, and records the numbers and a verdict on feel and text quality; this also picks the renderer (wgpu vs glow, ADR-0008). (4) Set M4 to "complete on Linux; G4 pending" in `plan.md`. Do not wait for G4: later cards may proceed. Stop if: the full check is red for a reason outside M4 code. (PERF-002, PERF-003)

### T9.1 Nix package and desktop entry (Linux)
Status: done — merged from work/T9.1 (dc9d123)
Needs: T4.10
Gate: G5 (flake.nix edit; merge needs developer approval)
Crates: flake.nix

Do on branch `work/T9.1`: replace the `packages.default` stub with a real build of `disk-gui` (binary `oxidisk`) and `disk-cli`, with the runtime libraries wgpu/winit need on Wayland and X11 wrapped in; add `apps.default`, a `share/applications/oxidisk.desktop` entry and a placeholder icon. First read `flake.nix` and check which build helper it already uses before adding an input. Verify with `nix build` and `result/bin/oxidisk --bench` under xvfb. The devShell named `spike` provides Xvfb and Mesa for GUI checks; its name is historical, renaming is part of this card. Then set `Status: blocked — awaiting G5: developer approves merging the flake.nix change` and continue with other ready cards. Stop if: a dependency outside nixpkgs is needed.

Note (coordinator, 2026-12-03): merged with the developer's G5 approval. The package builds and wraps the wgpu/winit runtime libraries, `apps.default` points at `oxidisk`, the desktop entry and icon install under `share/`, and `meta.mainProgram` is `oxidisk`. The GUI devShell was renamed from `spike` to `gui`; all live references were updated when the merge landed.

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
Status: done — 2026-12-03: `pkg-config` + `zstd.dev` in the package inputs, `zstd` in the wrapper runtime libs; `nix build .#default`, `nix flake check` and the full `scripts/check.sh` green
Needs: T9.1
Gate: G5
Crates: flake.nix

`nix flake check` is red on Linux while `cargo`/`clippy`/tests are green. Fix
the package derivation only; do not weaken the dev shell or the cross clippy.

### T9.4 NixOS and Home Manager modules
Status: done — 2026-12-04: `nix/nixos.nix` and `nix/home-manager.nix` expose `nixosModules.default`/`homeManagerModules.default` with `programs.oxidisk.enable`/`.package`; `docs/install.md` documents both; both modules checked with `lib.evalModules` (enabled adds the package, disabled adds nothing; `builtins.getFlake` hangs in the agent sandbox, so a full `nixosSystem` evaluation was not run); G5 approved by the developer's request
Needs: T9.1, T9.3
Gate: G5
Crates: flake.nix, nix/, docs/install.md

The package is runnable, but a NixOS or Home Manager user has to wire the flake
input and `environment.systemPackages`/`home.packages` by hand. Add a
`nixosModules.default` and a `homeManagerModules.default` with one option
namespace, `programs.oxidisk.enable` and `.package`, defaulting to the
flake's package for the current system. The modules only install the package;
they do not enable portals or desktop services. Document both imports in
`docs/install.md`.

### T9.5 File-dialog runtime and flake hygiene
Status: done — 2026-12-04: `dbus` in the wrapper's `LD_LIBRARY_PATH` and `zenity` in its `PATH`, `stdenv.isLinux` replaced by `stdenv.hostPlatform.isLinux`, `xorg.*` replaced by the top-level X libraries; `nix build`/`nix run` are warning-free (only `nix flake check` still notes the non-standard `homeManagerModules` output); G5 approved by the developer's request
Needs: T9.1, T9.3
Gate: G5
Crates: flake.nix

`Choose directory` fails outside the dev shell with
`libdbus-1.so not found`, then falls back to a missing `zenity` (2026-12-04,
laptop). Add `dbus` to the wrapper's `LD_LIBRARY_PATH` and `zenity` to its
`PATH` so the XDG portal works and the fallback exists. At the same time,
replace the deprecated `stdenv.isLinux` with `stdenv.hostPlatform.isLinux` and
the `xorg.*` package set with the top-level `libx11`/`libxcursor`/`libxi`/
`libxrandr`/`libxcb` attributes, so `nix build`/`nix flake check` are warning
free.

### T9.6 Build time on weak devices
Status: done — 2026-12-04: the package sets `doCheck = false` (tests stay in `scripts/check.sh`); `docs/install.md` documents desktop build + `nix copy`, a remote builder, Cachix and pinning the flake input
Needs: T9.1, T9.3
Gate: -
Crates: flake.nix, docs/install.md

A local `nix build` compiles the Rust dependency graph from source; on the
laptop this is slow. Skip the package's own test phase (tests still run in
`scripts/check.sh`) and document the two real fixes: build once on the desktop
and copy the store path, or publish/substitute a binary cache. Add the exact
commands to `docs/install.md` and a `nix build`/`nix run` cache note.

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

## M11 — second hands-on GUI review

The developer's second review of the redesigned GUI (2026-12-04) found
fourteen issues. Every card here is a defect fix or a small, explicitly
requested interaction change; the headless `disk-app` behavior stays the same.
Finding numbers below refer to that review; the IDE-style dock system (#7) is
not a card, it is in the `plan.md` backlog and must never block these cards.

### T11.1 Tooltip, glyph and count polish
Status: done — 2026-12-04: one tooltip per label with `show_tooltip_when_elided(false)`, the Largest tooltip keeps the size, Categories tooltips say "Largest file", counts live only in the status bar, the status dot and histogram bar are painted and `▾` is gone; `scripts/check.sh --quick` green
Needs: T10.1
Gate: -
Crates: disk-gui, disk-app

Findings #1, #8, #9, #14.

- Catalog Rule and Path cells and the Largest list show two hover tooltips:
  `Label::truncate()` already adds the full elided text, and we add a second
  one. Use `.show_tooltip_when_elided(false)` wherever a different tooltip is
  wanted. In the Largest list keep exactly one tooltip that carries both the
  size and the full path; in the catalog keep the rule description and the
  full path respectively.
- The Categories/Extensions rows show a tooltip in the Statistics window that
  only repeats the path (or, for Executables, a second tooltip that repeats the
  label). It must say what it is — the largest file of that row — with one
  tooltip: `Largest file: <path>`.
- Files/directories/errors are printed three times: navigation bar, treemap
  pane heading and status bar. Keep only the status bar.
- `●` (U+25CF), `▾` (U+25BE) and `█` (U+2588) are absent from every bundled
  face (probe in `docs/measurements.md`, M10). Paint the status dot and the
  histogram bar; drop `▾` from the Snapshot menu label. Tests assert that no
  user-facing string uses those code points.

Tests cite UX-001, UX-003, STAT-002, TREE-001. Stop if: painting the dot
inside `theme::status` would need a new dependency (it must not).

### T11.2 Treemap root label and multi-selection
Status: done — 2026-12-04: unnamed root labelled `/`, all selected cells painted over the cached mesh with a stronger primary stroke; `scripts/check.sh --quick` green
Needs: T10.3
Gate: -
Crates: disk-gui, disk-app

Findings #6, #11.

- The root cell has no label when the snapshot root has no name; label it `/`
  (the snapshot path of the root is always `/`).
- Only the primary cell is stroked; secondary selected cells show nothing even
  though multi-selection works elsewhere. Paint every selected id.
- `build_mesh` deliberately skips `Overlay::Selection` because the cached mesh
  must not depend on the selection (PERF-003). Keep it that way: paint the
  selection in a separate pass from `map_contents` over the selected ids,
  O(selected) per frame, and keep the primary cell distinguishable from the
  rest with a stronger stroke. Do not add the selection to the `MeshCache` key.
  The mesh itself must be selection-free too: `build_mesh` styles cells with
  `App::cell_style_unselected_with`, never `cell_style_with`, otherwise a mark
  made while the cell is selected is not baked into the mesh (regression test
  `a_selected_cell_shows_and_keeps_its_mark_tint`).

Tests cite MAP-002, MAP-006, PERF-003; keep the existing assertion that a
selection change does not invalidate the layout. Stop if: showing all selected
cells requires relayout or an O(cells) pass per frame.

### T11.3 Search results are highlighted
Status: done — 2026-12-04: matched rows and treemap cells get an accent fill/stroke and ancestor cells a faint outline, cached per match set so a frame costs O(matches); debounce/count kept; `scripts/check.sh --quick` green
Needs: T10.5
Gate: -
Crates: disk-gui, disk-app

Finding #10.

Search currently only reports a count. Highlight what matched:

- Tree view: matched rows get the accent background; rows that are ancestors
  of a match get a subtler marker so the path to the match is visible. Use the
  existing `SearchState::is_match` / `is_ancestor_of_match` instead of testing
  paths again per row.
- Treemap: matched leaves and containers are visibly marked. Reuse the overlay
  paint pass (an accent stroke or tint on the selected/marked cells) and do not
  rebuild the layout.
- Keep the 250 ms debounce, the spinner and the count; search and filters must
  not mutate the snapshot (FIND-003). Cost per frame must be O(matches), not
  O(nodes).

Tests cite FIND-001, FIND-003, TREE-002, MAP-006, PERF-003. Stop if: the
matching ids cannot be reached from the GUI without new state in `disk-app`.

### T11.4 Responsive tree and catalog columns
Status: done — 2026-12-04: pure `column_widths` allocator (exact sum, minimum clamp, wide-stays-wide), desired widths sampled from 256 rows and cached per snapshot/order/theme/DPI, `.exact(width)` in the tree and catalog tables with manual resizing removed, compact Action button; `scripts/check.sh --quick` green
Needs: T10.4
Gate: -
Crates: disk-gui, disk-app

Findings #2, #3 (Catalog part), #4.

The fixed `ExtraColumn::initial` widths add up to the table's minimum width, so
the container (window or panel) can only shrink by shrinking every column by
hand. Pin the table to its container instead:

- Add a pure allocator in `disk-gui`: given the available width, the item
  spacing, each column's desired width and its minimum, return widths that fill
  the available width exactly, never go below a minimum, and keep a column that
  needs more space proportionally wider than one that does not. Unit-test the
  exact sum, the minimum clamp, wide-stays-wide and degenerate/zero widths.
- Desired width comes from the rendered content, sampled with a bounded cap
  (for example 256 rows) and cached per snapshot generation in `Gui`, so the
  per-frame cost stays independent of the row count (TREE-003). Recompute on
  snapshot, column order/visibility, theme and DPI changes.
- Use `.exact(width)` in the tree and catalog tables. Manual column resizing is
  removed (it was the source of the minimum); column order and visibility stay
  (TREE-004).
- Make the catalog Action button compact enough to fit the row height (#2) and
  truncate long cell text instead of letting it raise the minimum.

Tests cite TREE-001, TREE-003, TREE-004, CAT-001, UX-001. Stop if: egui_extras
0.37 cannot express exact widths that add up to the available width without a
scrollbar (the allocator must then include the scrollbar width).

### T11.5 Window and panel minimum sizes
Status: done — 2026-12-04: pure `table_window_min_size`/`details_panel_min_size`, `Window::min_size` on Statistics and Catalog, `SidePanel::min_size` on Details, details path and values truncate with one hover tooltip so the minimum is node-independent; unit-tested; `scripts/check.sh --quick` green. The drag itself needs the developer's display.
Needs: T11.4
Gate: -
Crates: disk-gui

Findings #12, #13.

- The Statistics and Catalog windows and the Details side panel have no
  minimum size. Dragging the left/top edge or a corner below the content makes
  the title bar compress, and on release the window snaps back (#12); the
  Details drag can go well below the size it settles at (#13).
- Compute each minimum from its content (chrome plus the column minima for a
  table, the details block's own minimum otherwise) and enforce exactly that
  minimum with `Window::min_size` / `SidePanel::min_size`, so the size reached
  during the drag equals the size after release.
- Long details paths and labels must truncate or wrap instead of silently
  raising the minimum when a file is selected; the minimum must not depend on
  which node is shown.

Test the pure minimum-size computation; the drag itself is the developer's
hands-on confirmation (the agent has no display). Cite UX-001, STAT-002,
CAT-001.

### T11.6 Statistics vertical allocation
Status: done — 2026-12-04: pure `section_heights`/`table_section_height`/`block_section_height` split the window height by desired rows with a one-row floor, each table owns a `ScrollArea::max_height` with a visible vertical scrollbar and a sticky header, columns use the T11.4 allocator, the outer scroll area remains only as the overflow fallback; unit-tested; `scripts/check.sh --quick` green
Needs: T11.4
Gate: -
Crates: disk-gui

Finding #5.

T10.4 wrapped the whole Statistics window in one scroll area: the tables lost
their own vertical scrollbars and stretch to the full window width, so the
lower sections are pushed out of view. Give the window back a bounded layout:

- Add a pure allocator that distributes the window's free height across the
  statistics sections by desired height (header plus rows × row height), with a
  per-section minimum of header plus one row, and returns any overflow that
  must be handled by the outer fallback.
- Each table gets its own `ScrollArea::max_height(allocated)` with a visible
  vertical scrollbar; its header stays in view while the rows scroll, and a
  table with more rows gets more height than one with few.
- Use the full window width for the tables (the T11.4 allocator also applies to
  the statistics columns) and drop the single outer scroll area, or keep it
  only as the fallback when even the minima do not fit the window minimum.
  Resizing the window vertically must redistribute the tables, not clip them.

Tests cite STAT-002, STAT-003, UX-001. Stop if: nested scroll areas change the
existing navigation behavior of a statistics row.

## M12 — space distribution, docking and the third GUI review

The developer's 2026-12-04 review (third) and the written space-distribution
spec. The layout core comes first: the panel, table and window defects all
reduce to it. Numbers in the cards are the finding numbers of that review.

### T12.1 Space-distribution core
Status: done — 2026-12-04: `Demand`, the four-phase `distribute`, largest-remainder rounding and main/cross aggregation are in `crates/disk-gui/src/layout.rs` and drive `column_widths`, `details_panel_min_size` and the Statistics section heights. The docked panes are independent cross-axis columns, so the shell uses the independent cross policy; no shared stretch size is imposed, and a stretch-equal variant stays out until a container needs one. Superseded by the GUI redesign: panes are cut from an explicit rectangle, tables use `ColSpec` columns (fixed, shared, one remainder) and grids use `fill_grid`, so `layout.rs` and `column_widths` were removed.
Needs: -
Gate: -
Crates: disk-gui

Implement the pure core of the space-distribution spec: `Demand`
(min/desired/cap, `desired == 0` raised to ε), `distribute` in its four phases
(all-min, linear min→desired, proportional with a cap found by bisection,
slack when `Σcap < total`), largest-remainder pixel rounding, and aggregation
for the main axis and the stretch-equal/independent cross policies. Unit tests
cover monotonicity, `Σ size = clamp(total, Σmin, Σcap)`, continuity, `cap = ∞`,
one and zero items, and `desired = 0`. Wire the existing `column_widths` and
`section_heights` to it and keep their behavior where it already matches the
spec. Stop if: a requirement needs state between frames.

### T12.2 Dock panels
Status: done — 2026-12-04: Tree View and Details dock to the left edge, right edge, bottom or a floating window; every pane header has a dock menu and a close button, and the Panels chips reopen the last visible position. The shell renders right, left and bottom docks in a fixed order with the Tree View outermost when both share a side, then the treemap, then floating windows. Dock state lives only in the GUI and is never persisted. Statistics, Catalog and Largest remain windows.
Needs: T12.1
Gate: -
Crates: disk-gui, disk-app

Implement the IDE-style dock system deferred from M11 (#1): hide, show and move
panes, at least Tree View and Details. A pane header gets a dock control
(left/right/bottom/floating/closed), the shell renders panes in dock order, and
split sizes use T12.1. Statistics, Catalog and Largest join only if the two
main panes are stable. Persist nothing across sessions. Stop if: the requested
move semantics need a port or an app-state change this card does not name; ask
the developer instead of guessing.

### T12.3 Panel and table sizing defects
Status: done — 2026-12-04: every Statistics section demand includes its heading and the exact separator spacing; the tree pane gets an exact `min_size` from the visible header minima, so the right-edge drag stops where the table fits; the tree minimum is 28 pt per column with elided headers; the details pane caps its width at `available − tree minimum`, so it can always shrink again; the status bar is laid out before the side panes, so the details handle stays above it. The visual result still needs the developer's hands-on check
Needs: T12.1
Gate: -
Crates: disk-gui

Findings 2, 4, 10, 11, 12.

- The Statistics window grows to its maximum height on its own (#4). Its height
  demand must include each section heading and the exact separator spacing, so
  the content sums to the window height and the window stays where it was
  resized.
- Dragging the Tree View's right edge left leaves a dark strip and snaps back
  (#2). Give the table a real minimum and clamp the split to the minima of both
  panes; reduce that minimum (#10).
- The Details resize handle overlaps the status bar (#11) and Details cannot be
  shrunk once it overlaps the Tree View (#12). Align the handle with the pane
  edge and clamp the split so both minima fit.

Tests cite UX-001, STAT-002, STAT-003, TREE-001, TREE-004. The drag itself is
the developer's hands-on confirmation.

### T12.4 Size and time filters with units
Status: done — 2026-12-04: single-field `DragValue`s parse binary size units and day/week/month/year units in Latin and Cyrillic with a comma decimal separator while staying draggable; `ClearFilters` resets the filter but keeps the search text; `SetMinSize`/`SetMaxSize` clamp both bounds; unit and app tests added; clippy and `cargo test` green
Needs: -
Gate: -
Crates: disk-gui, disk-app

Findings 3, 6, 9.

- Size filters are byte-only. Accept a value plus a unit, case-insensitive,
  with several spellings per unit (`B`, `K`/`KB`/`KiB`, `M`/`MB`/`MiB`,
  `G`/`GB`, `T`/`TB`, and the Cyrillic `Б`/`К`/`М`/`Г`/`Т` forms). Keep the
  value draggable, so a `DragValue` plus a unit control rather than a text
  field is the expected shape. The time filters get the same treatment
  (days/weeks/months/years).
- `min > max` is currently possible (#9). Enforce `min ≤ max` in the app when
  either bound changes, with a test for both directions.
- Add a clear-filters control (#6) through a `ClearFilters` command that resets
  every filter field but not the search text.

Tests cite FIND-002, FIND-003, UX-001. Stop if: enforcing the range changes the
filter semantics for unset bounds.

### T12.5 Focus strip and toolbar polish
Status: done — 2026-12-04: the focus strip is painted in the pane frame's left margin, outside the content rect; captions allocate the full interaction height and a fixed-height `divider` replaces `ui.separator()` in the wrapped filter bar; `quiet_panel` drops egui's transient hover/drag edge stroke, so no highlight ends short of the corner
Needs: -
Gate: -
Crates: disk-gui

Findings 5, 14, 15.

- The pane focus strip overlaps the pane content (#5); move it into the frame
  margin, outside the content rect.
- When the toolbar wraps and a text label starts a new row, the gap between the
  rows disappears (#14); keep the row spacing during wrapping.
- The resize-side highlight ends abruptly before the corner (#15); remove it or
  draw it to the corner.

### T12.6 Keyboard shortcuts and help
Status: done — 2026-12-04: one `SHORTCUTS` table drives both input handling and the help window; added scan/cancel (Command+Enter), clear filters (Command+Shift+F), pane focus (Command+1/2), panel toggles (Command+D, Command+Shift+S/L/C), help (F1) and an app-bar Help button; plain and Alt/Shift keys still yield to a focused text field, Command shortcuts stay global; a test rejects duplicate bindings
Needs: -
Gate: -
Crates: disk-gui, disk-app

Finding 7. Add shortcuts for the main actions (choose/scan, search, back,
forward, zoom in/out, panes, clear filters) and a help window that lists them.
Discoverable from the app bar. Existing mouse behavior stays.

### T12.7 Mount point navigation
Status: done — 2026-12-04: `Platform` exposes the existing `MountTable` port to headless `App::filesystems`, which drops pseudo filesystems and automounts, sorts by path and collapses duplicate mount points; the app bar has a Mounts menu that refreshes on open and starts a scan from the chosen mount point. 2026-12-05: the menu is superseded by the `MountPolicy` selector (T12.11); `App::filesystems` and its test stay until a caller needs them.
Needs: -
Gate: -
Crates: disk-gui, disk-app

Finding 8. Offer the mounted filesystems in the GUI and switch the scan root or
the view root to one of them. Use the existing mount table port; do not add a
platform API. The status bar already names the current mount.

### T12.8 Theme-aware treemap palette
Status: done — 2026-12-04: `MapPalette` holds Type, Age, Depth, other, unknown-age, marked, incomplete and hover colours; the GUI picks it from `Tokens::map_palette`, the mesh cache keys on it, and the light family uses pale fills for the dark light-theme label text
Needs: -
Gate: -
Crates: disk-gui, disk-app

Finding 13. The treemap palette is tuned for the dark theme and unreadable in
the light one. The palette (Type, Age, Depth, other, overlays) must come from
the theme tokens, so switching the theme recolours the map without changing the
layout or the scheme selection.

### T12.9 Rename the application to oxidisk
Status: done — 2026-12-18: binary, Nix package and options (`programs.oxidisk`), desktop entry, icon, window title, settings directory, documentation and licence holder are `oxidisk`; the `disk-*` crate names, including the `disk-cli` binary, stay. Approved by the developer in the 0.1 request.
Needs: -
Gate: G5
Crates: flake.nix, packaging/, disk-gui, docs/install.md, README.md

Finding 16. The product is `oxidisk`. Rename the user-facing binary, package,
desktop entry, icon, window title and documentation; keep the crate names
(`disk-*`) and the internal identifiers. Update every script and test that
invokes the binary. Prepare the flake change on a branch and let the developer
approve the merge.

### T12.10 Editable root path
Status: done — 2026-12-04: the app bar location is a single-line path field; Enter trims it, sends `ChooseRoot` and starts the scan, and the field resynchronises when the root changes through the file dialog, so the GUI never touches the filesystem itself
Needs: -
Gate: -
Crates: disk-gui, disk-app

Finding 17. The location after the app name in the top-left is a read-only
label. Make it an editable path field that accepts a typed path and starts a
scan from it, as an alternative to the file dialog. Validate through the
existing `ChooseRoot` path; do not add filesystem access to the GUI.

### T12.11 M12 hands-on follow-ups
Status: done — 2026-12-05: eight residual defects from the developer's hands-on pass. The chip colours are per interaction state, so Clear Filters hovers and presses again. The dock menu and close are both 26 pt square buttons with painted glyphs (the bundled fonts lack `⋮`). The Statistics sections share at most their natural height, so the auto-expanding window no longer drags itself to the screen height. A full-length accent edge shows the resize side, thicker while dragging. `SetMtimeAfter`/`SetMtimeBefore` clamp the opposite bound, so the time range stays ordered. The mount-point menu is replaced by the CLI-like `MountPolicy` selector in the filter bar, applied to the next scan. Every small label in the wrapped filter bar goes through `theme::glyph`, keeping the row gap. Tree columns resize from the header dividers (session-only) and a water-fill allocator grows only the columns that do not fit, giving the surplus to Name.
Needs: -
Gate: -
Crates: disk-gui, disk-app

The developer's second review of M12, after using the build:

1. Clear Filters has no hover or press feedback: `Button::fill` overrides
   egui's state visuals.
2. The dock menu and the close button differ in size, and the menu's `⋮` is
   missing from the bundled fonts.
3. The Statistics window still grows to the screen height on its own.
4. The panel resize highlight is gone after T12.5 removed egui's stroke.
5. The time filter bounds can cross (`after > before`).
6. The mount-boundary control should be a policy selector like the CLI
   `--mounts`, not a list of mount points.
7. A wrapped toolbar row that starts with a small `≥`/`≤` glyph still loses
   its row spacing (the T12.5 fix only covered captions).
8. Tree columns cannot be resized, and widening the pane grows columns that
   already fit instead of the truncated ones.

Tests cite FIND-002 (time bounds), SCAN-014 and GUI-002 (policy reaches the
scan), TREE-001 and UX-001 (column widths); the hover, glyph and highlight
rendering need the developer's eyes.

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
