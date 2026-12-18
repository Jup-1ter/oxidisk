# oxidisk — Architecture

Companion to [spec.md](spec.md). Code sketches are **indicative**; final shapes are fixed by ADRs and the code. macOS is suspended (ADR-0016): the macOS parts describe the intended design, not verified code.

## 1. Principles

1. **Headless core.** Everything except pixels is testable without a GUI (GUI-002).
2. **Immutable snapshot.** A scan produces one immutable, compact `Snapshot`. Views, selection, marks and filters live beside it and never mutate it.
3. **Ports only where justified.** A trait boundary exists where it buys testability (scanner against a fake filesystem) or cheap portability (OS access). No speculative abstraction elsewhere.
4. **No OS APIs above the ports** (PLAT-002).
5. **Paths are identities across snapshots.** `NodeId` is valid within one snapshot only; UI state refers to nodes by path.
6. **Hand off, don't duplicate.** Package-manager work is delegated (PKG-001).

## 2. Layers and crates

```text
 disk-gui        thin: rendering + input only, framework-specific
    │
 disk-app        headless: AppState, Commands, Events, navigation, selection, marks, operations
    │
 disk-cleanup    plan normalization, guards, revalidation, executor
 disk-scan       parallel walker, event coalescing, finalize (dedup, aggregate, sort)
 disk-treemap    pure layout + hit testing (no dependency on the model)
    │
 disk-core       domain: Snapshot, metrics, filters, search, stats, + ports (traits)
    ▲
 disk-platform-linux   implements the ports on Linux (statx, mountinfo, freedesktop trash)
 disk-platform-macos   implements the ports on macOS (statfs/getfsstat, firmlink handling, system trash API)
    │
 disk-platform-unix    POSIX-common building blocks: fd-relative readdir/fstatat, statvfs, fd-relative removal

 disk-cli        developer/CLI front end (scan + print); first consumer of disk-scan
```

Crates are created when first needed (M0: `disk-core`, `disk-platform-unix`, `disk-platform-linux`, `disk-platform-macos`, `disk-scan`, `disk-cli`, `disk-treemap`). `disk-platform-unix` is a library of helpers for the two OS crates, not a port implementation of its own; only the OS crates are wired into binaries.

| Crate | Depends on | Must not depend on |
|---|---|---|
| `disk-core` | std, small utility crates | any OS-specific API, GUI, platform crates |
| `disk-treemap` | std only | `disk-core`, GUI |
| `disk-scan` | `disk-core` | platform crates, GUI |
| `disk-cleanup` | `disk-core` | platform crates, GUI |
| `disk-platform-unix` | `disk-core`, `rustix` or `libc` (ADR-0014) | `disk-app`, GUI, the OS crates |
| `disk-platform-linux`, `disk-platform-macos` | `disk-core`, `disk-platform-unix`, OS bindings (`objc2-*` on macOS) | `disk-app`, GUI, each other |
| `disk-app` | `disk-core`, `disk-scan`, `disk-cleanup`, `disk-treemap` | platform crates (receives them as injected implementations), GUI |
| `disk-gui` | `disk-app` | platform crates directly |
| `disk-cli` (binary) | everything except GUI; wires platform crate | GUI |
| `disk-persist` (M8) | `disk-core`, `serde`, `postcard`, `zstd` | platform crates, GUI |
| `disk-catalog` (M7) | `disk-core`, `toml`, `serde`, `globset` | platform crates, GUI |

The composition root (binary) picks the platform implementation with one `cfg(target_os)`-selected line. OS crates are target-specific dependencies (`[target.'cfg(target_os = "linux")'.dependencies]`), so each build compiles one of them. Their contents compile to an empty crate on other targets, so `cargo check --workspace` works everywhere.

`disk-treemap` taking plain weights keeps it independent and lets M3 proceed in parallel with M1/M2.

## 3. Ports (in `disk-core::ports`)

