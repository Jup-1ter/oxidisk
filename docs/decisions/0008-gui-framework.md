# 0008 — GUI framework

- Status: proposed (acceptance needs the developer's runs on a Linux desktop and on the Mac, see Verification)
- Date: 2026-11-29
- Requirements: GUI-001, GUI-002, TREE-003, MAP-006, MAP-007, PERF-002, MEM-002, UX-001, MAC-007, LIC-003
- Supersedes / superseded by: -

## Context

The spike (architecture §10) built the same scenario with four frameworks on shared synthetic data (`spikes/common`: 1M-node tree, ~55 000 treemap cells, 1M-row virtual tree). Reports: `spikes/{egui,iced,slint,gpui}/REPORT.md`.

All measurements come from the agent sandbox: Xvfb with Mesa software rendering on a machine shared by several agents. Absolute frame times say nothing about real hardware; wall-time methods also differ between prototypes (GPUI is paced by a refresh timer, Slint excludes buffer swap). The CPU-side numbers and the qualitative findings are the useful part.

## Options

| Criterion | egui/eframe 0.37 | iced 0.14 | Slint 1.19 | GPUI 0.2.2 |
|---|---|---|---|---|
| Builds on Linux from crates.io | yes | yes | yes | **no** (needs local xattr patch) |
| `aarch64-apple-darwin` cross check | pass | pass | pass | fail (`ring` build script; Metal never reached) |
| Treemap, ~55k cells | one cached mesh; ~7 ms CPU/frame | canvas with cache; wgpu p50 23 ms wall | CPU raster into image (~4–5 ms per relayout); hover cheap | one quad per cell, rebuilt each frame; ~77 ms CPU/frame |
| 1M-row virtual tree | built in (`TableBuilder::rows`) | hand-made (scrollable + spacers) | built in (`ListView` + `Model`) | built in (`uniform_list`) |
| Keyboard focus between panes | manual (default focus nav disabled) | 250-line custom focus widget | partial (Tab goes through toolbar) | built in (actions, focus handles) |
| Native macOS menu | no (needs e.g. `muda`) | no | yes (`MenuBar`) | yes (`set_menus`) |
| Accessibility | AccessKit; custom widgets need manual nodes | none | AccessKit; list rows good, treemap one node | none |
| License vs ADR-0001 | permissive; bundled fonts OFL-1.1/Ubuntu-font | permissive (CC0 `hexf-parse`) | **not permissive**: GPLv3 or royalty-free license with attribution and an "exposes the APIs" restriction | Apache-2.0; MPL-2.0 and CC0 in the tree |
| Dependency count (cargo tree lines) | 321 | 314 | 480 | 675 |
| API stability / docs | frequent renames; examples lag | breaking between releases | stable 1.x, good docs | young, tracks Zed |

## Proposed decision

**egui/eframe**, with the reasons:

1. It is the only candidate with no blocker: it builds cleanly, passes the macOS cross check, and its license situation needs only a font exception.
2. Lowest CPU cost for the treemap that was measured (cached mesh, ~7 ms CPU per frame for 55k cells in a release build on a shared machine), and a built-in virtual table.
3. AccessKit is present, which keeps UX-001 and later accessibility work possible; iced and GPUI have none.
4. Immediate mode fits the headless `disk-app` design (GUI-002): the GUI reads state and sends commands each frame, with no retained widget tree to sync.

Known costs, accepted: native macOS menu needs a small extra crate (`muda` or equivalent, to evaluate in M4); keyboard focus between custom panes is implemented in `disk-gui`; custom-painted widgets need explicit AccessKit nodes; egui API churn is absorbed by keeping `disk-gui` thin.

Runner-up: **Slint**, if the developer accepts its royalty-free license (amending ADR-0001 and `deny.toml`). It had the best native integration (menu, list accessibility). Rejected for now: **GPUI** (does not build from crates.io, highest CPU cost, no accessibility), **iced** (no accessibility, no virtual list, custom focus handling).

## Consequences

- `disk-gui` uses `eframe`; renderer choice (wgpu vs glow) is decided in M4 after real-hardware runs. glow did not start under Xvfb (no 8-bit alpha visual); this is an Xvfb limitation to recheck on a real display.
- `deny.toml` gets an exception for `OFL-1.1` and `Ubuntu-font-1.0` limited to `epaint_default_fonts`, or the default fonts are replaced.
- Row heights are chosen so that 1M rows stay within f32 integer precision (≤ 16 px), or the tree view scrolls in row units rather than pixels; decided in M4.

## Verification

Done (sandbox): all four prototypes built and ran under Xvfb; screenshots in `spikes/*/shots/`; benchmarks in `spikes/*/bench*.json`.

Required before acceptance (developer):
1. Linux desktop (Wayland/Hyprland): run egui and Slint prototypes (commands in their reports), judge feel, text quality, input latency; run `--bench` on both and record the JSON.
2. Mac: `cd spikes/egui && cargo run --release` and the same for Slint; check Retina rendering, Cmd shortcuts, directory chooser; run `--bench`.
3. Optionally the same for iced and GPUI, to confirm the rejection.
