# Brief for a framework spike agent

You build one throwaway prototype for one GUI framework, per `spikes/README.md` (read it fully first). Four agents do the same for egui, iced, Slint and GPUI in parallel; results are compared, so follow the scenario and the report template exactly.

## Rules

- Work only inside `spikes/<framework>/`. Never edit `spikes/common/`, other spikes, or anything outside `spikes/`. If `common` has a bug or is missing something, work around it locally inside your package and describe the problem in the report.
- Standalone package: own empty `[workspace]` table, `edition = "2024"`, depends on `spike-common = { path = "../common" }` (lib name `common`). Use the latest stable framework version from crates.io; record the exact version. Add only dependencies you need (e.g. `rfd` for the native directory chooser where the framework has none); list them in the report.
- Rendering and input only: all state lives in `common::SpikeState`. Do not reimplement layout, row model or hit testing.
- Do not copy code from existing disk analyzers. Framework examples and docs are fine to learn from.
- No `unsafe`. Throwaway code, but keep it readable.

## Environment

- Linux sandbox, no display, no macOS. Network: crates.io, docs.rs, github.com (git clone), raw.githubusercontent.com only. If something you need is blocked, stop that item and report it; do not look for workarounds.
- Shell: from the repository root `/home/u/sync/dev/rs/disk-analyzer`, run tools as `nix develop .#spike -c bash -c 'cd spikes/<framework> && <cmd>'`. It provides the Rust toolchain, pkg-config, Wayland/X11/Vulkan/GL/fontconfig libraries (`LD_LIBRARY_PATH` set), `xvfb-run`, Mesa (llvmpipe/lavapipe software rendering), `xdotool`, ImageMagick (`import`).
- Long commands (clean builds, bench runs) MUST be run in the background (`run_in_background`), not as foreground waits of minutes. Short commands in the foreground are fine.
- Never wait with `while pgrep -f '<pattern>'`: the waiting shell's own command line contains the pattern, so the loop never ends. Wait on the background task's completion notification, or use `pgrep -x <exact process name>`, or record the PID and use `while kill -0 "$pid"`.
- If a system library is missing from the dev shell, try `nix shell nixpkgs#<pkg>` for a one-off check, and list the exact nixpkgs attribute needed in the report. Do not edit `flake.nix`.

## Steps

1. Implement the scenario (README items 1–7). Default node count 1 000 000 (`--nodes` to change).
2. `cargo build --release`; `cargo clippy -- -D warnings` (default clippy level only).
3. Run under Xvfb: `xvfb-run -s '-screen 0 1600x1000x24' target/release/<bin> --bench --frames 600 --out bench.json`. Then run it normally under Xvfb, take screenshots with `import -window root shot-*.png` (initial view; hover with tooltip via `xdotool mousemove`; after zoom; tree after expand-all) and look at them (you can read PNG files) to check the rendering is correct. Keep 2–4 screenshots in `spikes/<framework>/shots/`.
4. Cross check: `cargo check --release --target aarch64-apple-darwin`. Failure is an acceptable result (Apple SDK is not available on Linux); record the error excerpt, do not work around it.
5. Write `REPORT.md` per the template. Be factual; mark anything you did not observe as unverified. Measurements under software rendering are not representative and must be labelled so.

## Final message

At most 40 lines: scenario coverage table, bench p50/p95/max, cell and row counts, build time, cross-check result, the three biggest problems, exact commands for the developer to run the prototype on a Linux desktop and on a Mac.
