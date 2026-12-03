//! Visible tree rows: expansion, sorting and virtualization (TREE-001/002/003).
//!
//! [`TreeModel`] keeps the flat list of visible rows for the tree view. The
//! snapshot itself is not duplicated: a row is an id and a depth, so the list
//! costs 8 bytes per visible node (MEM-002). Expanding or collapsing a
//! directory splices only the rows it changes; the GUI reads a window of the
//! list with [`TreeModel::rows_in`], so the cost per frame does not depend on
//! the total node count (TREE-003).

use std::cmp::Ordering as CmpOrdering;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::SystemTime;

use disk_core::snapshot::{NodeId, NodeKind, Snapshot};
use serde::{Deserialize, Serialize};

/// Rows above which [`TreeModel::expand_all`] needs confirmation (TREE-002).
pub const EXPAND_ALL_LIMIT: usize = 100_000;

/// Sortable column of the tree view (TREE-001).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Column {
    /// Name bytes, ascending.
    Name,
    /// Entry kind: file, directory, symlink, special.
    Type,
    /// Allocated bytes of the subtree; the default key.
    #[default]
    Allocated,
    /// Apparent bytes of the subtree.
    Apparent,
    /// Share of the parent's allocated bytes.
    Percentage,
    /// Number of non-directory entries in the subtree.
    Files,
    /// Number of directories in the subtree.
    Directories,
    /// Modification time; unknown times sort last in both orders.
    Modified,
}

impl Column {
    /// Every tree column in the default order (TREE-001).
    pub const ALL: [Self; 8] = [
        Self::Name,
        Self::Type,
        Self::Allocated,
        Self::Apparent,
        Self::Percentage,
        Self::Files,
        Self::Directories,
        Self::Modified,
    ];

    /// Stable key of the column in the settings file (TREE-004).
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Type => "type",
            Self::Allocated => "allocated",
            Self::Apparent => "apparent",
            Self::Percentage => "percentage",
            Self::Files => "files",
            Self::Directories => "directories",
            Self::Modified => "modified",
        }
    }

    /// Column for a settings key; `None` for a key of a newer version.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|column| column.key() == key)
    }
}

/// Sort direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Order {
    /// Smallest or first value on top.
    Ascending,
    /// Largest or last value on top; the default.
    #[default]
    Descending,
}

/// One visible row of the tree view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    /// Node shown in the row.
    pub id: NodeId,
    /// Depth relative to the view root, which is 0.
    pub depth: u32,
}

/// Result of [`TreeModel::expand_all`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpandAll {
    /// The subtree is visible.
    Expanded,
    /// The subtree is larger than the limit; nothing changed.
    TooLarge {
        /// Rows the expansion would add.
        rows: usize,
    },
}

/// Order of the children of one directory under the current sort key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SortKey {
    column: Column,
    order: Order,
}

impl Default for SortKey {
    fn default() -> Self {
        Self {
            column: Column::Allocated,
            order: Order::Descending,
        }
    }
}

impl SortKey {
    /// The stored child order is allocated bytes descending, ties by name
    /// bytes (ADR-0005 §2), which is exactly the default key.
    const fn is_stored(self) -> bool {
        matches!(self.column, Column::Allocated) && matches!(self.order, Order::Descending)
    }
}

/// Visible rows, expansion state and per-directory sort orders (TREE-001/002).
#[derive(Debug, Default)]
pub struct TreeModel {
    sort: SortKey,
    expanded: HashSet<NodeId>,
    rows: Vec<Row>,
    /// Children of expanded directories under non-default keys, computed on
    /// expansion and reused until the key or the snapshot changes.
    cache: HashMap<(NodeId, SortKey), Vec<NodeId>>,
}

impl TreeModel {
    /// The current sort column and direction.
    #[must_use]
    pub const fn sort(&self) -> (Column, Order) {
        (self.sort.column, self.sort.order)
    }

    /// All visible rows.
    #[must_use]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The visible rows in `range`, clamped to the list (TREE-003).
    #[must_use]
    pub fn rows_in(&self, range: Range<usize>) -> &[Row] {
        let start = range.start.min(self.rows.len());
        let end = range.end.min(self.rows.len()).max(start);
        &self.rows[start..end]
    }

    /// Position of `id` in the visible rows, if it is visible.
    #[must_use]
    pub fn row_of(&self, id: NodeId) -> Option<usize> {
        self.rows.iter().position(|row| row.id == id)
    }

    /// Whether `id` is expanded.
    #[must_use]
    pub fn is_expanded(&self, id: NodeId) -> bool {
        self.expanded.contains(&id)
    }

