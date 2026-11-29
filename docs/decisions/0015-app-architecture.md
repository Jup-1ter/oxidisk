# 0015 — Application layer (`disk-app`) and GUI wiring

- Status: accepted
- Date: 2026-11-29
- Requirements: GUI-002, SCAN-021, TREE-002, TREE-003, TREE-005, MAP-006, PERF-002, PERF-003, MEM-002, REL-003, UX-003, CFG-001, CFG-002
- Supersedes / superseded by: -

## Context

`disk-gui` must contain rendering and input only (GUI-002). The chosen framework (ADR-0008, egui proposed) is immediate mode: it reads state every frame and can request repaints from other threads.

## Decision

### Threading and messages

- `App` (in `disk-app`) owns `AppState` and is used from the UI thread only (`!Sync` is fine).
- The GUI calls `app.handle(Command)` for user input and `app.poll()` once at the start of each frame. `poll` drains a `std::sync::mpsc::Receiver<Internal>` without blocking and applies the results (scan progress, scan completion, cleanup progress, fs stats).
- Background work (scan, cleanup, on-demand details, fs stats) runs on `std::thread::spawn` threads; each gets a `Sender<Internal>` clone and a `Waker` (`Arc<dyn Fn() + Send + Sync>`, provided by the GUI at construction; egui passes `ctx.request_repaint`). No async runtime.
- One scan at a time. A new scan cancels the running one first (`CancelToken`), waits for its completion message, then starts.

### State

- `AppState` fields: `snapshot: Option<Arc<Snapshot>>`, `scan: ScanStatus` (`Idle`, `Running { progress }`, `Failed(msg)`), `view_root: NodeId`, `history: Vec<NodePath>` with a cursor (back/forward), `selection: Selection`, `focus: Pane` (`Tree`, `Map`), `tree: TreeModel`, `map: MapSettings` (`metric`, `colour`, `lod`), `filter: Filter`, `search: SearchState`, `marks: Marks` (M5), `details: DetailsState`, `settings: Settings`, `messages: Vec<Notice>`.
- `Selection` stores `NodePath`s (identity across snapshots, architecture §1.5) plus resolved `NodeId`s for the current snapshot; on snapshot replacement every path is re-resolved, unresolvable ones are dropped with a notice. Changing the selection touches no layout and no O(N) structure (PERF-003).
- `TreeModel`: `expanded: HashSet<NodeId>` and a flat `rows: Vec<Row { id, depth }>` of visible rows, rebuilt by inserting/removing the child block on expand/collapse (cost = rows changed, not N). `rows_in(range)` returns the slice for the visible scroll window (TREE-003, MEM-002). Sort key per column; for non-default keys the children of each expanded directory are sorted on expansion and cached per `(NodeId, key)`. Expand-all is bounded by a confirmation above 100 000 rows.
- Treemap: the app owns a `disk_treemap::LayoutCache`; `app.map_layout(bounds) -> &Layout` re-lays out only when `(view_root, bounds rounded, metric, lod)` changes. The snapshot implements `disk_treemap::WeightTree` per metric through a small adapter in `disk-app` (`disk-treemap` stays independent of `disk-core`).
- Colour: `app.cell_style(cell) -> CellStyle { fill: Rgb, overlay: Overlay }` from the colour scheme, selection, marks, incomplete flag; the GUI maps `Rgb` to its own colour type.

### Commands (complete list for M4; M5 adds marks/cleanup)

`ChooseRoot(PathBuf)`, `StartScan`, `CancelScan`, `Select(NodePath, SelectMode { Replace, Toggle, Extend })`, `SelectId(NodeId, SelectMode)`, `ZoomTo(NodeId)`, `ZoomOut`, `Back`, `Forward`, `Expand(NodeId)`, `Collapse(NodeId)`, `ExpandAll(NodeId)`, `SortBy(Column, Order)`, `SetFocus(Pane)`, `MoveSelection(Direction)` (tree: up/down/left/right; map: sibling/parent/child as in the spike), `SetMetric`, `SetColourScheme`, `SetSearch(String)`, `SetMinSize(Option<u64>)`, `RequestDetails(NodeId)`, `RevealInFileManager(NodeId)`, `SetTheme`, `SaveSettings`.

### Platform injection

`disk_app::Platform { scan: Box<dyn ScanBackend>, fs_stats: Box<dyn FsStats + Send + Sync>, opener: Option<Box<dyn Opener + Send + Sync>>, config: Box<dyn ConfigDirs + Send + Sync>, trash: Option<Arc<dyn TrashBackend + Send + Sync>>, remover: Arc<dyn Remover + Send + Sync>, managed: ManagedRegions }`. `ScanBackend` is a small object-safe trait in `disk-app`: `fn scan(&self, config: &ScanConfig, cancel: &CancelToken, on_event: &(dyn Fn(ScanEvent) + Sync)) -> ScanOutcome`; the composition root implements it once per OS by calling `disk_scan::scan` with the concrete `DirReader` and mount table. Required trait bounds that the ports lack (`Send + Sync`) are added to the port traits in the M4 task (approved port change).

### Strings, settings, logging

- UI strings: `disk_app::text::Msg` enum + `fn en(msg) -> &'static str` (UX-003). No i18n framework until a second language exists.
- Settings: TOML at `<config_dir>/disk-analyzer/settings.toml` via `serde` + `toml`, `#[serde(default)]` on every field, unknown keys ignored with a notice; written atomically (temp file + rename).
- Logging: `tracing` in libraries; `tracing-subscriber` with `RUST_LOG` filter in the binaries only. Never log file contents (CFG-002).

### GUI crate (`disk-gui`, binary `disk-analyzer`)

- `eframe` with the wgpu renderer; window title, `rfd` for the directory chooser, `muda` for the macOS application menu (Cmd+Q, Cmd+O, Cmd+F; on Linux the same actions on Ctrl). These three dependencies are approved.
- Treemap painting as in the spike round 2: one cached `Mesh` rebuilt only when the layout changes, cached label galleys (≤ 250), overlays painted per frame. Tree view with `egui_extras::TableBuilder` rows over `rows_in`. Row height 16 px (f32 precision at 1M rows).
- The GUI holds no state that is not purely presentational (scroll offsets, hover position).

## Consequences

- All behaviour is testable by scripting `Command`s against `App` with a fake `ScanBackend` built on `disk_scan::fake` (testing.md §5).
- Replacing egui means rewriting `disk-gui` only.
