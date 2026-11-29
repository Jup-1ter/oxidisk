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
