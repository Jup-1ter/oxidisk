//! Headless application state and commands (architecture §7, ADR-0015).
//!
//! [`App`] owns the application state and is driven by [`Command`]s from the
//! GUI; [`App::poll`] applies background results without blocking. The GUI
//! crate contains rendering and input only (spec GUI-002).

pub mod map;
pub mod package;
pub mod settings;
pub mod text;
pub mod theme;
pub mod tree;

pub use map::{
    Category, CategoryTable, CellStyle, ColourScheme, MapSettings, Metric, Overlay, Rgb,
    SnapshotTree,
};
pub use package::PackageTable;
pub use settings::{Settings, SettingsError};
pub use theme::Theme;
pub use tree::{Column, ExpandAll, Order, Row, TreeModel};

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;

use disk_core::find::{self, MatchSet, Query};
use disk_core::managed::ManagedRegions;
use disk_core::ports::{
    AccessHint, ConfigDirs, Details, EntryErrorKind, FsSpace, FsStats, MetadataReader, Opener,
};
use disk_core::snapshot::{FsInfo, NodeId, NodeKind, NodePath, Snapshot};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome, ScanProgress};
use disk_treemap::{Cell, Layout, LayoutCache, Rect};

/// A callback that asks the GUI to repaint.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Platform services injected into [`App`] (ADR-0015).
pub struct Platform {
    /// Scanner for this platform.
    pub scan: Box<dyn ScanBackend>,
    /// On-demand metadata for the Details panel (INFO-001, INFO-002).
    pub metadata: Box<dyn MetadataReader + Send + Sync>,
    /// Filesystem statistics for the selected object (FS-001).
    pub fs_stats: Box<dyn FsStats + Send + Sync>,
    /// Reveals items in the platform file manager (MAC-007), if available.
    pub opener: Option<Box<dyn Opener + Send + Sync>>,
    /// Standard configuration directories (CFG-001).
    pub config: Box<dyn ConfigDirs + Send + Sync>,
    /// Effective managed regions (CLEAN-043, ADR-0011).
    ///
    /// The order is the matching order: the platform's built-in regions come
    /// first, then the user regions from the settings. The first match wins,
    /// so a user region can neither shadow nor narrow a built-in one.
    pub managed_regions: ManagedRegions,
}

impl Platform {
    /// A platform with the scanner set and the other services unavailable.
    ///
    /// The composition root replaces them with
    /// [`with_metadata`](Self::with_metadata),
    /// [`with_fs_stats`](Self::with_fs_stats),
    /// [`with_opener`](Self::with_opener),
    /// [`with_config`](Self::with_config) and
    /// [`with_managed_regions`](Self::with_managed_regions).
    #[must_use]
    pub fn new(scan: Box<dyn ScanBackend>) -> Self {
        Self {
            scan,
            metadata: Box::new(UnavailableMetadata),
            fs_stats: Box::new(UnavailableFsStats),
            opener: None,
            config: Box::new(UnavailableConfig),
            managed_regions: ManagedRegions::new(),
        }
    }

    /// Replaces the metadata reader.
    #[must_use]
    pub fn with_metadata(mut self, metadata: Box<dyn MetadataReader + Send + Sync>) -> Self {
        self.metadata = metadata;
        self
    }

    /// Replaces the filesystem statistics provider.
    #[must_use]
    pub fn with_fs_stats(mut self, fs_stats: Box<dyn FsStats + Send + Sync>) -> Self {
        self.fs_stats = fs_stats;
        self
    }

    /// Replaces the file manager integration.
    #[must_use]
    pub fn with_opener(mut self, opener: Box<dyn Opener + Send + Sync>) -> Self {
        self.opener = Some(opener);
        self
    }

    /// Replaces the configuration directories.
    #[must_use]
    pub fn with_config(mut self, config: Box<dyn ConfigDirs + Send + Sync>) -> Self {
        self.config = config;
        self
    }

    /// Replaces the built-in managed regions (CLEAN-043, ADR-0011).
    ///
    /// [`App::new`] appends the user regions from the settings after these,
    /// so they keep the first-match position.
    #[must_use]
    pub fn with_managed_regions(mut self, managed_regions: ManagedRegions) -> Self {
        self.managed_regions = managed_regions;
        self
    }
}

/// Metadata reader of a platform that does not provide one.
struct UnavailableMetadata;

impl MetadataReader for UnavailableMetadata {
    fn details(&self, _path: &Path) -> io::Result<Details> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no metadata reader configured",
        ))
    }
}

/// Filesystem statistics of a platform that does not provide them.
struct UnavailableFsStats;

impl FsStats for UnavailableFsStats {
    fn space(&self, _path: &Path) -> io::Result<FsSpace> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no filesystem statistics configured",
        ))
    }
}

/// Configuration directories of a platform that does not provide them.
struct UnavailableConfig;

impl ConfigDirs for UnavailableConfig {
    fn config_dir(&self) -> Option<PathBuf> {
        None
    }

    fn cache_dir(&self) -> Option<PathBuf> {
        None
    }
}

/// A blocking scan implementation for one platform.
pub trait ScanBackend: Send + Sync {
    /// Runs one scan and reports events through `on_event`.
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome;
}

/// User input handled by [`App`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Selects the directory for the next scan.
    ChooseRoot(PathBuf),
    /// Starts a scan of the chosen directory, cancelling a running one first.
    StartScan,
    /// Cancels the running scan.
    CancelScan,
    /// Selects a node by path (relative to the scan root).
    Select(NodePath, SelectMode),
    /// Selects a node by id in the current snapshot.
    SelectId(NodeId, SelectMode),
    /// Makes `id` the root of the views; only directories are accepted.
    ZoomTo(NodeId),
    /// Moves the view root to its parent.
    ZoomOut,
    /// Moves one step back in the navigation history.
    Back,
    /// Moves one step forward in the navigation history.
    Forward,
    /// Sets which pane receives [`Command::MoveSelection`].
    SetFocus(Pane),
    /// Moves the selection in the focused pane.
    MoveSelection(Direction),
    /// Expands a directory in the tree view.
    Expand(NodeId),
    /// Collapses a directory in the tree view.
    Collapse(NodeId),
    /// Expands every directory below `id`; above
    /// [`tree::EXPAND_ALL_LIMIT`] rows a second command confirms (TREE-002).
    ExpandAll(NodeId),
    /// Sorts the tree view by `column` in `order` (TREE-001).
    SortBy(Column, Order),
    /// Sets the area metric of the treemap (MAP-001).
    SetMetric(Metric),
    /// Sets the colour scheme of the treemap; the layout stays cached (MAP-002).
    SetColourScheme(ColourScheme),
    /// Sets the light or dark theme (UX-001).
    SetTheme(Theme),
    /// Sets the search text and recomputes the matches (FIND-001, FIND-003).
    SetSearch(String),
    /// Sets or clears the minimum-size filter (FIND-002).
    SetMinSize(Option<u64>),
    /// Reads fresh metadata for the Details panel (INFO-002).
    RequestDetails(NodeId),
    /// Shows the node in the platform file manager (MAC-007).
    RevealInFileManager(NodeId),
    /// Writes the settings file (CFG-001).
    SaveSettings,
    /// Rescans only the parents of the paths a cleanup removed and updates the
    /// snapshot (CLEAN-050). Paths that no longer resolve are ignored; a
    /// cancellation or failure keeps the previous snapshot.
    RefreshAfterCleanup(Vec<NodePath>),
}

