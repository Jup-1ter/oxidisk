# Round 2: parity audit and fair re-measurement

Binding reference: `spikes/README.md`, section "Fair-comparison protocol (v2)".
Part 1 (audit) was written before any source change. Line numbers in Part 1 refer to the round-1 sources.
Sources checked for the audited versions: egui/eframe 0.37.0, iced 0.14.0 (iced_wgpu 0.14.0, iced_winit 0.14.1), Slint 1.19.1, GPUI 0.2.2 (crate sources in the local cargo registry, so the code read is the code that runs).

## Part 1: parity audit (round-1 state)

Findings that apply to all four:

- Different trees: egui and iced use seed 1, Slint and GPUI seed 42 (`egui/src/app.rs:14`, `iced/src/main.rs:131`, `slint/src/main.rs:718`, `gpui/src/main.rs:870`). The cell counts in round 1 (55 349, 54 215, 57 403, 34 238) therefore differ for three reasons at once: seed, pane size, `min_cell_px`.
- Different pane sizes: egui 1040x925 (comment `egui/src/app.rs:59`, real size from the panel), iced 980x960, Slint ~1116x888, GPUI 980x948.
- Different LOD: egui `min_cell_px = 1.0` (`app.rs:16,60`), iced adaptive loop from 1.5 down to 1.0 (`iced/src/main.rs:153-161`), Slint `--min-cell` default 1.0 (`slint/src/main.rs:719`), GPUI default 1.5 (`Lod::default()`, never overridden).
- Different timing, none of it per the protocol (see per-prototype tables). No prototype dropped 10 warm-up frames, none reported both metrics through `FrameStats` in one JSON.
- Different tree-pane geometry (row height egui/iced/GPUI 16 px, Slint 22 px; header 20/24/20/26 px; pane height 920-960), so the number of rows built per frame differs (about 41 in Slint, 55-65 elsewhere).
- Hovered-cell lookup uses `Layout::index_of`, a linear scan over all cells (`common/src/layout.rs:135`). Per frame it runs 2x in egui and iced, 3x in GPUI, 1x in Slint. At about 55k cells that is on the order of 50 us per scan; negligible against the frame times below, not fixed, listed for completeness.

### egui 0.37.0

| Aspect | Finding | Where |
|---|---|---|
| Cells drawn | One `Mesh` with a coloured rect per cell, cached as `Arc<Mesh>` and re-added each frame via `Shape::mesh`. Rebuilt only when layout run or pane origin changes. | `egui/src/treemap.rs:35-48,104-117` |
| Borders | Leaf cells >3 px are inset by 0.5 px per side so the dark directory colour shows as a 1 px line. Costs no extra geometry. | `treemap.rs:42-45` |
| Directory labels | **None.** The protocol requires header labels for up to 250 directories. Unfair advantage (no text shaping, no glyph tessellation). | absent in `treemap.rs` |
| Overlays | Selection (header fill + 2 px stroke) and hover (same) via `Painter`, tooltip via `Tooltip::always_open` (separate `Area`, layout every frame). | `treemap.rs:119-166` |
| Tree rows | `egui_extras::TableBuilder::body.rows`, virtualized, 16 px rows, only visible rows run the closure. | `egui/src/tree_view.rs:42,83` |
| Technique | Cached `Arc<Mesh>` is the recommended egui technique for large static geometry. Not handicapped. Text would be best cached as pre-laid-out galleys (`Shape::galley`), which matters once labels are added. | |
| Renderer config | wgpu with default `present_mode = AutoVsync` (`egui-wgpu` `WgpuConfiguration::default`). The prototype disables vsync only for glow (`main.rs:44-47`), which does not start under Xvfb. iced runs with `vsync: false`, so the present policy is not equal. | `egui/src/main.rs:44-47` |
| Timing start | `Instant::now()` at the top of `App::ui` (`bench_begin`), before `Script::step`. Correct start. | `app.rs:398,427` |
| Timing stop | "wall": next frame's start (start-to-start interval, correct for `interval_ms`). "cpu": `Frame::info().cpu_usage`, computed by eframe from its own stopwatch (run_ui_and_paint start to after paint, minus vsync wait), reported one frame late. Not an `Instant` in the prototype and not at a named hook. | `app.rs:399-404`, `eframe-0.37.0/src/native/wgpu_integration.rs:637,901` |
| Warm-up | Not dropped. |  |
| Pane / LOD | Pane = remaining `CentralPanel` space; `min_cell_px` 1.0. Not per protocol. | `app.rs:16,60,81` |

