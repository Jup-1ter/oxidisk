//! Headless application state and commands (architecture §7, ADR-0015).
//!
//! [`App`] owns the application state and is driven by [`Command`]s from the
//! GUI; [`App::poll`] applies background results without blocking. The GUI
//! crate contains rendering and input only (spec GUI-002).

pub mod map;
pub mod package;
pub mod scan_report;
pub mod settings;
pub mod text;
pub mod theme;
pub mod tree;

pub use disk_catalog::{
    Action, Catalog, CatalogError, Handoff, Matcher, PATH_PLACEHOLDER, PathGlob, Risk, Rule,
    RuleKind, RuleMatch,
};
pub use disk_cleanup::{
    Estimate, FailReason, MarkStamp, Marks, Method, Outcome, Plan, PlanItem, Refusal, Report,
    SkipReason, Warning,
};
pub use disk_core::age::{AgeEstimate, AgeHist, BUCKET_COUNT, BUCKET_LABELS};
pub use disk_core::find::HiddenFilter;
pub use disk_core::stats::{
    Explanation, ExtensionEntry, Extensions, Percentiles, SizeBin, SizeDistribution, Stats,
    UNACCOUNTED_EXPLANATIONS, Unaccounted,
};
pub use map::{
    Categories, Category, CategoryEntry, CategoryTable, CellStyle, ColourScheme,
    DEFAULT_OLDER_THAN, MAX_OLDER_THAN, MapSettings, Metric, Overlay, Rgb, SnapshotTree,
};
pub use package::PackageTable;
pub use scan_report::{ERROR_KINDS, ErrorGroup, ScanReport, Skipped};
pub use settings::{Settings, SettingsError, TreeColumns};
pub use theme::Theme;
pub use tree::{Column, ExpandAll, Order, Row, TreeModel};

use std::ffi::{OsStr, OsString};
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;
use std::time::SystemTime;

use disk_core::diff::{self, Diff, DiffError};
use disk_core::find::{self, MatchSet, Query};
use disk_core::managed::ManagedRegions;
use disk_core::ports::{
    AccessHint, ConfigDirs, Details, EntryErrorKind, ExpectedIdentity, FsSpace, FsStats,
    MetadataReader, MountClass, MountInfo, MountTable, Opener, RemoveError, RemoveErrorKind,
    Remover, TrashBackend,
};
use disk_core::snapshot::{FsInfo, NodeId, NodeKind, NodePath, Snapshot};
use disk_core::stats::{self, Largest};
use disk_scan::{CancelToken, MountPolicy, ScanConfig, ScanEvent, ScanOutcome, ScanProgress};
use disk_treemap::{Cell, Layout, LayoutCache, Rect};

/// A callback that asks the GUI to repaint.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Runs one confirmed hand-off command (PKG-002, ADR-0013 §4, CLEAN-033).
///
/// The runner receives an argv array and must never interpret it through a
/// shell. It is a `disk-app` concern, not a `disk-core` port, so tests can
/// inject a fake and never start a real process.
pub trait HandoffRunner: Send + Sync {
    /// Runs `argv` and captures its output.
    ///
    /// # Errors
    /// Returns the spawn error when the program cannot be started.
    fn run(&self, argv: &[OsString]) -> io::Result<HandoffOutput>;
}

/// Captured output of one hand-off process (PKG-002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffOutput {
    /// Bytes written to standard output.
    pub stdout: Vec<u8>,
    /// Bytes written to standard error.
    pub stderr: Vec<u8>,
    /// Exit code; `None` when the process ended without one (for example a
    /// signal).
    pub exit: Option<i32>,
}

impl HandoffOutput {
    /// Whether the process exited successfully.
    #[must_use]
    pub fn success(&self) -> bool {
        self.exit == Some(0)
    }
}

/// What happened when a confirmed hand-off was attempted (PKG-002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffOutcome {
    /// The process started and its output was captured.
    Ran(HandoffOutput),
    /// The process could not be started.
    SpawnFailed(String),
}

impl HandoffOutcome {
    /// Whether the command was started and exited with status zero.
    #[must_use]
    pub fn succeeded(&self) -> bool {
        match self {
            Self::Ran(output) => output.success(),
            Self::SpawnFailed(_) => false,
        }
    }

    /// Whether the run failed, either at spawn time or with a non-zero exit.
    #[must_use]
    pub fn failed(&self) -> bool {
        !self.succeeded()
    }
}

/// A catalog rule hand-off waiting for its second explicit confirmation
/// (PKG-002, ADR-0013 §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffConfirmation {
    /// Catalog rule identity the argv came from.
    pub rule: String,
    /// Package manager that owns the region, shown in the UI.
    pub owner: String,
    /// Matched path after the whole-argument substitution.
    pub path: PathBuf,
    /// Exact argv, derived by the app from the rule.
    pub argv: Vec<OsString>,
}

/// Result of one confirmed hand-off (PKG-002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffResult {
    /// Confirmation the run was started from.
    pub confirmation: HandoffConfirmation,
    /// Output or spawn failure.
    pub outcome: HandoffOutcome,
}

/// Pending confirmation, running command and last result of one hand-off
/// (PKG-002).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HandoffState {
    /// Confirmation waiting for the second explicit command; `None` otherwise.
    pub confirmation: Option<HandoffConfirmation>,
    /// Confirmation whose command is running on a background thread.
    pub running: Option<HandoffConfirmation>,
    /// Result of the last completed run.
    pub result: Option<HandoffResult>,
}

/// The production [`HandoffRunner`]: `std::process::Command`, no shell
/// (CLEAN-033).
struct SystemHandoff;

impl HandoffRunner for SystemHandoff {
    fn run(&self, argv: &[OsString]) -> io::Result<HandoffOutput> {
        let Some((program, arguments)) = argv.split_first() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the hand-off command is empty",
            ));
        };
        let output = std::process::Command::new(program)
            .args(arguments)
            .output()?;
        Ok(HandoffOutput {
            stdout: output.stdout,
            stderr: output.stderr,
            exit: output.status.code(),
        })
    }
}

/// Platform services injected into [`App`] (ADR-0015).
pub struct Platform {
    /// Scanner for this platform.
    pub scan: Box<dyn ScanBackend>,
    /// On-demand metadata for the Details panel (INFO-001, INFO-002).
    pub metadata: Box<dyn MetadataReader + Send + Sync>,
    /// Filesystem statistics for the selected object (FS-001).
    pub fs_stats: Box<dyn FsStats + Send + Sync>,
    /// Mount table for the mount-point menu (T12.7).
    pub mounts: Option<Box<dyn MountTable + Send + Sync>>,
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
    /// Move-to-Trash backend, if the platform has one (CLEAN-030).
    pub trash: Option<Arc<dyn TrashBackend + Send + Sync>>,
    /// Guarded permanent removal (ADR-0010).
    pub remover: Arc<dyn Remover + Send + Sync>,
    /// Confirmed catalog hand-off execution (PKG-002, CLEAN-033).
    pub handoff: Arc<dyn HandoffRunner>,
    /// Whether deletion is offered at all (PLAT-004).
    ///
    /// False keeps the cleanup UI and commands unreachable on platforms whose
    /// destructive path is suspended.
    pub cleanup_enabled: bool,
}

