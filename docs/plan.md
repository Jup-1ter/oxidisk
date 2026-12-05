# Disk Analyzer — Implementation Plan

The roadmap: goals, exit criteria and the focus of the moment. Requirements live in [spec.md](spec.md), design in [architecture.md](architecture.md), task state in [tasks.md](tasks.md), numbers in [measurements.md](measurements.md).

## Current focus (2026-12-05)

**Goal: a Linux MVP** (ADR-0016). Release 0.1 = M4 closed on Linux (T4.10) plus the Nix package and desktop entry (T9.1); both are merged, so 0.1 awaits the G4 verdict and the developer's release decision. M5 (cleanup, Linux only), M6 (analytics), M7 (catalog and hand-off), M8 (persistence, export, comparison), M9 (installation), M10 (GUI redesign) and M11 (second GUI review) are complete on Linux; releases 0.2 and the later release at M8 await the developer's release decision. M12 (the third GUI review and the space-distribution system) is complete on Linux except the `oxidisk` rename (T12.9), which is prepared on `work/T12.9` and waits for gate G5. The hands-on follow-ups are T12.11.

**macOS is suspended** (ADR-0016): code stays and must compile (darwin cross clippy), no new macOS work, no macOS verification. Items below that mention macOS are frozen and marked as such where they matter; the historical record is in `docs/macos/`.

**Waiting for the developer:** G4's feel, text-legibility and renderer verdict (the PERF-002 number is met: p95 10.2 ms on 2026-12-04); G5 on the `oxidisk` rename; the visual confirmation of T12.11 (chip hover, dock glyphs, Statistics height, resize highlight, column resize); release decisions (0.1, 0.2, the later release at M8); and the decision to resume macOS for T9.2. The coordinator keeps this line current.

## How progress is measured

- Work is organized in **milestones**. A milestone is done when its **exit criteria** pass. Release numbers are cut at chosen milestones, not by every milestone. The current MVP is defined in "Current focus".
- Each milestone lists spec IDs. A task is done when it satisfies [AGENTS.md](../AGENTS.md) Definition of Done and the referenced requirements are covered by tests.
- Milestones are **vertical**: a user-visible or tool-visible result at the end of each, not a layer finished in isolation.
- Status marks: `[ ]` not started · `[~]` partly done, the open part written next to it · `[x]` done and verified on Linux. Task state (todo, doing, blocked, done) lives only in `tasks.md`; tick milestone items here when their cards are done.
- **Platforms** (PLAT-001, amended by ADR-0016): Linux is the target now; macOS is suspended, so exit criteria are checked on Linux only. Earlier milestones were also verified on a Mac; that record is in `docs/macos/` and the `macOS check:` lines below.

```text
M0 ─ M1 ─ M2 ─┬─ M4 ─ M5 ─ M6 ─ M7 ─ M8 ─ M9
              │
 M3 (parallel, after M0, needed by M4)
```

Releases: **0.1 (Linux MVP) after M4 and T9.1** (read-only explorer, Nix package), **0.2 after M5** (cleanup), later releases at M6/M8.

---

## M0 — Foundations and first decisions

**Goal:** a buildable, linted, tested workspace and the decisions that block everything else.