### iced 0.14.0

| Aspect | Finding | Where |
|---|---|---|
| Cells drawn | `canvas::Cache` holding one `fill_rectangle` per cell (lyon `tessellate_rectangle` fast path), re-submitted each frame as cached geometry. Rebuilt when the layout run changes. Recommended iced technique. | `iced/src/map.rs:104-122` |
| Borders | **None** (plain fill). egui and Slint draw a 1 px dark gap between leaves. Slight advantage for iced (identical geometry, but no border look); cost of an inset is zero. | `map.rs:116-123` |
| Directory labels | Up to **600** (`MAX_LABELS`), rule `header_h > 0 && w >= 48`. Protocol allows 250. More work than the others. Text in cached geometry is drawn above all fills (documented iced limitation). | `map.rs:27,124-143` |
| Overlays | Second canvas in a `stack!`, rebuilt each draw: hover fill, selection fill + `stroke_rectangle` (lyon stroke), tooltip box + stroke + text. | `map.rs:97-101,156-212` |
| Tree rows | Hand-made virtualization on `scrollable` with spacers, ~65 real widget trees (`mouse_area`/`container`/`row`/3 `text`) rebuilt every frame, 16 px rows. iced has no virtual list; this is the known approach. | `iced/src/tree_view.rs:241-271` |
| Per-frame model | `Msg::Frame` -> `update` -> `view()` rebuild (toolbar, breadcrumbs, 65 rows, both canvases) -> layout -> draw. Inherent to Elm architecture. | `main.rs:441-488,490-568` |
| Technique | Cache for geometry: yes. `vsync: false`, `antialiasing: false`: yes. Not handicapped; the label count is the deviation. | `main.rs:601-605` |
| Timing start | `Msg::Frame(now)`, where `now` is `Instant::now()` taken by iced_winit at the start of the `RedrawRequested` handler (`iced_winit-0.14.1/src/lib.rs:816`). The message is broadcast after `interface.draw` and before `present` (`lib.rs:973`), so the app's `update` for frame k runs before the redraw of frame k+1. | `main.rs:441-456` |
| Timing stop | **No work metric at all.** Only the interval between consecutive `Msg::Frame`. | `main.rs:453-456` |
| Warm-up | Not dropped. |  |
| Pane / LOD | Pane reported back by the canvas (980x960). Adaptive `min_cell_px` loop at boot (violates "no runtime adaptation"), seed 1. | `main.rs:25-28,153-161` |

### Slint 1.19.1

| Aspect | Finding | Where |
|---|---|---|
| Cells drawn | Cells are rasterized by hand into a `SharedPixelBuffer` and shown as one `Image`. Re-rendered only when the layout run changes (zoom frames), so a normal frame draws **one textured quad**, not ~55k primitives. This is the only workable route in Slint (README round 1: 50k `Rectangle` elements take 300 ms to 6 s per frame). A retained layer like egui's mesh and iced's cache, but with no per-frame cost that scales with cell count. | `slint/src/raster.rs:52-95`, `main.rs:169-188` |
| Borders | Leaves >=3 px: 1 px dark edge right and bottom (two fills). | `raster.rs:86-92` |
| Directory labels | Real `Text` elements, <= 250, rule `is_dir && header_h >= 8 && w >= 50 && depth <= 3` (stricter than iced). Created only on layout change. Rendered by femtovg every frame. | `main.rs:118-134`, `ui/main.slint:490-499` |
| Overlays | `Rectangle`s for hover, selection (border), tooltip with `Text`; updated by property setters each frame. | `main.slint:501-557` |
| Tree rows | `ListView` over a custom `Model`; **22 px rows** (about 41 rows) vs 16 px in the others; rows only re-created when the model resets or the scroll position moves. | `main.slint:46,426-437` |
| Technique | `Image` from pixel buffer is the documented custom-drawing route. femtovg is the default GPU renderer. Not handicapped. The advantage (no per-cell GPU work per frame) cannot be removed without crippling Slint. | |
| Timing start | 1 ms `slint::Timer` callback: `now` taken before `Script::step`. Correct start. | `main.rs:673-684` |
| Timing stop | `RenderingState::AfterRendering` notifier: after femtovg has flushed its GL commands, before the buffer swap. Frame is not "in flight" again until then, so the next timer tick starts the next frame. The recorded "wall" is start -> AfterRendering, which includes idle time between the timer callback and the redraw event. No interval metric (frame start to frame start) is recorded. A separate stderr-only "work" (step + sync, excludes rendering) exists. | `main.rs:647-660,698` |
| Warm-up | Not dropped. |  |
| Pane / LOD | Left pane 480 px, so the pane is 1116x888; `min_cell_px` 1.0 via `--min-cell`. | `main.slint:373,468-472`, `main.rs:719` |