/// How a selection command combines with the current selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectMode {
    /// Replaces the selection with the target.
    Replace,
    /// Adds the target, or removes it if it is already selected.
    Toggle,
    /// Adds the target and, in the tree, the visible nodes between the
    /// previous anchor and the target.
    Extend,
}

/// Pane that owns keyboard movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pane {
    /// Tree view.
    #[default]
    Tree,
    /// Treemap.
    Map,
}

/// Direction of a [`Command::MoveSelection`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Parent in the treemap; previous visible row in the tree.
    Up,
    /// Largest child in the treemap; next visible row in the tree.
    Down,
    /// Previous sibling in the treemap; parent in the tree.
    Left,
    /// Next sibling in the treemap; first child in the tree.
    Right,
}

/// Selected nodes, stored as paths so they survive snapshot replacement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    paths: Vec<NodePath>,
    ids: Vec<NodeId>,
}

impl Selection {
    /// Resolved ids in the current snapshot, in selection order.
    #[must_use]
    pub fn ids(&self) -> &[NodeId] {
        &self.ids
    }

    /// Paths in selection order.
    #[must_use]
    pub fn paths(&self) -> &[NodePath] {
        &self.paths
    }

    /// Whether nothing is selected.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Whether `id` is selected.
    #[must_use]
    pub fn contains(&self, id: NodeId) -> bool {
        self.ids.contains(&id)
    }

    /// The most recently added node, used as the anchor of `Extend`.
    #[must_use]
    pub fn primary(&self) -> Option<NodeId> {
        self.ids.last().copied()
    }

    fn replace(&mut self, path: NodePath, id: NodeId) {
        self.paths.clear();
        self.ids.clear();
        self.add(path, id);
    }

    fn add(&mut self, path: NodePath, id: NodeId) {
        if !self.paths.contains(&path) {
            self.paths.push(path);
            self.ids.push(id);
        }
    }

    fn toggle(&mut self, path: NodePath, id: NodeId) {
        if let Some(index) = self.ids.iter().position(|&selected| selected == id) {
            self.paths.remove(index);
            self.ids.remove(index);
        } else {
            self.add(path, id);
        }
    }

    /// Drops paths that no longer resolve; returns how many were dropped.
    fn retain_resolved(&mut self, snapshot: &Snapshot) -> usize {
        let before = self.paths.len();
        let mut paths = Vec::with_capacity(before);
        let mut ids = Vec::with_capacity(before);
        for path in self.paths.drain(..) {
            if let Some(id) = snapshot.resolve(&path) {
                paths.push(path);
                ids.push(id);
            }
        }
        self.paths = paths;
        self.ids = ids;
        before - self.paths.len()
    }
}

/// View-root navigation history (ADR-0015).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    entries: Vec<NodePath>,
    cursor: usize,
}

impl History {
    /// Whether a previous entry exists.
    #[must_use]
    pub const fn can_go_back(&self) -> bool {
        self.cursor > 0
    }

    /// Whether a later entry exists.
    #[must_use]
    pub const fn can_go_forward(&self) -> bool {
        self.cursor + 1 < self.entries.len()
    }

    fn reset(&mut self, path: NodePath) {
        self.entries.clear();
        self.entries.push(path);
        self.cursor = 0;
    }

    fn push(&mut self, path: NodePath) {
        if self.entries.get(self.cursor) == Some(&path) {
            return;
        }
        self.entries.truncate(self.cursor + 1);
        self.entries.push(path);
        self.cursor = self.entries.len().saturating_sub(1);
    }

    fn peek_back(&self) -> Option<&NodePath> {
        self.cursor
            .checked_sub(1)
            .and_then(|index| self.entries.get(index))
    }

    fn peek_forward(&self) -> Option<&NodePath> {
        self.entries.get(self.cursor + 1)
    }

    /// Re-resolves every entry against a replaced snapshot.
    ///
    /// An entry whose path vanished moves to its nearest surviving ancestor;
    /// consecutive duplicates collapse so back and forward still step through
    /// distinct view roots (ADR-0015).
    fn rebase(&mut self, snapshot: &Snapshot) {
        let mut entries = Vec::with_capacity(self.entries.len());
        for path in self.entries.drain(..) {
            let Some(id) = nearest_resolved(snapshot, &path) else {
                continue;
            };
            let Some(path) = snapshot.node_path(id) else {
                continue;
            };
            if entries.last() != Some(&path) {
                entries.push(path);
            }
        }
        if entries.is_empty() {
            entries.push(NodePath::new());
        }
        self.cursor = self.cursor.min(entries.len().saturating_sub(1));
        self.entries = entries;
    }

    const fn back(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    const fn forward(&mut self) {
        if self.cursor + 1 < self.entries.len() {
            self.cursor += 1;
        }
    }
}

/// State of the current or last scan.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ScanStatus {
    /// No scan is running.
    #[default]
    Idle,
    /// A scan is running; `progress` is `None` until the first event.
    Running {
        /// Latest coalesced progress.
        progress: Option<ScanProgress>,
    },
    /// The last scan failed; the message is for display.
    Failed(String),
}

/// A message for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// The message.
    pub msg: text::Msg,
    /// Optional detail, for example an error string.
    pub detail: Option<String>,
}

/// Active minimum-size filter (FIND-002).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Filter {
    /// Minimum allocated size in bytes; `None` disables the filter.
    pub min_size: Option<u64>,
}

/// Search text and its current result (FIND-001, FIND-003).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchState {
    /// Name substring as entered; empty disables the name filter.
    pub text: String,
    /// Matches of the current text and filter, or `None` when neither is set.
    pub matches: Option<MatchSet>,
}

impl SearchState {
    /// Whether a search or filter is active.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.matches.is_some()
    }

    /// Whether `id` matched the current query.
    ///
    /// Matches are stored in preorder, so the lookup is a binary search.
    #[must_use]
    pub fn is_match(&self, id: NodeId) -> bool {
        self.matches
            .as_ref()
            .is_some_and(|set| set.nodes().binary_search(&id).is_ok())
    }

    /// Whether `id` lies on the path to a match (FIND-003).
    #[must_use]
    pub fn is_ancestor_of_match(&self, id: NodeId) -> bool {
        self.matches
            .as_ref()
            .is_some_and(|set| set.is_ancestor_of_match(id))
    }
}

/// On-demand details of one node (INFO-001, INFO-002).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DetailsState {
    /// Node the panel describes.
    pub node: Option<NodeId>,
    /// Freshly read metadata; `None` while loading or after a failed read.
    pub details: Option<Details>,
    /// The fresh read disagrees with the snapshot, or the entry is missing
    /// (INFO-002, REL-003).
    pub stale: bool,
    /// Why the read failed, for display.
    pub error: Option<String>,
    /// Whether a read is in flight.
    pub loading: bool,
}

/// Filesystem statistics of the selected object (FS-001).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FsState {
    /// Node whose filesystem is described.
    pub node: Option<NodeId>,
    /// Filesystem recorded by the scan.
    pub info: Option<FsInfo>,
    /// Fresh space statistics; `None` while loading or after a failure.
    pub space: Option<FsSpace>,
    /// Why the read failed, for display.
    pub error: Option<String>,
    /// Whether a read is in flight.
    pub loading: bool,
}

