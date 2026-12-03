# 0008 — GUI framework

- Status: accepted (developer decision, 2026-11-29)
- Date: 2026-11-29
- Requirements: GUI-001, GUI-002, TREE-003, MAP-006, MAP-007, PERF-002, MEM-002, UX-001, MAC-007, LIC-003
- Supersedes / superseded by: -

## Context

The spike (architecture §10) built the same scenario with four frameworks on shared synthetic data (`spikes/common`: 1M-node tree, ~55 000 treemap cells, 1M-row virtual tree). Reports: `spikes/{egui,iced,slint,gpui}/REPORT.md`.

Round 1 let each prototype choose its pane size, LOD, seed and timing method, so its numbers were not comparable. Round 2 (`spikes/PARITY.md`) audited all four, fixed the differences, and re-measured under protocol v2 (`spikes/README.md`): the same tree and LOD (53 722 cells in a fixed 1000×900 pane), the same 250 header labels, one `FrameTimer`, and 3 interleaved runs per framework.

All measurements come from the agent sandbox: Xvfb with Mesa software rendering, host load 4–6 on 16 cores. Absolute frame times say nothing about real hardware. `work_ms` ends at a different pipeline point in each framework, so only `interval_ms` (frame start to frame start) is comparable across frameworks, and it is dominated by software rasterization.

Round 2 results (ms, median of 3 runs; run-to-run p50 spread < 3%):

| | work p50 / p95 | interval p50 / p95 | Caveat |
|---|---|---|---|
| egui | 2.55 / 3.70 | 35.9 / 56.6 | 54k triangles per frame, no vsync |
| iced | 1.17 / 1.72 | 42.3 / 50.2 | hook before `present`; two redraws per frame after the scripted scroll |
| Slint | 13.37 / 15.93 | 16.0 / 18.8 | one textured quad per frame (CPU raster on layout change); interval quantized at 16 ms |
| GPUI | 8.05 / 11.74 | 96.0 / 96.0 | interval quantized at 16 ms multiples; needs `paint_layer` (without it: work 78 ms) |

## Options

| Criterion | egui/eframe 0.37 | iced 0.14 | Slint 1.19 | GPUI 0.2.2 |
|---|---|---|---|---|
| Builds on Linux from crates.io | yes | yes | yes | **no** (needs local xattr patch) |
| `aarch64-apple-darwin` cross check | pass | pass | pass | fail (`ring` build script; Metal never reached) |
| Treemap, 53 722 cells (round 2) | cached mesh + galleys; interval p50 36 ms | `canvas::Cache`; interval p50 42 ms | CPU raster into one image; interval p50 16 ms (paced) | one quad per cell in one `paint_layer`; interval p50 96 ms |
| 1M-row virtual tree | built in (`TableBuilder::rows`) | hand-made (scrollable + spacers) | built in (`ListView` + `Model`) | built in (`uniform_list`) |
| Keyboard focus between panes | manual (default focus nav disabled) | 250-line custom focus widget | partial (Tab goes through toolbar) | built in (actions, focus handles) |
| Native macOS menu | no (needs e.g. `muda`) | no | yes (`MenuBar`) | yes (`set_menus`) |
| Accessibility | AccessKit; custom widgets need manual nodes | none | AccessKit; list rows good, treemap one node | none |
| License vs ADR-0001 | permissive; bundled fonts OFL-1.1/Ubuntu-font | permissive (CC0 `hexf-parse`) | **not permissive**: GPLv3 or royalty-free license with attribution and an "exposes the APIs" restriction | Apache-2.0; MPL-2.0 and CC0 in the tree |
| Dependency count (cargo tree lines) | 321 | 314 | 480 | 675 |
| API stability / docs | frequent renames; examples lag | breaking between releases | stable 1.x, good docs | young, tracks Zed |

## Decision

**egui/eframe**, with the reasons:

1. It is the only candidate with no blocker: it builds cleanly, passes the macOS cross check, and its license situation needs only a font exception.
2. Under equal conditions (round 2) it has the fastest per-frame path among the frameworks that draw every cell each frame (interval p50 36 ms vs 42 ms iced and 96 ms GPUI under software rendering), with a cached mesh, cached label galleys and a built-in virtual table. Slint's 16 ms comes from drawing one pre-rasterized image, a technique egui can also use if needed.
3. AccessKit is present, which keeps UX-001 and later accessibility work possible; iced and GPUI have none.
4. Immediate mode fits the headless `disk-app` design (GUI-002): the GUI reads state and sends commands each frame, with no retained widget tree to sync.

Known costs, accepted: native macOS menu needs a small extra crate (`muda` or equivalent, to evaluate in M4); keyboard focus between custom panes is implemented in `disk-gui`; custom-painted widgets need explicit AccessKit nodes; egui API churn is absorbed by keeping `disk-gui` thin.

Runner-up: **Slint**, if the developer accepts its royalty-free license (amending ADR-0001 and `deny.toml`). It had the best native integration (menu, list accessibility). Rejected for now: **GPUI** (does not build from crates.io, slowest interval in round 2 even with `paint_layer`, no accessibility), **iced** (no accessibility, no virtual list, custom focus handling).

## Consequences

- `disk-gui` uses `eframe`; renderer choice (wgpu vs glow) is decided in M4 after real-hardware runs. glow did not start under Xvfb (no 8-bit alpha visual); this is an Xvfb limitation to recheck on a real display.
- `deny.toml` gets an exception for `OFL-1.1` and `Ubuntu-font-1.0` limited to `epaint_default_fonts`, or the default fonts are replaced.
- Row heights are chosen so that 1M rows stay within f32 integer precision (≤ 16 px), or the tree view scrolls in row units rather than pixels; decided in M4.

## Verification

Note (2026-12-03): the `spikes/` tree named below was removed. Every file in it is at commit `ac59fd9` (`git show ac59fd9:spikes/PARITY.md`). Step 2 below (Mac) is suspended, ADR-0016; step 1 is gate G4.

Done (sandbox): all four prototypes built and ran under Xvfb; screenshots in `spikes/*/shots/`; round-1 benchmarks in `spikes/*/bench*.json`; round-2 parity audit and protocol-v2 runs in `spikes/PARITY.md` and `spikes/*/protocol-run*.{json,load,log}`.

Required before acceptance (developer):
1. Linux desktop (Wayland/Hyprland): run egui and Slint prototypes (commands in their reports), judge feel, text quality, input latency; run `--bench` on both and record the JSON.
2. Mac: `cd spikes/egui && cargo run --release` and the same for Slint; check Retina rendering, Cmd shortcuts, directory chooser; run `--bench`.
3. Optionally the same for iced and GPUI, to confirm the rejection.

Accepted by the developer on 2026-11-29: egui/eframe. Real-hardware runs (Linux desktop, Mac) are still recommended during M4 to choose the renderer (wgpu vs glow) and to check feel; they no longer block the decision.
