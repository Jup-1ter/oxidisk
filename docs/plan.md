# Disk Analyzer — Implementation Plan

Status: draft v0.3 · Progress is tracked here; requirements live in [spec.md](spec.md), design in [architecture.md](architecture.md).

## How progress is measured

- Work is organized in **milestones**, not in an MVP. A milestone is done when its **exit criteria** pass. Release numbers are cut at chosen milestones, not by every milestone.
- Each milestone lists spec IDs. A task is done when it satisfies [AGENTS.md](../AGENTS.md) Definition of Done and the referenced requirements are covered by tests.
- Milestones are **vertical**: a user-visible or tool-visible result at the end of each, not a layer finished in isolation.
- Status marks: `[ ]` todo · `[~]` in progress · `[x]` done. Update this file in the same change that moves the work.
- **Two base platforms** (PLAT-001): every exit criterion is checked on Linux and on macOS. Until CI exists, macOS runs are manual on the developer's Mac (testing.md §9); the result (date, commit, pass/fail) is recorded under the milestone in a `macOS check:` line.

```text
M0 ─ M1 ─ M2 ─┬─ M4 ─ M5 ─ M6 ─ M7 ─ M8 ─ M9
              │
 M3 (parallel, after M0, needed by M4)
```

Suggested releases: **0.1 after M4** (read-only explorer), **0.2 after M5** (cleanup), later releases at M6/M8.

---

## M0 — Foundations and first decisions

**Goal:** a buildable, linted, tested workspace and the decisions that block everything else.

