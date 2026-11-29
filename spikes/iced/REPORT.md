# iced 0.14.0 spike report

Versions from `Cargo.lock`: iced 0.14.0, iced_widget 0.14.2, iced_winit 0.14.1, iced_wgpu 0.14.0, iced_tiny_skia 0.14.1, rfd 0.18.0 (latest stable on crates.io on 2026-11-29). Features: iced `canvas`, `advanced` (plus iced defaults: wgpu, tiny-skia, x11, wayland, ...). Extra dependency: `rfd` (default features: `xdg-portal`, `wayland`). Source: `src/main.rs` (state glue, input, bench), `src/map.rs` (treemap canvas), `src/tree_view.rs` (virtual list), `src/focus.rs` (focus wrapper widget); about 1200 lines.

## Build
- Linux build: ok. `cargo build --release`, 207 s wall for the first clean build including dependency download and `nix develop` start (other spike agents were building at the same time, so treat as an upper bound). Incremental rebuild of the crate alone: 5-10 s.
- `cargo clippy -- -D warnings`: clean.
- Cross check `cargo check --release --target aarch64-apple-darwin`: ok in 34 s (type check only, no link, so linking against the Apple SDK is untested). The only message is a future-incompat warning for `block v0.1.6`.
- Dependency count (`cargo tree --prefix none | sort -u | wc -l`): 314 lines, including `spike-iced`, `spike-common` and all target-specific crates (Windows, macOS, Wayland, ...).
- Licenses outside the ADR-0001 list (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode): `clipboard-win` and `error-code` (BSL-1.0, Windows-only), `hexf-parse` (CC0-1.0). Dual-licensed crates that offer a permissive option and are therefore fine: `memchr`, `same-file`, `walkdir`, `termcolor`, `winapi-util` (Unlicense OR MIT), `self_cell` (Apache-2.0 OR GPL-2.0-only), `r-efi` (MIT OR Apache-2.0 OR LGPL-2.1-or-later). No dependency without a license field. `cargo-deny` was not available; the list comes from `cargo metadata`.