### GPUI 0.2.2

| Aspect | Finding | Where |
|---|---|---|
| Cells drawn | `canvas` element, one `window.paint_quad(fill(..))` per cell, scene rebuilt every frame (GPUI has no retained custom layer). | `gpui/src/main.rs:726-736` |
| Technique gap | `Scene::insert_primitive` calls `primitive_bounds.insert(..)` (a bounds tree that finds the z-order of overlapping primitives) for **every quad** unless a layer is active (`gpui-0.2.2/src/scene.rs:77-81`). `Window::paint_layer` exists for exactly this: quads inside one layer share one order and are drawn in insertion order (`window.rs:2777-2801`, `scene.rs:55-60`). The cells are painted in parent-before-child order, so one layer is correct. The prototype does not use it: a handicap a competent GPUI user avoids. Round-1 report measured about 1.4 us CPU per quad. | `main.rs:733-736` |
| Borders | **None** (plain fill). | `main.rs:735` |
| Directory labels | **None.** Unfair advantage (no text shaping or glyph sprites). | absent in `paint_map` |
| Overlays | Hover fill, selection border quad, focus ring quad, tooltip as absolutely positioned `div` with child lines. | `main.rs:737-767,692-722` |
| Tree rows | `uniform_list`, 16 px rows, only the visible range is rendered (about 58 rows), each row a `div` tree. | `main.rs:379-471,610-617` |
| Timing start | `Spike::render` start (`frame_start = Instant::now()`) before `Script::step`. Correct start. | `main.rs:772,786` |
| Timing stop | Last element of the frame: a 1x1 `canvas` paint callback `frame_end`, painted after everything else, i.e. before `Scene::finish` sorting and the renderer's draw. Named hook, correct in kind. | `main.rs:806-815,321-349` |
| Interval | Recorded as **end-to-end-of-paint to end-of-paint** (`now - last_end`), not start to start; the first 2 frames dropped, not 10. A GPUI frame cannot start earlier than the refresh timer (about 16.7 ms), so `interval_ms` has a floor; see caveats. | `main.rs:346-349` |
| Pane / LOD | Pane = remaining flex space, 980x948; `SPIKE_WINDOW` env var changes the window (`main.rs:907-914`, `bench-xvfb.sh:19`); default LOD 1.5 gave 34 238 cells. | |

### Fixes to apply (Part 2)

Common to all (in `common::bench`, dependency-free):
1. `PROTOCOL_PANE` (1000x900), `PROTOCOL_WINDOW` (1600x1000), `PROTOCOL_LOD`, `PROTOCOL_SEED`, `PROTOCOL_WARMUP_FRAMES` (10), `PROTOCOL_MAX_LABELS` (250), a single label-selection function and a single label-truncation function (so every framework draws the same labels), `protocol_state(nodes)` (tree + LOD from one place), and `FrameTimer` (work + interval through `FrameStats`, warm-up drop, one JSON with both metrics).
2. Same seed everywhere, same fixed tree pane (600 px wide, 900 px high, 16 px rows, 20 px header), same fixed 1000x900 treemap pane, fixed 1600x1000 window. Every prototype prints the measured pane size and root cell count at the first frame.
3. Same border rule everywhere: leaf cells wider and higher than 3 px are drawn one px smaller (0.5 px inset per side, or 1 px on the right and bottom in the pixel-buffer rasterizer), so the darker parent shows as a 1 px line, with no extra primitive.