- [x] Rust workspace, toolchain pin (`rust-toolchain.toml`, Rust 1.100.1; used by the Nix flake through `rust-overlay`'s `fromRustupToolchainFile`; rustup reads the same file for contributors without Nix)
- [~] Nix flake for `x86_64-linux` and `aarch64-darwin`: devShells `default` and `spike`, `packages.default` stub, `nix flake check` (Linux done; darwin evaluation pending the Mac run)
- [x] Cross-target lint from Linux: `cargo clippy --target aarch64-apple-darwin` (catches `cfg` and API mistakes without a Mac)
- [x] `[workspace.lints]` (clippy all/pedantic/nursery/cargo + selected restriction lints, `unwrap_used`/`expect_used` denied outside tests, `unsafe_code` denied; platform crates use item-level `#[expect(unsafe_code, reason = …)]`)
- [x] Local check script (`scripts/check.sh`) running the required checks; CI later (no CI service chosen yet)
- [x] `AGENTS.md`, `CLAUDE.md`, ADR template, `docs/` in place
- [x] ADR-0001 license: `MIT OR Apache-2.0`; license files; `cargo-deny` config (`deny.toml`)
- [x] ADR-0008 GUI framework: egui/eframe accepted by the developer (2026-11-29) after the sandbox spike of four candidates and the round-2 fair re-measurement (`spikes/PARITY.md`)
- [x] Port traits skeleton in `disk-core::ports` (status `proposed` until each port's first implementation)

**Covers:** PLAT-001/002/005/006, GUI-001/002, PKG-001/003, LIC-001/002/003.
**Exit:** checks green on an empty-but-complete workspace on Linux and macOS; ADR-0001 and ADR-0008 accepted; the spike scenario runs for every shortlisted candidate and results are recorded.

## M1 — Scanner (CLI)

**Goal:** a correct, parallel, cancellable scanner proven against an oracle.

- [x] `DirReader` fake (in-memory FS) for tests (`disk-scan::fake`, feature `fake-fs`)
- [x] `disk-platform-unix`: fd-relative readdir/fstatat helpers (`OpenDir`, `lstat_at`, `read_link_at`, `target_exists_at`, errno classification, `statvfs`); run on macOS through the platform tests and the oracle (2026-12-02, C2/C4), all pass
- [~] Linux `DirReader` (statx, mount token, pseudo-fs exclusion, automounts): `LinuxDirReader`, `LinuxMountTable` (mountinfo classes), `LinuxFsStats` done; automount trigger and bind/Btrfs/tmpfs mount fixtures need the privileged VM layer (ADR-0003 verification)
- [~] macOS `DirReader` (mount token, firmlinks, autofs, TCC error hint): `MacDirReader`, `MacMountTable` (`getfsstat`), `MacFsStats` (`statfs`) in `disk-platform-macos`; pure logic unit-tested on Linux, cross-target clippy clean, wired into `disk-cli` (T1.3); Mac runs 2026-12-02 at `ea362a7` (C2–C7) and `ce60065` (C1, C9): platform tests, TCC (`~/Library/Mail`, `~/Library/Safari`), dataless, automount and disk-image checks pass; the volume group shares `st_dev` but `/nix` keeps its own device and is skipped; `scan /` enters `/Users` once and does not count the data volume twice; the data-volume total matches `du` within 0.003% (C9) and the full check script passes (C1)
- [x] Walker: recursion, symlinks, special files, hidden, exclusions, boundaries (against the fake FS; real readers pending)
- [x] Error classification, completeness flags
- [x] Hard-link dedup in a minimal `finalize` (ADR-0006; needed for the `du` oracle); compact snapshot follows in M2
- [x] Worker pool, bounded parallelism, cancellation, coalesced progress
- [x] `disk-cli scan <path>`: files, dirs, apparent, allocated, hard links, errors by kind, completeness, elapsed; `--json`, `--threads`, `--mounts`, `--include-pseudo`, `--exclude`, `--exclude-path`; Ctrl-C cancels (exit 130); Linux and macOS (`MacDirReader`/`MacMountTable` wired in T1.3; macOS behavior pending the manual run, testing.md §9.2)
- [x] `du` oracle on Linux (`crates/disk-cli/tests/oracle.rs`, deviations in testing.md §3) and one large real tree (`/nix/store`, PERF-001 sandbox numbers below); the oracle tests now also compile for macOS, the macOS run is pending (testing.md §9.2)
- [x] Benchmark harness and synthetic corpus generator (fake-FS generator and `scan_fake` bench; real-tree corpus `/nix/store` and `du` comparison measured below)

**Open items (2026-11-29):**
- ADR-0003 macOS amendment accepted by the developer (2026-12-01). On macOS 26 the whole volume group reports one `st_dev` (`0x100000f`) while `/` and `/System/Volumes/Data` differ in their `statfs` fsid (`0x1000014` versus `0x100000f`), so the merge fires on the fsid and is a no-op in effect: `/`, `/Users` and `/System/Volumes/Data` share one token. The scan of `/` enters `/Users` once and skips the data-volume alias; `/nix` keeps its own device and is skipped (C4). The crossing-device layout the merge was written for is still unverified. `du -sx /` is not a valid root oracle on this OS (it double-counts the data volume through the firmlinks, because `-x` cannot stop within the volume group); the data-volume total matches `du` within 0.003%, and the root rests on the structure check (C4/C9).
- Port gaps found by the macOS reader, not changed: no "do not enter" signal for dataless directories; `FsSpace` cannot express APFS shared container / purgeable space (M4).
- 16 workers slower than 4 on `/nix/store` under host load; not investigated (ADR-0002 default).
- Default workers: re-measure 4/8/16 on the developer's machine (Linux and Mac) before changing ADR-0002.

**ADRs due:** 0002 (concurrency), 0003 (mount boundaries, both platforms), 0004 (names/paths), 0006 (hard-link policy), 0014 (macOS enumeration; may stay `proposed` until benchmarks).
**Covers:** SCAN-001, 010–017, 020, 022, 030, 031, 033; MAC-001, MAC-002 (classification); METR-001/002/010/011; CLEAN-001; PERF-001, 005; REL-001, 004; PLAT-003/004; CFG-002.
**Exit:** CLI totals equal `du` (apparent and allocated) on fixture trees and on a large real tree within documented deviations, on Linux and on APFS; scanning `/` on macOS does not double-count the data volume; test matrix in testing.md §3 passes; cancel works; PERF-001 measured and recorded.

**PERF-001 sandbox numbers (Linux, 2026-11-29).** `disk-cli scan` (release build) against GNU `du` 9.12 on `/nix/store` (btrfs bind mount, read-only; 3 291 062 files, 668 763 directories, 1 546 227 hard-link secondary names). Agent sandbox with host load about 5.5 on 16 cores from outside, so absolute times are noisy; not a CI gate. Wall time of the whole process, three rounds after a cold first `du`, each round `du` first, then 1, 4, 16 threads:

| Tool | Round 1 | Round 2 | Round 3 |
|---|---|---|---|
| `du -s -x -B1` | 45.4 s (cold cache) | 13.3 s | 12.5 s |
| scan, 1 thread | 29.6 s | 19.6 s | 18.4 s |
| scan, 4 threads | 10.3 s | 8.8 s | 7.1 s |
| scan, 16 threads | 12.0 s | 9.1 s | 9.0 s |

Warm ratio scan/`du` (rounds 2 and 3): 0.57 to 0.66 with 4 threads, 0.68 to 0.72 with 16 threads (the default), 1.47 with 1 thread. PERF-001 ("no slower than `du -s`", gate at 1.5x) holds for the default worker count and is just inside the gate for one thread. 16 threads is slower than 4 here; likely contention on this btrfs/host load (hypothesis, not investigated). The `elapsed_ms` field of the scan (4.6 to 16.2 s) was then lower than the wall time by 2.0 to 3.4 s because `ScanSummary::elapsed` was taken before `finalize` ran; T1.1 now takes it after `finalize` returns (SCAN-022), so these older figures no longer show that gap. Wall time is the number compared here. Round 1 of `du` ran on a cold cache, so its 45.4 s is not comparable with the scans that followed.

**macOS (APFS) numbers (2026-12-01, `75c773a`, Apple Silicon, macOS 26).** `disk-cli scan $HOME` in 8.5 s against 15.1 s for `du -s $HOME` wall time: 770 447 files, 752 422 unique inodes, 81 107 directories, 667 647 014 545 B apparent and 181 388 029 952 B allocated. `du -s` printed 354 275 576 blocks, which at 512 B per block is 181 389 094 912 B, so allocated matched within 1 064 960 B (0.0006%); the `du` was the system binary, and the block size is inferred from the match. 7 993 errors were reported (1 I/O, 7 992 broken symlinks). The oracle tests passed on APFS. Not a CI gate.

**Data volume against `du` (2026-12-02, `ce60065`).** `scan /System/Volumes/Data` 242 690 924 544 B against BSD `du -sx` 242 684 265 472 B, a difference of 6 659 072 B (0.003%). The analogous root comparison is invalid on macOS 26: `du -sx /` reports 497 729 828 864 B because `-x` cannot stop at the data volume (shared `st_dev`) and `du` walks the data volume twice through the firmlinks, while the scanner skips the alias; the root total (255 072 071 680 B) is therefore checked by structure (C4), not by `du`.

**Totals against `du`** (all runs, all thread counts identical): allocated 103 423 836 160 bytes = `du -s -x -B1`. Apparent 98 472 322 799 bytes = `du -s -x --apparent-size -B1` (98 293 886 247) + 178 436 552 bytes of directory sizes (deviation 1, testing.md §3; the figure equals `find /nix/store -xdev -type d -printf '%s\n'` summed over the same 668 763 directories). The scan reported 9 812 `broken_symlink` errors (deviation 5), no permission errors, `complete: true`.

## M2 — Snapshot and aggregation

**Goal:** the compact immutable model with all aggregates.

- [x] Builder → `finalize()` → `Snapshot` (preorder, name arena, side tables)
- [x] External-link flag and name/inode/byte metrics (METR-012) on the compact snapshot
- [x] Dataless flag (MAC-003)
- [x] Aggregates: sizes, counts, completeness, per-directory age histogram
- [x] Derived age values (weighted mean, approximate median, bytes older than T)
- [x] Search and filter engine over snapshots
- [x] Selection and mark normalization primitives
- [x] Memory benchmark (MEM-001) at 100k and 1M nodes

**ADRs due:** 0005 (layout and metric semantics), 0007 (age model).
**Covers:** METR-003/004/012/030–033; SCAN-032; MAC-003 (flag); PERF-006; MEM-001.
**Exit:** property tests (testing.md §4) pass; MEM-001 and PERF-006 measured; `disk-cli` can print a tree with aggregates and age buckets from a snapshot.

**Status:** complete on Linux (2026-12-01) and on macOS (2026-12-02, gate G4); every mailbox item above is ticked and the properties of testing.md §4 are covered (map in `docs/experiment-tier1.md`). `scripts/check.sh` (full, including `cargo deny` and `nix flake check`) is green on Linux x86_64 and on Darwin arm64.
**macOS check:** passed 2026-12-02 at `ce60065` (macOS 26.6.2, Mac15,12, Apple Silicon). `scripts/check.sh` reports `All checks passed on Darwin arm64`: fmt, clippy, the full test suite (24 `disk-platform-macos` unit tests, 10 `tests/macos.rs` with 3 ignored, the `--ignored` run, the `du` oracle on APFS, the treemap proptests), `cargo deny` (`advisories ok, bans ok, licenses ok, sources ok`) and `nix flake check` (`all checks passed!`). The manual checks C2–C7 pass: TCC hint, dataless file, automount not triggered, disk image as a boundary, `scan /` enters `/Users` once and skips the data-volume alias, `/nix` (own `st_dev` `0x1000013`) is a boundary. C9: the data-volume total matches `du` within 0.003%; `du -sx /` is not a comparable root oracle on this OS and the root is verified structurally (C4). C8 (hung mount) stays blocked until such a mount exists. The first run (2026-12-01, `75c773a`) is superseded.

**Measured** (`cargo bench -p disk-scan`, criterion 0.7, medians, `scan` + `finalize` on 1 000 000 fake entries): 736 ms with 1 worker, 647 ms with 4, 630 ms with 8, 644 ms with 16, age histograms included (T2.5). Before T2.5 the same benchmark was 623/538/522/535 ms, so building the per-directory age side table costs about 18%. The compact snapshot is built inside this measurement, so this is the PERF-006 reference from M2 on. Numbers are from the developer's machine and are not a CI gate.

**Search** over the same 1M-node snapshot (`cargo bench -p disk-scan --bench search`, T2.8): 184 ms for a name substring (NFC-normalizing and lowercasing every name, 5.4 M nodes/s) and 5.2 ms for a size filter alone. The name cost is dominated by normalizing all names, not by the subtree walk.

**Memory** (`cargo bench -p disk-scan --bench memory`, capacity × `size_of` per table, T2.10): a 1M-node snapshot holds 94.1 MiB — 56.0 MB node records (56 B each), 13.9 MB names, 21.0 MB age histograms, 6.0 MB file ids, 1.0 MB symlinks, 0.25 MB errors, 0.2 MB hard links — and 98 B per node including everything. 100k nodes: 9.9 MiB, 104 B/node. MEM-001 (≤64 B per record, ≲150 MB at 1M) is met with room to spare; the bench exits non-zero if either limit is crossed. The counts are capacities and exclude allocator overhead and inline fields, so they are lower bounds.

## M3 — Treemap engine (parallel track)

**Goal:** a GUI-independent layout library.

- [x] Squarified layout, hierarchical placement, zero/tiny weights
- [x] LOD (depth, min cell px) with merged "other" cells
- [x] Hit testing and navigation coordinates (`hit_test`, `rect_of`, `ancestors`)
- [x] Layout cache keyed by `(root, bounds rounded to pixels, metric tag, lod)`
- [x] Property tests and benchmark at 10k visible cells

**Covers:** MAP-004, MAP-005; PERF-004.
**Exit:** geometry properties hold under proptest; PERF-004 met; no dependency on `disk-core`.

**Measured** (`cargo bench -p disk-treemap`, release profile, criterion 0.7; synthetic 10-ary tree, 1 111 111 nodes, default padding/header, `min_cell_px` 8): 1920×1080 relayout producing 9 557 cells takes 0.75 ms (median 749 µs); a 24-step resize sequence takes 5.7 ms in total (about 0.24 ms per layout); 1 000 hit tests take 16 µs; a cache hit takes about 23 ns. PERF-004 (≤ 50 ms for ≤ 10 000 visible cells) is met with a wide margin. Numbers are from the developer's machine and are not a CI gate yet.

**macOS check:** passed 2026-12-02 at `ce60065`: the treemap proptests ran inside `cargo test --workspace` on the Mac and passed, and the full `scripts/check.sh` (including `cargo deny` and `nix flake check`) is green on Darwin arm64. The crate has no platform code.

## M4 — Explorer GUI (read-only) → release 0.1

**Goal:** scan a directory and explore it.

- [x] `disk-app`: state, commands, events, navigation history, selection
- [x] `disk-gui` on the framework chosen in ADR-0008: main layout, toolbar, breadcrumbs
- [x] Scan from the UI: progress, cancel
- [x] Virtualized Tree View; Treemap rendering with area metric and colour scheme (independent)
- [x] Shared selection, zoom, history, keyboard operation
- [x] Details panel with on-demand fields and stale detection
- [x] Search by name, minimum-size filter
- [x] Filesystem statistics for the selected object (`FsStats` on both platforms; APFS free vs available)
- [x] macOS: Full Disk Access guidance, package indicator, application menu and Cmd shortcuts, reveal in Finder
- [x] Settings storage, light/dark theme, HiDPI

**Progress:** T4.1 done 2026-12-02: `disk-app` skeleton (`App`, `AppState`, `Command`, `Platform`, `ScanBackend`, `Waker`, `text::Msg`) with the non-blocking scan flow and app-level tests. `disk-treemap` is added to the crate with T4.4, when it is first used.
T4.2 done 2026-12-02: shared `Selection` stored as `NodePath`s with resolved `NodeId`s (survives snapshot replacement), view-root `History`, zoom/back/forward, breadcrumbs, map movement (child/sibling order) and tree movement. `layout_generation` changes only with the snapshot or view root (PERF-003).
T4.3 done 2026-12-02: `TreeModel` with flat visible rows (`rows_in` for the scroll window), expand/collapse that splices only the changed child block, expand-all with the 100 000-row confirmation, cached per-directory orders for every TREE-001 column, and `percent_of_parent`. Tree movement now walks the visible rows and expands/collapses on Left/Right. Tests: proptest against a naive recomputation, sort and tie-break checks, expand-all limit. `cargo bench -p disk-app --bench tree_model`: expand-all of 1 000 000 rows takes 28.3–29.9 ms (release, Linux x86_64), well under the 200 ms target (TREE-003).
T4.4 done 2026-12-02: `SnapshotTree` adapts the snapshot to `disk_treemap::WeightTree` for the Allocated, Apparent and File-count metrics; `App::map_layout` goes through `LayoutCache` keyed by snapshot generation, view root, pixel-rounded bounds, metric and LOD. `CellStyle` comes from the Type (built-in extension table, overridable through `App::set_category` for T4.5 settings), Age (file bucket, directory median bucket) or Depth scheme, with selection and incomplete overlays; colour changes never relayout (MAP-002). `disk-treemap` is now a dependency of `disk-app`.
T4.5 done 2026-12-02: `MetadataReader` and `ConfigDirs` are implemented for Linux (`statx`, XDG) and macOS (`lstat`, Library layout; macOS behavior pending C10 in `pending-checks.md`). `RequestDetails` reads on demand on a background thread and sets `DetailsState::stale` when kind, size, mtime (second precision, as stored) or file identity disagree with the snapshot, or the entry is missing (INFO-002, REL-003). Name search and the minimum-size filter run through `disk_core::find`; the result keeps `ancestors_of_matches` and is recomputed on snapshot replacement (FIND-001…003). Filesystem statistics are read in the background for the selected object's filesystem and cached while the selection stays on it; `FsState::distinguishes_available` flags when the platform's available space differs from free (FS-001). Settings are TOML at `<config>/disk-analyzer/settings.toml`: loaded at startup with a notice for unknown keys, written atomically, and only category overrides are stored (CFG-001, MAP-008). Tests: real temp-file stale detection on Linux, fake metadata/details, search across a snapshot replacement, settings round-trip and unknown keys, and fake fs stats on one and two filesystems.
T4.6 done 2026-12-02: `disk-gui` with the `disk-analyzer` binary on egui/eframe 0.37 (wgpu, X11/Wayland, the version ADR-0008 evaluated) and one `cfg` composition root for the Linux and macOS services; other targets report "not supported" instead of starting. Shell: toolbar (choose directory, scan/cancel, clickable breadcrumbs, metric and colour pickers, search, minimum size, details toggle), left tree pane, treemap pane, status bar (progress, scan totals, filesystem space, latest notice) and a details panel that reads `DetailsState` and requests metadata for the selection. `Ctrl`/`Cmd`+O, +F and +Q work; `deny.toml` has the ADR-0008 font exception. The panes show their state only; the table and the treemap follow in T4.7, which also adds `egui_extras` (an unused dependency until then). `muda` comes with T4.8, when the macOS menu exists. The `accesskit` feature is left off: its Linux atspi chain pulls `zbus` 5 crates flagged unmaintained (RUSTSEC-2026-0370/71/72) with no upgrade; revisit when eframe moves to `zbus` 6. Checked under `xvfb-run` from `nix develop .#spike` (starts, renders, software rendering); there is no automated smoke test because `egui_kittest` would add a test-only GUI dependency.
T4.7 done 2026-12-02: tree view and treemap are rendered. The tree is an `egui_extras` table over `TreeModel::rows_in` (16 px virtualized rows, the eight TREE-001 columns, clickable header sort with direction arrows, disclosure triangles; arrows/Left/Right/Enter drive the shared app state). The treemap caches one mesh for all cell fills and the directory header galleys per layout, drawing selection, hover and parent-chain overlays per frame; it has a tooltip, click select, double-click zoom, Backspace out, and Tab (or Shift+Tab) switches the focused pane. `Alt`+Left/Right move through the navigation history. Bench mode `--bench [--frames N] [--nodes N] [--out FILE]` drives a re-implemented v2 protocol (10 warm-up frames, hover sweep, zoom in/out, one expand-all) over a synthetic snapshot built in `disk-gui/src/bench.rs` and injected through the public `ScanBackend`; `spikes/common` is not imported. Measured under `xvfb-run -s "-screen 0 1600x1000x24"` from `nix develop .#spike`, release build, 1600×1000 window, wgpu on Mesa **software rendering**, 1 000 000 synthetic nodes, 600 timed frames: interval p50 13.3 ms, p95 43.0 ms (mean 17.8, p99 48.7, max 83.6; 1706 cells, 262 143 visible rows at the end). These are software-rendering numbers; they do not establish PERF-002 on real hardware, and the GUI run on the Mac at G4 must confirm it.
T4.8 done 2026-12-02: macOS specifics. `disk-app` marks package directories from a configurable extension table (built-ins include `.app`, `.framework`, `.bundle`, `.photoslibrary`; `[package_extensions]` in the settings adds or removes one, MAC-004), counts entries whose permission error carries the TCC hint in `AppState::privacy_denials` (MAC-002), and implements `RevealInFileManager` through `Platform.opener` (the ADR-0015 `Opener`). `LinuxOpener` spawns `xdg-open` on the parent without a shell and reaps it in a detached thread; `MacOpener` calls `NSWorkspace.activateFileViewerSelectingURLs` through `objc2-app-kit`. The GUI shows the Full Disk Access banner with the System Settings path and the skipped count, labels packages in Type and Details, and offers reveal from the toolbar, both context menus and the menu. `muda` 0.22 installs the macOS application menu (app menu; File: Open Directory Cmd+O, Reveal in Finder Cmd+Shift+R, Close; View: Search Cmd+F) and its events use the same actions as the toolbar. App-level tests cover package detection and overrides with settings persistence, privacy counting, and reveal success/unavailable/failure. The macOS target clippy and the Linux checks pass, but the AppKit menu, Finder reveal, TCC banner and package labels are manual checks (C11 in `pending-checks.md`, §9.3 in `testing.md`) and are not verified yet.
T4.9 done 2026-12-02: strings, theme and HiDPI. Every user-facing string now comes from `disk_app::text`, either the `Msg` enum or one of its line builders (`counts`, `sizes`, `space`, `mount`, `rows`, `skipped`, `file_weight`, `in_total`, `with_detail`, `fs_error`); the builders pluralize their nouns, and enum display labels (`node_kind`, `entry_kind`, `metric`, `colour`, `theme`, `reveal`) live there too, so a second language replaces one `en` function (UX-003). `Settings.theme` (`system`/`light`/`dark`) is `Command::SetTheme` and a toolbar picker; the GUI pushes it into the context with `Context::set_theme` and into the window decorations with `ViewportCommand::SetTheme`. The shell lays everything out in points and the treemap layout uses points, so HiDPI is `pixels_per_point` without code of its own (UX-001). The egui default font has no arrow glyphs (a probe of the bundled faces reports U+2190–2193 and U+25B2–U+25BC as absent), so the toolbar history buttons and the sorted-column indicator are painted triangles; a painted triangle is also what the tree disclosure control already used. Checked under `xvfb-run` from `nix develop .#spike` at 1x and with `WINIT_X11_SCALE_FACTOR=2` on a 3000×2000 screen (crisp text and correct logical sizes) and in both themes, the light one from a `theme = "light"` settings file. A Retina Mac is still the real HiDPI test: C12 in `pending-checks.md` and §9.4 in `testing.md`.

**Covers:** SCAN-021; TREE-001/002/003/005; MAP-001/002/006/007/008; FIND-001/002 (basic), FIND-003; INFO-001/002; FS-001; MAC-002 (UI), MAC-004 (indicator), MAC-007; PERF-002/003; MEM-002; REL-003; UX-001/003; CFG-001.
**Exit:** a user can pick a directory, scan with progress, explore through Treemap and Tree View with synchronized selection, search by name, and read object details, with PERF-002/003 met on a 1M-node snapshot. Release 0.1.

**Status:** implementation complete on Linux (2026-12-02, T4.1–T4.9); the exit is not closed. `scripts/check.sh` (full, including `cargo deny` and `nix flake check`) is green on Linux x86_64. Gate G4 is the macOS run: the manual checks C10–C12 from `pending-checks.md` (§9.2–§9.4 in `testing.md`), the full `scripts/check.sh` on Darwin arm64, and PERF-002 evidence on real GPU hardware with a 1M-node snapshot (the number in T4.7 is Xvfb software rendering and does not establish it).

## M5 — Cleanup → release 0.2

**Goal:** safe deletion with review.

- [ ] Marks in app state, normalization, Review screen
- [ ] Estimates per method with warnings (METR-020/021)
- [ ] Guards: scan root, fs root, mount points, outside-tree, managed regions (built-in set)
- [ ] `TrashBackend` (Linux freedesktop, macOS system API) with per-path probe; option hidden or disabled as specified
- [ ] `Remover` (shared POSIX code in `disk-platform-unix`): directory-relative removal, no symlink following, mount-safe
- [ ] macOS: managed regions (MAC-005), synced-location and inside-package warnings
- [ ] `FileId` volume identity from the platform (`statfs` fsid on macOS) — prerequisite for the `Remover` identity re-check (T5.2a, gate G3)
- [ ] Identity revalidation, confirmations, progress, per-item report
- [ ] Partial rescan and snapshot replacement; free-space delta display

**ADRs due:** 0009 (trash), 0010 (safe removal), 0011 (managed regions).
**Covers:** CLEAN-002, 010, 011, 030–033, 040–043, 050; METR-020/021; MAC-003 (warning), MAC-004 (warning), MAC-005, MAC-006; REL-002; UX-002.
**Exit:** all deletion goes through Review; nested marks are not double-counted; symlinks are never followed; scan root and out-of-tree targets are refused; managed regions are not markable; integration tests (testing.md §6) run destructive operations only inside temporary directories; tree and statistics update after cleanup.

## M6 — Analytics and filesystem insight

- [ ] Largest files/directories; extension and category stats; size distribution; age stats
- [ ] Unaccounted space (FS-002)
- [ ] Full filters and path/extension search; column reordering
- [ ] Optional "bytes older than T" area metric

**Covers:** STAT-001…004, FS-002, FIND-001/002 (full), TREE-004, MAP-003.
**Exit:** every view works from one snapshot and navigates to the object in the main UI.

## M7 — Catalog and hand-off

- [ ] Rule format and matcher over snapshots (ADR-0013)
- [ ] Built-in rules (build outputs, dependency caches, user caches); user-defined rules
- [ ] Hand-off actions for managed regions with exact-command confirmation
- [ ] Verify before writing: how Nix treats leftover build directories under `/nix/var/nix/builds` (CAT-003)

**Covers:** CAT-001/002, PKG-002 (CAT-003 when verified).
**Exit:** the catalog highlights reclaimable locations in the UI; a managed-region item shows its owner and a working, confirmed hand-off command.

## M8 — Persistence, export, comparison

- [ ] Versioned save/load (ADR-0012); CSV/JSON export; snapshot comparison

**Covers:** SAVE-001/002, DIFF-001.

## M9 — Packaging and desktop integration

- [ ] Nix package (`packages.default`) and NixOS module/example; desktop entry, icon
- [ ] macOS `.app` bundle (ad-hoc signed), Nix package on `aarch64-darwin` (MAC-008)
- [ ] File-manager integration, behavior on Wayland/Hyprland, behavior under insufficient permissions
- [ ] Packaging for non-Nix distributions as demand appears

## Backlog (unscheduled)

Duplicate finder (DUP-001) · custom actions (ACT-001) · bookmarks (BM-001) · remote scan (REMOTE-001) · Empty Trash action (decide after M5 feedback) · Windows/FreeBSD backends · CI with a macOS runner · notarization · Nix-specific catalog entries (CAT-003).

---

## Risk register

| Risk | Why it matters | Mitigation | When |
|---|---|---|---|
| Mount/Btrfs boundary detection wrong | Double counting, skipped data | ADR-0003 with fixtures on real mounts and Btrfs subvolumes | M1 |
| Memory per node too high | 1M-file target fails | Compact arena (architecture §4), MEM-001 gate | M2 |
| GUI framework can't draw/handle large data | Rewrite of the GUI | Spike on the real scenarios; headless app crate | M0 |
| Treemap work scales with tree size | Sluggish UI | LOD + cache (architecture §6), PERF-004 | M3 |
| Deletion bug destroys user data | Worst possible outcome | Guards, revalidation, `allowed_root`, destructive tests only in temp dirs, extra review for `disk-cleanup` and `Remover` | M5 |
| Framework license vs project license | Blocks release | ADR-0001 before ADR-0008 is final (LIC-003) | M0 |
| Spec/plan drift | Agents build the wrong thing | IDs in tasks and tests; plan updated with the change | always |
| macOS breaks unnoticed (no CI, agents work on Linux) | Second base platform rots between manual runs | Cross-target clippy in every local check; manual Mac run at each milestone exit and after any platform-crate change (testing.md §9) | M0+ |
| macOS facts recalled wrongly (firmlinks, TCC, trash API, dataless files) | Wrong counts or a wrong safety assumption | Every macOS ADR is verified on the Mac before acceptance | M1, M5 |
| TCC hides much of a home directory | Users see "incomplete" everywhere and lose trust | MAC-002 hint and Full Disk Access guidance | M1, M4 |