Sketch:

```rust
/// One directory entry as reported by the platform. Per-entry failure is data.
pub struct RawEntry {
    pub name: OsString,
    pub kind: EntryKind,                      // File | Dir | Symlink | Special
    pub meta: Result<RawMeta, MetaError>,
}

pub struct RawMeta {
    pub apparent: u64,
    pub allocated: Option<u64>,               // None = unknown, never 0
    pub mtime: Option<SystemTime>,
    pub birth: Option<SystemTime>,            // capability-dependent
    pub link_count: u32,
    pub file_id: Option<FileId>,              // opaque; stored in the snapshot for every entry (CLEAN-041, CLEAN-012)
    pub mount: MountToken,                    // equality = "same mount" under the configured policy
}

pub trait DirReader: Sync {
    fn read_dir(&self, dir: &DirRef) -> io::Result<Vec<RawEntry>>;
    fn root(&self, path: &Path) -> io::Result<(RawEntry, DirRef)>;
}
```

Other ports: `FsStats` (total/used/free/reserved/type/mount point), `MountTable`, `TrashBackend { probe(path) -> TrashSupport, trash(path) }`, `Remover` (guarded, directory-relative removal), `Opener` (reveal in file manager), `ConfigDirs`.

Why `DirReader` is a port: `disk-scan` can then be tested against an in-memory fake filesystem (hard links, races, errors, huge trees) without touching disk. Static dispatch (generics) is used so the port costs nothing per syscall.

## 4. Data model

### 4.1 Build, then freeze

The scanner produces records into a builder. `finalize()` runs once, deterministically:

1. Resolve hard-link groups and choose canonical names (METR-011).
2. Aggregate sizes, counts, completeness flags, age histograms bottom-up.
3. Order children by allocated size (descending) and lay nodes out in **depth-first preorder**.
4. Emit the immutable `Snapshot`.

Aggregation after dedup makes results independent of thread scheduling.

### 4.2 Snapshot layout (indicative)

```rust
pub struct NodeId(u32);

pub struct Snapshot {
    nodes: Vec<NodeRec>,          // index = NodeId, preorder
    names: NameArena,             // one byte buffer; (offset, len) per node
    dir_age: Vec<AgeHist>,        // directories only (METR-032)
    side: SideTables,             // symlink targets, hardlink groups, error list
    root_path: PathBuf,
    reference_time: SystemTime,   // age reference (METR-031)
    fs: Vec<FsInfo>,              // per filesystem seen
    summary: ScanSummary,
}

#[repr(C)]
struct NodeRec {
    parent: u32,
    subtree_len: u32,             // preorder subtree = ids [id, id + subtree_len)
    name_off: u32,
    name_len: u16,
    flags: u16,                   // kind, INCOMPLETE, HARDLINK_SECONDARY, EXTERNAL_LINKS, MOUNTPOINT, …
    mtime: i64,                   // seconds; unknown via flag
    alloc_total: u64,
    apparent_total: u64,
    files: u32,
    dirs: u32,
}                                 // ~48 bytes: within MEM-001
```

Consequences of preorder + `subtree_len`:

- Subtree of a node is a contiguous id range: "is descendant" is O(1), subtree iteration is a slice, mark normalization is cheap.
- First child is `id + 1`, next sibling is `id + subtree_len`; no per-node `Vec` of children and no per-node allocations.
- Children are pre-sorted by size, which both Tree View and Treemap want.

Open choices (ADR-0005): whether to store `self` sizes or derive them; counter widths; exact flag set. "Self vs. subtree" MUST be explicit in names (`alloc_total`, `alloc_self`), never ambiguous.

### 4.3 Names and paths

- Names are raw bytes/`OsStr` in `NameArena` (PLAT-003, ADR-0004). Full paths are reconstructed from the parent chain plus `root_path`.
- Cross-snapshot identity is `NodePath` (names from root). After a snapshot is replaced, UI state is re-resolved by path.