Per prototype:
- egui: add up to 250 directory labels as cached galleys (`Shape::galley` kept next to the mesh, rebuilt on layout change); set `wgpu_options.present_mode = AutoNoVsync` in bench mode (iced already runs without vsync); replace `cpu_usage`/start-to-start by `FrameTimer`, with the end hook in an `egui_wgpu` paint callback `finish_prepare` (called inside `Renderer::update_buffers`, after tessellation and the vertex/index copy, before the render pass is encoded); fixed 1000x900 allocation; remove `MIN_CELL_PX`.
- iced: remove the adaptive `min_cell_px` loop; labels 600 -> 250 using the shared selection; 0.5 px inset for leaves; fixed 1000x900 canvas (`Length::Fixed`), 600 px tree pane, 20 px header; `FrameTimer` with start at the top of the `Msg::Frame` handler and end at the `draw` of the overlay canvas (the last widget drawn in `interface.draw`, before `renderer.present`); the end time is kept in a `Cell` on `App` and consumed by the next frame's start.
- Slint: tree pane 600 px, treemap element fixed 1000x900 (no `x: 2px` inset), rows 22 -> 16 px (also removes the f32 granularity caveat at 1M rows), header 26 -> 20 px, `--min-cell` removed, labels from the shared function, 1 px rasterizer border as one fill; `FrameTimer` begin at the timer callback, end at `AfterRendering`; remove stderr-only side metrics.
- GPUI: draw all cells inside one `window.paint_layer`; add up to 250 labels as `ShapedLine`s shaped once per layout change and painted each frame; 0.5 px inset for leaves; fixed 1000x900 map pane, 600 px tree pane; remove `SPIKE_WINDOW`; `FrameTimer` with begin in `render`, end in the existing `frame_end` canvas; interval start to start; drop 10 frames (replacing the 2); `bench-xvfb.sh` keeps the map/unmap workaround but not the window size override.

Not changed (listed as caveats): Slint's one-quad retained layer, GPUI's 60 Hz refresh timer floor on `interval_ms`, different end-of-frame hooks per framework (below), per-frame rebuild of visible tree rows in egui/iced/GPUI versus row recycling in Slint.

## Part 2: fixes applied

Common (`spikes/common/src/bench.rs`, still dependency-free, 29 tests pass, clippy and fmt clean):
`PROTOCOL_PANE` (1000x900), `PROTOCOL_WINDOW`, `PROTOCOL_TREE_W` (600), `PROTOCOL_LOD`, `PROTOCOL_SEED` (42), `PROTOCOL_WARMUP_FRAMES` (10), `PROTOCOL_MAX_LABELS` (250), `PROTOCOL_ROW_H` (16), `PROTOCOL_TREE_HEADER_H` (20), `protocol_state(nodes)`, `protocol_labels(layout)`, `protocol_label_text(..)`, and `FrameTimer` (`begin`, `end`/`end_at`, `to_json` with `work_ms` and `interval_ms` objects, both from `FrameStats`).

| Prototype | Changes |
|---|---|
| egui | Same seed and LOD (`protocol_state`); fixed 1000x900 `allocate_painter`, left panel `exact_size(600)`, table `max_scroll_height(900 - 20)`; 250 header labels added as cached `Shape::galley` (rebuilt with the mesh); `present_mode = AutoNoVsync` (was default AutoVsync); `cpu_usage`/start-to-start replaced by `FrameTimer` with the end hook in an `egui_wgpu` paint callback (`finish_prepare`); `MIN_CELL_PX` and the pane-size feedback removed. |
| iced | Same seed and LOD; adaptive `min_cell_px` loop removed; canvases `Fixed(1000x900)`, tree pane 600x900, header 20 px; labels 600 -> 250 via the shared selection; leaf inset 0.5 px (border parity); `FrameTimer` start in `Msg::Frame`, end from the overlay canvas `draw`; one script step per drawn frame (a second `Msg::Frame` in the same update batch is skipped); work summed over UI-thread segments, presents excluded (see hooks). |
| Slint | Same seed and LOD; tree pane 600 px, treemap element fixed 1000x900 without inset, rows 22 -> 16 px, header 26 -> 20 px, toolbar 40 -> 32 px and breadcrumb 28 -> 24 px so 900 px fit under the menu bar; `--min-cell` removed; labels from the shared selection; rasterizer border is one fill (inset right/bottom) instead of two; `FrameTimer` start in the 1 ms timer callback, end in `AfterRendering`; fallback for the software renderer (no hook) removed (exits with an error). |
| GPUI | Same seed and LOD; all cells painted inside one `window.paint_layer` (skips the per-quad bounds-tree insert); 250 labels as `ShapedLine`s shaped once per layout and painted each frame; 0.5 px leaf inset; map pane `w(1000) h(900)`, tree pane `h(900)` and 600 px; `SPIKE_WINDOW` removed from `main.rs` and `bench-xvfb.sh`; `FrameTimer` start in `render`, end in the existing `frame_end` canvas; interval is start to start, 10 warm-up frames dropped (was end to end, 2 dropped). |