- [x] Rust workspace, toolchain pin (`rust-toolchain.toml`, Rust 1.100.1; used by the Nix flake through `rust-overlay`'s `fromRustupToolchainFile`; rustup reads the same file for contributors without Nix)
- [~] Nix flake for `x86_64-linux` and `aarch64-darwin`: devShells `default` and `gui`, real `packages.default` (GUI and CLI, runtime libraries wrapped), `apps.default`, desktop entry and icon, `nix flake check` (Linux done; darwin evaluation not run, macOS suspended)
- [x] Cross-target lint from Linux: `cargo clippy --target aarch64-apple-darwin` (catches `cfg` and API mistakes without a Mac)
- [x] `[workspace.lints]` (clippy all/pedantic/nursery/cargo + selected restriction lints, `unwrap_used`/`expect_used` denied outside tests, `unsafe_code` denied; platform crates use item-level `#[expect(unsafe_code, reason = …)]`)
- [x] Local check script (`scripts/check.sh`) running the required checks; CI later (no CI service chosen yet)
- [x] `AGENTS.md`, `CLAUDE.md`, ADR template, `docs/` in place
- [x] ADR-0001 license: `MIT OR Apache-2.0`; license files; `cargo-deny` config (`deny.toml`)
- [x] ADR-0008 GUI framework: egui/eframe accepted by the developer (2026-11-29) after the sandbox spike of four candidates and the round-2 fair re-measurement (evidence in git history: `git show ac59fd9:spikes/PARITY.md`; the spike code was removed on 2026-12-03)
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

Measurements (PERF-001 numbers, `du` comparisons, benchmarks) and the M4 implementation log are in [measurements.md](measurements.md).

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

**Status:** complete on Linux (2026-12-01) and on macOS (2026-12-02, gate G4); every item above is ticked and the properties of testing.md §4 are covered (map in testing.md §4). `scripts/check.sh` (full, including `cargo deny` and `nix flake check`) is green on Linux x86_64 and on Darwin arm64.


## M3 — Treemap engine (parallel track)

**Goal:** a GUI-independent layout library.

- [x] Squarified layout, hierarchical placement, zero/tiny weights
- [x] LOD (depth, min cell px) with merged "other" cells
- [x] Hit testing and navigation coordinates (`hit_test`, `rect_of`, `ancestors`)
- [x] Layout cache keyed by `(root, bounds rounded to pixels, metric tag, lod)`
- [x] Property tests and benchmark at 10k visible cells

**Covers:** MAP-004, MAP-005; PERF-004.
**Exit:** geometry properties hold under proptest; PERF-004 met; no dependency on `disk-core`.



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
- [x] macOS (frozen, unverified, ADR-0016): Full Disk Access guidance, package indicator, application menu and Cmd shortcuts, reveal in Finder
- [x] Settings storage, light/dark theme, HiDPI


**Status:** complete on Linux (2026-12-03, T4.1–T4.10). Full `scripts/check.sh` green on Linux x86_64. PERF-003 is covered by a test. The developer's real-hardware run on 2026-12-04 measured p95 10.2 ms at 1278×706 on a 1M-node snapshot, so PERF-002 is met; the Xvfb software-rendering numbers stay in [measurements.md](measurements.md) as a reproducibility baseline. Gate G4 still needs the feel, text-legibility and renderer verdict.

**Gate G4 — request for the developer (2026-12-03).** On a real Linux desktop (Wayland or X11, real GPU, release build):

1. `cargo run --release -p disk-gui`: scan a large tree (for example `/nix/store`), then use hover, pan, zoom, the tree view, search and the details panel; judge feel and text legibility, in both themes and at the display's real scale factor.
2. `cargo run --release -p disk-gui -- --bench --out /tmp/disk-analyzer-bench.json`: record the interval numbers and `/proc/loadavg` in `measurements.md` M4, next to the Xvfb rows. PERF-002 is met when the p95 interval is ≤ 16 ms under this protocol. **Done 2026-12-04:** p95 10.2 ms at 1278×706, load 0.23; recorded in `measurements.md`.
3. Verdict: feel and text quality, and the renderer. `wgpu` is what is compiled in; `glow` did not start under Xvfb (no 8-bit alpha visual), so ADR-0008 leaves that choice to this run.

Record the outcome in this section.

**Covers:** SCAN-021; TREE-001/002/003/005; MAP-001/002/006/007/008; FIND-001/002 (basic), FIND-003; INFO-001/002; FS-001; MAC-002 (UI), MAC-004 (indicator), MAC-007; PERF-002/003; MEM-002; REL-003; UX-001/003; CFG-001.
**Exit:** a user can pick a directory, scan with progress, explore through Treemap and Tree View with synchronized selection, search by name, and read object details, with PERF-002/003 met on a 1M-node snapshot. Release 0.1 also needs T9.1.


## M5 — Cleanup → release 0.2

Status: complete on Linux (T5.1–T5.7 merged; gate G3 verdicts in `docs/reviews/`); release 0.2 awaits the developer's release decision.

**Goal:** safe deletion with review.

- [x] Marks in app state, normalization, Review screen — `Marks` and normalization in `disk-cleanup` (T5.2); app-state marks, Review screen and marks overlay (T5.7)
- [x] Estimates per method with warnings (METR-020/021) — T5.2
- [x] Guards: scan root, fs root, mount points, outside-tree, managed regions (built-in set) — T5.2; managed regions wired into `Platform` (T5.1a)
- [x] `TrashBackend` (Linux freedesktop; macOS deferred) with per-path probe; option hidden or disabled as specified — T5.4
- [x] `Remover` (shared POSIX code in `disk-platform-unix`): directory-relative removal, no symlink following, mount-safe — T5.3
- Deferred (ADR-0016): macOS managed regions (MAC-005), synced-location and inside-package warnings
- [x] `FileId` volume identity on Linux (`st_dev`, tested and documented; macOS fsid deferred) — prerequisite for the `Remover` identity re-check (T5.2a, gate G3)
- [x] Identity revalidation, confirmations, progress, per-item report — revalidation, progress and per-item report in `disk-cleanup` (T5.5); two-step permanent confirmation and progress/report screens (T5.7)
- [x] Partial rescan and snapshot replacement; free-space delta — replacement, rescan and observed-delta state with the METR-020 caveat (T5.6); report display with the caveat (T5.7)

**ADRs due:** 0009 (trash), 0010 (safe removal), 0011 (managed regions).
**Covers:** CLEAN-002, 010, 011, 030–033, 040–043, 050; METR-020/021; REL-002; UX-002 (MAC-003…006 deferred, ADR-0016).
**Exit:** all deletion goes through Review; nested marks are not double-counted; symlinks are never followed; scan root and out-of-tree targets are refused; managed regions are not markable; integration tests (testing.md §6) run destructive operations only inside temporary directories; tree and statistics update after cleanup. No destructive code path is reachable in a macOS build while macOS is suspended.

## M6 — Analytics and filesystem insight

- [x] Largest files/directories; extension and category stats; size distribution; age stats (T6.1–T6.4)
- [x] Unaccounted space (FS-002)
- [x] Full filters and path/extension search (FIND-001/002 full)
- [x] Column reordering and visibility (TREE-004)
- [x] Optional "bytes older than T" area metric (MAP-003)

**Covers:** STAT-001…004, FS-002, FIND-001/002 (full), TREE-004, MAP-003.
**Exit:** every view works from one snapshot and navigates to the object in the main UI.

## M7 — Catalog and hand-off

Status: complete on Linux (T7.1–T7.4 merged); CAT-003 stays in the backlog until its Nix research is verified.

- [x] Rule format and matcher over snapshots (ADR-0013) — T7.1
- [x] Built-in rules (build outputs, dependency caches, user caches); user-defined rules — T7.2
- [x] Catalog panel listing matches with size and action; marking goes through Review — T7.3
- [x] Hand-off actions for managed regions with exact-command confirmation — T7.4
- [ ] Verify before writing: how Nix treats leftover build directories under `/nix/var/nix/builds` (CAT-003)

**Covers:** CAT-001/002, PKG-002 (CAT-003 when verified).
**Exit:** the catalog highlights reclaimable locations in the UI; a managed-region item shows its owner and a working, confirmed hand-off command.

## M8 — Persistence, export, comparison

Status: complete on Linux (T8.1–T8.3 merged, full `scripts/check.sh` green after T9.3); the later release at M8 awaits the developer's release decision.

- [x] Versioned save/load (ADR-0012) — T8.1
- [x] CSV/JSON export (SAVE-002) — T8.2
- [x] Snapshot comparison (DIFF-001) — T8.3

**Covers:** SAVE-001/002, DIFF-001.

## M9 — Packaging and desktop integration

Status: the Nix package, NixOS/Home Manager modules, runtime file-dialog dependencies and installation docs are complete on Linux (2026-12-04, T9.1/T9.3–T9.6). A non-Nix artifact and file-manager integration remain open.

- [x] Nix package (`packages.default`), `apps.default`, desktop entry and icon — T9.1
- [x] Nix package builds with the zstd system library (`nix flake check` green) — T9.3
- [x] NixOS and Home Manager modules — T9.4
- [x] Runtime file-dialog dependencies (`dbus`, `zenity`) and no flake deprecation warnings — T9.5
- [x] Build-time guidance for weak machines — T9.6
- [ ] macOS `.app` bundle (ad-hoc signed), Nix package on `aarch64-darwin` (MAC-008): deferred (ADR-0016)
- [ ] File-manager integration, behavior on Wayland/Hyprland, behavior under insufficient permissions
- [ ] Packaging for non-Nix distributions as demand appears

## M10 — GUI redesign

Status: implementation complete 2026-12-03 (T10.1–T10.6 merged). The MVP
works but the developer's hands-on review found a dated look and thirteen
interaction/rendering defects. This milestone replaced the ad-hoc styling
with one design language and fixed the defects without changing the headless
app's behavior. The cards are in `tasks.md`; the hands-on confirmation of the
thirteen findings is the developer's, since the agent has no display.

- [x] Design foundation and shell (T10.1)
- [x] Non-blocking persistence dialogs (T10.2)
- [x] Treemap legibility (T10.3)
- [x] Window responsiveness and catalog speed (T10.4)
- [x] Navigation and search feedback (T10.5)
- [x] Tree view rendering stability (T10.6)

**Covers:** UX-001, UX-003, TREE-001/003, MAP-002/005/006/007, FIND-001/003,
STAT-002, CAT-001/002, SAVE-001/002.

**Exit:** the thirteen findings of the 2026-12-03 review are gone; the GUI
still drives every action through `Command`s, `scripts/check.sh --quick` is
green, and the Xvfb benchmark has no regression beyond noise.

**Evidence:** `scripts/check.sh --quick` green after the last card; `cargo
deny` green; `--bench` after the redesign is p50 12.3 / p95 40.2 ms against
the M4 baseline p50 12.8–13.1 / p95 41.9–45.2 ms ([measurements.md](measurements.md)
M10). Findings and cards: design/shell 1, 12 (T10.1); dialogs 2, 3 (T10.2);
treemap 4, 5, 11 (T10.3); windows 6, 7 (T10.4); navigation/search 8, 9, 10
(T10.5); tree rendering 11, 13 (T10.6).

## M11 — second hands-on GUI review

Status: complete on Linux 2026-12-04 (T11.1–T11.6). The developer reviewed
the redesigned GUI and reported fourteen issues: doubled tooltips and unclear
category tooltips, a clipped catalog Action button, window content that does
not adapt to resizing, manual column widths that raise the container minimum,
statistics tables without their own vertical scroll, an unnamed treemap root,
missing PUA glyphs, counts repeated three times, a search that only reports a
count, no multi-selection display in the treemap, a compressed window title
during a failed horizontal shrink, and a Details minimum that differs during
and after the drag. The IDE-style dock system (hiding/moving panes) is the
exception: it is deferred to the backlog and did not block this milestone.

- [x] Tooltip, glyph and count polish (T11.1) — findings 1, 8, 9, 14
- [x] Treemap root label and multi-selection (T11.2) — findings 6, 11
- [x] Search result highlighting (T11.3) — finding 10
- [x] Responsive tree and catalog columns (T11.4) — findings 2, 3 (Catalog), 4
- [x] Window and panel minimum sizes (T11.5) — findings 12, 13
- [x] Statistics vertical allocation (T11.6) — findings 3 (Statistics), 5

**Covers:** UX-001, UX-003, TREE-001/002/003/004, MAP-002/006, FIND-001/003,
STAT-002/003, CAT-001, PERF-003.

**Exit:** findings 1–6 and 8–14 of the 2026-12-04 review are gone, the
headless app's behavior is unchanged, every action still goes through a
`Command`, `scripts/check.sh --quick` is green after the last card and the full
`scripts/check.sh` is green before the milestone closes. The benchmark is
recorded again with `/proc/loadavg` in [measurements.md](measurements.md):
p50 is unchanged at 12.3 ms; p95 rose from 40.2 to 49.5–49.9 ms because the
tree table now paints the full window width under software rendering (a
diagnostic with the old widths measured 40.6–40.8 ms). This is a rendering
trade-off of the requested layout fix, not extra work per row, and it does not
establish PERF-002.

**Waiting for the developer:** the drag/resize confirmation (T11.5, T11.6) and
the visual confirmation of the painted glyphs (T11.1), on a real desktop.

## M12 — space distribution, docking and the third GUI review

Status: started 2026-12-04, complete on Linux 2026-12-05 except T12.9. The developer's third review lists seventeen findings and a written specification of the space-distribution system that the panel, table and window defects share. The milestone starts with the pure layout core (T12.1), then fixes the sizing defects (T12.3), the filters (T12.4) and the smaller interaction issues; the dock system (T12.2) follows once the core is in use. The hands-on pass added T12.11. The rename to `oxidisk` (T12.9) touches the flake and needs the developer's merge approval.

- [x] Space-distribution core (`Demand`, `distribute`, rounding, aggregation) — T12.1
- [x] Dock panels: hide, show and move panes — T12.2
- [x] Panel and table sizing defects — T12.3
- [x] Size and time filters with units, range invariant and clear control — T12.4
- [x] Focus strip, toolbar wrapping and resize highlight — T12.5
- [x] Keyboard shortcuts and help — T12.6
- [x] Mount policy selector (CLI-like `--mounts`) — T12.7, T12.11
- [x] Theme-aware treemap palette — T12.8
- [ ] Rename to `oxidisk` — T12.9 (prepared on `work/T12.9`, gate G5)
- [x] Editable root path — T12.10
- [x] Hands-on follow-ups: chip hover, dock glyphs, Statistics height, resize edge, time bounds, mount policy, glyph row gap, tree column resize — T12.11

**Covers:** UX-001, UX-003, GUI-002, TREE-001/003/004, MAP-002/005/008,
FIND-002/003, STAT-002/003, SCAN-014, CAT-001, PERF-002/003.

**Exit:** every finding of the 2026-12-04 review is fixed or explicitly
deferred, the space-distribution core is used by the shell, the headless app's
behavior is unchanged, `scripts/check.sh --quick` is green after the last card
and the full `scripts/check.sh` is green before the milestone closes.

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
| macOS rots while suspended (no CI, agents work on Linux) | Frozen code stops compiling | Cross-target clippy in every local check (ADR-0016); resume procedure in `docs/macos/README.md` | M0+ |
| macOS facts recalled wrongly (firmlinks, TCC, trash API, dataless files) | Wrong counts or a wrong safety assumption | Suspended: no macOS destructive path is reachable (ADR-0016); every macOS ADR is verified on the Mac before it is relied on when macOS resumes | M1, M5 |
| TCC hides much of a home directory | Users see "incomplete" everywhere and lose trust | MAC-002 hint and Full Disk Access guidance | M1, M4 |