### 4.4 Updating after cleanup

`Snapshot` is immutable. After deletion, `disk-scan` re-scans only the affected parent directories and `Snapshot::with_subtrees_replaced(..)` builds a new snapshot in memory (O(N) copy, no filesystem I/O). Deleting a canonical hard-link name changes attribution, which is why the affected directories are rescanned rather than patched arithmetically.

## 5. Scan pipeline

```text
roots → [worker pool: read_dir + stat via DirReader] → records → builder → finalize → Arc<Snapshot>
                         │
                         └→ progress counters (atomics) → coalescer (≤ ~20 events/s) → app
```

- Concurrency: OS threads / `rayon` work stealing over a directory queue. Scanning is blocking I/O, so no async runtime is required for M1–M4 (ADR-0002).
- Progress: workers update atomic counters; a coalescer samples them. The UI never receives per-entry messages.
- Cancellation: shared flag checked between directories and between entries; no partial snapshot (SCAN-021).
- Mount boundaries: `MountToken` comes from the platform. Candidate on Linux: `statx` mount id (kernel ≥ 5.8) with `/proc/self/mountinfo` for filesystem type and pseudo-fs exclusion. Behavior on Btrfs subvolumes and bind mounts MUST be verified with fixtures before the ADR is accepted (ADR-0003). Candidate on macOS: `st_dev` (one per APFS volume) plus `getfsstat` for type and mount point, with explicit handling of firmlinks between the sealed system volume and `/System/Volumes/Data` (MAC-001), and of `devfs`/`autofs` (SCAN-017). *This is from memory, not verified.*
- Directory enumeration on macOS: `readdir` + `fstatat` (shared with Linux in `disk-platform-unix`) first; `getattrlistbulk(2)` returns names and attributes per directory in one call and is the candidate if benchmarks show the per-entry stat is the bottleneck (ADR-0014). It also yields the flags needed for dataless files (MAC-003). *Unverified.*
- Events: `Started`, `Progress`, `Warning`, `Completed(Arc<Snapshot>)`, `Cancelled`, `Failed`.

## 6. Treemap engine

```rust
pub struct Cell { pub node: Option<NodeId>, pub rect: Rect, pub depth: u16 } // node None = merged "other"

pub fn layout(tree: &impl WeightTree, root: NodeId, bounds: Rect, lod: Lod) -> Layout;
impl Layout { pub fn hit_test(&self, p: Point) -> Option<&Cell>; }
```

- `WeightTree` is a small trait (children + weight). The snapshot implements it for each area metric; tests implement it for synthetic data.
- LOD (`max_depth`, `min_cell_px`) bounds work by *visible* cells, not tree size (MAP-005, PERF-004).
- Layout is cached per `(root, bounds, metric, lod)`. Selection, hover and mark overlays never invalidate it.
- Area metric and colour are separate inputs (MAP-001/002).

## 7. Application layer (`disk-app`)

- `AppState` holds: current `Arc<Snapshot>`, view root, navigation history, selection (set of `NodePath`), marks, filters, operation state.
- GUI sends `Command`s; the app returns `Event`s / state diffs. The GUI contains no business logic.
- Long operations (scan, cleanup) run on worker threads and report through channels.
- Selection is application state, not core data (it is shared by Tree View and Treemap, TREE-005).
- Because the app crate is headless, scripted command sequences cover most "UI tests" (testing.md §5).

## 8. Cleanup engine

Pipeline: `marks → normalize → plan → validate → confirm → execute → report → partial rescan`.

