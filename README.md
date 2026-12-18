# oxidisk

A desktop disk-usage analyzer for Linux, written in Rust. It scans a directory tree once, shows where the space went as a treemap and a sortable tree, and helps you free it safely: nothing is deleted without being marked, reviewed and confirmed.

**Version 0.1.0.** Linux only (FHS distributions and NixOS). macOS support exists in the code but is suspended and unverified ([ADR-0016](docs/decisions/README.md)).

## Features

**Explore**
- Parallel scanner. Hard links are counted once, symbolic links are never followed, other mounts can be included or skipped, and unreadable entries are reported and mark the result as incomplete.
- Treemap and Tree View over one shared selection. Size by allocated bytes, apparent bytes or file count; colour by type, age or depth.
- Search by name, path or extension (case- and Unicode-normalization-insensitive) and filter by size, kind, time range and more. Search runs in the background, so large scans stay responsive.
- Details for the selected entry, with a stale marker when the file changed since the scan.

**Analyze**
- Largest files and directories, statistics by extension and category, size distribution and age buckets.
- Save a scan to a `.oxscn` file, load it later, export it as CSV or JSON, and compare two scans to see what grew.

**Clean up**
- Mark one or many items (select several, then press `Space` or use the right-click menu), review them, then confirm. The review shows the size and filesystem of each item and the space each method would free.
- Move to Trash where the platform supports it for that path, or delete permanently after a separate confirmation. No shell commands are involved.
- Guards: the scan root, filesystem roots, mount points and anything outside the scanned tree are refused. The identity of every item is re-checked right before removal, and removal cannot be redirected by a concurrently swapped symbolic link.
- Marks survive a rescan only while they still name the same entry; otherwise they are dropped and you are told how many.
- Paths owned by a package manager (for example `/nix/store`) cannot be marked; oxidisk points to the manager instead of doing its work.
- A built-in catalog of known reclaimable locations (`target/` next to `Cargo.toml`, `node_modules/`, caches, …), extensible with your own rules.

Scanning never modifies the filesystem.

## Install

With Nix:

```sh
nix run github:Jup-1ter/oxidisk
```

NixOS and Home Manager modules (`programs.oxidisk.enable = true`), the runtime libraries and a source install for other distributions are described in [docs/install.md](docs/install.md).

From source (Rust 1.100, pinned in `rust-toolchain.toml`; a C compiler is needed for zstd):

```sh
git clone https://github.com/Jup-1ter/oxidisk
cd oxidisk
cargo build --release -p disk-gui
./target/release/oxidisk
```

## Usage

Start `oxidisk`, type or choose a directory and press **Scan**. Click in the treemap or the tree to select; `Space` marks or unmarks everything selected, and **Review…** opens the review screen. `F1` lists all keyboard shortcuts.

Settings (theme, treemap metric and colours, tree columns, extra managed regions) live in `~/.config/oxidisk/settings.toml`; your own catalog rules go in `catalog.toml` next to it. Scan options such as the mount policy apply to the current session only.

A small command-line front end is available for scripting and diagnostics:

```sh
cargo run --release -p disk-cli -- scan ~ --tree --depth 2 --top 10
cargo run --release -p disk-cli -- scan ~ --json
```

## Project layout

A workspace of small crates with a strict dependency direction: `disk-core` (snapshot model and ports), `disk-scan`, `disk-treemap`, `disk-cleanup`, `disk-catalog`, `disk-persist`, `disk-app` (state and commands, no UI), `disk-gui` (egui front end, binary `oxidisk`), `disk-cli` and the platform crates.

## Development

```sh
nix develop                 # or direnv with `use flake`
scripts/check.sh            # all required checks
scripts/check.sh --quick    # without nix flake check and cargo-deny
scripts/status.sh           # where the work stopped (no dev shell needed)
```

Several scanner and cleanup tests check permission errors and refuse to pass vacuously, so run the suite as an unprivileged user, not as root.

With an AI agent (Claude Code, OpenCode): open the repository and say "continue". The agent becomes the coordinator, finds the state with `scripts/status.sh` and resumes ([docs/coordinator.md](docs/coordinator.md)).

Documentation: [requirements](docs/spec.md) · [architecture](docs/architecture.md) · [decisions](docs/decisions/README.md) · [testing](docs/testing.md) · [plan](docs/plan.md) · [tasks](docs/tasks.md) · [contributor and agent rules](AGENTS.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