Verified at startup in every prototype (line `protocol check: ... root cells N`): pane 1000x900 and 53 722 root cells in egui, iced, Slint and GPUI (same seed, same LOD, same pane).
Screenshots of the normalized prototypes: `spikes/<fw>/shots/r2-hover.png` (all four show 250-label headers, the leaf gap lines, a hovered cell with tooltip, and a treemap region exactly from x=600 to x=1600 and 900 px high).

## Timing hooks (exact)

| Framework | `work_ms` starts | `work_ms` ends | Not inside `work_ms` |
|---|---|---|---|
| egui 0.37 | `Instant::now()` at the top of `App::ui` (`bench_begin`), before `Script::step` | `finish_prepare` of an `egui_wgpu::CallbackTrait` paint callback, called inside `Renderer::update_buffers` after tessellation and the vertex/index copy | render-pass encoding, `queue.submit`, present, GPU time |
| iced 0.14 | `Instant::now()` in the `Msg::Frame` handler before `Script::step` | `draw` of the overlay canvas, the last widget drawn in `interface.draw`; summed over the UI-thread segments between handler start, `view` calls and draws of the same frame (a scripted scroll causes an extra redraw per frame after expand-all) | `renderer.present` (wgpu buffer upload, text prepare, encode, submit, present) and the wall time of the intermediate presents |
| Slint 1.19 | `Instant::now()` in the 1 ms `Timer` callback before `Script::step` | `RenderingState::AfterRendering` (femtovg has issued its GL commands; swap follows) | buffer swap |
| GPUI 0.2 | `Instant::now()` at the top of `Spike::render` before `Script::step` | paint callback of a 1x1 `canvas` that is the last element in the tree | `Scene::finish` sorting, renderer batching, draw, present |

`interval_ms` is, for all four, the wall time between the starts of consecutive frames as defined above (`FrameTimer::begin`).

## Part 3: results

Setup: Xvfb 1600x1000x24, Mesa 26.3.0 software rendering (lavapipe for wgpu, llvmpipe GL for Slint), 16 cores, 1 000 000 nodes, 600 frames per run, first 10 dropped (590 recorded per metric), release builds, one prototype at a time and nothing else of mine running. Renderers: egui `--renderer wgpu` (glow does not start under Xvfb), iced `ICED_BACKEND=wgpu`, Slint femtovg/OpenGL (default), GPUI blade/Vulkan (default) through `bench-xvfb.sh` (window unmap/map workaround, no window manager). Everything is driven by `spikes/bench-protocol.sh all` (interleaved rounds, see README). Raw files: `spikes/<fw>/protocol-run{1,2,3}.{json,log,load}`.

Counts, identical in all four (printed at startup as `protocol check`, and in every JSON): treemap pane 1000x900, **53 722 root cells**, **1 000 000 rows** after the scripted expand-all (21 rows at start).

Load gate (changed by the coordinator: start below 6, wait at most 5 minutes, then run anyway). The host outside the sandbox keeps the 1-minute load around 4 to 6, so the original gate of 2 never opened (it waited 15 minutes with none of my processes running). Load is the 1-minute average read from `/proc/loadavg` at the start and the end of each run; the end value includes the benchmark's own CPU use (llvmpipe/lavapipe threads), which is why GPUI and egui runs end higher.

