# Disk Analyzer — Architecture

Status: draft v0.2 · Companion to [spec.md](spec.md). Code sketches are **indicative**; final shapes are fixed by ADRs and the code.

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
 disk-platform-linux   implements the ports (statx/readdir, mountinfo, statvfs, trash, fd-relative removal)

 disk-cli        developer/CLI front end (scan + print); first consumer of disk-scan
```

Crates are created when first needed (M0: `disk-core`, `disk-platform-linux`, `disk-scan`, `disk-cli`, `disk-treemap`).

| Crate | Depends on | Must not depend on |
|---|---|---|
| `disk-core` | std, small utility crates | any OS-specific API, GUI, platform crates |
| `disk-treemap` | std only | `disk-core`, GUI |
| `disk-scan` | `disk-core` | platform crates, GUI |
| `disk-cleanup` | `disk-core` | platform crates, GUI |
| `disk-platform-linux` | `disk-core` | `disk-app`, GUI |
| `disk-app` | `disk-core`, `disk-scan`, `disk-cleanup`, `disk-treemap` | platform crates (receives them as injected implementations), GUI |
| `disk-gui` | `disk-app` | platform crates directly |
| `disk-cli` (binary) | everything except GUI; wires platform crate | GUI |

The composition root (binary) picks the platform implementation; with only Linux today this is one `cfg`-selected line.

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
    pub file_id: Option<FileId>,              // opaque; populated when link_count > 1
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
- Mount boundaries: `MountToken` comes from the platform. Candidate on Linux: `statx` mount id (kernel ≥ 5.8) with `/proc/self/mountinfo` for filesystem type and pseudo-fs exclusion. Behavior on Btrfs subvolumes and bind mounts MUST be verified with fixtures before the ADR is accepted (ADR-0003). *This is from memory, not verified.*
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

On Linux the backend follows the freedesktop.org trash layout: a home trash plus per-volume trash directories. Whether to implement it in-house or use a crate is ADR-0009.

A caveat the spec cannot remove: on a system without a desktop environment a trash can exist yet nobody ever empties it. Hiding the option can only detect *feasibility*, not whether the user has a way to empty it.

### Managed regions and hand-off

- `ManagedRegions` is data: path prefixes + owner name + hint. Built-in set: `/nix/store`; system directories on FHS systems (ADR-0011).
- A guard consults it; marking inside a managed region is refused with an explanation (CLEAN-043).
- Hand-off (M7): a catalog rule or custom action defines an external command (for example `nix-collect-garbage`); the app displays the exact command and runs it only after confirmation. The app never enumerates or prunes generations itself.
- New package managers are added as catalog data or optional providers behind a trait; no core change (PKG-003).

## 9. Platform notes (known divergences)

Linux is the only implemented platform. The rest is **from memory and unverified**; re-check when platform work starts.

| Topic | Linux (v1) | macOS | Windows | FreeBSD |
|---|---|---|---|---|
| Allocated size | `st_blocks × 512` | likewise (APFS clones/sparse need care) | different API; compression and cluster rounding | likewise |
| File identity | `(dev, ino)` | `(dev, ino)` | volume serial + file index | `(dev, ino)` |
| Mount boundary | mount id / mountinfo | firmlinks may double-count the data volume | junctions, reparse points, volume mount points | `statfs` |
| Trash | freedesktop layout | OS trash API | Recycle Bin API | desktop-dependent |
| Name semantics | case-sensitive bytes | usually case-insensitive | case-insensitive, UTF-16 | case-sensitive bytes |

What is already paid for to keep these cheap: `OsString`/`PathBuf` everywhere, opaque `FileId`/`MountToken`, `Option` for capabilities, a case-sensitivity flag in search and path comparison, and no `std::os::unix` above the ports. Once a second Unix target exists, the POSIX-common parts of `disk-platform-linux` are extracted into a shared crate; the code is organized in modules from the start so this is mechanical.

## 10. GUI framework selection (ADR-0008)

### Constraints

Native rendering preferred; web renderer only if justified (GUI-001). Must work on Wayland and X11; no known blocker for macOS and Windows. The framework license must be compatible with the project license (LIC-003).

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

Same scenario for each candidate, on synthetic data:

1. Virtualized tree of 1M rows, expand/collapse, sort.
2. Treemap drawing of ≥ 50 000 cells with hover/hit testing and zoom at 60 fps.
3. Keyboard focus and navigation across both widgets; HiDPI; Wayland and X11.
4. File/directory chooser (portal-based on Linux) and text rendering quality.
5. Build and packaging in the Nix flake.
6. Feasibility of automated UI tests.

Output: ADR-0008 with a decision table. The headless `disk-app` makes the decision reversible at the cost of rewriting `disk-gui` only.

## 11. Cross-cutting

- **Errors**: `thiserror` in libraries, `anyhow` only in binaries. Per-entry scan failures are values in the snapshot, not `Err`.
- **Logging**: `tracing`; no file contents in logs (CFG-002).
- **Config**: platform config dir, text format (CFG-001).
- **Unsafe**: forbidden by lint in all crates except `disk-platform-*`, where each use needs a justification comment; prefer safe wrappers.
- **i18n**: strings externalized from the start (UX-003).