impl FsState {
    /// Whether available space differs from free space, so the UI must label
    /// which value it shows (FS-001).
    #[must_use]
    pub fn distinguishes_available(&self) -> bool {
        self.space
            .as_ref()
            .is_some_and(|space| space.available != space.free)
    }
}

/// Observed change of free space on the filesystems a cleanup touched
/// (CLEAN-050, METR-020).
///
/// This is an observation, not an estimate: unrelated activity can change the
/// free space while the cleanup runs. The UI must show the caveat of
/// [`text::Msg::FreeSpaceMayIncludeUnrelatedActivity`] next to these values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ObservedSpace {
    /// One entry per affected filesystem, in first-use order.
    pub filesystems: Vec<FsSpaceChange>,
}

/// Before and after statistics of one filesystem (METR-020).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsSpaceChange {
    /// Filesystem as the scan recorded it.
    pub info: FsInfo,
    /// Statistics read before the operation.
    pub before: FsSpace,
    /// Statistics read after the partial rescan.
    pub after: FsSpace,
    /// `after.free - before.free`; negative means free space decreased.
    pub observed_free_change: i64,
    /// `after.available - before.available`.
    pub observed_available_change: i64,
    /// `after.used - before.used`.
    pub observed_used_change: i64,
}

/// Observable application state (ADR-0015).
#[derive(Debug, Default)]
pub struct AppState {
    /// Current snapshot, if a scan has completed.
    pub snapshot: Option<Arc<Snapshot>>,
    /// Status of the current or last scan.
    pub scan: ScanStatus,
    /// Entries the scan skipped because a platform privacy mechanism denied
    /// access (MAC-002).
    pub privacy_denials: usize,
    /// Node shown as the root of the views.
    pub view_root: Option<NodeId>,
    /// Directory chosen for the next scan.
    pub root: Option<PathBuf>,
    /// Current selection, shared by both panes (TREE-005).
    pub selection: Selection,
    /// Navigation history of the view root.
    pub history: History,
    /// Visible tree rows, expansion and sort order (TREE-001/002/003).
    pub tree: TreeModel,
    /// Treemap metric, colour scheme and level of detail (MAP-001/002/005).
    pub map: MapSettings,
    /// Minimum-size filter (FIND-002).
    pub filter: Filter,
    /// Search text and matches (FIND-001, FIND-003).
    pub search: SearchState,
    /// On-demand details of the last requested node (INFO-001/002).
    pub details: DetailsState,
    /// Filesystem statistics of the selected object (FS-001).
    pub fs: FsState,
    /// Observed free-space change of the last cleanup refresh (CLEAN-050,
    /// METR-020); `None` until a cleanup was followed by a successful refresh.
    pub observed_space: Option<ObservedSpace>,
    /// Light or dark theme (UX-001).
    pub theme: Theme,
    /// Persistent settings loaded from disk (CFG-001).
    pub settings: Settings,
    /// Pane that receives keyboard movement.
    pub focus: Pane,
    /// Increments when the snapshot or the view root changes; never on a
    /// selection change, so a layout cache can use it as a tag (PERF-003).
    pub layout_generation: u64,
    /// Notices for the UI, oldest first.
    pub messages: Vec<Notice>,
}

/// Headless application (ADR-0015). Used from one thread only.
pub struct App {
    platform: Arc<Platform>,
    waker: Waker,
    state: AppState,
    tx: Sender<Internal>,
    rx: Receiver<Internal>,
    running: Option<Running>,
    /// Directory whose expand-all was refused until the user confirms.
    pending_expand_all: Option<NodeId>,
    /// Layouts keyed by snapshot generation, view root, bounds, metric and
    /// level of detail (ADR-0015).
    map_cache: LayoutCache<NodeId, MapKey>,
    /// Increments when a new snapshot is installed, so cached layouts of the
    /// previous one are never reused.
    map_epoch: u64,
    /// Extension to category mapping (MAP-008); settings override it (T4.5).
    categories: CategoryTable,
    /// Package (bundle) extensions (MAC-004); settings override them.
    packages: PackageTable,
    /// Where settings are loaded from and saved to (CFG-001).
    settings_path: Option<PathBuf>,
    /// Generation of the last details request; older results are dropped.
    details_generation: u64,
    /// Generation of the last filesystem-statistics request.
    fs_generation: u64,
    /// Configuration of the last full scan; partial rescans reuse every field
    /// except `root` (CLEAN-050).
    scan_config: Option<ScanConfig>,
    /// Free space captured before the last cleanup, consumed by the refresh.
    space_before: Vec<SpaceBefore>,
    /// Partial rescan after a cleanup; at most one at a time (CLEAN-050).
    refresh: Option<Refresh>,
    /// Generation of the last partial rescan; older results are dropped.
    refresh_generation: u64,
}

/// Cache tag of the treemap layout: snapshot identity and area metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MapKey {
    snapshot: u64,
    metric: Metric,
}

/// One filesystem whose free space was read before a cleanup (CLEAN-050).
struct SpaceBefore {
    info: FsInfo,
    /// Existing path on the filesystem, used for both reads.
    path: PathBuf,
    space: FsSpace,
}

/// A partial rescan running on a background thread (CLEAN-050).
struct Refresh {
    generation: u64,
    cancel: CancelToken,
    handle: JoinHandle<()>,
}

/// One parent directory to rescan after cleanup.
struct RefreshJob {
    /// Path of the parent relative to the scan root; the replacement target.
    path: NodePath,
    /// Full scan configuration with `root` set to the parent.
    config: ScanConfig,
}

/// Result of a partial rescan after cleanup (CLEAN-050).
enum RefreshOutcome {
    /// Every affected parent was rescanned; the replacement trees are rooted
    /// at their parent paths. `observed` is `None` if no filesystem could be
    /// re-read.
    Completed {
        replacements: Vec<(NodePath, Snapshot)>,
        observed: Option<ObservedSpace>,
    },
    Cancelled,
    Failed(String),
}

struct Running {
    cancel: CancelToken,
    handle: JoinHandle<()>,
    restart: bool,
}

enum Internal {
    Event(ScanEvent),
    Finished(Box<ScanOutcome>),
    Details {
        generation: u64,
        node: NodeId,
        result: Box<io::Result<Details>>,
    },
    FsStats {
        generation: u64,
        result: io::Result<FsSpace>,
    },
    Refresh {
        generation: u64,
        outcome: Box<RefreshOutcome>,
    },
}