impl Platform {
    /// A platform with the scanner set and the other services unavailable.
    ///
    /// The composition root replaces them with
    /// [`with_metadata`](Self::with_metadata),
    /// [`with_fs_stats`](Self::with_fs_stats),
    /// [`with_mounts`](Self::with_mounts),
    /// [`with_opener`](Self::with_opener),
    /// [`with_config`](Self::with_config) and
    /// [`with_managed_regions`](Self::with_managed_regions).
    #[must_use]
    pub fn new(scan: Box<dyn ScanBackend>) -> Self {
        Self {
            scan,
            metadata: Box::new(UnavailableMetadata),
            fs_stats: Box::new(UnavailableFsStats),
            mounts: None,
            opener: None,
            config: Box::new(UnavailableConfig),
            managed_regions: ManagedRegions::new(),
            trash: None,
            remover: Arc::new(UnavailableRemover),
            handoff: Arc::new(SystemHandoff),
            cleanup_enabled: false,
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

    /// Replaces the mount table used by the mount-point menu (T12.7).
    #[must_use]
    pub fn with_mounts(mut self, mounts: Box<dyn MountTable + Send + Sync>) -> Self {
        self.mounts = Some(mounts);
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

    /// Replaces the Move-to-Trash backend (CLEAN-030).
    #[must_use]
    pub fn with_trash(mut self, trash: Arc<dyn TrashBackend + Send + Sync>) -> Self {
        self.trash = Some(trash);
        self
    }

    /// Replaces the guarded permanent remover (ADR-0010).
    #[must_use]
    pub fn with_remover(mut self, remover: Arc<dyn Remover + Send + Sync>) -> Self {
        self.remover = remover;
        self
    }

    /// Replaces the confirmed hand-off runner (PKG-002, CLEAN-033).
    ///
    /// Tests inject a fake so no real process is ever started.
    #[must_use]
    pub fn with_handoff(mut self, handoff: Arc<dyn HandoffRunner>) -> Self {
        self.handoff = handoff;
        self
    }

    /// Enables or disables deletion on this platform (PLAT-004).
    ///
    /// A disabled platform provides neither a trash backend nor a working
    /// remover, so no destructive code path is reachable.
    #[must_use]
    pub const fn with_cleanup_enabled(mut self, enabled: bool) -> Self {
        self.cleanup_enabled = enabled;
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

/// A remover for a platform where deletion is unavailable (PLAT-004).
struct UnavailableRemover;

impl Remover for UnavailableRemover {
    fn remove(
        &self,
        _allowed_root: &Path,
        _path: &Path,
        _expected: &ExpectedIdentity,
    ) -> Result<(), RemoveError> {
        Err(RemoveError {
            kind: RemoveErrorKind::Refused("deletion is not available on this platform"),
            path_relative: NodePath::new(),
            removed_entries: 0,
        })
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

/// Snapshot size from which a search runs in the background.
///
/// A search of fewer nodes finishes within a frame, so a thread would only add
/// latency and a flicker of the "searching" indicator.
pub const SEARCH_ASYNC_NODES: usize = 100_000;

/// Largest number of scan worker threads the interface offers.
pub const MAX_SCAN_WORKERS: usize = 64;

/// Scan settings beyond the mount policy: the interface's counterpart of the
/// CLI flags `--threads`, `--include-pseudo`, `--exclude` and `--exclude-path`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanOptions {
    /// Worker threads; `None` picks the default (ADR-0002).
    pub workers: Option<NonZeroUsize>,
    /// Enter pseudo filesystems the mount policy allows (SCAN-014).
    pub include_pseudo: bool,
    /// Patterns matched against entry names (SCAN-015).
    pub exclude_names: Vec<String>,
    /// Patterns matched against paths relative to the root (SCAN-015).
    pub exclude_paths: Vec<String>,
}

impl ScanOptions {
    /// Whether every option has its default value.
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Number of options that differ from the default; patterns count one each.
    #[must_use]
    pub fn changed(&self) -> usize {
        usize::from(self.workers.is_some())
            + usize::from(self.include_pseudo)
            + self.exclude_names.len()
            + self.exclude_paths.len()
    }

    /// Trims patterns, drops empty and repeated ones and caps the workers.
    #[must_use]
    pub fn normalised(mut self) -> Self {
        fn clean(patterns: &mut Vec<String>) {
            let mut seen = Vec::new();
            for pattern in patterns.drain(..) {
                let pattern = pattern.trim().to_owned();
                if !pattern.is_empty() && !seen.contains(&pattern) {
                    seen.push(pattern);
                }
            }
            *patterns = seen;
        }
        clean(&mut self.exclude_names);
        clean(&mut self.exclude_paths);
        self.workers = self
            .workers
            .map(|n| n.min(NonZeroUsize::new(MAX_SCAN_WORKERS).unwrap_or(NonZeroUsize::MIN)));
        self
    }

    /// `config` with these options applied.
    #[must_use]
    pub fn apply(&self, mut config: ScanConfig) -> ScanConfig {
        if let Some(workers) = self.workers {
            config.workers = workers;
        }
        config.include_pseudo = self.include_pseudo;
        for pattern in &self.exclude_names {
            config.exclusions.add_name_pattern(pattern);
        }
        for pattern in &self.exclude_paths {
            config.exclusions.add_path_pattern(pattern);
        }
        config
    }
}

/// Where a scan can start from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// Short name for display.
    pub label: String,
    /// Directory to scan.
    pub path: PathBuf,
    /// What kind of place it is.
    pub kind: PlaceKind,
}

/// Kind of a [`Place`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceKind {
    /// The user's home directory (SCAN-001's default).
    Home,
    /// A mounted filesystem.
    Filesystem {
        /// Filesystem type name.
        fs_type: String,
        /// Reached over a network.
        network: bool,
    },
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
    /// Expands the ancestors of `id`, selects it in the tree view and focuses
    /// that pane (TREE-002, MAP-006). Unknown nodes and nodes outside the
    /// current view root are ignored.
    RevealInTree(NodeId),
    /// Sorts the tree view by `column` in `order` (TREE-001).
    SortBy(Column, Order),
    /// Shows or hides a tree column (TREE-004). Hiding the last visible column
    /// is refused so the table always has one.
    SetColumnVisible {
        /// Column to show or hide.
        column: Column,
        /// Whether the column becomes visible.
        visible: bool,
    },
    /// Moves a tree column one place left or right (TREE-004). Hidden columns
    /// keep their slot so showing one restores its place.
    MoveColumn {
        /// Column to move.
        column: Column,
        /// Whether the column moves one place towards the first column.
        left: bool,
    },
    /// Sets the area metric of the treemap (MAP-001).
    SetMetric(Metric),
    /// Sets the [`Metric::OlderThan`] threshold (MAP-003): an index into the
    /// fixed age bucket bounds, clamped to the supported range.
    SetOlderThan(usize),
    /// Sets the colour scheme of the treemap; the layout stays cached (MAP-002).
    SetColourScheme(ColourScheme),
    /// Sets the light or dark theme (UX-001).
    SetTheme(Theme),
    /// Sets the search text and recomputes the matches (FIND-001, FIND-003).
    SetSearch(String),
    /// Selects which field the search text is matched against (FIND-001).
    SetSearchTarget(SearchTarget),
    /// Sets or clears the minimum-size filter (FIND-002).
    SetMinSize(Option<u64>),
    /// Sets or clears the maximum-size filter, inclusive (FIND-002).
    SetMaxSize(Option<u64>),
    /// Clears every toolbar filter, keeping the search text (FIND-002, T12.4).
    ClearFilters,
    /// Sets or clears the exact-extension filter; the leading dot is optional
    /// (FIND-002).
    SetExtensionFilter(Option<String>),
    /// Sets or clears the entry-kind filter (FIND-002). Files, directories and
    /// symlinks are the values of this one filter.
    SetKind(Option<NodeKind>),
    /// Sets or clears the inclusive lower modification-time bound; `None` is
    /// open (FIND-002). Raising it above an upper bound moves that bound up.
    SetMtimeAfter(Option<SystemTime>),
    /// Sets or clears the inclusive upper modification-time bound; `None` is
    /// open (FIND-002). Lowering it below a lower bound moves that bound down.
    SetMtimeBefore(Option<SystemTime>),
    /// Includes all, only hidden or only visible entries (FIND-002).
    SetHiddenFilter(HiddenFilter),
    /// Sets the mount-boundary policy for the next scan (SCAN-014).
    SetMountPolicy(MountPolicy),
    /// Sets the other scan options for the next scan: worker threads, pseudo
    /// filesystems and exclusions (SCAN-014, SCAN-015, SCAN-020).
    SetScanOptions(ScanOptions),
    /// Sets the number of entries of the largest files and directories lists
    /// (STAT-001); the value is clamped to
    /// [`settings::MIN_TOP_N`]..=[`settings::MAX_TOP_N`].
    SetTopN(usize),
    /// Sets the size distribution histogram bin width (STAT-003): `None` for
    /// log2 bins, `Some(width)` for fixed-width linear bins from zero. A width
    /// below [`settings::MIN_SIZE_BIN_WIDTH`] is clamped. The cached
    /// distribution is invalidated; the next
    /// [`Command::ComputeSizeDistribution`] uses the new width.
    SetSizeBinWidth(Option<u64>),
    /// Computes the size distribution of the current snapshot on a background
    /// thread (STAT-003). Without a snapshot the command is refused with a
    /// notice.
    ComputeSizeDistribution,
    /// Computes unaccounted space of the scan root on a background thread
    /// (FS-002). Without a snapshot, or when the root is not a filesystem
    /// mount point, the command is refused with a notice.
    ComputeUnaccounted,
    /// Reads fresh metadata for the Details panel (INFO-002).
    RequestDetails(NodeId),
    /// Shows the node in the platform file manager (MAC-007).
    RevealInFileManager(NodeId),
    /// Writes the settings file (CFG-001).
    SaveSettings,
    /// Writes the current snapshot to `path` as a `.oxscn` file (SAVE-001).
    ///
    /// The save runs on a background thread; a failed save leaves the state
    /// untouched and only reports a notice.
    SaveSnapshot(PathBuf),
    /// Loads `path` as a `.oxscn` file and installs it like a completed scan
    /// (SAVE-001).
    ///
    /// The load runs on a background thread. A failed load leaves the current
    /// state untouched and only reports a notice.
    LoadSnapshot(PathBuf),
    /// Compares the current snapshot with the `.oxscn` baseline at `path` and
    /// opens the comparison view (DIFF-001).
    ///
    /// The file is the old baseline; the current snapshot is the new side. The
    /// load and comparison run on the existing persist worker slot. Without a
    /// snapshot, while another persist runs, or while a scan, refresh or
    /// cleanup runs, the command is refused with a notice. A failed load or
    /// comparison leaves the snapshot, the view and any previous comparison
    /// untouched.
    CompareSnapshot(PathBuf),
    /// Closes the comparison view and drops the stored comparison (DIFF-001).
    ClearComparison,
    /// Writes the current snapshot to `path` as JSON (SAVE-002).
    ///
    /// The export runs on a background thread in the same slot as save and
    /// load. A failed export leaves the snapshot and the state untouched and
    /// only reports a notice.
    ExportSnapshotJson(PathBuf),
    /// Writes the current snapshot to `path` as CSV (SAVE-002).
    ///
    /// The export runs on a background thread in the same slot as save and
    /// load. A failed export leaves the snapshot and the state untouched and
    /// only reports a notice.
    ExportSnapshotCsv(PathBuf),
    /// Rescans only the parents of the paths a cleanup removed and updates the
    /// snapshot (CLEAN-050). Paths that no longer resolve are ignored; a
    /// cancellation or failure keeps the previous snapshot.
    RefreshAfterCleanup(Vec<NodePath>),
    /// Marks a path for deletion (CLEAN-010).
    ///
    /// The path is resolved against the current snapshot; unresolved paths and
    /// managed regions are refused with an explanation (CLEAN-043).
    Mark(NodePath),
    /// Marks every path in one step (CLEAN-010); refused paths are reported
    /// together and do not stop the others.
    MarkMany(Vec<NodePath>),
    /// Marks the whole selection, or unmarks it when every selected item is
    /// already marked (CLEAN-010).
    ToggleMarkSelection,
    /// Removes one mark (CLEAN-010).
    Unmark(NodePath),
    /// Removes the marks of every path in one step (CLEAN-010).
    UnmarkMany(Vec<NodePath>),
    /// Opens the Review screen for the current marks (CLEAN-002, CLEAN-011).
    OpenReview,
    /// Confirms and executes the Move-to-Trash plan (CLEAN-030).
    ConfirmTrash,
    /// Confirms permanent deletion; the first call lists the affected paths and
    /// the second one executes (CLEAN-032).
    ConfirmPermanent,
    /// Cancels the pending confirmation, stops a running cleanup, or closes the
    /// Review screen (CLEAN-011).
    CancelReview,
    /// Requests the hand-off of one catalog match (PKG-002).
    ///
    /// The args identify the catalog rule and the matched path; the app looks
    /// the rule up, rejects anything that is not [`Action::Handoff`] and
    /// derives the argv itself. The hand-off runs only after
    /// [`Command::ConfirmHandoff`].
    RequestHandoff {
        /// Catalog rule identity.
        rule: String,
        /// Path of the matched node below the scan root.
        path: NodePath,
    },
    /// Confirms and runs the pending catalog hand-off (PKG-002).
    ConfirmHandoff,
    /// Cancels the pending hand-off confirmation or dismisses its result
    /// (PKG-002).
    CancelHandoff,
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

/// A stored snapshot comparison (DIFF-001).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    /// `.oxscn` file the old baseline was loaded from.
    pub baseline: PathBuf,
    /// Difference between the baseline (old) and the current snapshot (new).
    pub diff: Diff,
}

/// Why a snapshot comparison could not be computed (DIFF-001).
#[derive(Debug, thiserror::Error)]
enum CompareError {
    /// The baseline file could not be read or decoded.
    #[error(transparent)]
    Load(#[from] disk_persist::PersistError),
    /// The two snapshots could not be matched.
    #[error(transparent)]
    Diff(#[from] DiffError),
}

/// Which field the search text is matched against (FIND-001).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SearchTarget {
    /// Names only (the M4 behaviour).
    #[default]
    Name,
    /// The absolute path of the entry, the scan root included.
    Path,
    /// The extension without the leading dot.
    Extension,
}

/// Active search and filters (FIND-002).
///
/// Unset fields do not constrain the result. Every set field is combined with
/// logical AND; [`Command::SetSearch`] and [`Command::SetSearchTarget`] set
/// the text condition, the remaining fields are filters from the toolbar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Minimum allocated size in bytes; `None` disables the filter.
    pub min_size: Option<u64>,
    /// Maximum allocated size in bytes, inclusive; `None` disables it.
    pub max_size: Option<u64>,
    /// Exact extension without the leading dot; `None` disables it.
    pub extension: Option<String>,
    /// Exact entry kind; `None` includes every kind.
    pub kind: Option<NodeKind>,
    /// Inclusive lower bound of the modification time; `None` = no bound.
    pub mtime_after: Option<SystemTime>,
    /// Inclusive upper bound of the modification time; `None` = no bound.
    pub mtime_before: Option<SystemTime>,
    /// Whether hidden entries are included.
    pub hidden: HiddenFilter,
}

impl Filter {
    /// Number of conditions that constrain the result.
    #[must_use]
    pub fn active_count(&self) -> usize {
        usize::from(self.min_size.is_some())
            + usize::from(self.max_size.is_some())
            + usize::from(self.extension.is_some())
            + usize::from(self.kind.is_some())
            + usize::from(self.mtime_after.is_some())
            + usize::from(self.mtime_before.is_some())
            + usize::from(self.hidden != HiddenFilter::Any)
    }
}

/// Search text and its current result (FIND-001, FIND-003).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchState {
    /// Search text as entered; empty disables the text condition.
    pub text: String,
    /// Field the text is matched against.
    pub target: SearchTarget,
    /// Matches of the current text and filters, or `None` when nothing is set.
    ///
    /// While [`Self::pending`] they still belong to the previous query.
    pub matches: Option<MatchSet>,
    /// A search of a large snapshot is running in the background and its result
    /// has not arrived yet (FIND-001).
    pub pending: bool,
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

/// On-demand unaccounted space of the scan root (FS-002).
///
/// The value is only computed for a scan whose root is a filesystem mount
/// point. It is cached until the snapshot is replaced; selection and view-root
/// changes leave it untouched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnaccountedState {
    /// Last completed value; `None` until computed, after a snapshot
    /// replacement and for a scan root that is not a mount point.
    pub value: Option<Unaccounted>,
    /// Whether a computation is in flight.
    pub loading: bool,
    /// Why the last computation failed, for display.
    pub error: Option<String>,
}

/// On-demand size distribution of the current snapshot (STAT-003).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SizeDistributionState {
    /// Last completed distribution; `None` until computed and after a snapshot
    /// replacement or bin-width change.
    pub distribution: Option<SizeDistribution>,
    /// Whether a computation is in flight.
    pub loading: bool,
    /// Why the last computation failed, for display.
    pub error: Option<String>,
}

impl SizeDistributionState {
    /// The completed distribution, if there is one.
    #[must_use]
    pub const fn distribution(&self) -> Option<&SizeDistribution> {
        self.distribution.as_ref()
    }
}

/// Cached age statistics of the current view root (STAT-004, METR-032/033).
///
/// The histogram is the additive [`AgeHist`] of the view root's subtree
/// ([`Snapshot::dir_age`]), not of the scan root. It is recomputed when a new
/// snapshot is installed or the view root changes; a selection change leaves it
/// untouched. Without a snapshot or a histogram for the view root, the
/// histogram, mean and median are unknown (`None`), never zero-valued data.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgeStats {
    /// View root the statistics describe; `None` without a snapshot.
    pub root: Option<NodeId>,
    /// The view root's additive age histogram; `None` when unavailable.
    pub histogram: Option<AgeHist>,
    /// Size-weighted mean age in whole seconds (METR-033); `None` without
    /// known allocated bytes.
    pub mean: Option<u64>,
    /// Approximate median age (METR-033); `None` without known allocated
    /// bytes. The unbounded last bucket is reported as a lower bound.
    pub median: Option<AgeEstimate>,
}

/// Progress of a running cleanup (CLEAN-002, REL-002).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReviewProgress {
    /// Items examined so far.
    pub completed: usize,
    /// Planned items, refused ones included.
    pub total: usize,
}

