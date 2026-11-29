# Slint 1.19.1 spike report

Saved by the orchestrator from the spike agent's final message (the agent could not write files).

## Build
- Linux release build: ok. Clean 3 min 03 s (16 cores shared with other agents), incremental 5 s. `cargo clippy -- -D warnings` and `cargo fmt --check` clean.
- Cross check for aarch64-apple-darwin: ok (`cargo check`, 42 s; check only, no link).
- Dependencies: 480 lines in `cargo tree`. Direct: `slint`, `rfd` 0.18.0, `spike-common`, build-dependency `slint-build`. Default Slint features on (winit, femtovg and software renderers, AccessKit, system tray).
- Licenses outside the ADR-0001 allow list (`cargo deny --config ../../deny.toml check licenses`):
  - 12 Slint crates (`slint`, `slint-build`, `slint-macros`, nine `i-slint-*`): `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0`. The `LicenseRef-*` identifiers are not SPDX; cargo-deny needs an exception.
  - `ksni` 0.3.8 (`Unlicense`), from the default `system-tray` feature, which can be disabled.
  - `clipboard-win` 5.4.3, `error-code` 3.4.0 (`BSL-1.0`), Windows only, via `arboard`.

## Scenario coverage
| # | Item | Status |
|---|---|---|
| 1 | Toolbar | Done. Directory chooser (rfd async, xdg-portal) unverified: no D-Bus in the sandbox; clicking did not crash. |
| 2 | Tree view | Done. `ListView` over a custom `slint::Model` backed by `RowModel`. Sort by Size and Name; Files not sortable (`SortKey` has no such variant). Expand all gives 1M rows; End showed the last row correctly. |
| 3 | Treemap | Done. Hand-rasterized `SharedPixelBuffer` in an `Image`; hover, selection and tooltip are overlay elements. Up to 250 directory labels are real `Text` elements. |
| 4 | Shared selection | Done (screenshots). Treemap click expands the tree path and calls `ListView.ensure-row-visible` (new in 1.19). |
| 5 | Keyboard | Partial. Tab walks through the four toolbar buttons before the other pane. Tooltip is mouse-only; sorting only by header click. Tree: Up, Down, Left, Right, Enter, Space, PageUp, PageDown, Home, End; Ctrl+E expand all. Treemap: Enter/double-click zoom in, Backspace out, arrows parent/child/siblings. |
| 6 | macOS conventions | Partial. `MenuBar`, `role: quit`, `@keys(Control+…)` (Cmd on macOS per docs) compile for macOS; never run. |
| 7 | Bench mode | Done on femtovg/OpenGL only. The software renderer has no per-frame hook. A 1 ms `slint::Timer` runs `Script::step`, syncs the UI and requests a redraw; the frame is recorded at `AfterRendering` (excludes buffer swap). Extra flags: `--nodes`, `--min-cell`, `--rects`. |

## Measurements (Xvfb + Mesa llvmpipe, femtovg/OpenGL; NOT representative of real hardware)
Window 1600×1000, scale 1, treemap pane ~1116×888 logical px. Machine shared with other agents (load 5–14).

| Run | mean | p50 | p95 | p99 | max (ms) |
|---|---|---|---|---|---|
| 1 (`bench.json`) | 13.39 | 13.48 | 15.03 | 16.80 | 28.88 |
| 2 (heavy load) | 26.43 | 19.00 | 68.46 | 88.16 | 150.58 |
| 3 (heavy load) | 26.10 | 23.07 | 55.24 | 69.61 | 102.00 |

- 57 403 cells (`min_cell_px = 1.0`; the default 1.5 gave 35 353 in this pane), 1 000 000 rows.
- Per-frame step + sync + scroll: p50 0.02 ms, p95 0.03 ms. Slow frames are zoom frames (relayout + rasterizing, ~5 ms idle, 80–90 ms under load) and software GL drawing.
- 50 000-`Rectangle` repeater (`--rects`, `bench-rects.json`): 240 frames, mean 808.7 ms, p50 300.6 ms, p95 2 996 ms, max 6 088 ms. Not viable.
- Startup (idle): tree generation 130 ms, window ~140 ms, first frame ~90 ms later; 0.5–0.8 s under load.