## Scenario coverage
| Item | Status | Notes |
|---|---|---|
| 1 Toolbar | done, dialog unverified | "Choose directory…" uses `rfd::AsyncFileDialog::pick_folder` via `Task::perform`; the path is shown. Under Xvfb there is no xdg-desktop-portal: clicking the button left the app alive and showed nothing. The dialog itself was never seen. Breadcrumb (buttons, click zooms to that ancestor), hovered/selected name and size, cell and row counts are shown. |
| 2 Tree view | done | Virtualized by hand (see Observations). Columns Name/Size/Files, header buttons sort (Name asc, Size desc), expand/collapse by click on the triangle and by Right/Left/Space, "Expand all" and "Collapse all" buttons, Ctrl/Cmd+E. Expand all with 1 000 000 rows stays smooth in the bench. |
| 3 Treemap | done | Canvas with cached cell mesh; hover highlight and tooltip in a separate overlay canvas; click selects; double-click or Enter zooms in; Backspace zooms out. 54 215 cells at the root in a 980x960 pane (see Measurements). |
| 4 Shared selection | done | Selecting in either pane calls `SpikeState::select`; the tree scrolls to the row (centered if it was off-screen) and expands ancestors. Checked in screenshots 3 and 4. |
| 5 Keyboard | partial | Tab toggles focus between the two panes (focus ring drawn). Tree: Up/Down/PageUp/PageDown/Home/End, Right/Left expand/collapse/move, Space, Enter (zoom), Backspace. Treemap: arrows (parent/child/sibling), Enter, Backspace, Home (select root). Hover/tooltip is mouse-only (the status text shows the selected node). Toolbar buttons are not keyboard-focusable (iced's `button` does not take part in focus traversal); their actions have shortcuts instead (Ctrl/Cmd+O choose directory, Ctrl/Cmd+E expand all, Ctrl/Cmd+Shift+E collapse all). Verified with xdotool under Xvfb only. |
| 6 macOS conventions | partial, unverified | Shortcuts use `Modifiers::command()` (Cmd on macOS, Ctrl elsewhere); Cmd+Q is handled in the app and calls `iced::exit()`. iced 0.14 has no application menu API that I found, so no menu bar is built by the app. Whether winit adds a default menu with Quit on macOS was not checked. Not run on a Mac. |
| 7 Bench mode | done | `--bench [--frames N] [--out file]`, `--nodes N`. Driven by a `window::frames()` subscription; continuous redraw is forced by the canvas requesting a redraw on every `RedrawRequested`; vsync is disabled in bench mode (`Settings::vsync = false`). Frame time = interval between two consecutive redraw events (update, view rebuild, draw, present). |

Deviation: the treemap pane is 980x960 (window 1600x1000, tree pane 620 wide, toolbar 40). At the default `Lod` (`min_cell_px` 1.5) this gave fewer than 50 000 cells (exact count at 1.5 not recorded), so `boot` lowers `min_cell_px` in 0.1 steps until the root layout has at least 50 000 cells. It stopped at 1.0.

## Measurements (Xvfb + Mesa software rendering; NOT representative of real hardware)
Machine was shared with the other spike agents, so run-to-run noise is large. 600 frames, 1 000 000 nodes, 1600x1000 window, `ICED_BACKEND` forced per run.

| Run | mean ms | p50 | p95 | p99 | max |
|---|---|---|---|---|---|
| wgpu #1 (`bench.json`) | 23.1 | 23.4 | 36.9 | 59.2 | 98.5 |
| wgpu #2 | 24.9 | 23.5 | 53.3 | 83.2 | 100.3 |
| wgpu #3 | 44.3 | 27.7 | 89.0 | 99.4 | 129.0 |
| tiny-skia | 117.4 | 71.0 | 314.6 | 376.8 | 427.0 |

- Cell count at the root: 54 215 (last frame of the bench, zoomed out again). Row count after the scripted expand-all: 1 000 000.
- Root layout 1.7-2.8 ms (`common`, uncached). Tree generation plus initial row model: 147-173 ms. Process start to first frame: 290-420 ms.
- Large frames (p95 and above) coincide with zoom changes: the cell mesh of about 54 000 rectangles is rebuilt and re-tessellated when the cache is cleared.
- Nothing was measured on a real GPU.

## Observations
- Renderer: `ICED_BACKEND=wgpu` started and ran the whole bench under Xvfb with Mesa's software Vulkan, so wgpu works there. I did not capture the adapter name (lavapipe is assumed) and did not test which backend iced picks without `ICED_BACKEND`. tiny-skia also works and is 3-5 times slower for this canvas.
- Treemap: `canvas::Program` + `canvas::Cache`. `fill_rectangle` per cell is cheap enough; labels (at most 600 directory names, size 8) are text in the cached geometry. Hover and selection never touch the cache; the overlay is rebuilt every draw (a few rectangles and the tooltip). The layout needs the pane size, which only the widget knows (`Program::draw` takes `&self`, no mutation), so the canvas reports its bounds with a message when they differ from the app's assumption and the layout is recomputed one frame later.
- Hit testing and tooltip: every `CursorMoved` inside the map publishes a message, so each mouse move runs `update` and rebuilds the whole `view` (including the tree rows). Not a problem in the measurements but it is not free. iced's `tooltip` widget only wraps static content, so the tooltip is drawn by hand in the overlay.
- Draw order trap: inside one render layer iced draws quads, then meshes, then text. A focus ring (quad) drawn after a canvas was hidden under the canvas mesh, and the tooltip (mesh) was hidden under the cell labels (text) of the cached layer. Fixes: `renderer.with_layer` for the ring, and two canvases in a `stack!` (each child gets its own layer) for the treemap. Found only by looking at screenshots.
- Virtual list: iced has none. Implemented as a `scrollable` with a top spacer, only the visible rows (plus 3 overscan) and a bottom spacer, so the native scrollbar and wheel handling work. Required: fixed row height; scroll offset and viewport height tracked through `on_scroll`; programmatic scrolling through `operation::scroll_to` with a manually mirrored offset (the operation does not trigger `on_scroll`); own range computation. Limit: content height is an `f32`, so 1 M rows need row height <= 16 px (16 000 000 < 2^24); with larger rows or more rows, offsets lose integer precision. Every row is a real widget tree (`mouse_area` + `container` + `row` + 3 `text`), about 60 per frame; selection and sort changes rebuild them each time.
- Keyboard focus between two custom widgets: hard. `scrollable` and `canvas` do not take part in iced's focus system, so I wrote `FocusScope` (about 250 lines, `advanced::Widget` with `operate` reporting `Focusable`, key forwarding, click-to-focus, focus ring). Then `operation::focus_next` does not wrap around (focus is lost after the last widget), so Tab toggles by hand with `operation::focus(id)` and the wrapper publishes a message when a click focuses it. Global shortcuts come from an `event::listen_with` subscription, which only sees events that no widget captured. Under Xvfb without a window manager the window gets no key events until `xdotool windowfocus` is called (test setup, not an app issue).
- Accessibility: no AccessKit in the dependency tree (`Cargo.lock` has no `accesskit`), so iced 0.14 exposes nothing to screen readers. I did not search for an external mechanism.
- Text: cosmic-text shaping; the triangle glyphs and "…" rendered through system fallback fonts (DejaVu in the dev shell). Text was crisp at scale 1.
- HiDPI: iced works in logical pixels and the app uses them throughout; not tested at scale factors other than 1. `SpikeState::layout` rounds bounds to whole logical pixels.
- IME: iced_winit contains input-method plumbing for text widgets; the prototype has no text input, so nothing was tested.
- Directory chooser: `rfd` 0.18 with `xdg-portal` (default feature, no GTK dependency). The dialog is not parented to the window (`set_parent` unused). Not seen working; on macOS rfd should use the native panel (not checked).
- API ergonomics: Elm-style update/view is easy for the toolbar and list. Custom widgets need the `advanced` feature and mostly reading source (`Widget::update`, `Shell`, `Tree` state), and `docs.rs` has little guidance for them. Several details were found only in source: `Click` lives in `iced::advanced::mouse`, `Tree` has no accessor for state and children together, `canvas::Action` replaces the old status return. iced is 0.x; I did not compare against older releases.
- Common crate: no problems found. Layout bounds are fed as `Rect::new(0, 0, w, h)` with the canvas-local size.

## Not verified
- Anything on real hardware: GPU (non-lavapipe) frame times, vsync behaviour, Wayland session (only X11 under Xvfb was run), HiDPI scale factors, window resize behaviour.
- macOS: runtime, Cmd+Q and menu behaviour, native directory panel, link step.
- The native directory dialog on Linux (needs xdg-desktop-portal), whether iced picks wgpu on its own, adapter name.
- Interactive feel (hover latency, scroll smoothness), IME, accessibility via an external tool.
- Keyboard behaviour was checked with xdotool only.

## Commands for the developer
Linux desktop (inside the repository dev shell, or with the usual Wayland/X11/Vulkan libraries):
```sh
cd /home/u/sync/dev/rs/disk-analyzer
nix develop .#spike -c bash -c 'cd spikes/iced && cargo run --release'
# renderer choice: ICED_BACKEND=wgpu or ICED_BACKEND=tiny-skia
# bench: cargo run --release -- --bench --frames 600 --out bench.json
```
Mac:
```sh
cd spikes/iced && cargo run --release
# bench: cargo run --release -- --bench --frames 600 --out bench.json
```
Shortcuts: Tab switches pane; Ctrl/Cmd+O choose directory; Ctrl/Cmd+E expand all; Ctrl/Cmd+Shift+E collapse all; Ctrl/Cmd+Q quit.

> Round 2: the measurements above are round 1 and are not comparable across frameworks. Protocol-v2 numbers and the parity audit are in `spikes/PARITY.md`.
