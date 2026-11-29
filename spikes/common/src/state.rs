//! Shared application state rendered by every prototype.

use crate::layout::{Layout, Lod, Rect, layout};
use crate::rows::RowModel;
use crate::tree::{Kind, NodeId, Tree, generate};
use std::time::{Duration, Instant};

/// Arrow-key direction for treemap navigation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    /// Select the parent.
    Up,
    /// Select the first (largest) child.
    Down,
    /// Select the previous sibling.
    Left,
    /// Select the next sibling.
    Right,
}

/// Cache key: root, bounds rounded to whole pixels, level of detail.
#[derive(Clone, Copy, PartialEq, Debug)]
struct LayoutKey {
    root: NodeId,
    bounds: [i32; 4],
    lod: Lod,
}

/// Everything the prototypes render and mutate.
pub struct SpikeState {
    /// The synthetic file tree.
    pub tree: Tree,
    /// Visible rows of the tree view.
    pub rows: RowModel,
    /// Current treemap root.
    pub map_root: NodeId,
    /// Previous treemap roots (zoom-out stack).
    pub history: Vec<NodeId>,
    /// Selected node (shared by tree view and treemap).
    pub selected: Option<NodeId>,
    /// Node under the pointer in the treemap.
    pub hovered: Option<NodeId>,
    /// Path returned by the native directory chooser (display only).
    pub chosen_dir: Option<String>,
    /// Level-of-detail settings used for layouts.
    pub lod: Lod,
    /// Duration of the most recent (uncached) layout computation.
    pub last_layout_time: Duration,
    /// Number of layouts computed so far (cache misses).
    pub layout_runs: u64,
    cache: Option<(LayoutKey, Layout)>,
}

fn round_bounds(b: Rect) -> [i32; 4] {
    [
        b.x.round() as i32,
        b.y.round() as i32,
        b.w.round() as i32,
        b.h.round() as i32,
    ]
}

/// Formats a byte count with binary units, e.g. `1.50 MiB`.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u + 1 < UNITS.len() {
        v /= 1024.0;
        u += 1;
    }
    format!("{v:.2} {}", UNITS[u])
}

impl SpikeState {
    /// Generates a tree of `node_count` nodes and the initial view state.
    pub fn new(node_count: usize, seed: u64) -> Self {
        let tree = generate(node_count, seed);
        let rows = RowModel::new(&tree);
        Self {
            tree,
            rows,
            map_root: NodeId::ROOT,
            history: Vec::new(),
            selected: None,
            hovered: None,
            chosen_dir: None,
            lod: Lod::default(),
            last_layout_time: Duration::ZERO,
            layout_runs: 0,
            cache: None,
        }
    }

    /// Treemap layout for `bounds` (rounded to whole pixels), cached.
    ///
    /// Hover and selection never invalidate the cache; a change of
    /// `map_root`, `lod` or the rounded bounds does.
    pub fn layout(&mut self, bounds: Rect) -> &Layout {
        let rounded = round_bounds(bounds);
        let key = LayoutKey {
            root: self.map_root,
            bounds: rounded,
            lod: self.lod,
        };
        let hit = matches!(&self.cache, Some((k, _)) if *k == key);
        if !hit {
            let rect = Rect::new(
                rounded[0] as f32,
                rounded[1] as f32,
                rounded[2] as f32,
                rounded[3] as f32,
            );
            let start = Instant::now();
            let l = layout(&self.tree, self.map_root, rect, &self.lod);
            self.last_layout_time = start.elapsed();
            self.layout_runs += 1;
            self.cache = Some((key, l));
        }
        match &self.cache {
            Some((_, l)) => l,
            None => unreachable!("cache was filled above"),
        }
    }

    /// The cached layout, if any (does not compute).
    pub fn cached_layout(&self) -> Option<&Layout> {
        self.cache.as_ref().map(|(_, l)| l)
    }

    /// Updates `hovered` from a pointer position, using the cached layout.
    pub fn hover_at(&mut self, x: f32, y: f32) -> Option<NodeId> {
        self.hovered = self
            .cached_layout()
            .and_then(|l| l.hit_test(x, y).map(|i| l.cells[i].node))
            .flatten();
        self.hovered
    }

    /// Selects `id`, reveals it in the tree view and returns its row index.
    ///
    /// If `id` lies outside the current treemap root, the treemap zooms out
    /// (through the history, then to the tree root) until it contains `id`.
    pub fn select(&mut self, id: NodeId) -> usize {
        self.selected = Some(id);
        while !self.tree.contains(self.map_root, id) {
            self.map_root = self.history.pop().unwrap_or(NodeId::ROOT);
        }
        self.rows.reveal(&self.tree, id)
    }

    /// Selects the node shown in tree-view row `index`.
    pub fn select_row(&mut self, index: usize) -> Option<NodeId> {
        let id = self.rows.rows().get(index)?.id;
        self.select(id);
        Some(id)
    }

    /// Zooms the treemap into the selected directory (or the parent of a
    /// selected file). Returns true if the root changed.
    pub fn zoom_in(&mut self) -> bool {
        let Some(sel) = self.selected else {
            return false;
        };
        let target = if self.tree.kind(sel) == Kind::Dir && self.tree.has_children(sel) {
            sel
        } else {
            match self.tree.parent(sel) {
                Some(p) => p,
                None => return false,
            }
        };
        if target == self.map_root || !self.tree.contains(self.map_root, target) {
            return false;
        }
        self.history.push(self.map_root);
        self.map_root = target;
        true
    }