## Observations
- Text: fluent-dark style with system fonts is crisp at 12 px; 8 px treemap labels small but readable.
- HiDPI: the rasterizer renders at `window().scale_factor()`; only scale 1 tested.
- Accessibility: AccessKit built by default (AT-SPI on Linux, `accesskit_macos`). List rows set role, label, expandable, expanded. The treemap is one image node; its cells are invisible to assistive technology unless exposed by hand. No screen reader test.
- Custom drawing: no immediate-mode canvas. Options are an `Image` from a pixel buffer (used), `Path`, or per-cell elements (too slow). Rasterizing 57k cells ~4–5 ms on an idle CPU; the whole texture is re-uploaded on each layout change. Hover/selection are cheap overlays.
- Virtual list: `ListView` + Rust `Model` with `ModelNotify::reset()`/`row_changed()` worked first time for 1M rows. 1M × 22 px exceeds 2^24 (f32 has 2 px granularity there); no visible misplacement at the end, jitter while scrolling not checked.
- Ergonomics: the DSL is fast for layout, but there are two languages and a generated API (`on_*`, `set_*`, `invoke_*`); state is pushed property by property through a diffing `sync()`. Hit an enum value `quit` colliding with a callback name; key names are `UpArrow`/`DownArrow`; `viewport-y` is now `content-y`.
- Docs and stability: reference docs in the repo and on docs.slint.dev; API 1.x with `compat-1-x` features.
- Environment: the first Xvfb run failed with `failed to create EGLDisplay`; fixed with `__EGL_VENDOR_LIBRARY_DIRS=<mesa>/share/glvnd/egl_vendor.d` and `LIBGL_ALWAYS_SOFTWARE=1`.

## License (agent's reading of the texts, not legal advice)
Sources at tag v1.19.1: [LICENSE.md](https://github.com/slint-ui/slint/blob/v1.19.1/LICENSE.md), [Royalty-free 2.0](https://github.com/slint-ui/slint/blob/v1.19.1/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md), [Software 3.0](https://github.com/slint-ui/slint/blob/v1.19.1/LICENSES/LicenseRef-Slint-Software-3.0.md), [GPL-3.0-only](https://github.com/slint-ui/slint/blob/v1.19.1/LICENSES/GPL-3.0-only.txt), [FAQ licensing](https://github.com/slint-ui/slint/blob/v1.19.1/FAQ.md#licensing), [CONTRIBUTING pledge](https://github.com/slint-ui/slint/blob/v1.19.1/CONTRIBUTING.md).

**Royalty-free 2.0** (free, proprietary-friendly, desktop/mobile/web only)
- §1 grant: "a world-wide, royalty-free, non-exclusive license to use, reproduce, make available, modify, display, perform, distribute the Software as part of a Desktop, Mobile, or Web Application."
- §2 attribution, either: "(a) Display the `AboutSlint` widget in an 'About' screen or dialog that is accessible from the top level menu of the Application. In the absence of such a screen or dialog, display the widget in the 'Splash Screen' of the Application. (b) Display the Slint attribution badge on a public webpage, preferably where the binaries of your Application can be downloaded from…"
- §3 limitations: no distribution of the Software alone; no use in Embedded Systems; "does not permit the distribution of Application that exposes the APIs, in part or in total, of the Software" (vague; a plugin interface or a public crate re-exporting Slint types might fall under it); license notices must stay.
- FAQ: "whichever Slint license you use, your own source files can stay under a permissive license such as MIT or Apache-2.0"; forks may use any of the three licenses.
- Not OSI-approved, not SPDX: `deny.toml` needs an exception and ADR-0001's permissive-only rule needs amending. A packager wanting a pure MIT/Apache binary must take Slint under GPLv3 or Commercial. The grant rests on the license text plus the CONTRIBUTING pledge ("we commit to provide a royalty-free license for those who develop desktop, mobile, or web applications…"); risk: terms may change in future major versions.

**GPLv3**: FAQ: "While your software modules can remain under the MIT-license, the work as a whole must be licensed under the GPL." Every distributed binary is GPLv3; closed forks need a Slint proprietary license.

**Commercial (Software 3.0)**: paid per-developer seats, audit rights. Not suited to this project.

## Not verified
Native directory chooser (needs xdg-desktop-portal); Wayland, real GPU, vsync and frame pacing, scrolling feel, HiDPI above scale 1; skia renderer; software-renderer frame times; macOS build/link/run, native menu bar, Cmd shortcuts, `role: quit`; screen readers, IME, Windows; any frame-time claim on real hardware; smoothness of scrolling 1M rows.

## Commands for the developer
```sh
# Linux, from the repository root
nix develop .#spike -c bash -c 'cd spikes/slint && cargo run --release'
# options: -- --nodes 200000 | --rects | --min-cell 1.5
nix develop .#spike -c bash -c 'cd spikes/slint && cargo run --release -- --bench --frames 600 --out bench.json'
# force a renderer: SLINT_BACKEND=winit-femtovg | winit-software

# Mac
cd spikes/slint && cargo run --release
cargo run --release -- --bench --frames 600 --out bench.json
```

Screenshots: `shots/1-initial.png`, `shots/2-hover-select.png`, `shots/3-zoomed.png`, `shots/4-expand-all-end.png`.

> Round 2: the measurements above are round 1 and are not comparable across frameworks. Protocol-v2 numbers and the parity audit are in `spikes/PARITY.md`.