Marks (CLEAN-012): `Marks` maps a root-relative `NodePath` to a `MarkStamp` (kind, optional `FileId`, apparent size, mtime) taken from the snapshot the user marked on. The snapshot stores a `FileId` only for directories and multi-link files, so plain files are identified by kind + size + mtime; a directory by its `FileId` alone (its size and mtime change with every write below it; a size change is only reported). `Marks::reconcile(old_root, new)` runs before every snapshot replacement (full scan, partial rescan): a mark is re-keyed to the new root, or removed if it lies outside it, no longer resolves, or no longer names the marked entry; the kept marks keep their original stamp. A loaded snapshot clears the marks. `Review` records the snapshot epoch it was built from; confirming a Review of another epoch, or one that already ran, is refused. Review stays unavailable while a scan, refresh or cleanup runs.

1. **Normalize**: ancestors dominate descendants (O(1) per pair via preorder ranges).
2. **Plan**: per item, a method (Trash / Permanent) and an estimate (METR-020/021).
3. **Validate** (before the confirm screen *and* again per item at execution): scan-root and mount-point guards, managed regions, trash feasibility (`TrashBackend::probe`), identity revalidation (CLEAN-041).
4. **Execute** through the `Remover` / `TrashBackend` ports. The executor receives an explicit `allowed_root`; anything resolving outside it is refused. Tests rely on the same mechanism.
5. **Report** per item: done / skipped / failed(reason).

### Trash availability

Whether a trash exists cannot be answered once for the whole system, only per path:

- No backend compiled in or discoverable → option hidden.
- Backend present but the item's volume has no usable trash location → item flagged, method disabled for that item.
- Feasible → offered, with the "frees nothing until emptied" explanation on the same filesystem.

On Linux the backend follows the freedesktop.org trash layout: a home trash plus per-volume trash directories. On macOS it calls the system file-manager API (`NSFileManager` trash operation through `objc2-foundation`; MAC-006). Volumes without a trash (some network and external volumes) make the probe report the item infeasible. Whether to implement each backend in-house or use a crate is ADR-0009; a crate that falls back to scripting Finder is unacceptable (CLEAN-033).

A caveat the spec cannot remove: on a system without a desktop environment a trash can exist yet nobody ever empties it. Hiding the option can only detect *feasibility*, not whether the user has a way to empty it.

### Managed regions and hand-off

- `ManagedRegions` is data: path prefixes + owner name + hint. Built-in set: `/nix/store`; system directories on FHS systems; on macOS the set in MAC-005 (ADR-0011). The platform crate supplies the built-in set; the Homebrew prefix is detected, not hard-coded.
- A guard consults it; marking inside a managed region is refused with an explanation (CLEAN-043).
- Hand-off (M7): a catalog rule or custom action defines an external command (for example `nix-collect-garbage`); the app displays the exact command and runs it only after confirmation. The app never enumerates or prunes generations itself.
- New package managers are added as catalog data or optional providers behind a trait; no core change (PKG-003).

## 9. Platform notes (known divergences)

Linux and macOS are implemented platforms (PLAT-001); Windows and FreeBSD are design-only. The table is **from memory and unverified**; each cell is re-checked when the related platform work starts.

| Topic | Linux (v1) | macOS (v1) | Windows | FreeBSD |
|---|---|---|---|---|
| Allocated size | `st_blocks × 512` | likewise; APFS clones share blocks, dataless files have ~0 | different API; compression and cluster rounding | likewise |
| File identity | `(dev, ino)` | `(dev, ino)` | volume serial + file index | `(dev, ino)` |
| Mount boundary | mount id / mountinfo | `st_dev` per volume + `getfsstat`; firmlinks may double-count the data volume | junctions, reparse points, volume mount points | `statfs` |
| Automounts | systemd automount | autofs (`/net`, …) | n/a | autofs |
| Birth time | `statx` (fs-dependent) | `st_birthtime` | creation time | `st_birthtime` |
| Trash | freedesktop layout | system API (`NSFileManager`) | Recycle Bin API | desktop-dependent |
| Access control | Unix permissions | Unix permissions + TCC (Full Disk Access) + SIP | ACLs | Unix permissions |
| Name semantics | case-sensitive bytes | UTF-8 only; usually case-insensitive and normalization-insensitive (APFS) | case-insensitive, UTF-16 | case-sensitive bytes |
| Config dir | XDG | `~/Library/Application Support` | `%APPDATA%` | XDG |

