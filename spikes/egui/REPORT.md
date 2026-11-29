# egui/eframe 0.37.0 spike report

Written by the orchestrator from the spike agent's final message (the agent could not write files at the end of its run).

## Build
- Linux release build: ok. Clean build 2 min 08 s with glow only; the `wgpu` feature (default on) adds 1 min 28 s.
- Cross check for aarch64-apple-darwin from Linux: ok (`cargo check --release --target aarch64-apple-darwin`, 1 min 49 s, check only, no link).
- Dependencies: 321 unique crates with defaults, 282 with `--no-default-features` (glow only). Also `rfd` 0.18.0, `egui_extras` 0.37.0.
- Licenses outside the ADR-0001 allow list: `epaint_default_fonts` (OFL-1.1, Ubuntu-font-1.0; bundled fonts); `clipboard-win`, `error-code` (BSL-1.0, Windows only). `self_cell`, `r-efi` offer a GPL/LGPL option next to a permissive one.

## Scenario coverage
| # | Item | Status |
|---|---|---|
| 1 | Toolbar | Partial: `rfd` chooser, breadcrumb, hover text. No portal in the sandbox; the chooser returned `None` in < 5 s without hanging. Real dialog unverified. |
| 2 | Tree view | Done: `TableBuilder::rows` over 1M rows, sort by header, expand/collapse by click and keyboard, Expand all. Rows 16 pt, zero spacing, so 1M rows stay below the f32 2^24 limit. |
| 3 | Treemap | Done: one `allocate_painter` region, one cached `Arc<Mesh>` for all cells, hover/selection overlays, tooltip; click, double-click/Enter, Backspace. |
| 4 | Shared selection | Done (screenshots). |
| 5 | Keyboard | Done with a limit: Tab toggles panes, tree and treemap keys work (`xdotool`). Toolbar and menu not reachable by Tab. |
| 6 | macOS conventions | Partial: `Modifiers::COMMAND` shortcuts; menu is an in-window `MenuBar`, not the native macOS menu. Not run on macOS. |
| 7 | Bench mode | Done; also writes `<out>.cpu.json` from `Frame::info().cpu_usage`. |

## Measurements (Xvfb + Mesa lavapipe, wgpu renderer; NOT representative of real hardware)
- 600 frames, 1M nodes. Wall: p50 37.1 ms, p95 63.0 ms, p99 69.8 ms, max 88.9 ms, mean 41.8 ms.
- CPU per frame (`cpu_usage`): p50 6.9 ms, p95 8.6 ms, max 55.5 ms. The rest is software rasterization and presentation.
- 55 349 cells (with `lod.min_cell_px = 1.0`; at the default 1.5 the 1040×925 pane gives ~34 000 cells), 1 000 000 rows.
- Startup to first frame 179–205 ms, including tree generation.

## Observations
- glow does not start under Xvfb (`NoGlutinConfigs`: glutin wants 8-bit alpha; Xvfb depth 24 has none and refuses depth 32). wgpu + lavapipe was used instead.
- Keyboard focus: egui's built-in Tab/arrow focus navigation had to be disabled with an `EventFilter`; Tab is handled manually.
- No native macOS menu API.
- Accessibility: AccessKit is enabled, but the treemap is one `Role::Canvas` node and the tree is a flat list of labels without a tree role. No screen reader test.
- Immediate mode: the 55k-cell mesh is resubmitted every frame (~7 ms CPU).
- egui 0.37 renamed many APIs (`App::ui`, `Panel`, `Role`, `Id::unique`); most examples are outdated, the crate sources had to be read.
- The Xvfb run needed Mesa's lib directory appended to `LD_LIBRARY_PATH` (the `.#spike` shell only has libglvnd).

## Not verified
glow on any display; wgpu on a real GPU and under Wayland; native directory chooser; macOS; screen reader; IME; HiDPI; mesh splitting on glow for the 221k-vertex mesh.

## Commands for the developer
- Linux desktop: `nix develop .#spike -c bash -c 'cd spikes/egui && cargo run --release'` (add `-- --renderer glow`, `-- --nodes N`, or `-- --bench --frames 600 --out bench.json`).
- Mac: `cd spikes/egui && cargo run --release` (wgpu/Metal) or `cargo run --release -- --renderer glow`.

> Round 2: the measurements above are round 1 and are not comparable across frameworks. Protocol-v2 numbers and the parity audit are in `spikes/PARITY.md`.
