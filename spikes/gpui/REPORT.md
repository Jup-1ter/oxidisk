# GPUI 0.2.2 spike report

Saved by the orchestrator from the spike agent's final message (the agent could not write files).

## Build
- Linux build: only with a local patch. `xattr 0.2.3` (via `gpui_http_client` → `zed-async-tar`) fails with `cannot find value ENOATTR in crate libc`; current `libc` has no Linux `ENOATTR`, and `libc` cannot be downgraded (`rustix`, `command-fds` need a newer one). Fix: `[patch.crates-io] xattr = { path = "patches/xattr" }`, a copy of 0.2.3 using `ENODATA` on Linux.
- Build time: no single clean build measured (first attempt failed after 2 min 09 s; the rest after patching took 2 min 35 s; expect ~4–5 min clean).
- `cargo clippy --release -- -D warnings`, `cargo fmt --check`: clean.
- Cross check for aarch64-apple-darwin: failed before reaching gpui, in the `ring` 0.17.14 build script (`gcc: error: unrecognized command-line option '-arch'`, `'-mmacosx-version-min=11.0'`). gpui's Metal build script never ran; macOS compilation unverified.
- Dependencies: gpui 0.2.2 from crates.io plus `log`; 675 lines in `cargo tree`, 547 packages on Linux, 483 on macOS. Directory chooser: GPUI's own `prompt_for_paths`.

## Licenses (from `cargo metadata` by hand, not a `cargo deny` run)
gpui and all `gpui_*` crates: Apache-2.0. No GPL-only or unknown licenses. Outside the allow list with no permissive alternative:

| Package | License | Path | Kind |
|---|---|---|---|
| `option-ext` 0.2.0 | MPL-2.0 | `dirs-sys` → `dirs` → `zed-font-kit` | runtime |
| `hexf-parse` 0.2.1 | CC0-1.0 | `naga` → `blade-graphics` | runtime |
| `tiny-keccak` 2.0.2 | CC0-1.0 | `const-random-macro` → `ahash` → `zed-xim` | proc-macro, build only |
| `cbindgen` 0.28.0 | MPL-2.0 | gpui build-dependency | macOS build only |

## Scenario coverage
| # | Item | Status |
|---|---|---|
| 1 | Toolbar | Done. Chooser fails in the sandbox (`ZBus Error: Failed to connect to ... /run/user/1000/bus`, no portal); the error is shown in the toolbar. Working chooser unverified. |
| 2 | Tree view | Done. `uniform_list`, 1M rows, sort by Name and Size (Files not sortable: no `SortKey`), click and keyboard expand/collapse, Expand/Collapse all. |
| 3 | Treemap | Done. `canvas` with one `paint_quad` per cell; hover/selection overlay quads; tooltip overlay `div`; click, double-click/Enter, Backspace. |
| 4 | Shared selection | Done (screenshots, both directions). |
| 5 | Keyboard | Done. Tab toggles panes; tree and treemap keys observed with xdotool. |
| 6 | macOS conventions | Partial. App menu with Quit and `secondary-` shortcuts in code; Ctrl+Q quits on Linux; menu bar draws nothing on Linux; not run on a Mac. |
| 7 | Bench mode | Done (see the frame-loop problem below). |

## Measurements (Xvfb + lavapipe; NOT representative of real hardware)
1M nodes, 600 frames.

| Window / treemap pane | Cells | Rows | Metric | p50 | p95 | max (ms) |
|---|---|---|---|---|---|---|
| 1600×1000 / 980×948 | 34 238 | 1 000 000 | wall interval | 127.9 | 191.9 | 260.3 |
| same | | | CPU (render start → end of paint) | 50.3 | 99.9 | 116.0 |
| 2400×1000 / 1780×948 (300 frames, `SPIKE_WINDOW`) | 55 767 | 1 000 000 | wall interval | 199.1 | 212.6 | 258.1 |
| same | | | CPU | 76.9 | 84.2 | 117.5 |

- About 1.4 µs CPU per quad; the scene is rebuilt every frame, no retained layer. The 100 ms CPU p95 in the default run has no confirmed cause.
- Wall intervals cannot go below ~16.7 ms (GPUI draws on a refresh timer); the first two are not recorded.
- Startup: tree generation 0.12–0.5 s; first frame 250–310 ms after process start.
- Files: `bench.json`, `bench.cpu.json`, `bench-wide.json`, `bench-wide.cpu.json`.

## Three biggest problems
1. Packaging: gpui 0.2.2 from crates.io does not build on Linux without the xattr patch; large tree with `zed-*` forks and four licenses outside the allow list.
2. No accessibility: no AccessKit, AT-SPI or accessibility tree in gpui 0.2.2 source.
3. Frame loop under Xvfb: without a window manager the frame timer never starts, `request_animation_frame` stalls after frame 0. `bench-xvfb.sh` unmaps and maps the window once with xdotool. Real desktop sessions: unverified.

## Other observations
16 px rows (1M × 16 px is the last whole-pixel value below 2^24 in f32). Text crisp with DejaVu Sans (only font in the sandbox). HiDPI read from RandR (scale 1). IME not exercised.

## Not verified
macOS compile and run; Wayland; real GPU performance and vsync pacing; portal directory chooser; HiDPI > 1; IME; screen reader; a single clean-build time.

## Commands for the developer
```sh
# Linux desktop, from the repository root (on NixOS you may need /run/opengl-driver/lib on LD_LIBRARY_PATH)
nix develop .#spike -c bash -c 'cd spikes/gpui && cargo run --release'
nix develop .#spike -c bash -c 'cd spikes/gpui && cargo run --release -- --bench --frames 600 --out bench.json'
# Software-rendered run as in the sandbox
nix develop .#spike -c bash -c 'cd spikes/gpui && cargo build --release && ./bench-xvfb.sh 600 bench.json'
# Mac (unverified; needs Xcode with the Metal toolchain)
cd spikes/gpui && cargo run --release
```

> Round 2: the measurements above are round 1 and are not comparable across frameworks. Protocol-v2 numbers and the parity audit are in `spikes/PARITY.md`.