What is paid for to keep the remaining platforms cheap: `OsString`/`PathBuf` everywhere, opaque `FileId`/`MountToken`, `Option` for capabilities, a case-sensitivity flag in search and path comparison, and no `std::os::unix` above the ports. POSIX-common code lives in `disk-platform-unix` from the start, so a FreeBSD crate would reuse it.

Consequences for upper layers that are already visible:

- Path comparisons for guards (`allowed_root`, scan root, managed regions) compare paths as the scanner produced them, plus the canonicalized scan root; they never assume case sensitivity. On macOS temp and system paths go through symlinks (`/var` → `/private/var`, `/tmp` → `/private/tmp`), so roots are canonicalized once at the start of a scan or operation.
- Non-UTF-8 names occur on Linux only, so the non-UTF-8 display path is tested on Linux.

## 10. GUI framework selection (ADR-0008)

### Constraints

Native rendering preferred; web renderer only if justified (GUI-001). Must work on Wayland, X11 and macOS; no known blocker for Windows. The framework license must be compatible with the project license (LIC-003).

### Shortlist

| Candidate | Class | Note |
|---|---|---|
| egui / eframe | native, immediate mode | simple custom drawing; large virtual lists and accessibility need checking |
| iced | native, retained | custom `Canvas`; check maturity and large-list handling |
| Slint | native, declarative | license terms must be checked against ADR-0001 (multi-license; not verified here) |
| GPUI | native, GPU | strong custom-drawing story; API stability, docs and platform support need checking |
| Tauri / webview-based | web renderer | fallback only; treemap would be Canvas/WebGL |
| GTK4 (gtk4-rs) | native | best Linux integration, weak extensibility target; reference only |

The shortlist is a starting point, not a verdict. Current state of each framework MUST be checked against official sources when the spike runs.

### Spike (M0, time-boxed; suggested ≤ 2 days per candidate)

Candidates for the spike: GPUI, egui/eframe, iced, Slint. GTK4 and Tauri are not spiked unless all four fail. Same scenario for each candidate, on synthetic data, on Linux and on macOS:

1. Virtualized tree of 1M rows, expand/collapse, sort.
2. Treemap drawing of ≥ 50 000 cells with hover/hit testing and zoom at 60 fps.
3. Keyboard focus and navigation across both widgets; HiDPI (Retina on macOS); Wayland and X11.
4. File/directory chooser (portal-based on Linux, native panel on macOS) and text rendering quality.
5. macOS conventions: application menu, Cmd shortcuts (MAC-007).
6. Build and packaging in the Nix flake on both platforms.
7. Feasibility of automated UI tests.
8. License compatibility with `MIT OR Apache-2.0` (ADR-0001), including Slint's license terms.

The spike code was throwaway and lived outside the workspace; it was removed on 2026-12-03 (ADR-0008 holds the result; the final state is in git at `ac59fd9`). Interactive criteria (feel, text quality, input latency) are judged by the developer on real hardware; measurable criteria are recorded by the spike itself.

Output: ADR-0008 with a decision table. The headless `disk-app` makes the decision reversible at the cost of rewriting `disk-gui` only.

## 11. Cross-cutting

- **Errors**: `thiserror` in libraries, `anyhow` only in binaries. Per-entry scan failures are values in the snapshot, not `Err`.
- **Logging**: `tracing`; no file contents in logs (CFG-002).
- **Config**: platform config dir, text format (CFG-001).
- **Unsafe**: forbidden by lint in all crates except `disk-platform-*`, where each use needs a justification comment; prefer safe wrappers (`rustix` for POSIX calls, `objc2-*` for Apple frameworks).
- **i18n**: strings externalized from the start (UX-003).