| Prototype | Run (round) | Load start / end | Waited (s) | work p50 | work p95 | work max | interval p50 | interval p95 | interval max |
|---|---|---|---|---|---|---|---|---|---|
| egui | 1 (r1) | 4.07 / 5.39 | 0 | 2.548 | 3.698 | 16.802 | 35.753 | 56.936 | 72.883 |
| egui | 2 (r2) | 5.99 / 8.57 | 80 | 2.529 | 3.701 | 18.978 | 36.063 | 55.437 | 63.445 |
| egui | 3 (r3) | 5.53 / 7.58 | 0 | 2.587 | 3.743 | 17.202 | 35.905 | 56.565 | 62.512 |
| **egui median** | | | | **2.548** | **3.701** | 17.202 | **35.905** | **56.565** | 63.445 |
| iced | 1 (r1) | 5.39 / 6.07 | 0 | 1.172 | 1.717 | 15.919 | 42.252 | 50.228 | 63.381 |
| iced | 2 (r2) | 5.98 / 5.36 | 60 | 1.138 | 1.724 | 15.963 | 42.175 | 49.985 | 67.188 |
| iced | 3 (r3) | 5.76 / 5.86 | 30 | 1.173 | 1.784 | 17.816 | 42.432 | 50.581 | 72.048 |
| **iced median** | | | | **1.172** | **1.724** | 15.963 | **42.252** | **50.228** | 67.188 |
| Slint | 1 (r1) | 5.90 / 5.54 | 5 | 13.369 | 16.043 | 37.742 | 15.990 | 19.289 | 40.941 |
| Slint | 2 (r2) | 5.36 / 6.48 | 0 | 13.430 | 15.927 | 32.104 | 15.984 | 18.780 | 35.434 |
| Slint | 3 (r3) | 5.80 / 5.76 | 50 | 13.350 | 15.878 | 33.759 | 16.001 | 18.746 | 37.253 |
| **Slint median** | | | | **13.369** | **15.927** | 33.759 | **15.990** | **18.780** | 37.253 |
| GPUI | 1 (r1) | 5.54 / 9.56 | 0 | 8.153 | 11.970 | 35.307 | 95.994 | 96.009 | 112.014 |
| GPUI | 2 (r2) | 5.94 / 10.99 | 10 | 8.050 | 11.214 | 34.753 | 95.992 | 96.011 | 113.722 |
| GPUI | 3 (r3) | 5.76 / 5.53 | 0 | 8.002 | 11.743 | 37.975 | 95.994 | 96.010 | 112.018 |
| **GPUI median** | | | | **8.050** | **11.743** | 35.307 | **95.994** | **96.010** | 112.018 |

All values in ms. Run-to-run spread of every p50 is below 3 percent, so the host load (4 to 11) did not visibly move the results; the interleaving spreads whatever drift there was.
Rows built per frame (visible rows, 16 px, 900 px pane, 20 px header): about 55 in egui, 55 plus 3+3 overscan in iced, 55 in GPUI, 55 instantiated by the ListView in Slint (rows are created only when the scroll position or model changes, the others rebuild every frame).
Per-frame tree-view work differs by model, not by amount: Slint's `ListView` recycles rows, egui/iced/GPUI rebuild the visible row widgets each frame.

## Caveats (what is still not equal)