impl App {
    /// Creates an app with no scan and no snapshot.
    ///
    /// Settings are loaded from the platform configuration directory, if one
    /// is available; a missing file leaves the defaults (CFG-001).
    #[must_use]
    pub fn new(mut platform: Platform, waker: Waker) -> Self {
        let settings_path = platform
            .config
            .config_dir()
            .map(|dir| settings::path_in(&dir));
        let mut state = AppState::default();
        let mut categories = CategoryTable::new();
        let mut packages = PackageTable::new();
        if let Some(path) = &settings_path {
            match Settings::load(path) {
                Ok(loaded) => {
                    let unknown = loaded.unknown_keys();
                    state.map.metric = loaded.metric;
                    state.map.colour = loaded.colour;
                    state.theme = loaded.theme;
                    for (extension, category) in &loaded.categories {
                        let _ = categories.set_extension(extension, *category);
                    }
                    for (extension, enabled) in &loaded.package_extensions {
                        let _ = packages.set_extension(extension, *enabled);
                    }
                    let dropped = loaded.invalid_managed_region_prefixes();
                    let dropped_detail = (!dropped.is_empty()).then(|| {
                        dropped
                            .iter()
                            .map(|prefix| {
                                if prefix.as_os_str().is_empty() {
                                    "empty prefix".to_owned()
                                } else {
                                    format!("not absolute: {}", prefix.display())
                                }
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                    });
                    platform
                        .managed_regions
                        .extend(loaded.user_managed_regions());
                    state.settings = loaded;
                    if !unknown.is_empty() {
                        state.messages.push(Notice {
                            msg: text::Msg::SettingsUnknownKeys,
                            detail: Some(unknown.join(", ")),
                        });
                    }
                    if let Some(detail) = dropped_detail {
                        state.messages.push(Notice {
                            msg: text::Msg::ManagedRegionsDropped,
                            detail: Some(detail),
                        });
                    }
                }
                Err(error) => state.messages.push(Notice {
                    msg: text::Msg::SettingsLoadFailed,
                    detail: Some(error.to_string()),
                }),
            }
        }
        let (tx, rx) = mpsc::channel();
        Self {
            platform: Arc::new(platform),
            waker,
            state,
            tx,
            rx,
            running: None,
            pending_expand_all: None,
            map_cache: LayoutCache::default(),
            map_epoch: 0,
            categories,
            packages,
            settings_path,
            details_generation: 0,
            fs_generation: 0,
            scan_config: None,
            space_before: Vec::new(),
            refresh: None,
            refresh_generation: 0,
        }
    }

    /// Path of the settings file, if the platform has a configuration
    /// directory (CFG-001).
    #[must_use]
    pub fn settings_path(&self) -> Option<&Path> {
        self.settings_path.as_deref()
    }

    /// The effective managed regions in matching order (CLEAN-043, ADR-0011).
    ///
    /// The platform's built-in regions come first, followed by the valid user
    /// regions from the settings. The first match wins, so a user region can
    /// neither shadow nor narrow a built-in one.
    #[must_use]
    pub fn managed_regions(&self) -> &ManagedRegions {
        &self.platform.managed_regions
    }

    /// The current state.
    #[must_use]
    pub const fn state(&self) -> &AppState {
        &self.state
    }

    /// Whether [`Command::Back`] can move the view root.
    #[must_use]
    pub const fn can_go_back(&self) -> bool {
        self.state.history.can_go_back()
    }

    /// Whether [`Command::Forward`] can move the view root.
    #[must_use]
    pub const fn can_go_forward(&self) -> bool {
        self.state.history.can_go_forward()
    }

    /// The path from the scan root to the view root, with display labels.
    #[must_use]
    pub fn breadcrumbs(&self) -> Vec<(NodeId, String)> {
        let Some(snapshot) = &self.state.snapshot else {
            return Vec::new();
        };
        let Some(view_root) = self.state.view_root else {
            return Vec::new();
        };
        let mut chain = Vec::new();
        let mut current = Some(view_root);
        while let Some(id) = current {
            chain.push(id);
            current = snapshot.parent(id);
        }
        chain.reverse();
        chain
            .into_iter()
            .map(|id| {
                let label = if id == snapshot.root() {
                    snapshot.root_path().display().to_string()
                } else {
                    snapshot
                        .name(id)
                        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
                };
                (id, label)
            })
            .collect()
    }

    /// Treemap layout for `bounds`, cached until the snapshot, view root,
    /// bounds, metric or level of detail change (ADR-0015, PERF-004).
    ///
    /// Returns `None` before the first snapshot.
    #[must_use]
    pub fn map_layout(&mut self, bounds: Rect) -> Option<Arc<Layout<NodeId>>> {
        let snapshot = self.state.snapshot.clone()?;
        let root = self.state.view_root.unwrap_or_else(|| snapshot.root());
        let settings = self.state.map;
        let tree = SnapshotTree::new(&snapshot, settings.metric);
        let key = MapKey {
            snapshot: self.map_epoch,
            metric: settings.metric,
        };
        Some(
            self.map_cache
                .get_or_layout(&tree, root, bounds, key, &settings.lod),
        )
    }

    /// Fill and overlay of one treemap cell (MAP-002, MAP-008).
    ///
    /// Selection and incompleteness are overlays: they never change the
    /// layout.
    #[must_use]
    pub fn cell_style(&self, cell: &Cell<NodeId>) -> CellStyle {
        let Some(snapshot) = self.state.snapshot.as_deref() else {
            return CellStyle {
                fill: map::OTHER_CELL_COLOUR,
                overlay: Overlay::None,
            };
        };
        CellStyle {
            fill: map::fill(self.state.map.colour, &self.categories, snapshot, cell),
            overlay: map::overlay(snapshot, self.state.selection.ids(), cell),
        }
    }

    /// Extension table of the Type colour scheme (MAP-008).
    #[must_use]
    pub const fn categories(&self) -> &CategoryTable {
        &self.categories
    }

    /// Overrides the category of one extension and records it in the
    /// persistent settings (MAP-008, CFG-001).
    ///
    /// Returns `false` if `extension` is empty, not ASCII or longer than the
    /// table accepts; the built-in mapping is then unchanged.
    pub fn set_category(&mut self, extension: &str, category: Category) -> bool {
        let extension = extension.trim_start_matches('.');
        if !self.categories.set_extension(extension, category) {
            return false;
        }
        self.state
            .settings
            .categories
            .insert(extension.to_ascii_lowercase(), category);
        true
    }

    /// Whether `id` is a bundle directory per the package table (MAC-004).
    #[must_use]
    pub fn is_package(&self, id: NodeId) -> bool {
        let Some(snapshot) = &self.state.snapshot else {
            return false;
        };
        snapshot
            .node(id)
            .is_some_and(|node| node.kind() == NodeKind::Dir)
            && snapshot
                .name(id)
                .is_some_and(|name| self.packages.is_package(name))
    }

    /// Adds or removes a package extension and records the override in the
    /// settings (MAC-004, CFG-001).
    ///
    /// Returns `false` if `extension` is not a valid extension; the table is
    /// then unchanged.
    pub fn set_package_extension(&mut self, extension: &str, enabled: bool) -> bool {
        let Some(extension) = self.packages.set_extension(extension, enabled) else {
            return false;
        };
        self.state
            .settings
            .package_extensions
            .insert(extension, enabled);
        true
    }

    /// Applies one command.
    pub fn handle(&mut self, command: Command) {
        match command {
            Command::ChooseRoot(root) => self.state.root = Some(root),
            Command::StartScan => self.start_scan(),
            Command::CancelScan => {
                if let Some(running) = &mut self.running {
                    running.cancel.cancel();
                    running.restart = false;
                }
                if let Some(refresh) = &self.refresh {
                    refresh.cancel.cancel();
                }
            }
            Command::Select(path, mode) => self.select_path(path, mode),
            Command::SelectId(id, mode) => self.select_id(id, mode),
            Command::ZoomTo(id) => self.zoom_to(id),
            Command::ZoomOut => self.zoom_out(),
            Command::Back => self.go_back(),
            Command::Forward => self.go_forward(),
            Command::SetFocus(pane) => self.state.focus = pane,
            Command::MoveSelection(direction) => self.move_selection(direction),
            Command::Expand(id) => {
                if let Some(snapshot) = self.state.snapshot.clone() {
                    self.state.tree.expand(&snapshot, id);
                }
            }
            Command::Collapse(id) => {
                self.state.tree.collapse(id);
            }
            Command::ExpandAll(id) => self.expand_all(id),
            Command::SortBy(column, order) => self.sort_by(column, order),
            Command::SetMetric(metric) => {
                self.state.map.metric = metric;
                self.state.settings.metric = metric;
            }
            Command::SetColourScheme(colour) => {
                self.state.map.colour = colour;
                self.state.settings.colour = colour;
            }
            Command::SetTheme(theme) => {
                self.state.theme = theme;
                self.state.settings.theme = theme;
            }
            Command::SetSearch(text) => {
                self.state.search.text = text;
                self.refresh_matches();
            }
            Command::SetMinSize(min_size) => {
                self.state.filter.min_size = min_size;
                self.refresh_matches();
            }
            Command::RequestDetails(id) => self.request_details(id),
            Command::RevealInFileManager(id) => self.reveal(id),
            Command::SaveSettings => self.save_settings(),
            Command::RefreshAfterCleanup(paths) => self.start_refresh(&paths),
        }
    }

    /// Applies background results without blocking; call once per frame.
    pub fn poll(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(Internal::Event(event)) => self.apply_event(&event),
                Ok(Internal::Finished(outcome)) => {
                    let restart = self.running.take().is_some_and(|running| {
                        let _ = running.handle.join();
                        running.restart
                    });
                    self.apply_outcome(*outcome);
                    if restart {
                        self.start_scan();
                    }
                }
                Ok(Internal::Details {
                    generation,
                    node,
                    result,
                }) => self.apply_details(generation, node, *result),
                Ok(Internal::FsStats { generation, result }) => {
                    self.apply_fs_stats(generation, result);
                }
                Ok(Internal::Refresh {
                    generation,
                    outcome,
                }) => {
                    // A superseded rescan can still deliver its (stale) result
                    // after its cancellation was awaited; never join the live
                    // handle of a newer rescan on its behalf.
                    if generation != self.refresh_generation {
                        continue;
                    }
                    if let Some(refresh) = self.refresh.take() {
                        if refresh.generation == generation {
                            let _ = refresh.handle.join();
                        } else {
                            self.refresh = Some(refresh);
                        }
                    }
                    self.apply_refresh(generation, *outcome);
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
    }

    fn start_scan(&mut self) {
        if let Some(running) = &mut self.running {
            running.cancel.cancel();
            running.restart = true;
            return;
        }
        if let Some(refresh) = self.refresh.take() {
            // A full scan supersedes a partial rescan; its result would be
            // based on an older snapshot.
            refresh.cancel.cancel();
            let _ = refresh.handle.join();
            self.refresh_generation = self.refresh_generation.wrapping_add(1);
        }
        let Some(root) = self.state.root.clone() else {
            self.push_notice(text::Msg::NoRootChosen, None);
            return;
        };
        let config = ScanConfig::new(root);
        self.scan_config = Some(config.clone());
        self.state.observed_space = None;
        self.space_before.clear();
        tracing::debug!(root = ?config.root, "starting scan");
        let cancel = CancelToken::new();
        let thread_cancel = cancel.clone();
        let platform = Arc::clone(&self.platform);
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name("disk-scan".into())
            .spawn(move || {
                let on_event = |event: ScanEvent| {
                    let _ = tx.send(Internal::Event(event));
                    waker();
                };
                let outcome = platform.scan.scan(&config, &thread_cancel, &on_event);
                let label = match &outcome {
                    ScanOutcome::Completed(_) => "completed",
                    ScanOutcome::Cancelled => "cancelled",
                    ScanOutcome::Failed(_) => "failed",
                };
                tracing::debug!(result = label, "scan finished");
                let _ = tx.send(Internal::Finished(Box::new(outcome)));
                waker();
            });
        match spawned {
            Ok(handle) => {
                self.running = Some(Running {
                    cancel,
                    handle,
                    restart: false,
                });
                self.state.scan = ScanStatus::Running { progress: None };
            }
            Err(error) => {
                let detail = error.to_string();
                self.state.scan = ScanStatus::Failed(detail.clone());
                self.push_notice(text::Msg::ScanFailed, Some(detail));
            }
        }
    }

    fn start_refresh(&mut self, paths: &[NodePath]) {
        if self.running.is_some() {
            return;
        }
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        if let Some(refresh) = self.refresh.take() {
            // A newer refresh supersedes the running one.
            refresh.cancel.cancel();
            let _ = refresh.handle.join();
        }
        let jobs = self.refresh_jobs(&snapshot, paths);
        let before = std::mem::take(&mut self.space_before);
        self.refresh_generation = self.refresh_generation.wrapping_add(1);
        let generation = self.refresh_generation;
        let cancel = CancelToken::new();
        let thread_cancel = cancel.clone();
        let platform = Arc::clone(&self.platform);
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        tracing::debug!(parents = jobs.len(), "starting partial rescan");
        let spawned = std::thread::Builder::new()
            .name("disk-refresh".into())
            .spawn(move || {
                let outcome = run_refresh(&platform, &jobs, before, &thread_cancel);
                let label = match &outcome {
                    RefreshOutcome::Completed { .. } => "completed",
                    RefreshOutcome::Cancelled => "cancelled",
                    RefreshOutcome::Failed(_) => "failed",
                };
                tracing::debug!(result = label, "partial rescan finished");
                let _ = tx.send(Internal::Refresh {
                    generation,
                    outcome: Box::new(outcome),
                });
                waker();
            });
        match spawned {
            Ok(handle) => {
                self.refresh = Some(Refresh {
                    generation,
                    cancel,
                    handle,
                });
            }
            Err(error) => {
                self.push_notice(text::Msg::RefreshFailed, Some(error.to_string()));
            }
        }
    }

    /// Distinct immediate parents of `paths` to rescan, with the full scan
    /// configuration restricted to each parent (CLEAN-050).
    fn refresh_jobs(&self, snapshot: &Snapshot, paths: &[NodePath]) -> Vec<RefreshJob> {
        let Some(base) = &self.scan_config else {
            return Vec::new();
        };
        let mut jobs: Vec<(NodeId, RefreshJob)> = Vec::new();
        for path in paths {
            let Some(id) = snapshot.resolve(path) else {
                continue;
            };
            // Removing the root leaves nothing to re-scan below it, so a root
            // path rescans the root itself.
            let target = snapshot.parent(id).unwrap_or(id);
            if jobs
                .iter()
                .any(|(ancestor, _)| snapshot.is_ancestor(*ancestor, target))
            {
                continue;
            }
            jobs.retain(|(candidate, _)| !snapshot.is_ancestor(target, *candidate));
            let Some(target_path) = snapshot.node_path(target) else {
                continue;
            };
            let Some(target_root) = snapshot.path(target) else {
                continue;
            };
            if jobs.iter().any(|(_, job)| job.path == target_path) {
                continue;
            }
            let mut config = base.clone();
            config.root = target_root;
            jobs.push((
                target,
                RefreshJob {
                    path: target_path,
                    config,
                },
            ));
        }
        jobs.into_iter().map(|(_, job)| job).collect()
    }

    fn apply_refresh(&mut self, generation: u64, outcome: RefreshOutcome) {
        if generation != self.refresh_generation {
            return;
        }
        match outcome {
            RefreshOutcome::Completed {
                replacements,
                observed,
            } => {
                let Some(old) = self.state.snapshot.clone() else {
                    return;
                };
                let replacements = replacements
                    .into_iter()
                    .map(|(path, snapshot)| (path, Some(snapshot)))
                    .collect();
                let snapshot = Arc::new(old.with_subtrees_replaced(replacements));
                let dropped = self.state.selection.retain_resolved(&snapshot);
                let view_root = self
                    .state
                    .view_root
                    .and_then(|id| old.node_path(id))
                    .and_then(|path| nearest_resolved(&snapshot, &path))
                    .unwrap_or_else(|| snapshot.root());
                self.state.observed_space = observed;
                self.state.privacy_denials = privacy_denials(&snapshot);
                self.state.snapshot = Some(snapshot.clone());
                self.state.history.rebase(&snapshot);
                self.state.view_root = Some(view_root);
                self.state.layout_generation = self.state.layout_generation.saturating_add(1);
                self.map_epoch = self.map_epoch.saturating_add(1);
                self.state.tree.rebuild(&snapshot, view_root);
                self.state.details = DetailsState::default();
                self.details_generation = self.details_generation.wrapping_add(1);
                self.refresh_matches();
                self.refresh_fs_stats();
                if dropped > 0 {
                    self.push_notice(text::Msg::SelectionDropped, Some(dropped.to_string()));
                }
            }
            RefreshOutcome::Cancelled => {
                self.push_notice(text::Msg::RefreshCancelled, None);
            }
            RefreshOutcome::Failed(error) => {
                self.push_notice(text::Msg::RefreshFailed, Some(error));
            }
        }
    }

    /// Reads the free space of every filesystem holding one of `paths`
    /// (CLEAN-050). Call before running a cleanup so the refresh can report
    /// the observed change (METR-020).
    pub fn capture_space_before(&mut self, paths: &[NodePath]) {
        self.space_before.clear();
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        for path in paths {
            let Some(id) = snapshot.resolve(path) else {
                continue;
            };
            let Some(info) = snapshot.filesystem(id).cloned() else {
                continue;
            };
            if self
                .space_before
                .iter()
                .any(|before| before.info.token == info.token)
            {
                continue;
            }
            // The mount point stays valid after the cleanup removes `path`.
            let path = info.mount_point.clone();
            match self.platform.fs_stats.space(&path) {
                Ok(space) => self.space_before.push(SpaceBefore { info, path, space }),
                Err(error) => {
                    tracing::debug!(?error, ?path, "could not read free space before cleanup");
                }
            }
        }
    }

    fn apply_event(&mut self, event: &ScanEvent) {
        match event {
            ScanEvent::Progress(progress) => {
                if matches!(self.state.scan, ScanStatus::Running { .. }) {
                    self.state.scan = ScanStatus::Running {
                        progress: Some(progress.clone()),
                    };
                }
            }
            ScanEvent::Warning(warning) => tracing::debug!(?warning, "scan warning"),
            ScanEvent::Started | ScanEvent::Completed(_) => {}
        }
    }

    fn apply_outcome(&mut self, outcome: ScanOutcome) {
        match outcome {
            ScanOutcome::Completed(snapshot) => {
                let dropped = self.state.selection.retain_resolved(&snapshot);
                let root = snapshot.root();
                self.state.tree.reset();
                self.state.privacy_denials = privacy_denials(&snapshot);
                self.state.snapshot = Some(Arc::new(snapshot));
                self.state.view_root = Some(root);
                self.state.layout_generation = self.state.layout_generation.saturating_add(1);
                self.map_epoch = self.map_epoch.saturating_add(1);
                self.state.history.reset(NodePath::new());
                self.state.scan = ScanStatus::Idle;
                if let Some(snapshot) = self.state.snapshot.clone() {
                    self.state.tree.rebuild(&snapshot, root);
                }
                self.state.details = DetailsState::default();
                self.details_generation = self.details_generation.wrapping_add(1);
                self.state.fs = FsState::default();
                self.fs_generation = self.fs_generation.wrapping_add(1);
                self.refresh_matches();
                self.refresh_fs_stats();
                self.push_notice(text::Msg::ScanComplete, None);
                if dropped > 0 {
                    self.push_notice(text::Msg::SelectionDropped, Some(dropped.to_string()));
                }
            }
            ScanOutcome::Cancelled => {
                self.state.scan = ScanStatus::Idle;
                self.push_notice(text::Msg::ScanCancelled, None);
            }
            ScanOutcome::Failed(error) => {
                let detail = error.to_string();
                self.state.scan = ScanStatus::Failed(detail.clone());
                self.push_notice(text::Msg::ScanFailed, Some(detail));
            }
        }
    }

    fn select_path(&mut self, path: NodePath, mode: SelectMode) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        let Some(id) = snapshot.resolve(&path) else {
            return;
        };
        self.apply_selection(&snapshot, path, id, mode);
    }

    fn select_id(&mut self, id: NodeId, mode: SelectMode) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        let Some(path) = snapshot.node_path(id) else {
            return;
        };
        self.apply_selection(&snapshot, path, id, mode);
    }

    fn apply_selection(
        &mut self,
        snapshot: &Snapshot,
        path: NodePath,
        id: NodeId,
        mode: SelectMode,
    ) {
        match mode {
            SelectMode::Replace => self.state.selection.replace(path, id),
            SelectMode::Toggle => self.state.selection.toggle(path, id),
            SelectMode::Extend => {
                if self.state.focus == Pane::Tree {
                    self.extend_tree(snapshot, path, id);
                } else {
                    self.state.selection.add(path, id);
                }
            }
        }
        self.refresh_fs_stats();
    }

    fn extend_tree(&mut self, snapshot: &Snapshot, path: NodePath, id: NodeId) {
        let anchor = self.state.selection.primary();
        self.state.selection.add(path, id);
        let Some(anchor) = anchor else {
            return;
        };
        let Some(view_root) = self.state.view_root else {
            return;
        };
        let lower = view_root.index();
        let upper = lower + snapshot.subtree(view_root).len();
        let start = anchor.index().min(id.index());
        let end = anchor.index().max(id.index());
        for (node, _) in snapshot.nodes() {
            let index = node.index();
            if index < start || index > end || index < lower || index >= upper {
                continue;
            }
            if let Some(path) = snapshot.node_path(node) {
                self.state.selection.add(path, node);
            }
        }
    }

    fn zoom_to(&mut self, id: NodeId) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        if snapshot.node(id).map(|node| node.kind()) != Some(NodeKind::Dir) {
            return;
        }
        if self.state.view_root == Some(id) {
            return;
        }
        let Some(path) = snapshot.node_path(id) else {
            return;
        };
        self.set_view_root(id);
        self.state.history.push(path);
    }