/// The Review screen and its execution state (CLEAN-002, CLEAN-011, CLEAN-032).
///
/// The plans are built from the marks when the screen opens. Every plan item
/// keeps its per-item estimate, warnings and refusal; the GUI shows both
/// methods and lets the user unmark one item or cancel the whole operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    /// Plan for Move to Trash; `None` when the platform has no trash backend.
    pub trash: Option<Plan>,
    /// Plan for Delete Permanently.
    pub permanent: Plan,
    /// Filesystem of every planned item, in plan order.
    pub filesystems: Vec<Option<FsInfo>>,
    /// Original mark of every planned item, in plan order (CLEAN-011).
    ///
    /// `None` when the mark cannot be recovered; a mark that no longer
    /// resolves still carries its relative path so the Review screen can
    /// unmark it.
    pub unmark_paths: Vec<Option<NodePath>>,
    /// Snapshot epoch the plans were built from; a Review of an older
    /// snapshot is never executed (CLEAN-012).
    pub epoch: u64,
    /// Method chosen for the confirmed run.
    pub method: Method,
    /// Paths listed by the permanent-deletion confirmation (CLEAN-032);
    /// empty while no confirmation is pending.
    pub confirming: Vec<PathBuf>,
    /// Progress while a run is in flight.
    pub progress: Option<ReviewProgress>,
    /// Report of the last run, including a cancelled one (REL-002).
    pub report: Option<Report>,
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
    /// Largest files and directories of the current snapshot (STAT-001).
    ///
    /// Recomputed only when a new snapshot is installed or N changes; a
    /// selection or view-root change leaves it untouched.
    pub largest: Largest,
    /// Extension statistics of the current snapshot (STAT-002).
    ///
    /// Recomputed only when a new snapshot is installed; the category table
    /// does not affect it. A selection or view-root change leaves it untouched.
    pub extensions: Extensions,
    /// Category statistics of the current snapshot (STAT-002).
    ///
    /// Recomputed only when a new snapshot is installed or the category table
    /// changes; a selection or view-root change leaves it untouched.
    pub categories_stats: Categories,
    /// On-demand size distribution of the current snapshot (STAT-003).
    ///
    /// Computed only by [`Command::ComputeSizeDistribution`]; a new snapshot or
    /// a bin-width change invalidates it, and a selection or view-root change
    /// leaves it untouched.
    pub size_distribution: SizeDistributionState,
    /// Unaccounted space of the scan root (FS-002).
    ///
    /// Computed only by [`Command::ComputeUnaccounted`]; a new snapshot
    /// invalidates it, and selection or view-root changes leave it untouched.
    pub unaccounted: UnaccountedState,
    /// Comparison with a saved baseline, if any (DIFF-001).
    ///
    /// Stored only by [`Command::CompareSnapshot`]; a new snapshot, a scan
    /// start or [`Command::ClearComparison`] removes it.
    pub comparison: Option<Arc<Comparison>>,
    /// Age statistics of the current view root (STAT-004, METR-032/033).
    ///
    /// Recomputed only when a new snapshot is installed or the view root
    /// changes; a selection change leaves it untouched.
    pub age_stats: AgeStats,
    /// Status of the current or last scan.
    pub scan: ScanStatus,
    /// Entries the scan skipped because a platform privacy mechanism denied
    /// access (MAC-002).
    pub privacy_denials: usize,
    /// Node shown as the root of the views.
    pub view_root: Option<NodeId>,
    /// Directory chosen for the next scan.
    pub root: Option<PathBuf>,
    /// How the scanner treats mount boundaries (SCAN-014, T12.7).
    ///
    /// The value applies to the next scan; changing it does not rescan on its
    /// own. It mirrors the CLI `--mounts` selector rather than choosing a
    /// mount point.
    pub mount_policy: MountPolicy,
    /// Worker threads, pseudo filesystems and exclusions of the next scan.
    ///
    /// Like the mount policy they apply to the next scan only and mirror the
    /// CLI `--threads`, `--include-pseudo`, `--exclude` and `--exclude-path`.
    pub scan_options: ScanOptions,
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
    /// Paths marked for deletion; kept beside the snapshot (CLEAN-010).
    pub marks: Marks,
    /// Open Review screen, if any (CLEAN-002, CLEAN-011).
    pub review: Option<Review>,
    /// Pending, running and last catalog hand-off (PKG-002).
    pub handoff: HandoffState,
    /// Observed free-space change of the last cleanup refresh (CLEAN-050,
    /// METR-020); `None` until a cleanup was followed by a successful refresh.
    pub observed_space: Option<ObservedSpace>,
    /// Light or dark theme (UX-001).
    pub theme: Theme,
    /// Persistent settings loaded from disk (CFG-001).
    pub settings: Settings,
    /// Known-locations catalog: built-in rules plus the user catalog below the
    /// configuration directory (CAT-001, CAT-002).
    pub catalog: Catalog,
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
    /// Generation of the last search; a result of an older one is dropped.
    search_generation: u64,
    /// Cancellation flag of the search that is running, if any.
    search_cancel: Option<Arc<AtomicBool>>,
    /// Snapshots with at least this many nodes are searched in the background.
    search_async_nodes: usize,
    /// Generation of the last details request; older results are dropped.
    details_generation: u64,
    /// Generation of the last filesystem-statistics request.
    fs_generation: u64,
    /// Generation of the last size-distribution request; older results are
    /// dropped.
    size_generation: u64,
    /// Size-distribution computation running on a background thread; at most
    /// one tracked at a time (STAT-003).
    size_worker: Option<SizeWorker>,
    /// Generation of the last unaccounted-space request; older results are
    /// dropped (FS-002).
    unaccounted_generation: u64,
    /// Unaccounted-space computation running on a background thread; at most
    /// one tracked at a time (FS-002).
    unaccounted_worker: Option<UnaccountedWorker>,
    /// Configuration of the last full scan; partial rescans reuse every field
    /// except `root` (CLEAN-050).
    scan_config: Option<ScanConfig>,
    /// Free space captured before the last cleanup, consumed by the refresh.
    space_before: Vec<SpaceBefore>,
    /// Partial rescan after a cleanup; at most one at a time (CLEAN-050).
    refresh: Option<Refresh>,
    /// Generation of the last partial rescan; older results are dropped.
    refresh_generation: u64,
    /// Cleanup executing on a background thread; at most one at a time.
    cleanup: Option<CleanupRun>,
    /// Generation of the last cleanup; older results are dropped.
    cleanup_generation: u64,
    /// Hand-off executing on a background thread; at most one at a time
    /// (PKG-002).
    handoff: Option<HandoffWorker>,
    /// Generation of the last hand-off; older results are dropped.
    handoff_generation: u64,
    /// Snapshot save, load or export executing on a background thread; at most
    /// one at a time (SAVE-001, SAVE-002).
    persist: Option<PersistWorker>,
    /// Generation of the last snapshot save, load, export or compare; older
    /// results are dropped.
    persist_generation: u64,
    /// Increments whenever a new snapshot is installed, so a comparison of an
    /// older snapshot is never stored (DIFF-001).
    snapshot_epoch: u64,
}

/// Cache tag of the treemap layout: snapshot identity, area metric and the
/// "older than" threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MapKey {
    snapshot: u64,
    metric: Metric,
    older_than: usize,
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

/// A size-distribution computation running on a background thread
/// (STAT-003).
struct SizeWorker {
    generation: u64,
    handle: JoinHandle<()>,
}

/// An unaccounted-space computation running on a background thread (FS-002).
struct UnaccountedWorker {
    generation: u64,
    handle: JoinHandle<()>,
}

/// A cleanup executing on a background thread (CLEAN-002, CLEAN-032).
struct CleanupRun {
    generation: u64,
    cancel: CancelToken,
    handle: JoinHandle<()>,
}

/// A hand-off executing on a background thread (PKG-002, CLEAN-033).
struct HandoffWorker {
    generation: u64,
    handle: JoinHandle<()>,
}

/// A snapshot save, load or export executing on a background thread
/// (SAVE-001, SAVE-002).
struct PersistWorker {
    generation: u64,
    kind: PersistKind,
    handle: JoinHandle<()>,
}

/// What a [`PersistWorker`] is doing (SAVE-001, SAVE-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PersistKind {
    Save,
    Load,
    ExportJson,
    ExportCsv,
    Compare,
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
    Search {
        generation: u64,
        matches: Box<MatchSet>,
    },
    FsStats {
        generation: u64,
        result: io::Result<FsSpace>,
    },
    SizeDistribution {
        generation: u64,
        distribution: Box<SizeDistribution>,
    },
    Unaccounted {
        generation: u64,
        result: io::Result<FsSpace>,
    },
    Refresh {
        generation: u64,
        outcome: Box<RefreshOutcome>,
    },
    CleanupProgress {
        generation: u64,
        completed: usize,
        total: usize,
    },
    Cleanup {
        generation: u64,
        report: Box<Report>,
    },
    Handoff {
        generation: u64,
        result: Box<HandoffResult>,
    },
    PersistSaved {
        generation: u64,
        path: PathBuf,
        result: Box<Result<(), disk_persist::PersistError>>,
    },
    PersistLoaded {
        generation: u64,
        path: PathBuf,
        result: Box<Result<Snapshot, disk_persist::PersistError>>,
    },
    PersistCompared {
        generation: u64,
        epoch: u64,
        path: PathBuf,
        result: Box<Result<Diff, CompareError>>,
    },
    PersistExported {
        generation: u64,
        path: PathBuf,
        result: Box<Result<(), disk_persist::export::ExportError>>,
    },
}