    /// Forgets the snapshot: rows, expansion and cached orders (ADR-0015).
    ///
    /// Called when a snapshot is replaced, because [`NodeId`]s belong to one
    /// snapshot only.
    pub fn reset(&mut self) {
        self.expanded.clear();
        self.rows.clear();
        self.cache.clear();
    }

    /// Rebuilds the rows for `view_root`, which is always shown expanded.
    ///
    /// Keeps the expansion state of the other nodes, so a zoom in and out
    /// restores the previous view.
    pub fn rebuild(&mut self, snapshot: &Snapshot, view_root: NodeId) {
        self.rows.clear();
        self.cache.clear();
        if snapshot.node(view_root).is_none() {
            self.expanded.clear();
            return;
        }
        self.expanded.insert(view_root);
        let mut rows = vec![Row {
            id: view_root,
            depth: 0,
        }];
        self.collect_visible(snapshot, view_root, 1, &mut rows);
        self.rows = rows;
    }

    /// Expands `id` if it is visible and collapsed.
    ///
    /// Returns whether the expansion state changed.
    pub fn expand(&mut self, snapshot: &Snapshot, id: NodeId) -> bool {
        if self.expanded.contains(&id) {
            return false;
        }
        let Some(index) = self.row_of(id) else {
            return false;
        };
        let depth = self.rows.get(index).map_or(0, |row| row.depth);
        self.expanded.insert(id);
        let mut block = Vec::new();
        self.collect_visible(snapshot, id, depth + 1, &mut block);
        let at = index + 1;
        self.rows.splice(at..at, block);
        true
    }

    /// Collapses `id` if it is expanded; its descendants stay expanded, so
    /// expanding it again restores the previous view.
    pub fn collapse(&mut self, id: NodeId) -> bool {
        if !self.expanded.remove(&id) {
            return false;
        }
        let Some(index) = self.row_of(id) else {
            return true;
        };
        let depth = self.rows.get(index).map_or(0, |row| row.depth);
        let mut end = index + 1;
        while self.rows.get(end).is_some_and(|row| row.depth > depth) {
            end += 1;
        }
        let hidden: HashSet<NodeId> = self.rows[index + 1..end].iter().map(|row| row.id).collect();
        self.rows.drain(index + 1..end);
        self.cache.retain(|(node, _), _| !hidden.contains(node));
        true
    }

    /// Collapses `id` if it is expanded, otherwise expands it.
    pub fn toggle(&mut self, snapshot: &Snapshot, id: NodeId) -> bool {
        if self.expanded.contains(&id) {
            self.collapse(id)
        } else {
            self.expand(snapshot, id)
        }
    }

    /// Expands every directory in the subtree of `id`.
    ///
    /// Refuses without changing anything when the subtree would add more than
    /// `limit` rows; the caller asks the user and retries with a larger limit
    /// (TREE-002). Rows of the whole view are rebuilt because the subtree may
    /// span any part of it.
    pub fn expand_all(
        &mut self,
        snapshot: &Snapshot,
        view_root: NodeId,
        id: NodeId,
        limit: usize,
    ) -> ExpandAll {
        let Some(node) = snapshot.node(id) else {
            return ExpandAll::Expanded;
        };
        let rows = node.subtree_len().saturating_sub(1) as usize;
        if rows > limit {
            return ExpandAll::TooLarge { rows };
        }
        // Only the subtree is walked, so a small expansion stays cheap on a
        // large snapshot (TREE-003).
        let range = snapshot.subtree(id);
        let start = range.start as usize;
        let end = range.end as usize;
        for (node_id, rec) in snapshot.nodes().skip(start).take(end - start) {
            if rec.kind() == NodeKind::Dir && rec.subtree_len() > 1 {
                self.expanded.insert(node_id);
            }
        }
        self.rebuild(snapshot, view_root);
        ExpandAll::Expanded
    }

    /// Changes the sort key and rebuilds the rows; a no-op for the same key.
    pub fn set_sort(
        &mut self,
        snapshot: &Snapshot,
        view_root: NodeId,
        column: Column,
        order: Order,
    ) {
        let key = SortKey { column, order };
        if key == self.sort {
            return;
        }
        self.sort = key;
        self.rebuild(snapshot, view_root);
    }

    /// Appends the visible descendants of `id` to `out`.
    fn collect_visible(&mut self, snapshot: &Snapshot, id: NodeId, depth: u32, out: &mut Vec<Row>) {
        for child in self.children_in_order(snapshot, id) {
            out.push(Row { id: child, depth });
            if self.expanded.contains(&child) {
                self.collect_visible(snapshot, child, depth + 1, out);
            }
        }
    }