1. **`work_ms` hooks are not at the same depth of the render pipeline, so `work_ms` is not comparable across frameworks.** The protocol names "the point where the frame is handed to the renderer", and each framework only exposes a different point: egui after tessellation and buffer upload but before encoding/submit; iced before `renderer.present`, which does the buffer upload, text preparation, encoding and submit (iced's number is therefore small by construction); GPUI before `Scene::finish` and the renderer's draw; Slint after femtovg has issued its GL commands (llvmpipe executes part of the rasterization inline, so Slint's number contains software GPU work that the others push out of `work_ms`). `interval_ms` is the end-to-end quantity (frames run back to back, no vsync wait) and is the better cross-framework number, but see 2 and 3.
2. **`interval_ms` is quantized on two prototypes.** GPUI's intervals sit on multiples of exactly 16.0 ms (96.0 = 6 x 16.0 in all runs, p95 only 0.02 ms above p50); Slint's p50 is 15.99 ms in all runs, while its `work_ms` p50 is 13.4. Both suggest a 16 ms refresh pacing (62.5 Hz, probably the X server's reported refresh rate) in the frame loop. GPUI requests `DisplaySync::Recent` and Slint's `vblank_mode=0` made no difference in a 150-frame check, so the cause was not isolated (hypothesis, not verified). The true per-frame cost of GPUI is between its `work_ms` and its interval; Slint's interval cannot be below 16 ms in this setup. egui and iced are not quantized (no vsync: `AutoNoVsync` for egui, `vsync: false` for iced).
3. **Most of every interval is probably software rasterization, not framework code** (not profiled). `work_ms` is 1 to 13 ms in all four while the intervals are 16 to 96 ms; the difference is time spent after the hook (encoding, lavapipe/llvmpipe rasterizing about 54k primitives plus text, present). GPUI draws the cells as one instanced batch of SDF quads (rounded-rect and border fragment shader), egui and iced as plain triangles; whether that explains GPUI having the longest interval is a hypothesis. These numbers say nothing about a real GPU.
4. **Slint draws one textured quad per frame.** Cells are rasterized on the CPU into a pixel buffer only when the layout changes (zoom frames, where the CPU raster time is inside `work_ms`); egui, iced and GPUI submit ~54k quads per frame. This is Slint's only practical route (50 000 `Rectangle` elements took 0.3 to 6 s per frame in round 1) and cannot be equalized without crippling Slint. The 250 header labels are real `Text` items in all four (egui galleys, iced canvas text, Slint `Text`, GPUI `ShapedLine`).
5. **iced needs a second pass per frame once the tree has scrolled** (after the scripted expand-all, rows ~1M): the scripted scroll goes through `operation::scroll_to`, and each frame then costs two redraws and two presents. Its interval after the expand-all is about 50 ms against 22 ms before. `work_ms` sums only the UI-thread segments of both redraws (presents excluded). Other frameworks set the scroll offset directly. Not removable without re-architecting the virtual list.
6. **Border look differs slightly:** egui, iced and GPUI inset leaves by 0.5 px per side (anti-aliased 1 px gap); Slint's rasterizer insets 1 px on the right and bottom (hard edges, one fill). Directory header strips: Slint's rasterizer fills one extra lighter strip per directory (only on layout change).
7. **Hover highlight and tooltip differ in detail** (egui/iced highlight only the header of a directory, Slint/GPUI the whole cell; egui lays out its tooltip in an `Area` every frame). Selection and hover are one or two primitives; this is small against 54k cells.
8. `Layout::index_of` (linear, ~50 us) runs 2x per frame in egui, iced, 3x in GPUI, 1x in Slint. Not fixed.
9. Tree pane widths are 600 px in all four; egui's tree pane is limited by `max_scroll_height` (880 px body); the toolbars differ in height (egui 2 rows ~85 px, iced 40, Slint 56 plus menu bar, GPUI 52), the leftover window space below or above the 900 px panes stays empty.
10. Software rendering under Xvfb without a window manager; keyboard focus never set (`handle_keys` is not used in bench mode); only X11, scale 1. No real GPU, vsync, Wayland, HiDPI or macOS measurement.
11. The frame counts: 590 of 600 frames per metric after the warm-up drop. The scripted zoom (every 120 frames) and expand-all (frame 300) are inside the run; the `max` columns are those frames.
12. The `FrameTimer` end hook of egui only works with the wgpu renderer; with glow the callback is ignored (the glow path does not start under Xvfb anyway).

## A/B of the fix that changed numbers most (GPUI `paint_layer`)

One extra run (600 frames, same protocol, load 4.66 at start and 6.38 at end) of the final GPUI source with the single `window.paint_layer` removed (every cell as a plain `paint_quad`, everything else identical), then the source was restored and rebuilt:

| GPUI variant | work p50 / p95 / max | interval p50 / p95 / max |
|---|---|---|
| with `paint_layer` (median of 3 runs above) | 8.05 / 11.74 / 35.3 | 95.99 / 96.01 / 112.0 |
| without (1 run) | 78.12 / 91.02 / 129.7 | 128.00 / 144.01 / 208.0 |

The per-quad bounds-tree insert for about 54k overlapping nested quads is about 9/10 of GPUI's CPU frame time (1 run, not repeated). The scene also gets fewer distinct z-orders, so the GPU batch is cheaper too (interval 128 ms down to 96 ms). Round 1's GPUI (34k cells, 980x948) was 50 ms `work` p50 and 128 ms interval p50; the round-1 and round-2 numbers are not otherwise comparable.
No A/B was run for the other fixes (egui labels, iced label cut 600 -> 250, Slint row height and pane size, shared seed, GPUI labels); their effect on the numbers is not measured.
