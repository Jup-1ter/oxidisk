# GUI framework spike (ADR-0008)

Throwaway code for choosing the GUI framework (architecture §10). Not part of the product workspace; product lint rules do not apply. Nothing here may be copied into `crates/` without review.

Layout:

- `common/`: framework-independent spike core: synthetic tree, virtualized row model, squarified layout, hit testing, shared state, scripted benchmark. No dependencies.
- `egui/`, `iced/`, `slint/`, `gpui/`: one standalone package per candidate (own `[workspace]`, own `Cargo.lock`), using `common` by path.
- Each candidate writes `REPORT.md` from the template below.

Build environment: `nix develop .#spike` from the repository root (system libraries, Xvfb, Mesa).

## Scenario (identical for all candidates)

Window ~1600×1000, two panes plus a toolbar:

1. **Toolbar**: "Choose directory…" button opening the platform's native directory chooser (the chosen path is only displayed); breadcrumb of the current treemap root; text showing hovered node name and size.
2. **Left pane: virtualized tree view** over `common::Tree` (default 1 000 000 nodes). Columns Name, Size, Files. Click header to sort (size desc / name asc). Expand/collapse by click and keyboard. "Expand all" button (1M rows) must stay smooth: only visible rows are built.
3. **Right pane: treemap** of the current root using `common::layout`, at least 50 000 cells on a full-screen-size pane. Hover highlights a cell and shows a tooltip (name, size). Click selects. Double-click or Enter zooms into the selected directory; Backspace zooms out.
4. **Shared selection**: selecting in either pane selects in the other (tree scrolls to and expands the path).
5. **Keyboard**: Tab moves focus between panes; arrows move the selection in the tree; arrows in the treemap move to sibling/parent/child; every treemap action is reachable without a mouse.
6. **macOS conventions**: application menu with Quit (Cmd+Q); shortcuts use Cmd on macOS and Ctrl on Linux.
7. **Bench mode** `--bench [--frames N] [--out file.json]`: drives `common::bench::Script` once per frame (hover sweep, periodic zoom in/out, tree scrolling, one expand-all), forces continuous redraw, records per-frame time, prints `common::bench::FrameStats` JSON and exits.

## Fair-comparison protocol (v2)

The first round let each prototype pick its own pane size, LOD and timing method, so the numbers are not comparable. Round 2 fixes them:

- **Fixed treemap pane:** exactly 1000×900 logical px at scale factor 1, whatever the window size. The window is 1600×1000; the tree pane gets the rest. Nothing adapts LOD or window size at runtime.
- **Fixed LOD:** `Lod { max_depth: 16, min_cell_px: 1.0, padding_px: 1.0, header_px: 9.0 }` from a single constant in `common::bench` (`PROTOCOL_LOD`, `PROTOCOL_PANE`). Every prototype must report the identical root cell count.
- **One timing method, two numbers per frame:**
  - `work_ms`: CPU time on the UI thread from the start of the frame callback (before `Script::step`) to the point where the frame is handed to the renderer (submit/present call, or the framework's end-of-frame hook). Measured with `Instant` in the prototype code; the exact hook used is named in the report.
  - `interval_ms`: wall time between consecutive frame starts.
  Both go through `common::bench::FrameStats` so percentiles are computed the same way. Drop the first 10 frames as warm-up.
- **Renderer:** the framework's default GPU path on Mesa software Vulkan/GL under Xvfb, 1600×1000×24. If a framework needs a renderer override to start, the report says so.
- **Runs:** one prototype at a time, never concurrently with builds or other benchmarks. 3 runs of 600 frames each; report each run and the median of the run p50/p95.
  - **Load gate:** start a run when the 1-minute load average (`/proc/loadavg`) is below 6; wait at most 5 minutes, then run anyway. (The 16-core machine carries a background load of about 4 from the host outside the sandbox, so the earlier gate of 2 never opened.)
  - **Interleaving:** run the frameworks interleaved, not 3 runs of one framework back to back, so host load drift hits every framework equally. Round 1: egui, iced, slint, gpui. Round 2: iced, slint, gpui, egui. Round 3: slint, gpui, egui, iced. `spikes/bench-protocol.sh all` implements this.
  - **Load record:** record the 1-minute load at the start and at the end of every run, in the results and in `PARITY.md`.
- **Same work per frame:** the treemap draws every cell of the cached layout with fill, a 1 px border where the framework supports it cheaply (otherwise none, for all), and directory header labels for at most 250 directories. Hover/selection overlays and the tooltip as in the scenario. The tree view shows only visible rows. Any deviation is listed.

## REPORT.md template

```markdown
# <framework> <version> spike report

## Build
- Linux build: ok/failed (command, time for clean release build)
- Cross check for aarch64-apple-darwin from Linux: ok/failed (error excerpt)
- Dependency count (`cargo tree --prefix none | sort -u | wc -l`), licenses not in the ADR-0001 allow list

## Scenario coverage
Table: item 1–7 above → done / partial / impossible, with notes.

## Measurements (Xvfb + Mesa software rendering; NOT representative of real hardware)
Bench JSON, cell count, row count, startup time.

## Observations
Text rendering, HiDPI handling, accessibility (AccessKit or equivalent), IME, API ergonomics for custom drawing and virtual lists, documentation quality, API stability.

## Not verified
What needs the developer's hardware (Wayland session, macOS run, feel).

## Commands for the developer
Exact commands to run on the Linux desktop and on the Mac.
```