    fn zoom_out(&mut self) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        let Some(view_root) = self.state.view_root else {
            return;
        };
        let Some(parent) = snapshot.parent(view_root) else {
            return;
        };
        let Some(path) = snapshot.node_path(parent) else {
            return;
        };
        self.set_view_root(parent);
        self.state.history.push(path);
    }

    fn go_back(&mut self) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        let Some(path) = self.state.history.peek_back().cloned() else {
            return;
        };
        let Some(id) = snapshot.resolve(&path) else {
            return;
        };
        self.state.history.back();
        self.set_view_root(id);
    }

    fn go_forward(&mut self) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        let Some(path) = self.state.history.peek_forward().cloned() else {
            return;
        };
        let Some(id) = snapshot.resolve(&path) else {
            return;
        };
        self.state.history.forward();
        self.set_view_root(id);
    }

    fn set_view_root(&mut self, id: NodeId) {
        if self.state.view_root == Some(id) {
            return;
        }
        self.state.view_root = Some(id);
        self.state.layout_generation = self.state.layout_generation.saturating_add(1);
        if let Some(snapshot) = self.state.snapshot.clone() {
            self.state.tree.rebuild(&snapshot, id);
        }
    }

    fn expand_all(&mut self, id: NodeId) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        let view_root = self.state.view_root.unwrap_or_else(|| snapshot.root());
        let limit = if self.pending_expand_all == Some(id) {
            usize::MAX
        } else {
            tree::EXPAND_ALL_LIMIT
        };
        match self.state.tree.expand_all(&snapshot, view_root, id, limit) {
            ExpandAll::Expanded => self.pending_expand_all = None,
            ExpandAll::TooLarge { rows } => {
                self.pending_expand_all = Some(id);
                self.push_notice(text::Msg::ExpandAllConfirm, Some(rows.to_string()));
            }
        }
    }

    fn sort_by(&mut self, column: Column, order: Order) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        let view_root = self.state.view_root.unwrap_or_else(|| snapshot.root());
        self.state
            .tree
            .set_sort(&snapshot, view_root, column, order);
    }

    /// Recomputes the match set for the current text and filter.
    ///
    /// Runs the query over the whole snapshot and stores the result; it never
    /// mutates the snapshot (FIND-003).
    fn refresh_matches(&mut self) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            self.state.search.matches = None;
            return;
        };
        let query = Query {
            name_substring: (!self.state.search.text.is_empty())
                .then(|| self.state.search.text.clone()),
            min_size: self.state.filter.min_size,
            case_sensitive: false,
        };
        self.state.search.matches = if query.name_substring.is_none() && query.min_size.is_none() {
            None
        } else {
            Some(find::matches(&snapshot, &query))
        };
    }

    /// Starts a background read of the details of `id` (INFO-002).
    fn request_details(&mut self, id: NodeId) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        let Some(path) = snapshot.path(id) else {
            return;
        };
        self.details_generation = self.details_generation.wrapping_add(1);
        let generation = self.details_generation;
        self.state.details = DetailsState {
            node: Some(id),
            loading: true,
            ..DetailsState::default()
        };
        let platform = Arc::clone(&self.platform);
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name("disk-details".into())
            .spawn(move || {
                let result = platform.metadata.details(&path);
                let _ = tx.send(Internal::Details {
                    generation,
                    node: id,
                    result: Box::new(result),
                });
                waker();
            });
        if let Err(error) = spawned {
            self.state.details.loading = false;
            self.state.details.error = Some(error.to_string());
        }
    }

    fn reveal(&mut self, id: NodeId) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        let Some(path) = snapshot.path(id) else {
            return;
        };
        let Some(opener) = &self.platform.opener else {
            self.push_notice(text::Msg::RevealUnavailable, None);
            return;
        };
        if let Err(error) = opener.reveal(&path) {
            self.push_notice(text::Msg::RevealFailed, Some(error.to_string()));
        }
    }

    fn apply_details(&mut self, generation: u64, node: NodeId, result: io::Result<Details>) {
        if generation != self.details_generation || self.state.details.node != Some(node) {
            return;
        }
        self.state.details.loading = false;
        match result {
            Ok(details) => {
                self.state.details.stale = self
                    .state
                    .snapshot
                    .as_deref()
                    .is_none_or(|snapshot| is_stale(snapshot, node, &details));
                self.state.details.details = Some(details);
                self.state.details.error = None;
            }
            Err(error) => {
                self.state.details.details = None;
                self.state.details.stale = error.kind() == io::ErrorKind::NotFound;
                self.state.details.error = Some(error.to_string());
            }
        }
    }

    /// Reads filesystem statistics for the filesystem of the primary
    /// selection (FS-001).
    ///
    /// Statistics are cached per filesystem: selecting another object on the
    /// same filesystem only updates [`FsState::node`].
    fn refresh_fs_stats(&mut self) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            self.fs_generation = self.fs_generation.wrapping_add(1);
            self.state.fs = FsState::default();
            return;
        };
        let Some(id) = self.state.selection.primary() else {
            self.fs_generation = self.fs_generation.wrapping_add(1);
            self.state.fs = FsState::default();
            return;
        };
        let Some(info) = snapshot.filesystem(id).cloned() else {
            self.fs_generation = self.fs_generation.wrapping_add(1);
            self.state.fs = FsState {
                node: Some(id),
                ..FsState::default()
            };
            return;
        };
        if self
            .state
            .fs
            .info
            .as_ref()
            .is_some_and(|current| current.token == info.token)
        {
            self.state.fs.node = Some(id);
            return;
        }
        let Some(path) = snapshot.path(id) else {
            return;
        };
        self.fs_generation = self.fs_generation.wrapping_add(1);
        let generation = self.fs_generation;
        self.state.fs = FsState {
            node: Some(id),
            info: Some(info),
            loading: true,
            ..FsState::default()
        };
        let platform = Arc::clone(&self.platform);
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name("disk-fs-stats".into())
            .spawn(move || {
                let result = platform.fs_stats.space(&path);
                let _ = tx.send(Internal::FsStats { generation, result });
                waker();
            });
        if let Err(error) = spawned {
            self.state.fs.loading = false;
            self.state.fs.error = Some(error.to_string());
        }
    }

    fn apply_fs_stats(&mut self, generation: u64, result: io::Result<FsSpace>) {
        if generation != self.fs_generation {
            return;
        }
        self.state.fs.loading = false;
        match result {
            Ok(space) => {
                self.state.fs.space = Some(space);
                self.state.fs.error = None;
            }
            Err(error) => {
                self.state.fs.space = None;
                self.state.fs.error = Some(error.to_string());
            }
        }
    }

    /// Writes the current settings to the platform configuration directory
    /// (CFG-001). Unknown keys of a newer version are not written back.
    fn save_settings(&mut self) {
        let Some(path) = self.settings_path.clone() else {
            self.push_notice(
                text::Msg::SettingsSaveFailed,
                Some("no configuration directory".to_owned()),
            );
            return;
        };
        let mut settings = self.state.settings.clone();
        settings.unknown.clear();
        match settings.save(&path) {
            Ok(()) => {
                self.state.settings.unknown.clear();
                self.push_notice(text::Msg::SettingsSaved, None);
            }
            Err(error) => {
                self.push_notice(text::Msg::SettingsSaveFailed, Some(error.to_string()));
            }
        }
    }

    fn move_selection(&mut self, direction: Direction) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        let view_root = self.state.view_root.unwrap_or_else(|| snapshot.root());
        let next = match self.state.focus {
            Pane::Tree => self.tree_target(&snapshot, view_root, direction),
            Pane::Map => {
                let current = self.state.selection.primary().unwrap_or(view_root);
                map_neighbor(&snapshot, view_root, current, direction)
            }
        };
        if let Some(next) = next {
            self.select_id(next, SelectMode::Replace);
        }
    }

    /// Target of a movement in the tree view; may expand or collapse a row.
    fn tree_target(
        &mut self,
        snapshot: &Snapshot,
        view_root: NodeId,
        direction: Direction,
    ) -> Option<NodeId> {
        let current = self.state.selection.primary().unwrap_or(view_root);
        let Some(index) = self.state.tree.row_of(current) else {
            // The selection is hidden by a collapsed ancestor: move to the
            // nearest visible one.
            let mut node = current;
            while self.state.tree.row_of(node).is_none() {
                node = snapshot.parent(node)?;
            }
            return Some(node);
        };
        let depth = self.state.tree.rows().get(index).map_or(0, |row| row.depth);
        match direction {
            Direction::Up => index
                .checked_sub(1)
                .and_then(|i| self.state.tree.rows().get(i))
                .map(|row| row.id),
            Direction::Down => self.state.tree.rows().get(index + 1).map(|row| row.id),
            Direction::Left => {
                if self.state.tree.is_expanded(current) {
                    self.state.tree.collapse(current);
                    Some(current)
                } else if current == view_root {
                    None
                } else {
                    snapshot.parent(current)
                }
            }
            Direction::Right => {
                if self.state.tree.is_expanded(current) {
                    self.state
                        .tree
                        .rows()
                        .get(index + 1)
                        .filter(|row| row.depth > depth)
                        .map(|row| row.id)
                } else if snapshot.children(current).next().is_some() {
                    self.state.tree.expand(snapshot, current);
                    Some(current)
                } else {
                    None
                }
            }
        }
    }

    fn push_notice(&mut self, msg: text::Msg, detail: Option<String>) {
        const MAX_NOTICES: usize = 100;
        if self.state.messages.len() >= MAX_NOTICES {
            self.state.messages.remove(0);
        }
        self.state.messages.push(Notice { msg, detail });
    }
}