    /// Zooms out to the previous root, or to the parent when there is no
    /// history. Returns true if the root changed.
    pub fn zoom_out(&mut self) -> bool {
        let prev = self
            .history
            .pop()
            .or_else(|| self.tree.parent(self.map_root));
        match prev {
            Some(p) if p != self.map_root => {
                self.map_root = p;
                true
            }
            _ => false,
        }
    }

    /// Path from the tree root to the treemap root.
    pub fn breadcrumb(&self) -> Vec<(NodeId, &str)> {
        let mut v = Vec::new();
        let mut cur = Some(self.map_root);
        while let Some(c) = cur {
            v.push((c, self.tree.name(c)));
            cur = self.tree.parent(c);
        }
        v.reverse();
        v
    }

    /// Moves the selection in the treemap and returns the new row index.
    ///
    /// `Up` selects the parent (not above the treemap root), `Down` the
    /// largest child, `Left`/`Right` the previous/next sibling. Without a
    /// selection the treemap root is selected.
    pub fn move_selection(&mut self, dir: Direction) -> Option<usize> {
        let Some(cur) = self.selected else {
            return Some(self.select(self.map_root));
        };
        let t = &self.tree;
        let next = match dir {
            Direction::Up if cur != self.map_root => t.parent(cur),
            Direction::Up => None,
            Direction::Down => t.has_children(cur).then_some(NodeId(cur.0 + 1)),
            Direction::Left if cur != self.map_root => t.prev_sibling(cur),
            Direction::Right if cur != self.map_root => t.next_sibling(cur),
            Direction::Left | Direction::Right => None,
        };
        next.map(|id| self.select(id))
    }

    /// Multi-line tooltip text: name, size and file count.
    pub fn tooltip(&self, id: NodeId) -> String {
        let t = &self.tree;
        format!(
            "{}\n{}\n{} file{}",
            t.name(id),
            format_size(t.size(id)),
            t.files(id),
            if t.files(id) == 1 { "" } else { "s" }
        )
    }

    /// See [`format_size`].
    pub fn format_size(bytes: u64) -> String {
        format_size(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: Rect = Rect::new(0.0, 0.0, 800.0, 600.0);

    #[test]
    fn format_sizes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1536), "1.50 KiB");
        assert_eq!(format_size(5 * 1024 * 1024 * 1024), "5.00 GiB");
    }

    #[test]
    fn layout_cache_and_hover() {
        let mut s = SpikeState::new(20_000, 1);
        s.layout(B);
        assert_eq!(s.layout_runs, 1);
        s.layout(Rect::new(0.2, -0.2, 800.3, 599.8));
        assert_eq!(s.layout_runs, 1, "sub-pixel change must hit the cache");
        let hovered = s.hover_at(400.0, 300.0);
        assert!(hovered.is_some());
        s.select(hovered.unwrap());
        s.layout(B);
        assert_eq!(s.layout_runs, 1, "hover/selection never invalidate");
        s.layout(Rect::new(0.0, 0.0, 801.0, 600.0));
        assert_eq!(s.layout_runs, 2);
        assert_eq!(s.hover_at(-5.0, -5.0), None);
    }

    #[test]
    fn selection_sync_zoom_and_navigation() {
        let mut s = SpikeState::new(50_000, 5);
        let deep = (0..s.tree.len() as u32)
            .map(NodeId)
            .find(|&i| s.tree.depth(i) >= 5 && s.tree.kind(i) == Kind::File)
            .unwrap();
        let row = s.select(deep);
        assert_eq!(s.rows.rows()[row].id, deep);
        assert_eq!(s.select_row(row), Some(deep));
        assert_eq!(s.select_row(usize::MAX), None);

        // Zoom in on a file goes to its parent dir.
        assert!(s.zoom_in());
        assert_eq!(Some(s.map_root), s.tree.parent(deep));
        assert_eq!(s.breadcrumb().last().unwrap().0, s.map_root);
        assert_eq!(s.breadcrumb()[0].0, NodeId::ROOT);
        assert!(!s.zoom_in(), "already at the parent");
        assert!(s.zoom_out());
        assert_eq!(s.map_root, NodeId::ROOT);
        assert!(!s.zoom_out());

        // Keyboard navigation from the root.
        s.selected = None;
        assert_eq!(s.move_selection(Direction::Down), Some(0));
        assert_eq!(s.selected, Some(NodeId::ROOT));
        s.move_selection(Direction::Down);
        let first = NodeId(1);
        assert_eq!(s.selected, Some(first));
        assert!(s.move_selection(Direction::Right).is_some());
        let second = s.selected.unwrap();
        assert_eq!(s.tree.parent(second), Some(NodeId::ROOT));
        assert_ne!(second, first);
        s.move_selection(Direction::Left);
        assert_eq!(s.selected, Some(first));
        assert_eq!(s.move_selection(Direction::Left), None);
        s.move_selection(Direction::Up);
        assert_eq!(s.selected, Some(NodeId::ROOT));
        assert_eq!(s.move_selection(Direction::Up), None);
    }

    #[test]
    fn select_outside_root_zooms_out() {
        let mut s = SpikeState::new(20_000, 2);
        let a = s
            .tree
            .children(NodeId::ROOT)
            .find(|&c| s.tree.has_children(c))
            .unwrap();
        s.select(a);
        assert!(s.zoom_in());
        let other = s.tree.children(NodeId::ROOT).find(|&c| c != a).unwrap();
        s.select(other);
        assert_eq!(s.map_root, NodeId::ROOT);
    }

    #[test]
    fn tooltip_text() {
        let s = SpikeState::new(1_000, 1);
        let tip = s.tooltip(NodeId::ROOT);
        assert!(tip.starts_with("root\n"));
        assert!(tip.contains("files"));
    }
}
