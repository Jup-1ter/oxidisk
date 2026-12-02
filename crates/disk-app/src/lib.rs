//! Headless application state and commands (architecture §7, ADR-0015).
//!
//! [`App`] owns the application state and is driven by [`Command`]s from the
//! GUI; [`App::poll`] applies background results without blocking. The GUI
//! crate contains rendering and input only (spec GUI-002).

pub mod map;
pub mod text;
pub mod tree;

pub use map::{
    Category, CategoryTable, CellStyle, ColourScheme, MapSettings, Metric, Overlay, Rgb,
    SnapshotTree,
};
pub use tree::{Column, ExpandAll, Order, Row, TreeModel};

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;

use disk_core::snapshot::{NodeId, NodeKind, NodePath, Snapshot};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome, ScanProgress};
use disk_treemap::{Cell, Layout, LayoutCache, Rect};

/// A callback that asks the GUI to repaint.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Platform services injected into [`App`] (ADR-0015).
pub struct Platform {
    /// Scanner for this platform.
    pub scan: Box<dyn ScanBackend>,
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

/// Observable application state (ADR-0015).
#[derive(Debug, Default)]
pub struct AppState {
    /// Current snapshot, if a scan has completed.
    pub snapshot: Option<Arc<Snapshot>>,
    /// Status of the current or last scan.
    pub scan: ScanStatus,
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
}

/// Cache tag of the treemap layout: snapshot identity and area metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MapKey {
    snapshot: u64,
    metric: Metric,
}

struct Running {
    cancel: CancelToken,
    handle: JoinHandle<()>,
    restart: bool,
}

enum Internal {
    Event(ScanEvent),
    Finished(Box<ScanOutcome>),
}

impl App {
    /// Creates an app with no scan and no snapshot.
    #[must_use]
    pub fn new(platform: Platform, waker: Waker) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            platform: Arc::new(platform),
            waker,
            state: AppState::default(),
            tx,
            rx,
            running: None,
            pending_expand_all: None,
            map_cache: LayoutCache::default(),
            map_epoch: 0,
            categories: CategoryTable::new(),
        }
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

    /// Extension table for applying user settings (T4.5).
    pub const fn categories_mut(&mut self) -> &mut CategoryTable {
        &mut self.categories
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
            Command::SetMetric(metric) => self.state.map.metric = metric,
            Command::SetColourScheme(colour) => self.state.map.colour = colour,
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
        let Some(root) = self.state.root.clone() else {
            self.push_notice(text::Msg::NoRootChosen, None);
            return;
        };
        let config = ScanConfig::new(root);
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
                self.state.snapshot = Some(Arc::new(snapshot));
                self.state.view_root = Some(root);
                self.state.layout_generation = self.state.layout_generation.saturating_add(1);
                self.map_epoch = self.map_epoch.saturating_add(1);
                self.state.history.reset(NodePath::new());
                self.state.scan = ScanStatus::Idle;
                if let Some(snapshot) = self.state.snapshot.clone() {
                    self.state.tree.rebuild(&snapshot, root);
                }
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