/// Rescans the affected parents and reads the after-space of every filesystem
/// captured before the cleanup (CLEAN-050).
fn run_refresh(
    platform: &Platform,
    jobs: &[RefreshJob],
    before: Vec<SpaceBefore>,
    cancel: &CancelToken,
) -> RefreshOutcome {
    let mut replacements = Vec::with_capacity(jobs.len());
    for job in jobs {
        if cancel.is_cancelled() {
            return RefreshOutcome::Cancelled;
        }
        match platform.scan.scan(&job.config, cancel, &|_| {}) {
            ScanOutcome::Completed(snapshot) => {
                replacements.push((job.path.clone(), snapshot));
            }
            ScanOutcome::Cancelled => return RefreshOutcome::Cancelled,
            ScanOutcome::Failed(error) => return RefreshOutcome::Failed(error.to_string()),
        }
    }
    if cancel.is_cancelled() {
        return RefreshOutcome::Cancelled;
    }
    RefreshOutcome::Completed {
        replacements,
        observed: observed_space(platform, before),
    }
}

/// Reads the after-space of each filesystem captured before the cleanup and
/// computes the deltas (CLEAN-050, METR-020).
fn observed_space(platform: &Platform, before: Vec<SpaceBefore>) -> Option<ObservedSpace> {
    let mut filesystems = Vec::with_capacity(before.len());
    for entry in before {
        match platform.fs_stats.space(&entry.path) {
            Ok(after) => {
                let free = signed_delta(after.free, entry.space.free);
                let available = signed_delta(after.available, entry.space.available);
                let used = signed_delta(after.used, entry.space.used);
                filesystems.push(FsSpaceChange {
                    info: entry.info,
                    before: entry.space,
                    after,
                    observed_free_change: free,
                    observed_available_change: available,
                    observed_used_change: used,
                });
            }
            Err(error) => {
                tracing::debug!(?error, path = ?entry.path, "could not read free space after cleanup");
            }
        }
    }
    (!filesystems.is_empty()).then_some(ObservedSpace { filesystems })
}