impl App {
    /// Creates an app with no scan and no snapshot.
    ///
    /// Settings are loaded from the platform configuration directory, if one
    /// is available; a missing file leaves the defaults (CFG-001).
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "one constructor wires every app field and the optional settings load"
    )]
    pub fn new(mut platform: Platform, waker: Waker) -> Self {
        let config_dir = platform.config.config_dir();
        let settings_path = config_dir.as_ref().map(|dir| settings::path_in(dir));
        let catalog = config_dir
            .as_ref()
            .map_or_else(Catalog::builtin, |dir| Catalog::load(dir));
        let mut state = AppState::default();
        match catalog {
            Ok(catalog) => state.catalog = catalog,
            Err(error) => {
                state.messages.push(Notice {
                    msg: text::Msg::CatalogLoadFailed,
                    detail: Some(error.to_string()),
                });
                state.catalog = Catalog::builtin().unwrap_or_default();
            }
        }
        let mut categories = CategoryTable::new();
        let mut packages = PackageTable::new();
        if let Some(path) = &settings_path {
            match Settings::load(path) {
                Ok(mut loaded) => {
                    loaded.top_n = settings::clamp_top_n(loaded.top_n);
                    let unknown = loaded.unknown_keys();
                    state.map.metric = loaded.metric;
                    state.map.colour = loaded.colour;
                    state.map.older_than = settings::clamp_older_than(loaded.older_than);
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
            search_generation: 0,
            search_cancel: None,
            search_async_nodes: SEARCH_ASYNC_NODES,
            details_generation: 0,
            fs_generation: 0,
            size_generation: 0,
            size_worker: None,
            unaccounted_generation: 0,
            unaccounted_worker: None,
            scan_config: None,
            space_before: Vec::new(),
            refresh: None,
            refresh_generation: 0,
            cleanup: None,
            cleanup_generation: 0,
            handoff: None,
            handoff_generation: 0,
            persist: None,
            persist_generation: 0,
            snapshot_epoch: 0,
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

    /// Mounted local and network filesystems offered for navigation (T12.7).
    ///
    /// Pseudo filesystems and automount triggers are omitted, and duplicate
    /// mount points (bind mounts, stacked mounts on one path) collapse to the
    /// first entry, so the menu lists places a user can actually scan.
    ///
    /// # Errors
    /// Returns the platform error when the mount table cannot be read.
    pub fn filesystems(&self) -> io::Result<Vec<MountInfo>> {
        let Some(mounts) = &self.platform.mounts else {
            return Ok(Vec::new());
        };
        let mut entries: Vec<MountInfo> = mounts
            .mounts()?
            .into_iter()
            .filter(|mount| matches!(mount.class, MountClass::Regular | MountClass::Network))
            .collect();
        entries.sort_by(|left, right| left.mount_point.cmp(&right.mount_point));
        entries.dedup_by(|left, right| left.mount_point == right.mount_point);
        Ok(entries)
    }

    /// Places a scan can start from: the home directory first, then the
    /// mounted filesystems (SCAN-001, T12.7).
    #[must_use]
    pub fn places(&self) -> Vec<Place> {
        let mut places = Vec::new();
        if let Some(home) = std::env::home_dir().filter(|path| path.is_dir()) {
            places.push(Place {
                label: home.file_name().map_or_else(
                    || "Home".to_owned(),
                    |name| name.to_string_lossy().into_owned(),
                ),
                path: home,
                kind: PlaceKind::Home,
            });
        }
        for mount in self.filesystems().unwrap_or_default() {
            places.push(Place {
                label: mount.mount_point.display().to_string(),
                kind: PlaceKind::Filesystem {
                    fs_type: mount.fs_type.to_string_lossy().into_owned(),
                    network: mount.class == MountClass::Network,
                },
                path: mount.mount_point,
            });
        }
        places
    }

    /// The effective known-locations catalog in matching order (CAT-001,
    /// CAT-002).
    ///
    /// Built-in rules come first; a user rule with the same id replaced its
    /// built-in in place, and other user rules follow in file order (ADR-0013
    /// §1).
    #[must_use]
    pub const fn catalog(&self) -> &Catalog {
        &self.state.catalog
    }

    /// Catalog matches of the current snapshot in preorder (CAT-001, ADR-0013
    /// §3).
    ///
    /// Matching walks the snapshot only and never touches the filesystem
    /// (CAT-001). A matched directory's subtree is not matched further. The
    /// result is empty before a snapshot is installed.
    #[must_use]
    pub fn catalog_matches(&self) -> Vec<RuleMatch<'_>> {
        self.state
            .snapshot
            .as_deref()
            .map_or_else(Vec::new, |snapshot| self.state.catalog.matches(snapshot))
    }

    /// The largest files and directories of the current snapshot (STAT-001).
    ///
    /// The lists are cached: they change only when a new snapshot is installed
    /// or [`Command::SetTopN`] changes N. They are empty before the first
    /// snapshot.
    #[must_use]
    pub const fn largest(&self) -> &Largest {
        &self.state.largest
    }

    /// Extension statistics of the current snapshot (STAT-002).
    ///
    /// The result is cached: it changes only when a new snapshot is installed.
    /// It is empty before the first snapshot.
    #[must_use]
    pub const fn extensions(&self) -> &Extensions {
        &self.state.extensions
    }

    /// Category statistics of the current snapshot (STAT-002).
    ///
    /// The result is cached: it changes only when a new snapshot is installed
    /// or the category table changes. It is empty before the first snapshot.
    #[must_use]
    pub const fn category_stats(&self) -> &Categories {
        &self.state.categories_stats
    }

    /// On-demand size distribution of the current snapshot (STAT-003).
    ///
    /// The result is cached: selection and view-root changes leave it
    /// untouched. A snapshot replacement or a bin-width change invalidates it,
    /// and it is only computed by [`Command::ComputeSizeDistribution`].
    #[must_use]
    pub const fn size_distribution(&self) -> &SizeDistributionState {
        &self.state.size_distribution
    }

    /// On-demand unaccounted space of the scan root (FS-002).
    ///
    /// The result is cached: selection and view-root changes leave it
    /// untouched. A snapshot replacement invalidates it, and it is only
    /// computed by [`Command::ComputeUnaccounted`] when the scan root is a
    /// mount point.
    #[must_use]
    pub const fn unaccounted(&self) -> &UnaccountedState {
        &self.state.unaccounted
    }

    /// Stored snapshot comparison, if any (DIFF-001).
    ///
    /// A successful [`Command::CompareSnapshot`] stores the baseline path and
    /// the diff. A new snapshot, a scan start, a loaded snapshot or
    /// [`Command::ClearComparison`] removes it.
    #[must_use]
    pub const fn comparison(&self) -> Option<&Arc<Comparison>> {
        self.state.comparison.as_ref()
    }

    /// Whether the current snapshot's root covers a whole filesystem, so
    /// unaccounted space is meaningful (FS-002).
    #[must_use]
    pub fn unaccounted_available(&self) -> bool {
        self.state
            .snapshot
            .as_deref()
            .is_some_and(stats::root_is_mount_point)
    }

    /// Age statistics of the current view root (STAT-004, METR-032/033).
    ///
    /// The result is cached: it changes only when a new snapshot is installed
    /// or the view root changes. It is empty and unknown before the first
    /// snapshot or when the view root has no histogram.
    #[must_use]
    pub const fn age_stats(&self) -> &AgeStats {
        &self.state.age_stats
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

    /// Whether the platform offers deletion at all (PLAT-004).
    #[must_use]
    pub fn cleanup_available(&self) -> bool {
        self.platform.cleanup_enabled
    }

    /// Whether the platform has a Move-to-Trash backend (CLEAN-030).
    #[must_use]
    pub fn trash_available(&self) -> bool {
        self.platform.trash.is_some()
    }

    /// Whether a partial rescan for observed free space is still running
    /// (CLEAN-050).
    #[must_use]
    pub const fn refresh_pending(&self) -> bool {
        self.refresh.is_some()
    }

    /// Whether a snapshot save or load is still running (SAVE-001).
    #[must_use]
    pub const fn persist_pending(&self) -> bool {
        self.persist.is_some()
    }

    /// Paths marked for deletion, in path order (CLEAN-010).
    #[must_use]
    pub const fn marks(&self) -> &Marks {
        &self.state.marks
    }

    /// Open Review screen, if any (CLEAN-011).
    #[must_use]
    pub const fn review(&self) -> Option<&Review> {
        self.state.review.as_ref()
    }

    /// Pending, running and last catalog hand-off (PKG-002).
    #[must_use]
    pub const fn handoff(&self) -> &HandoffState {
        &self.state.handoff
    }

    /// Whether `path` is marked for deletion (CLEAN-010).
    #[must_use]
    pub fn is_marked(&self, path: &NodePath) -> bool {
        self.state.marks.contains(path)
    }

    /// Whether `id` is marked for deletion (CLEAN-010).
    #[must_use]
    pub fn is_node_marked(&self, id: NodeId) -> bool {
        self.state
            .snapshot
            .as_deref()
            .and_then(|snapshot| snapshot.node_path(id))
            .is_some_and(|path| self.state.marks.contains(&path))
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
        let tree = SnapshotTree::with_older_than(&snapshot, settings.metric, settings.older_than);
        let key = MapKey {
            snapshot: self.map_epoch,
            metric: settings.metric,
            older_than: settings.older_than,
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
        self.cell_style_with(map::MapPalette::dark(), cell)
    }

    /// Style of one treemap cell in an explicit palette (T12.8).
    ///
    /// The overlay is theme-independent; only the base fill comes from the
    /// palette, so switching the theme recolours the cells without changing
    /// the layout or the scheme (MAP-002).
    #[must_use]
    pub fn cell_style_with(&self, palette: map::MapPalette, cell: &Cell<NodeId>) -> CellStyle {
        self.style_of(palette, cell, self.state.selection.ids())
    }

    /// The style of `cell` as if nothing were selected.
    ///
    /// The cached treemap mesh uses this: it must not depend on the selection
    /// (PERF-003), so a marked or incomplete cell keeps its tint whether or not
    /// it is selected. The selection is painted over the mesh separately.
    #[must_use]
    pub fn cell_style_unselected_with(
        &self,
        palette: map::MapPalette,
        cell: &Cell<NodeId>,
    ) -> CellStyle {
        self.style_of(palette, cell, &[])
    }

    fn style_of(
        &self,
        palette: map::MapPalette,
        cell: &Cell<NodeId>,
        selected: &[NodeId],
    ) -> CellStyle {
        let Some(snapshot) = self.state.snapshot.as_deref() else {
            return CellStyle {
                fill: palette.other,
                overlay: Overlay::None,
            };
        };
        CellStyle {
            fill: map::fill_with(
                palette,
                self.state.map.colour,
                &self.categories,
                snapshot,
                cell,
            ),
            overlay: map::overlay(snapshot, selected, &self.state.marks, cell),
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
        self.recompute_category_stats();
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

    /// Clamps and stores the [`Metric::OlderThan`] threshold in the state and
    /// the persistent settings (MAP-003).
    const fn set_older_than(&mut self, older_than: usize) {
        let older_than = settings::clamp_older_than(older_than);
        self.state.map.older_than = older_than;
        self.state.settings.older_than = older_than;
    }

    /// Applies one command.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per user command keeps the dispatch table together"
    )]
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
            Command::RevealInTree(id) => self.reveal_in_tree(id),
            Command::SortBy(column, order) => self.sort_by(column, order),
            Command::SetColumnVisible { column, visible } => {
                self.state
                    .settings
                    .tree_columns
                    .set_visible(column, visible);
            }
            Command::MoveColumn { column, left } => {
                self.state.settings.tree_columns.move_column(column, left);
            }
            Command::SetMetric(metric) => {
                self.state.map.metric = metric;
                self.state.settings.metric = metric;
            }
            Command::SetOlderThan(older_than) => self.set_older_than(older_than),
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
            Command::SetSearchTarget(target) => {
                self.state.search.target = target;
                self.refresh_matches();
            }
            Command::SetMinSize(min_size) => {
                self.state.filter.min_size = min_size;
                if let (Some(min), Some(max)) =
                    (self.state.filter.min_size, self.state.filter.max_size)
                    && min > max
                {
                    self.state.filter.max_size = Some(min);
                }
                self.refresh_matches();
            }
            Command::SetMaxSize(max_size) => {
                self.state.filter.max_size = max_size;
                if let (Some(min), Some(max)) =
                    (self.state.filter.min_size, self.state.filter.max_size)
                    && min > max
                {
                    self.state.filter.min_size = Some(max);
                }
                self.refresh_matches();
            }
            Command::ClearFilters => {
                self.state.filter = Filter::default();
                self.refresh_matches();
            }
            Command::SetExtensionFilter(extension) => {
                self.state.filter.extension = extension.filter(|text| !text.is_empty());
                self.refresh_matches();
            }
            Command::SetKind(kind) => {
                self.state.filter.kind = kind;
                self.refresh_matches();
            }
            Command::SetHiddenFilter(hidden) => {
                self.state.filter.hidden = hidden;
                self.refresh_matches();
            }
            Command::SetMtimeAfter(after) => {
                self.state.filter.mtime_after = after;
                if let (Some(after), Some(before)) = (
                    self.state.filter.mtime_after,
                    self.state.filter.mtime_before,
                ) && after > before
                {
                    self.state.filter.mtime_before = Some(after);
                }
                self.refresh_matches();
            }
            Command::SetMtimeBefore(before) => {
                self.state.filter.mtime_before = before;
                if let (Some(after), Some(before)) = (
                    self.state.filter.mtime_after,
                    self.state.filter.mtime_before,
                ) && after > before
                {
                    self.state.filter.mtime_after = Some(before);
                }
                self.refresh_matches();
            }
            Command::SetMountPolicy(policy) => {
                self.state.mount_policy = policy;
            }
            Command::SetScanOptions(options) => {
                self.state.scan_options = options.normalised();
            }
            Command::SetTopN(top_n) => self.set_top_n(top_n),
            Command::SetSizeBinWidth(width) => self.set_size_bin_width(width),
            Command::ComputeSizeDistribution => self.compute_size_distribution(),
            Command::ComputeUnaccounted => self.compute_unaccounted(),
            Command::RequestDetails(id) => self.request_details(id),
            Command::RevealInFileManager(id) => self.reveal(id),
            Command::SaveSettings => self.save_settings(),
            Command::SaveSnapshot(path) => self.save_snapshot(&path),
            Command::LoadSnapshot(path) => self.load_snapshot(&path),
            Command::CompareSnapshot(path) => self.compare_snapshot(&path),
            Command::ClearComparison => self.state.comparison = None,
            Command::ExportSnapshotJson(path) => self.export_snapshot_json(&path),
            Command::ExportSnapshotCsv(path) => self.export_snapshot_csv(&path),
            Command::RefreshAfterCleanup(paths) => self.start_refresh(&paths),
            Command::Mark(path) => self.mark_many(vec![path]),
            Command::MarkMany(paths) => self.mark_many(paths),
            Command::ToggleMarkSelection => self.toggle_mark_selection(),
            Command::Unmark(path) => self.unmark_many(&[path]),
            Command::UnmarkMany(paths) => self.unmark_many(&paths),
            Command::OpenReview => self.open_review(),
            Command::ConfirmTrash => self.confirm_trash(),
            Command::ConfirmPermanent => self.confirm_permanent(),
            Command::CancelReview => self.cancel_review(),
            Command::RequestHandoff { rule, path } => self.request_handoff(&rule, &path),
            Command::ConfirmHandoff => self.confirm_handoff(),
            Command::CancelHandoff => self.cancel_handoff(),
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
                Ok(Internal::Search {
                    generation,
                    matches,
                }) => self.apply_search(generation, *matches),
                Ok(Internal::FsStats { generation, result }) => {
                    self.apply_fs_stats(generation, result);
                }
                Ok(Internal::SizeDistribution {
                    generation,
                    distribution,
                }) => self.apply_size_distribution(generation, *distribution),
                Ok(Internal::Unaccounted { generation, result }) => {
                    self.apply_unaccounted(generation, result);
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
                Ok(Internal::CleanupProgress {
                    generation,
                    completed,
                    total,
                }) => self.apply_cleanup_progress(generation, completed, total),
                Ok(Internal::Cleanup { generation, report }) => {
                    self.apply_cleanup(generation, *report);
                }
                Ok(Internal::Handoff { generation, result }) => {
                    self.apply_handoff(generation, *result);
                }
                Ok(Internal::PersistSaved {
                    generation,
                    path,
                    result,
                }) => self.apply_persist_saved(generation, &path, *result),
                Ok(Internal::PersistLoaded {
                    generation,
                    path,
                    result,
                }) => self.apply_persist_loaded(generation, &path, *result),
                Ok(Internal::PersistCompared {
                    generation,
                    epoch,
                    path,
                    result,
                }) => self.apply_persist_compared(generation, epoch, &path, *result),
                Ok(Internal::PersistExported {
                    generation,
                    path,
                    result,
                }) => self.apply_persist_exported(generation, &path, *result),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
    }

    /// Marks every path for deletion (CLEAN-010, CLEAN-043).
    ///
    /// Paths that cannot be marked (unknown, or inside a managed region) are
    /// reported in one notice each and do not stop the others. An open Review
    /// is rebuilt once.
    fn mark_many(&mut self, paths: Vec<NodePath>) {
        if paths.is_empty() {
            return;
        }
        if !self.platform.cleanup_enabled {
            self.push_notice(text::Msg::CleanupUnavailable, None);
            return;
        }
        if self.cleanup.is_some() {
            // The running plan is already fixed; changing marks now would
            // suggest an influence on it that does not exist.
            self.push_notice(text::Msg::CleanupRunning, None);
            return;
        }
        let Some(snapshot) = self.state.snapshot.clone() else {
            self.push_notice(text::Msg::NoSnapshot, None);
            return;
        };
        let mut changed = false;
        let mut unresolved: Vec<String> = Vec::new();
        let mut refused: Vec<String> = Vec::new();
        for path in paths {
            let Some(id) = snapshot.resolve(&path) else {
                unresolved.push(
                    path.as_os_strings()
                        .iter()
                        .map(|component| component.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/"),
                );
                continue;
            };
            let absolute = snapshot.path(id).unwrap_or_default();
            if let Some(region) = self.platform.managed_regions.owner_of(&absolute) {
                refused.push(
                    Refusal::ManagedRegion {
                        owner: region.owner.clone(),
                        hint: region.hint.clone(),
                    }
                    .to_string(),
                );
                continue;
            }
            changed |= self
                .state
                .marks
                .insert_stamped(path, MarkStamp::of(&snapshot, id));
        }
        if let Some(first) = unresolved.first() {
            self.push_notice(text::Msg::MarkUnresolved, Some(first.clone()));
        }
        if let Some(first) = refused.first() {
            let detail = if refused.len() > 1 {
                format!("{first} (+{} more)", refused.len() - 1)
            } else {
                first.clone()
            };
            self.push_notice(text::Msg::CannotMark, Some(detail));
        }
        if changed {
            self.review_changed();
        }
    }

    /// Marks the selection, or unmarks it when all of it is marked.
    fn toggle_mark_selection(&mut self) {
        let paths = self.state.selection.paths().to_vec();
        if paths.is_empty() {
            return;
        }
        if paths.iter().all(|path| self.state.marks.contains(path)) {
            self.unmark_many(&paths);
        } else {
            self.mark_many(paths);
        }
    }

    /// Removes the marks of `paths` (CLEAN-010).
    fn unmark_many(&mut self, paths: &[NodePath]) {
        if self.cleanup.is_some() {
            // See `mark_many`: the running plan cannot react to this change.
            self.push_notice(text::Msg::CleanupRunning, None);
            return;
        }
        let mut changed = false;
        for path in paths {
            changed |= self.state.marks.remove(path);
        }
        if changed {
            self.review_changed();
        }
    }

    /// Keeps an open Review screen consistent with the mark set.
    fn review_changed(&mut self) {
        if self.state.review.is_none() {
            return;
        }
        match self.build_review() {
            Ok(review) => self.state.review = Some(review),
            Err(msg) => {
                self.state.review = None;
                self.push_notice(msg, None);
            }
        }
    }

    /// Opens the Review screen for the current marks (CLEAN-002, CLEAN-011).
    fn open_review(&mut self) {
        if !self.platform.cleanup_enabled {
            self.push_notice(text::Msg::CleanupUnavailable, None);
            return;
        }
        if self.running.is_some() || self.refresh.is_some() || self.cleanup.is_some() {
            self.push_notice(text::Msg::CannotReview, None);
            return;
        }
        if self.state.marks.is_empty() {
            self.push_notice(text::Msg::NoMarks, None);
            return;
        }
        match self.build_review() {
            Ok(review) => self.state.review = Some(review),
            Err(msg) => self.push_notice(msg, None),
        }
    }

    /// Builds both method plans and the per-item filesystem list.
    fn build_review(&self) -> Result<Review, text::Msg> {
        let snapshot = self
            .state
            .snapshot
            .as_deref()
            .ok_or(text::Msg::NoSnapshot)?;
        let packages = &self.packages;
        let package = |name: &OsStr| packages.is_package(name);
        let managed_regions = &self.platform.managed_regions;
        let trash_backend = self
            .platform
            .trash
            .as_ref()
            .map(|trash| trash.as_ref() as &dyn TrashBackend);

        let permanent = disk_cleanup::plan(
            snapshot,
            &self.state.marks,
            &disk_cleanup::PlanContext {
                managed_regions,
                method: Method::Permanent,
                trash: trash_backend,
                package: Some(&package),
            },
        );
        let trash = trash_backend.map(|_| {
            disk_cleanup::plan(
                snapshot,
                &self.state.marks,
                &disk_cleanup::PlanContext {
                    managed_regions,
                    method: Method::Trash,
                    trash: trash_backend,
                    package: Some(&package),
                },
            )
        });

        let filesystems = permanent
            .items
            .iter()
            .map(|item| {
                item.node
                    .and_then(|node| snapshot.filesystem(node))
                    .cloned()
            })
            .collect();
        let unmark_paths = permanent
            .items
            .iter()
            .map(|item| {
                // Resolved items know their relative path. An unresolved item
                // has no node, so recover the original mark by rebuilding its
                // absolute path from the scan root and comparing with the plan.
                item.node
                    .and_then(|node| snapshot.node_path(node))
                    .or_else(|| {
                        self.state
                            .marks
                            .iter()
                            .find(|mark| absolute_path(snapshot.root_path(), mark) == item.path)
                            .cloned()
                    })
            })
            .collect();
        let method = if trash.is_some() {
            Method::Trash
        } else {
            Method::Permanent
        };

        Ok(Review {
            trash,
            permanent,
            filesystems,
            unmark_paths,
            epoch: self.snapshot_epoch,
            method,
            confirming: Vec::new(),
            progress: None,
            report: None,
        })
    }

    /// Whether the open Review no longer describes what would be removed: it
    /// was built from an older snapshot, or its plans were already run
    /// (CLEAN-012).
    fn review_is_stale(&self) -> bool {
        self.state
            .review
            .as_ref()
            .is_some_and(|review| review.epoch != self.snapshot_epoch || review.report.is_some())
    }

    /// Moves the marks to `new` and tells the user what was dropped
    /// (CLEAN-012). Call before `new` replaces the current snapshot.
    fn reconcile_marks(&mut self, new: &Snapshot) {
        if self.state.marks.is_empty() {
            return;
        }
        let Some(old) = self.state.snapshot.as_deref() else {
            self.state.marks.clear();
            return;
        };
        let result = self.state.marks.reconcile(old.root_path(), new);
        if result.removed() > 0 || result.changed > 0 {
            self.push_notice(
                text::Msg::MarksReconciled,
                Some(text::marks_report(&result)),
            );
        }
    }

    /// Confirms and executes the Move-to-Trash plan (CLEAN-030).
    fn confirm_trash(&mut self) {
        let Some(review) = self.state.review.as_ref() else {
            return;
        };
        if review.progress.is_some() {
            self.push_notice(text::Msg::CleanupRunning, None);
            return;
        }
        if self.review_is_stale() {
            self.push_notice(text::Msg::ReviewStale, None);
            return;
        }
        let Some(plan) = review.trash.clone() else {
            self.push_notice(text::Msg::CleanupUnavailable, None);
            return;
        };
        if !has_executable(&plan) {
            self.push_notice(text::Msg::NoAllowedItems, None);
            return;
        }
        self.start_cleanup(Method::Trash, &plan);
    }

    /// Confirms permanent deletion; the first call lists the paths and the
    /// second one executes (CLEAN-032).
    fn confirm_permanent(&mut self) {
        let Some(review) = self.state.review.as_ref() else {
            return;
        };
        if review.progress.is_some() {
            self.push_notice(text::Msg::CleanupRunning, None);
            return;
        }
        if self.review_is_stale() {
            self.push_notice(text::Msg::ReviewStale, None);
            return;
        }

        if review.confirming.is_empty() {
            let paths = review
                .permanent
                .items
                .iter()
                .filter(|item| item.refusal.is_none())
                .map(|item| item.path.clone())
                .collect::<Vec<_>>();
            if paths.is_empty() {
                self.push_notice(text::Msg::NoAllowedItems, None);
                return;
            }
            if let Some(review) = self.state.review.as_mut() {
                review.method = Method::Permanent;
                review.confirming = paths;
            }
            return;
        }

        let plan = review.permanent.clone();
        if !has_executable(&plan) {
            self.push_notice(text::Msg::NoAllowedItems, None);
            return;
        }
        self.start_cleanup(Method::Permanent, &plan);
    }

    /// Cancels the pending confirmation, the running run, or the screen
    /// (CLEAN-011).
    fn cancel_review(&mut self) {
        let Some(review) = self.state.review.as_mut() else {
            return;
        };
        if !review.confirming.is_empty() {
            review.confirming.clear();
            return;
        }
        if review.progress.is_some() {
            if let Some(cleanup) = &self.cleanup {
                cleanup.cancel.cancel();
            }
            return;
        }
        self.state.review = None;
    }

    /// Requests the hand-off of one catalog match (PKG-002, ADR-0013 §4).
    ///
    /// The app, not the UI, derives the argv from the catalog rule; a rule
    /// that does not exist or does not offer a hand-off is refused.
    fn request_handoff(&mut self, rule_id: &str, path: &NodePath) {
        if self.handoff.is_some() || self.state.handoff.running.is_some() {
            self.push_notice(text::Msg::HandoffRunning, None);
            return;
        }
        let Some(snapshot) = self.state.snapshot.clone() else {
            self.push_notice(text::Msg::NoSnapshot, None);
            return;
        };
        let Some(id) = snapshot.resolve(path) else {
            self.push_notice(text::Msg::HandoffPathUnresolved, None);
            return;
        };
        let Some(rule) = self
            .state
            .catalog
            .rules()
            .iter()
            .find(|rule| rule.id() == rule_id)
        else {
            self.push_notice(text::Msg::HandoffUnknownRule, Some(rule_id.to_owned()));
            return;
        };
        let Action::Handoff(handoff) = rule.action() else {
            self.push_notice(text::Msg::HandoffNotOffered, Some(rule_id.to_owned()));
            return;
        };
        let Some(absolute) = snapshot.path(id) else {
            self.push_notice(text::Msg::HandoffPathUnresolved, None);
            return;
        };
        // The only substitution is the whole `{path}` argument (ADR-0013 §4).
        let argv = handoff.argv(&absolute);
        self.state.handoff = HandoffState {
            confirmation: Some(HandoffConfirmation {
                rule: rule_id.to_owned(),
                owner: handoff.owner().to_owned(),
                path: absolute,
                argv,
            }),
            running: None,
            result: None,
        };
    }

    /// Runs the pending hand-off after the second explicit confirmation
    /// (PKG-002, CLEAN-033). Nothing starts before this call.
    fn confirm_handoff(&mut self) {
        if self.handoff.is_some() || self.state.handoff.running.is_some() {
            self.push_notice(text::Msg::HandoffRunning, None);
            return;
        }
        let Some(confirmation) = self.state.handoff.confirmation.take() else {
            return;
        };
        self.state.handoff.result = None;
        self.state.handoff.running = Some(confirmation.clone());
        self.handoff_generation = self.handoff_generation.wrapping_add(1);
        let generation = self.handoff_generation;
        let argv = confirmation.argv.clone();
        let thread_confirmation = confirmation.clone();
        let platform = Arc::clone(&self.platform);
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name("disk-handoff".into())
            .spawn(move || {
                let outcome = match platform.handoff.run(&argv) {
                    Ok(output) => HandoffOutcome::Ran(output),
                    Err(error) => HandoffOutcome::SpawnFailed(error.to_string()),
                };
                let _ = tx.send(Internal::Handoff {
                    generation,
                    result: Box::new(HandoffResult {
                        confirmation: thread_confirmation,
                        outcome,
                    }),
                });
                waker();
            });
        match spawned {
            Ok(handle) => {
                self.handoff = Some(HandoffWorker { generation, handle });
            }
            Err(error) => self.apply_handoff(
                generation,
                HandoffResult {
                    confirmation,
                    outcome: HandoffOutcome::SpawnFailed(error.to_string()),
                },
            ),
        }
    }

    /// Clears the pending confirmation or the last result (PKG-002).
    ///
    /// A running hand-off is left alone; it has no cancellation and the app
    /// must not pretend it stopped.
    fn cancel_handoff(&mut self) {
        if self.handoff.is_some() || self.state.handoff.running.is_some() {
            self.push_notice(text::Msg::HandoffRunning, None);
            return;
        }
        self.state.handoff.confirmation = None;
        self.state.handoff.result = None;
    }

    fn apply_handoff(&mut self, generation: u64, result: HandoffResult) {
        if generation != self.handoff_generation {
            return;
        }
        if let Some(worker) = self.handoff.take() {
            if worker.generation == generation {
                let _ = worker.handle.join();
            } else {
                self.handoff = Some(worker);
            }
        }
        let msg = if result.outcome.failed() {
            text::Msg::HandoffFailed
        } else {
            text::Msg::HandoffComplete
        };
        self.state.handoff.running = None;
        self.state.handoff.confirmation = None;
        self.state.handoff.result = Some(result);
        self.push_notice(msg, None);
    }

    /// Runs `plan` on a background thread (CLEAN-002, REL-002).
    fn start_cleanup(&mut self, method: Method, plan: &Plan) {
        if self.cleanup.is_some() {
            self.push_notice(text::Msg::CleanupRunning, None);
            return;
        }
        let Some(snapshot) = self.state.snapshot.clone() else {
            self.push_notice(text::Msg::NoSnapshot, None);
            return;
        };
        let paths = plan
            .items
            .iter()
            .filter(|item| item.refusal.is_none() && item.estimate.releasable.is_some())
            .filter_map(|item| item.node.and_then(|node| snapshot.node_path(node)))
            .collect::<Vec<NodePath>>();
        self.capture_space_before(&paths);

        self.cleanup_generation = self.cleanup_generation.wrapping_add(1);
        let generation = self.cleanup_generation;
        let cancel = CancelToken::new();
        let thread_cancel = cancel.clone();
        let thread_plan: Plan = plan.clone();
        let allowed_root = snapshot.root_path().to_path_buf();
        let platform = Arc::clone(&self.platform);
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        tracing::debug!(items = plan.len(), "starting cleanup");
        let spawned = std::thread::Builder::new()
            .name("disk-cleanup".into())
            .spawn(move || {
                let context = disk_cleanup::ExecuteContext {
                    method,
                    managed_regions: &platform.managed_regions,
                    metadata: platform.metadata.as_ref(),
                    remover: platform.remover.as_ref(),
                    trash: platform
                        .trash
                        .as_ref()
                        .map(|trash| trash.as_ref() as &dyn TrashBackend),
                };
                let on_progress = |progress: disk_cleanup::Progress<'_>| {
                    let _ = tx.send(Internal::CleanupProgress {
                        generation,
                        completed: progress.completed,
                        total: progress.total,
                    });
                    waker();
                };
                let report = disk_cleanup::execute(
                    &snapshot,
                    &thread_plan,
                    &context,
                    &allowed_root,
                    &|| thread_cancel.is_cancelled(),
                    &on_progress,
                );
                tracing::debug!(cancelled = report.cancelled, "cleanup finished");
                let _ = tx.send(Internal::Cleanup {
                    generation,
                    report: Box::new(report),
                });
                waker();
            });
        match spawned {
            Ok(handle) => {
                self.cleanup = Some(CleanupRun {
                    generation,
                    cancel,
                    handle,
                });
                // A new run must never show the previous run's observation.
                self.state.observed_space = None;
                if let Some(review) = self.state.review.as_mut() {
                    review.method = method;
                    review.confirming.clear();
                    review.progress = Some(ReviewProgress {
                        completed: 0,
                        total: plan.len(),
                    });
                    review.report = None;
                }
            }
            Err(error) => {
                self.push_notice(text::Msg::CleanupStartFailed, Some(error.to_string()));
            }
        }
    }

    /// Applies the final report, drops the marks that were removed, and
    /// rescans the affected parents (CLEAN-050, REL-002).
    fn apply_cleanup(&mut self, generation: u64, report: Report) {
        if generation != self.cleanup_generation {
            return;
        }
        if let Some(cleanup) = self.cleanup.take()
            && cleanup.generation == generation
        {
            let _ = cleanup.handle.join();
        }

        let mut done = Vec::new();
        let mut succeeded = 0_usize;
        let mut failed = 0_usize;
        let mut skipped = 0_usize;
        let snapshot = self.state.snapshot.clone();
        for item in &report.items {
            match &item.outcome {
                Outcome::Done => {
                    succeeded = succeeded.saturating_add(1);
                    if let Some(path) = snapshot
                        .as_deref()
                        .zip(item.node)
                        .and_then(|(snapshot, node)| snapshot.node_path(node))
                    {
                        // The plan normalizes an ancestor over its descendants,
                        // so a done item also covers every mark below it.
                        let covered = self
                            .state
                            .marks
                            .iter()
                            .filter(|mark| mark.as_os_strings().starts_with(path.as_os_strings()))
                            .cloned()
                            .collect::<Vec<_>>();
                        for mark in covered {
                            self.state.marks.remove(&mark);
                        }
                        done.push(path);
                    }
                }
                Outcome::Failed(_) => failed = failed.saturating_add(1),
                Outcome::Skipped(_) => skipped = skipped.saturating_add(1),
            }
        }
        let detail = text::report(succeeded, failed, skipped);
        let msg = if report.cancelled {
            text::Msg::CleanupCancelled
        } else if failed > 0 {
            text::Msg::CleanupFailed
        } else {
            text::Msg::CleanupComplete
        };
        if let Some(review) = self.state.review.as_mut() {
            review.progress = None;
            review.confirming.clear();
            review.report = Some(report);
        }
        self.push_notice(msg, Some(detail));
        if !done.is_empty() {
            self.start_refresh(&done);
        }
    }

    const fn apply_cleanup_progress(&mut self, generation: u64, completed: usize, total: usize) {
        if generation != self.cleanup_generation {
            return;
        }
        if let Some(review) = self.state.review.as_mut() {
            review.progress = Some(ReviewProgress { completed, total });
        }
    }

    fn start_scan(&mut self) {
        if self.cleanup.is_some() {
            self.push_notice(text::Msg::CleanupRunning, None);
            return;
        }
        // A Review screen and a comparison describe the current snapshot; a
        // new scan would make both stale. Marks are reconciled when the new
        // snapshot is installed (CLEAN-012).
        self.state.review = None;
        self.state.comparison = None;
        if let Some(running) = &mut self.running {
            running.cancel.cancel();
            running.restart = true;
            return;
        }
        // A load or comparison that has not finished would otherwise install
        // data for an older snapshot after this scan; the scan is the newer
        // user action.
        if self
            .persist
            .as_ref()
            .is_some_and(|worker| matches!(worker.kind, PersistKind::Load | PersistKind::Compare))
        {
            self.persist_generation = self.persist_generation.wrapping_add(1);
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
        let config = self.state.scan_options.apply(ScanConfig {
            mount_policy: self.state.mount_policy,
            ..config
        });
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
                self.reconcile_marks(&snapshot);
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
                self.recompute_statistics();
                self.state.layout_generation = self.state.layout_generation.saturating_add(1);
                self.map_epoch = self.map_epoch.saturating_add(1);
                self.snapshot_epoch = self.snapshot_epoch.saturating_add(1);
                self.state.comparison = None;
                self.state.tree.rebuild(&snapshot, view_root);
                self.invalidate_size_distribution();
                self.invalidate_unaccounted();
                self.state.details = DetailsState::default();
                self.details_generation = self.details_generation.wrapping_add(1);
                // Matches of the old snapshot name nodes of another tree.
                self.state.search.matches = None;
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
                self.reconcile_marks(&snapshot);
                let dropped = self.install_snapshot(snapshot);
                self.state.scan = ScanStatus::Idle;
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

    /// Installs a completed or loaded snapshot into the view state and returns
    /// how many selected paths no longer resolve (SCAN-021, SAVE-001).
    ///
    /// The snapshot itself is never mutated; the caller owns the final
    /// [`ScanStatus`] and the notice.
    fn install_snapshot(&mut self, snapshot: Snapshot) -> usize {
        let dropped = self.state.selection.retain_resolved(&snapshot);
        let root = snapshot.root();
        self.state.tree.reset();
        self.state.privacy_denials = privacy_denials(&snapshot);
        self.state.snapshot = Some(Arc::new(snapshot));
        self.state.view_root = Some(root);
        self.recompute_statistics();
        self.state.layout_generation = self.state.layout_generation.saturating_add(1);
        self.map_epoch = self.map_epoch.saturating_add(1);
        self.snapshot_epoch = self.snapshot_epoch.saturating_add(1);
        self.state.comparison = None;
        self.state.history.reset(NodePath::new());
        if let Some(snapshot) = self.state.snapshot.clone() {
            self.state.tree.rebuild(&snapshot, root);
        }
        self.invalidate_size_distribution();
        self.invalidate_unaccounted();
        self.state.details = DetailsState::default();
        self.details_generation = self.details_generation.wrapping_add(1);
        self.state.fs = FsState::default();
        self.fs_generation = self.fs_generation.wrapping_add(1);
        self.state.search.matches = None;
        self.refresh_matches();
        self.refresh_fs_stats();
        dropped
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
        self.recompute_age_stats();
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

    /// Expands the ancestors of `id`, selects it and focuses the tree view
    /// (TREE-002, MAP-006).
    ///
    /// The walk goes from the node up to the current view root, which is
    /// already expanded; the expansion runs from the top down so every
    /// ancestor is visible when its own children are spliced in. An unknown
    /// node, or one outside the current view root, leaves the state unchanged.
    fn reveal_in_tree(&mut self, id: NodeId) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            return;
        };
        let Some(view_root) = self.state.view_root else {
            return;
        };
        let mut ancestors = Vec::new();
        let mut current = id;
        while current != view_root {
            let Some(parent) = snapshot.parent(current) else {
                return;
            };
            ancestors.push(parent);
            current = parent;
        }
        for &ancestor in ancestors.iter().rev() {
            self.state.tree.expand(&snapshot, ancestor);
        }
        self.select_id(id, SelectMode::Replace);
        self.state.focus = Pane::Tree;
    }

    /// Recomputes the match set for the current text and filters.
    ///
    /// Never mutates the snapshot (FIND-003). A small snapshot is searched on
    /// the spot. A large one is searched on a background thread: the previous
    /// matches stay in place and [`SearchState::pending`] is set until the
    /// result arrives in [`Self::poll`]. Whatever search was running is
    /// cancelled first, and its result, should it still arrive, is dropped by
    /// its generation.
    fn refresh_matches(&mut self) {
        self.cancel_search();
        let Some(snapshot) = self.state.snapshot.clone() else {
            self.state.search.matches = None;
            return;
        };
        let text = (!self.state.search.text.is_empty()).then(|| self.state.search.text.clone());
        let (name_substring, path_substring, extension_substring) = match self.state.search.target {
            SearchTarget::Name => (text, None, None),
            SearchTarget::Path => (None, text, None),
            SearchTarget::Extension => (None, None, text),
        };
        let query = Query {
            name_substring,
            path_substring,
            extension_substring,
            min_size: self.state.filter.min_size,
            max_size: self.state.filter.max_size,
            extension: self.state.filter.extension.clone(),
            kind: self.state.filter.kind,
            mtime_after: self.state.filter.mtime_after,
            mtime_before: self.state.filter.mtime_before,
            hidden: self.state.filter.hidden,
            case_sensitive: false,
        };
        if query.is_empty() {
            self.state.search.matches = None;
            return;
        }
        if snapshot.len() < self.search_async_nodes {
            self.state.search.matches = Some(find::matches(&snapshot, &query));
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let generation = self.search_generation;
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        let flag = Arc::clone(&cancel);
        let worker_snapshot = Arc::clone(&snapshot);
        let worker_query = query.clone();
        let spawned = std::thread::Builder::new()
            .name("disk-search".into())
            .spawn(move || {
                // A cancelled search has nobody waiting for it.
                if let Some(matches) =
                    find::matches_cancellable(&worker_snapshot, &worker_query, &flag)
                {
                    let _ = tx.send(Internal::Search {
                        generation,
                        matches: Box::new(matches),
                    });
                    waker();
                }
            });
        if spawned.is_ok() {
            self.search_cancel = Some(cancel);
            self.state.search.pending = true;
        } else {
            self.state.search.matches = Some(find::matches(&snapshot, &query));
        }
    }

    /// Stops the running search, if any, and makes its result obsolete.
    fn cancel_search(&mut self) {
        if let Some(flag) = self.search_cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.search_generation = self.search_generation.wrapping_add(1);
        self.state.search.pending = false;
    }

    /// Installs the result of a background search if it is still the current one.
    fn apply_search(&mut self, generation: u64, matches: MatchSet) {
        if generation != self.search_generation {
            return;
        }
        self.search_cancel = None;
        self.state.search.pending = false;
        self.state.search.matches = Some(matches);
    }

    /// Sets the snapshot size from which searches run in the background
    /// (tests and tuning; the default is [`SEARCH_ASYNC_NODES`]).
    pub const fn set_search_async_nodes(&mut self, nodes: usize) {
        self.search_async_nodes = nodes;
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

    /// Sets the number of entries of the largest lists (STAT-001).
    ///
    /// The value is clamped to `settings::MIN_TOP_N..=settings::MAX_TOP_N`;
    /// the lists are recomputed only when the effective value changes.
    fn set_top_n(&mut self, top_n: usize) {
        let top_n = settings::clamp_top_n(top_n);
        if self.state.settings.top_n == top_n {
            return;
        }
        self.state.settings.top_n = top_n;
        self.recompute_largest();
    }

    /// Sets the size distribution histogram bin width (STAT-003).
    ///
    /// `None` selects log2 bins; `Some(width)` selects fixed-width linear bins
    /// from zero and is clamped to at least
    /// [`settings::MIN_SIZE_BIN_WIDTH`]. The cached distribution is invalidated
    /// only when the effective width changes; a selection or view-root change
    /// never reaches this method.
    fn set_size_bin_width(&mut self, width: Option<u64>) {
        let width = width.map(settings::clamp_size_bin_width);
        if self.state.settings.size_bin_width == width {
            return;
        }
        self.state.settings.size_bin_width = width;
        self.invalidate_size_distribution();
    }

    /// Starts an on-demand size distribution computation on a background
    /// thread (STAT-003).
    ///
    /// Without a snapshot the command is refused with a notice. A new request
    /// supersedes an older one by generation; the older worker keeps running to
    /// completion but its result is dropped, and it is never joined.
    fn compute_size_distribution(&mut self) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            self.push_notice(text::Msg::NoSnapshot, None);
            return;
        };
        let bin_width = self.state.settings.size_bin_width;
        self.size_generation = self.size_generation.wrapping_add(1);
        let generation = self.size_generation;
        self.state.size_distribution.loading = true;
        self.state.size_distribution.error = None;
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name("disk-size-distribution".into())
            .spawn(move || {
                let distribution = stats::size_distribution(&snapshot, bin_width);
                let _ = tx.send(Internal::SizeDistribution {
                    generation,
                    distribution: Box::new(distribution),
                });
                waker();
            });
        match spawned {
            Ok(handle) => {
                // Dropping a superseded worker detaches its thread; only a
                // completed current result is joined in `apply_size_distribution`.
                self.size_worker = Some(SizeWorker { generation, handle });
            }
            Err(error) => {
                self.state.size_distribution.loading = false;
                self.state.size_distribution.error = Some(error.to_string());
            }
        }
    }

    fn apply_size_distribution(&mut self, generation: u64, distribution: SizeDistribution) {
        if generation != self.size_generation {
            return;
        }
        if let Some(worker) = self.size_worker.take() {
            if worker.generation == generation {
                let _ = worker.handle.join();
            } else {
                self.size_worker = Some(worker);
            }
        }
        self.state.size_distribution.loading = false;
        self.state.size_distribution.distribution = Some(distribution);
        self.state.size_distribution.error = None;
    }

    /// Drops the cached size distribution and any in-flight result (STAT-003).
    ///
    /// The worker, if any, is detached rather than joined: it may still be
    /// running and must never block the UI thread.
    fn invalidate_size_distribution(&mut self) {
        self.size_generation = self.size_generation.wrapping_add(1);
        self.size_worker = None;
        self.state.size_distribution = SizeDistributionState::default();
    }

    /// Starts an on-demand unaccounted-space computation on a background
    /// thread (FS-002).
    ///
    /// Without a snapshot, or when the scan root is not a filesystem mount
    /// point, the command is refused with a notice and no worker starts. A new
    /// request supersedes an older one by generation; the older worker keeps
    /// running to completion, its result is dropped, and it is never joined.
    fn compute_unaccounted(&mut self) {
        let Some(snapshot) = self.state.snapshot.clone() else {
            self.push_notice(text::Msg::NoSnapshot, None);
            return;
        };
        if !stats::root_is_mount_point(&snapshot) {
            self.unaccounted_generation = self.unaccounted_generation.wrapping_add(1);
            self.unaccounted_worker = None;
            self.state.unaccounted = UnaccountedState::default();
            self.push_notice(text::Msg::UnaccountedNotMountPoint, None);
            return;
        }
        let path = snapshot.root_path().to_path_buf();
        self.unaccounted_generation = self.unaccounted_generation.wrapping_add(1);
        let generation = self.unaccounted_generation;
        self.state.unaccounted.loading = true;
        self.state.unaccounted.error = None;
        let platform = Arc::clone(&self.platform);
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name("disk-unaccounted".into())
            .spawn(move || {
                let result = platform.fs_stats.space(&path);
                let _ = tx.send(Internal::Unaccounted { generation, result });
                waker();
            });
        match spawned {
            Ok(handle) => {
                // Dropping a superseded worker detaches its thread; only a
                // completed current result is joined in `apply_unaccounted`.
                self.unaccounted_worker = Some(UnaccountedWorker { generation, handle });
            }
            Err(error) => {
                self.state.unaccounted.loading = false;
                self.state.unaccounted.error = Some(error.to_string());
            }
        }
    }

    fn apply_unaccounted(&mut self, generation: u64, result: io::Result<FsSpace>) {
        if generation != self.unaccounted_generation {
            return;
        }
        if let Some(worker) = self.unaccounted_worker.take() {
            if worker.generation == generation {
                let _ = worker.handle.join();
            } else {
                self.unaccounted_worker = Some(worker);
            }
        }
        self.state.unaccounted.loading = false;
        match result {
            Ok(space) => {
                let value = self
                    .state
                    .snapshot
                    .as_deref()
                    .and_then(|snapshot| stats::unaccounted(snapshot, &space));
                if let Some(value) = value {
                    self.state.unaccounted.value = Some(value);
                    self.state.unaccounted.error = None;
                } else {
                    self.state.unaccounted.value = None;
                    self.push_notice(text::Msg::UnaccountedNotMountPoint, None);
                }
            }
            Err(error) => {
                self.state.unaccounted.value = None;
                self.state.unaccounted.error = Some(error.to_string());
            }
        }
    }

    /// Drops cached unaccounted space and any in-flight result (FS-002).
    ///
    /// The worker, if any, is detached rather than joined: it may still be
    /// running and must never block the UI thread.
    fn invalidate_unaccounted(&mut self) {
        self.unaccounted_generation = self.unaccounted_generation.wrapping_add(1);
        self.unaccounted_worker = None;
        self.state.unaccounted = UnaccountedState::default();
    }

    /// Recomputes the largest files and directories of the current snapshot
    /// (STAT-001).
    fn recompute_largest(&mut self) {
        self.state.largest = match self.state.snapshot.as_deref() {
            Some(snapshot) => stats::largest(snapshot, self.state.settings.top_n),
            None => Largest::default(),
        };
    }

    /// Recomputes every cached statistic of the current snapshot (STAT-001,
    /// STAT-002, STAT-004). Call after the snapshot is installed or replaced.
    fn recompute_statistics(&mut self) {
        self.recompute_largest();
        if let Some(snapshot) = self.state.snapshot.as_deref() {
            self.state.extensions = stats::extensions(snapshot);
            self.state.categories_stats = map::categories(snapshot, &self.categories);
        } else {
            self.state.extensions = Extensions::default();
            self.state.categories_stats = Categories::default();
        }
        self.recompute_age_stats();
    }

    /// Recomputes the age statistics of the current view root (STAT-004,
    /// METR-032/033). Call after the snapshot or the view root changes.
    fn recompute_age_stats(&mut self) {
        let Some(snapshot) = self.state.snapshot.as_deref() else {
            self.state.age_stats = AgeStats::default();
            return;
        };
        let root = self.state.view_root.unwrap_or_else(|| snapshot.root());
        self.state.age_stats = snapshot.dir_age(root).map_or_else(
            || AgeStats {
                root: Some(root),
                ..AgeStats::default()
            },
            |histogram| AgeStats {
                root: Some(root),
                histogram: Some(histogram.clone()),
                mean: histogram.mean(),
                median: histogram.median(),
            },
        );
    }

    /// Recomputes only the category statistics after a table change
    /// (STAT-002, MAP-008).
    fn recompute_category_stats(&mut self) {
        self.state.categories_stats = match self.state.snapshot.as_deref() {
            Some(snapshot) => map::categories(snapshot, &self.categories),
            None => Categories::default(),
        };
    }

    /// Saves the current snapshot to `path` on a background thread
    /// (SAVE-001).
    ///
    /// Without a snapshot, or while another save or load runs, the command is
    /// refused with a notice. The snapshot is cloned for the worker, so a
    /// running scan may still finish while the file is written.
    fn save_snapshot(&mut self, path: &Path) {
        if self.persist.is_some() {
            self.push_notice(text::Msg::SnapshotBusy, None);
            return;
        }
        let Some(snapshot) = self.state.snapshot.clone() else {
            self.push_notice(text::Msg::NoSnapshot, None);
            return;
        };
        self.persist_generation = self.persist_generation.wrapping_add(1);
        let generation = self.persist_generation;
        let path = path.to_path_buf();
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name("disk-persist-save".into())
            .spawn(move || {
                let result = disk_persist::save(&path, &snapshot);
                let _ = tx.send(Internal::PersistSaved {
                    generation,
                    path,
                    result: Box::new(result),
                });
                waker();
            });
        match spawned {
            Ok(handle) => {
                self.persist = Some(PersistWorker {
                    generation,
                    kind: PersistKind::Save,
                    handle,
                });
            }
            Err(error) => {
                self.push_notice(text::Msg::SnapshotSaveFailed, Some(error.to_string()));
            }
        }
    }

    /// Loads a snapshot from `path` on a background thread (SAVE-001).
    ///
    /// The current snapshot is not touched until a valid file has been decoded
    /// and validated. A running scan, refresh or cleanup is a refusal, so a
    /// loaded snapshot can never race with a newer one; a scan started after
    /// the load supersedes it by generation.
    fn load_snapshot(&mut self, path: &Path) {
        if self.persist.is_some() {
            self.push_notice(text::Msg::SnapshotBusy, None);
            return;
        }
        if self.running.is_some() || self.refresh.is_some() || self.cleanup.is_some() {
            self.push_notice(text::Msg::CannotLoadSnapshot, None);
            return;
        }
        self.persist_generation = self.persist_generation.wrapping_add(1);
        let generation = self.persist_generation;
        let path = path.to_path_buf();
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name("disk-persist-load".into())
            .spawn(move || {
                let result = disk_persist::load(&path);
                let _ = tx.send(Internal::PersistLoaded {
                    generation,
                    path,
                    result: Box::new(result),
                });
                waker();
            });
        match spawned {
            Ok(handle) => {
                self.persist = Some(PersistWorker {
                    generation,
                    kind: PersistKind::Load,
                    handle,
                });
            }
            Err(error) => {
                self.push_notice(text::Msg::SnapshotLoadFailed, Some(error.to_string()));
            }
        }
    }

    /// Compares the current snapshot with the `.oxscn` baseline at `path` on
    /// a background thread (DIFF-001).
    ///
    /// The baseline is the old side and the current snapshot the new side.
    /// Without a snapshot, while another persist runs, or while a scan,
    /// refresh or cleanup runs, the command is refused with a notice. A failed
    /// load or comparison leaves the snapshot, the view and any previous
    /// comparison untouched.
    fn compare_snapshot(&mut self, path: &Path) {
        if self.persist.is_some() {
            self.push_notice(text::Msg::SnapshotBusy, None);
            return;
        }
        if self.running.is_some() || self.refresh.is_some() || self.cleanup.is_some() {
            self.push_notice(text::Msg::CannotCompareSnapshot, None);
            return;
        }
        let Some(snapshot) = self.state.snapshot.clone() else {
            self.push_notice(text::Msg::NoSnapshot, None);
            return;
        };
        self.persist_generation = self.persist_generation.wrapping_add(1);
        let generation = self.persist_generation;
        let epoch = self.snapshot_epoch;
        let path = path.to_path_buf();
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name("disk-persist-compare".into())
            .spawn(move || {
                let result = disk_persist::load(&path)
                    .map_err(CompareError::from)
                    .and_then(|baseline| {
                        diff::compare(&baseline, &snapshot).map_err(CompareError::from)
                    });
                let _ = tx.send(Internal::PersistCompared {
                    generation,
                    epoch,
                    path,
                    result: Box::new(result),
                });
                waker();
            });
        match spawned {
            Ok(handle) => {
                self.persist = Some(PersistWorker {
                    generation,
                    kind: PersistKind::Compare,
                    handle,
                });
            }
            Err(error) => {
                self.push_notice(text::Msg::ComparisonFailed, Some(error.to_string()));
            }
        }
    }

    /// Exports the current snapshot to `path` as JSON on a background thread
    /// (SAVE-002).
    fn export_snapshot_json(&mut self, path: &Path) {
        self.export_snapshot(path, PersistKind::ExportJson, disk_persist::export::json);
    }

    /// Exports the current snapshot to `path` as CSV on a background thread
    /// (SAVE-002).
    fn export_snapshot_csv(&mut self, path: &Path) {
        self.export_snapshot(path, PersistKind::ExportCsv, disk_persist::export::csv);
    }

    /// Runs `export` for the current snapshot in the persist worker slot
    /// (SAVE-002).
    ///
    /// Without a snapshot, or while another save, load or export runs, the
    /// command is refused with a notice. The snapshot is cloned for the worker,
    /// so a running scan may still finish while the file is written.
    fn export_snapshot(
        &mut self,
        path: &Path,
        kind: PersistKind,
        export: fn(&Path, &Snapshot) -> Result<(), disk_persist::export::ExportError>,
    ) {
        if self.persist.is_some() {
            self.push_notice(text::Msg::SnapshotBusy, None);
            return;
        }
        let Some(snapshot) = self.state.snapshot.clone() else {
            self.push_notice(text::Msg::NoSnapshot, None);
            return;
        };
        self.persist_generation = self.persist_generation.wrapping_add(1);
        let generation = self.persist_generation;
        let path = path.to_path_buf();
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name("disk-persist-export".into())
            .spawn(move || {
                let result = export(&path, &snapshot);
                let _ = tx.send(Internal::PersistExported {
                    generation,
                    path,
                    result: Box::new(result),
                });
                waker();
            });
        match spawned {
            Ok(handle) => {
                self.persist = Some(PersistWorker {
                    generation,
                    kind,
                    handle,
                });
            }
            Err(error) => {
                self.push_notice(text::Msg::SnapshotExportFailed, Some(error.to_string()));
            }
        }
    }

    fn apply_persist_saved(
        &mut self,
        generation: u64,
        path: &Path,
        result: Result<(), disk_persist::PersistError>,
    ) {
        self.finish_persist(generation);
        if generation != self.persist_generation {
            return;
        }
        match result {
            Ok(()) => self.push_notice(text::Msg::SnapshotSaved, Some(path.display().to_string())),
            Err(error) => self.push_notice(text::Msg::SnapshotSaveFailed, Some(error.to_string())),
        }
    }

    fn apply_persist_loaded(
        &mut self,
        generation: u64,
        path: &Path,
        result: Result<Snapshot, disk_persist::PersistError>,
    ) {
        self.finish_persist(generation);
        if generation != self.persist_generation {
            return;
        }
        match result {
            Ok(snapshot) => {
                self.state.root = Some(snapshot.root_path().to_path_buf());
                // A loaded snapshot has no scan configuration; a cleanup
                // refresh must not rescan the root of an older scan.
                self.scan_config = None;
                self.space_before.clear();
                self.state.review = None;
                // Marks belong to the tree they were made on (CLEAN-012).
                if !self.state.marks.is_empty() {
                    self.state.marks.clear();
                    self.push_notice(text::Msg::MarksCleared, None);
                }
                let dropped = self.install_snapshot(snapshot);
                self.state.scan = ScanStatus::Idle;
                self.push_notice(text::Msg::SnapshotLoaded, Some(path.display().to_string()));
                if dropped > 0 {
                    self.push_notice(text::Msg::SelectionDropped, Some(dropped.to_string()));
                }
            }
            Err(error) => self.push_notice(text::Msg::SnapshotLoadFailed, Some(error.to_string())),
        }
    }

    fn apply_persist_compared(
        &mut self,
        generation: u64,
        epoch: u64,
        path: &Path,
        result: Result<Diff, CompareError>,
    ) {
        self.finish_persist(generation);
        // A newer persist or a replaced snapshot supersedes this comparison.
        if generation != self.persist_generation || epoch != self.snapshot_epoch {
            return;
        }
        match result {
            Ok(diff) => {
                self.state.comparison = Some(Arc::new(Comparison {
                    baseline: path.to_path_buf(),
                    diff,
                }));
                self.push_notice(text::Msg::ComparisonReady, Some(path.display().to_string()));
            }
            Err(error) => {
                self.push_notice(text::Msg::ComparisonFailed, Some(error.to_string()));
            }
        }
    }

    fn apply_persist_exported(
        &mut self,
        generation: u64,
        path: &Path,
        result: Result<(), disk_persist::export::ExportError>,
    ) {
        self.finish_persist(generation);
        if generation != self.persist_generation {
            return;
        }
        match result {
            Ok(()) => self.push_notice(
                text::Msg::SnapshotExported,
                Some(path.display().to_string()),
            ),
            Err(error) => {
                self.push_notice(text::Msg::SnapshotExportFailed, Some(error.to_string()));
            }
        }
    }

    /// Joins the worker that produced `generation`, if it is still tracked.
    ///
    /// A superseded load may have been detached by starting a scan; its
    /// result is then already complete, so joining does not block.
    fn finish_persist(&mut self, generation: u64) {
        if let Some(worker) = self
            .persist
            .take_if(|worker| worker.generation == generation)
        {
            let _ = worker.handle.join();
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

/// Rebuilds the absolute path of a mark below `root` (CLEAN-011).
fn absolute_path(root: &Path, path: &NodePath) -> PathBuf {
    let mut absolute = root.to_path_buf();
    for component in path.as_os_strings() {
        absolute.push(component);
    }
    absolute
}

/// Whether at least one planned item passed the guards and can run (CLEAN-011).
fn has_executable(plan: &Plan) -> bool {
    plan.items
        .iter()
        .any(|item| item.refusal.is_none() && item.estimate.releasable.is_some())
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
fn seconds_since_epoch(time: SystemTime) -> Option<i64> {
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use disk_core::ports::{FsToken, MountClass, MountInfo, MountTable, MountToken};
    use disk_scan::fake::{FakeFs, FakeFsBuilder};

    use super::*;

    // covers: FIND-001
    #[test]
    fn only_the_result_of_the_current_search_generation_is_installed() {
        let mut builder = FakeFsBuilder::new();
        builder.dir("/a");
        builder.file("/a/f", 1, Some(1));
        let mut app = app_with(builder.build().unwrap());
        app.set_search_async_nodes(0);
        app.handle(Command::ChooseRoot(PathBuf::from("/")));
        app.handle(Command::StartScan);
        wait_for(&mut app, |state| state.snapshot.is_some());

        app.handle(Command::SetSearch("f".to_owned()));
        assert!(app.state().search.pending);
        let stale = app.search_generation.wrapping_sub(1);
        app.apply_search(stale, MatchSet::default());
        assert!(
            app.state().search.pending && app.state().search.matches.is_none(),
            "a result of an older search is dropped"
        );
        app.apply_search(app.search_generation, MatchSet::default());
        assert!(!app.state().search.pending);
        assert!(app.state().search.matches.is_some());
    }

    // covers: FIND-002
    #[test]
    fn active_filter_count_counts_each_condition() {
        assert_eq!(Filter::default().active_count(), 0);
        let filter = Filter {
            min_size: Some(1),
            extension: Some("rs".into()),
            hidden: HiddenFilter::Hidden,
            ..Filter::default()
        };
        assert_eq!(filter.active_count(), 3);
    }

    struct FakeBackend {
        fs: FakeFs,
        mounts: Vec<MountInfo>,
    }

    impl ScanBackend for FakeBackend {
        fn scan(
            &self,
            config: &ScanConfig,
            cancel: &CancelToken,
            on_event: &(dyn Fn(ScanEvent) + Sync),
        ) -> ScanOutcome {
            disk_scan::scan(&self.fs, &self.mounts, config, cancel, on_event)
        }
    }

    fn app_with(fs: FakeFs) -> App {
        let mounts = fs.mounts().to_vec();
        App::new(
            Platform::new(Box::new(FakeBackend { fs, mounts })),
            Arc::new(|| {}),
        )
    }

    fn wait_for(app: &mut App, mut done: impl FnMut(&AppState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            app.poll();
            if done(app.state()) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out; state: {:?}",
                app.state()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn scan(app: &mut App) {
        app.handle(Command::ChooseRoot(PathBuf::from("/")));
        app.handle(Command::StartScan);
        wait_for(app, |state| {
            state.snapshot.is_some() && state.scan == ScanStatus::Idle
        });
    }

    fn id(app: &App, parts: &[&str]) -> NodeId {
        let path = NodePath::from_components(parts.iter().map(|part| OsString::from(*part)));
        app.state()
            .snapshot
            .as_ref()
            .unwrap()
            .resolve(&path)
            .unwrap()
    }

    fn sample_fs() -> FakeFs {
        let mut builder = FakeFsBuilder::new();
        builder.dir("/a/sub");
        builder.file("/a/sub/f", 100, Some(100));
        builder.file("/a/f", 1000, Some(1000));
        builder.dir("/b");
        builder.file("/b/f", 2000, Some(2000));
        builder.build().unwrap()
    }

    // covers: TREE-002, MAP-006
    #[test]
    fn reveal_in_tree_expands_ancestors_and_selects_the_node() {
        let mut app = app_with(sample_fs());
        scan(&mut app);
        let deep = id(&app, &["a", "sub", "f"]);
        let sub = id(&app, &["a", "sub"]);
        assert_eq!(app.state().tree.row_of(deep), None, "starts hidden");
        assert!(!app.state().tree.is_expanded(sub));

        app.handle(Command::RevealInTree(deep));

        assert!(app.state().tree.row_of(deep).is_some());
        assert!(app.state().tree.is_expanded(sub));
        assert_eq!(app.state().selection.primary(), Some(deep));
        assert_eq!(app.state().focus, Pane::Tree);
    }

    // covers: TREE-002
    #[test]
    fn reveal_in_tree_ignores_unknown_nodes() {
        let mut app = app_with(sample_fs());
        scan(&mut app);
        let before_focus = app.state().focus;
        let before = app.state().tree.rows().to_vec();

        app.handle(Command::RevealInTree(NodeId::from_index(u32::MAX)));

        assert_eq!(app.state().tree.rows(), before.as_slice());
        assert!(app.state().selection.primary().is_none());
        assert_eq!(app.state().focus, before_focus);
    }

    struct FakeMounts(Vec<MountInfo>);

    impl MountTable for FakeMounts {
        fn mounts(&self) -> io::Result<Vec<MountInfo>> {
            Ok(self.0.clone())
        }
    }

    fn mount_info(point: &str, class: MountClass) -> MountInfo {
        MountInfo {
            token: MountToken::new(1),
            filesystem: FsToken::new(1),
            mount_point: PathBuf::from(point),
            fs_type: OsString::from("ext4"),
            class,
        }
    }

    // covers: T12.7
    #[test]
    fn filesystems_skip_pseudo_and_collapse_duplicate_mount_points() {
        let mounts = vec![
            mount_info("/home", MountClass::Regular),
            mount_info("/", MountClass::Regular),
            mount_info("/proc", MountClass::Pseudo),
            mount_info("/boot", MountClass::Regular),
            mount_info("/", MountClass::Regular),
            mount_info("/run/media/u", MountClass::Automount),
            mount_info("/mnt/nas", MountClass::Network),
        ];
        let app = App::new(
            Platform::new(Box::new(FakeBackend {
                fs: FakeFsBuilder::new().build().unwrap(),
                mounts: Vec::new(),
            }))
            .with_mounts(Box::new(FakeMounts(mounts))),
            Arc::new(|| {}),
        );

        let points: Vec<PathBuf> = app
            .filesystems()
            .unwrap()
            .into_iter()
            .map(|mount| mount.mount_point)
            .collect();

        assert_eq!(
            points,
            [
                PathBuf::from("/"),
                PathBuf::from("/boot"),
                PathBuf::from("/home"),
                PathBuf::from("/mnt/nas"),
            ]
        );
    }

    // covers: T12.7
    #[test]
    fn filesystems_are_empty_without_a_mount_table() {
        let app = app_with(sample_fs());
        let filesystems = app.filesystems().unwrap();
        assert_eq!(filesystems, []);
    }
}