    /// Children of `id` under the current sort key.
    fn children_in_order(&mut self, snapshot: &Snapshot, id: NodeId) -> Vec<NodeId> {
        if self.sort.is_stored() {
            return snapshot.children(id).collect();
        }
        if let Some(cached) = self.cache.get(&(id, self.sort)) {
            return cached.clone();
        }
        let mut ids: Vec<NodeId> = snapshot.children(id).collect();
        ids.sort_by(|&a, &b| self.compare(snapshot, a, b));
        self.cache.insert((id, self.sort), ids.clone());
        ids
    }

    /// Compares two siblings under the current sort key.
    ///
    /// Ties are broken by name bytes and then by id, so the order is total and
    /// independent of the input order. Percentage has the same denominator for
    /// all siblings, so it orders exactly like allocated bytes.
    fn compare(&self, snapshot: &Snapshot, a: NodeId, b: NodeId) -> CmpOrdering {
        let by_name = || {
            snapshot
                .name_bytes(a)
                .unwrap_or_default()
                .cmp(snapshot.name_bytes(b).unwrap_or_default())
        };
        let primary = match self.sort.column {
            Column::Name => by_name(),
            Column::Type => kind_rank(snapshot, a).cmp(&kind_rank(snapshot, b)),
            Column::Allocated | Column::Percentage => {
                alloc_total(snapshot, a).cmp(&alloc_total(snapshot, b))
            }
            Column::Apparent => apparent_total(snapshot, a).cmp(&apparent_total(snapshot, b)),
            Column::Files => files(snapshot, a).cmp(&files(snapshot, b)),
            Column::Directories => dirs(snapshot, a).cmp(&dirs(snapshot, b)),
            Column::Modified => {
                let order = mtime_cmp(mtime(snapshot, a), mtime(snapshot, b), self.sort.order);
                return order.then_with(by_name).then_with(|| a.cmp(&b));
            }
        };
        let primary = match self.sort.order {
            Order::Ascending => primary,
            Order::Descending => primary.reverse(),
        };
        primary.then_with(by_name).then_with(|| a.cmp(&b))
    }
}

/// Share of the parent's allocated bytes in percent, or `None` when the node
/// has no parent or the parent has no allocated bytes (TREE-001).
///
/// The value is for display only. Sizes are exact up to 2^52 bytes (4 PiB);
/// beyond that the share can lose its last digits, which a percentage shown
/// with a few decimals cannot express anyway.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "display-only ratio; exact up to 2^52 bytes"
)]
pub fn percent_of_parent(snapshot: &Snapshot, id: NodeId) -> Option<f64> {
    let node = snapshot.node(id)?;
    let parent = snapshot.node(snapshot.parent(id)?)?;
    let total = parent.alloc_total();
    if total == 0 {
        return None;
    }
    Some(node.alloc_total() as f64 / total as f64 * 100.0)
}

fn kind_rank(snapshot: &Snapshot, id: NodeId) -> u8 {
    snapshot.node(id).map_or(u8::MAX, |node| node.kind() as u8)
}

fn alloc_total(snapshot: &Snapshot, id: NodeId) -> u64 {
    snapshot.node(id).map_or(0, |node| node.alloc_total())
}

fn apparent_total(snapshot: &Snapshot, id: NodeId) -> u64 {
    snapshot.node(id).map_or(0, |node| node.apparent_total())
}

fn files(snapshot: &Snapshot, id: NodeId) -> u32 {
    snapshot.node(id).map_or(0, |node| node.files())
}

fn dirs(snapshot: &Snapshot, id: NodeId) -> u32 {
    snapshot.node(id).map_or(0, |node| node.dirs())
}

fn mtime(snapshot: &Snapshot, id: NodeId) -> Option<SystemTime> {
    snapshot.node(id).and_then(|node| node.mtime())
}

/// Orders modification times, with unknown times last in both directions
/// (SCAN-031).
fn mtime_cmp(a: Option<SystemTime>, b: Option<SystemTime>, order: Order) -> CmpOrdering {
    match (a, b) {
        (Some(a), Some(b)) => match order {
            Order::Ascending => a.cmp(&b),
            Order::Descending => b.cmp(&a),
        },
        (Some(_), None) => CmpOrdering::Less,
        (None, Some(_)) => CmpOrdering::Greater,
        (None, None) => CmpOrdering::Equal,
    }
}