/// `after - before` with saturation at the `i64` bounds.
fn signed_delta(after: u64, before: u64) -> i64 {
    let delta = i128::from(after) - i128::from(before);
    i64::try_from(delta).unwrap_or(if delta < 0 { i64::MIN } else { i64::MAX })
}

/// Nearest ancestor-or-self of `path` that exists in `snapshot`.
fn nearest_resolved(snapshot: &Snapshot, path: &NodePath) -> Option<NodeId> {
    let components = path.as_os_strings();
    for len in (0..=components.len()).rev() {
        let candidate = NodePath::from_components(components[..len].to_vec());
        if let Some(id) = snapshot.resolve(&candidate) {
            return Some(id);
        }
    }
    None
}

/// Number of entries the scan skipped because a privacy mechanism denied
/// access (MAC-002).
fn privacy_denials(snapshot: &Snapshot) -> usize {
    snapshot
        .errors()
        .iter()
        .filter(|(_, error)| {
            matches!(
                error.kind,
                EntryErrorKind::PermissionDenied(Some(AccessHint::PrivacyProtection))
            )
        })
        .count()
}

/// Whether fresh `details` disagree with the snapshot record of `id`
/// (INFO-002, REL-003).
///
/// Directory totals include their subtree and hard-link secondaries carry no
/// bytes of their own, so their size is not comparable; kind, mtime and file
/// identity are. Unknown values on either side are not evidence of a change.
fn is_stale(snapshot: &Snapshot, id: NodeId, details: &Details) -> bool {
    let Some(node) = snapshot.node(id) else {
        return true;
    };
    if node.kind() != NodeKind::from(details.kind) {
        return true;
    }
    if node.kind() != NodeKind::Dir
        && node.error().is_none()
        && snapshot.hardlink_canonical(id).is_none()
        && details.apparent != node.apparent_total()
    {
        return true;
    }
    if let (Some(recorded), Some(fresh)) = (node.mtime(), details.mtime)
        && seconds_since_epoch(recorded) != seconds_since_epoch(fresh)
    {
        return true;
    }
    if let (Some(recorded), Some(fresh)) = (snapshot.file_id(id), details.file_id)
        && recorded != fresh
    {
        return true;
    }
    false
}

/// Whole seconds since the Unix epoch, as stored in a snapshot record.
///
/// The compact node record keeps mtime at second precision (ADR-0005), so a
/// fresh timestamp with nanoseconds must not look like a change.
fn seconds_since_epoch(time: std::time::SystemTime) -> Option<i64> {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_secs()).ok(),
        Err(error) => i64::try_from(error.duration().as_secs()).ok().map(|s| -s),
    }
}

fn map_neighbor(
    snapshot: &Snapshot,
    view_root: NodeId,
    current: NodeId,
    direction: Direction,
) -> Option<NodeId> {
    match direction {
        Direction::Up => {
            if current == view_root {
                None
            } else {
                snapshot.parent(current)
            }
        }
        Direction::Down => snapshot.children(current).next(),
        Direction::Left => sibling(snapshot, current, -1),
        Direction::Right => sibling(snapshot, current, 1),
    }
}

fn sibling(snapshot: &Snapshot, current: NodeId, offset: isize) -> Option<NodeId> {
    let parent = snapshot.parent(current)?;
    let siblings: Vec<NodeId> = snapshot.children(parent).collect();
    let index = siblings.iter().position(|&id| id == current)?;
    let target = index.checked_add_signed(offset)?;
    siblings.get(target).copied()
}
