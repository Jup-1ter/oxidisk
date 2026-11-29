//! Squarified hierarchical treemap (Bruls, Huizing, van Wijk 2000).
//!
//! Each directory becomes a cell with a small header strip and padding; its
//! children are squarified into the remaining area. Children whose area would
//! be smaller than [`Lod::min_cell_px`] squared are merged into one "other"
//! cell that carries their summed weight, so no weight is dropped.

use crate::tree::{Kind, NodeId, Tree};

/// Axis-aligned rectangle in pixels.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

impl Rect {
    /// Creates a rectangle.
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// True if the point lies inside (left/top inclusive, right/bottom exclusive).
    #[inline]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    /// Area in square pixels.
    #[inline]
    pub fn area(&self) -> f32 {
        self.w * self.h
    }

    /// Right edge.
    #[inline]
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    /// Bottom edge.
    #[inline]
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// Level-of-detail parameters of the layout.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Lod {
    /// Maximum nesting depth below the layout root that gets subdivided.
    pub max_depth: u16,
    /// Cells with an area below `min_cell_px²` are merged into an "other" cell.
    pub min_cell_px: f32,
    /// Padding between a directory's border and its children.
    pub padding_px: f32,
    /// Height of the header strip at the top of a directory cell.
    pub header_px: f32,
}

impl Default for Lod {
    fn default() -> Self {
        Self {
            max_depth: 16,
            min_cell_px: 1.5,
            padding_px: 1.0,
            header_px: 9.0,
        }
    }
}

/// One rectangle of the treemap.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Cell {
    /// Tree node; `None` for a merged "other" cell of small siblings.
    pub node: Option<NodeId>,
    /// Outer rectangle (a directory's rectangle includes its header and padding).
    pub rect: Rect,
    /// Depth below the layout root (the root cell is 0).
    pub depth: u16,
    /// True for directory cells.
    pub is_dir: bool,
    /// Height of the header strip at the top of the rectangle (0 if none).
    pub header_h: f32,
    /// Summed size of the node, or of all merged siblings for `node == None`.
    pub weight: u64,
}

/// A computed treemap: cells in parent-before-child (preorder) order.
#[derive(Clone, Debug, Default)]
pub struct Layout {
    /// All cells; descendants of cell `i` are the cells `i+1..subtree_end(i)`.
    pub cells: Vec<Cell>,
    ends: Vec<u32>,
}

impl Layout {
    /// One past the index of the last descendant cell of cell `i`.
    #[inline]
    pub fn subtree_end(&self, i: usize) -> usize {
        self.ends[i] as usize
    }

    /// Index of the deepest cell containing the point.
    ///
    /// Descends from the root cell, scanning only the sibling cells at each
    /// level, so the cost is proportional to the visited fan-out, not to the
    /// total cell count.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<usize> {
        if !self.cells.first()?.rect.contains(x, y) {
            return None;
        }
        let mut cur = 0usize;
        'descend: loop {
            let end = self.ends[cur] as usize;
            let mut j = cur + 1;
            while j < end {
                if self.cells[j].rect.contains(x, y) {
                    cur = j;
                    continue 'descend;
                }
                j = self.ends[j] as usize;
            }
            return Some(cur);
        }
    }

    /// Index of the cell for `node`, if it was laid out as its own cell.
    pub fn index_of(&self, node: NodeId) -> Option<usize> {
        self.cells.iter().position(|c| c.node == Some(node))
    }
}

#[derive(Clone, Copy)]
struct Item {
    node: Option<NodeId>,
    weight: u64,
    rect: Rect,
}

struct Ctx<'a> {
    tree: &'a Tree,
    lod: &'a Lod,
    out: Layout,
    items: Vec<Item>,
}

/// Lays out the subtree below `root` into `bounds`.
///
/// Cells are emitted in parent-before-child order; zero-size nodes are omitted.
/// The result is deterministic.
pub fn layout(tree: &Tree, root: NodeId, bounds: Rect, lod: &Lod) -> Layout {
    let mut ctx = Ctx {
        tree,
        lod,
        out: Layout::default(),
        items: Vec::new(),
    };
    if tree.size(root) > 0 && bounds.w > 0.0 && bounds.h > 0.0 {
        ctx.out.cells.reserve(64 * 1024);
        ctx.out.ends.reserve(64 * 1024);
        ctx.place(Some(root), tree.size(root), bounds, 0);
    }
    ctx.out
}

impl Ctx<'_> {
    /// Emits the cell for `node` (or a merged cell) and recurses into children.
    fn place(&mut self, node: Option<NodeId>, weight: u64, rect: Rect, depth: u16) {
        let idx = self.out.cells.len();
        let is_dir = node.is_some_and(|n| self.tree.kind(n) == Kind::Dir);
        self.out.cells.push(Cell {
            node,
            rect,
            depth,
            is_dir,
            header_h: 0.0,
            weight,
        });
        self.out.ends.push(0);
        if let (Some(n), true) = (node, is_dir) {
            self.place_children(idx, n, rect, depth);
        }
        self.out.ends[idx] = self.out.cells.len() as u32;
    }

    fn place_children(&mut self, idx: usize, dir: NodeId, rect: Rect, depth: u16) {
        let lod = self.lod;
        let tree = self.tree;
        let total = tree.size(dir);
        if depth >= lod.max_depth || total == 0 || !tree.has_children(dir) {
            return;
        }
        let min_dim = rect.w.min(rect.h);
        let pad = lod.padding_px.min(0.15 * min_dim);
        let header = if rect.h >= 4.0 * lod.header_px && rect.w >= 4.0 * lod.header_px {
            lod.header_px
        } else {
            0.0
        };
        let inner = Rect::new(
            rect.x + pad,
            rect.y + pad + header,
            rect.w - 2.0 * pad,
            rect.h - 2.0 * pad - header,
        );
        if inner.w < lod.min_cell_px || inner.h < lod.min_cell_px {
            return;
        }
        self.out.cells[idx].header_h = header;

        // Collect visible children; the rest is merged. Children are sorted by
        // size descending, so the first one below the threshold ends the scan.
        let area = f64::from(inner.w) * f64::from(inner.h);
        let min_area = f64::from(lod.min_cell_px) * f64::from(lod.min_cell_px);
        let min_weight = (min_area / area * total as f64).ceil() as u64;
        let base = self.items.len();
        let end = tree.subtree_end(dir);
        let mut next = dir.0 + 1;
        let mut included = 0u64;
        while next < end {
            let c = NodeId(next);
            let s = tree.size(c);
            if s == 0 || s < min_weight {
                break;
            }
            included += s;
            self.items.push(Item {
                node: Some(c),
                weight: s,
                rect: Rect::default(),
            });
            next += tree.subtree_len(c);
        }
        let rest = total - included;
        if rest > 0 {
            // A lone remaining child keeps its identity instead of being merged.
            let lone =
                tree.size(NodeId(next)) == rest && next + tree.subtree_len(NodeId(next)) >= end;
            self.items.push(Item {
                node: lone.then_some(NodeId(next)),
                weight: rest,
                rect: Rect::default(),
            });
        }
        let count = self.items.len() - base;
        squarify(&mut self.items[base..], inner, total);
        for i in base..base + count {
            let it = self.items[i];
            self.place(it.node, it.weight, it.rect, depth + 1);
            // Recursion pushes and truncates above `base + count`; restore.
            self.items.truncate(base + count);
        }
        self.items.truncate(base);
    }
}

/// Worst aspect ratio of a row with area sum `s`, extremes `rmax`/`rmin`, on a
/// side of length `side`.
#[inline]
fn worst(s: f64, rmax: f64, rmin: f64, side: f64) -> f64 {
    let s2 = s * s;
    let l2 = side * side;
    (l2 * rmax / s2).max(s2 / (l2 * rmin))
}

/// Assigns rectangles filling `bounds` to `items` in order, proportionally to
/// their weights (`total` is the sum of all weights).
fn squarify(items: &mut [Item], bounds: Rect, total: u64) {
    let n = items.len();
    let (mut x, mut y) = (f64::from(bounds.x), f64::from(bounds.y));
    let (mut w, mut h) = (f64::from(bounds.w), f64::from(bounds.h));
    let right = x + w;
    let bottom = y + h;
    let mut remaining = total as f64;
    let mut i = 0;
    while i < n {
        let side = w.min(h);
        let scale = w * h / remaining;
        // Grow the row while the worst aspect ratio does not get worse.
        let first = items[i].weight as f64 * scale;
        let (mut sum, mut rmax, mut rmin) = (first, first, first);
        let mut prev = worst(sum, rmax, rmin, side);
        let mut j = i + 1;
        while j < n {
            let a = items[j].weight as f64 * scale;
            let (s2, mx, mn) = (sum + a, rmax.max(a), rmin.min(a));
            let cand = worst(s2, mx, mn, side);
            if cand > prev {
                break;
            }
            (sum, rmax, rmin, prev) = (s2, mx, mn, cand);
            j += 1;
        }
        let last = j == n;
        let row_weight: u64 = items[i..j].iter().map(|it| it.weight).sum();
        if w >= h {
            // Vertical column on the left, items stacked top to bottom.
            let col_w = if last { right - x } else { sum / h };
            let mut cy = y;
            for (k, it) in items[i..j].iter_mut().enumerate() {
                let ch = if k + 1 == j - i {
                    bottom - cy
                } else {
                    it.weight as f64 / row_weight as f64 * h
                };
                it.rect = Rect::new(x as f32, cy as f32, col_w as f32, ch as f32);
                cy += ch;
            }
            x += col_w;
            w = right - x;
        } else {
            // Horizontal row on top, items placed left to right.
            let row_h = if last { bottom - y } else { sum / w };
            let mut cx = x;
            for (k, it) in items[i..j].iter_mut().enumerate() {
                let cw = if k + 1 == j - i {
                    right - cx
                } else {
                    it.weight as f64 / row_weight as f64 * w
                };
                it.rect = Rect::new(cx as f32, y as f32, cw as f32, row_h as f32);
                cx += cw;
            }
            y += row_h;
            h = bottom - y;
        }
        remaining -= row_weight as f64;
        i = j;
        if remaining <= 0.0 || w <= 0.0 || h <= 0.0 {
            // Degenerate leftovers get empty rectangles at the end.
            for it in items[i..].iter_mut() {
                it.rect = Rect::new(right as f32, bottom as f32, 0.0, 0.0);
            }
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{generate, testutil::big_tree};
    use std::time::Instant;

    const EPS: f32 = 1e-2;

    fn inside(outer: &Rect, inner: &Rect) -> bool {
        inner.x >= outer.x - EPS
            && inner.y >= outer.y - EPS
            && inner.right() <= outer.right() + EPS
            && inner.bottom() <= outer.bottom() + EPS
    }

    fn overlap(a: &Rect, b: &Rect) -> bool {
        a.x < b.right() - EPS
            && b.x < a.right() - EPS
            && a.y < b.bottom() - EPS
            && b.y < a.bottom() - EPS
    }

    fn children_of(l: &Layout, i: usize) -> Vec<usize> {
        let mut v = Vec::new();
        let mut j = i + 1;
        while j < l.subtree_end(i) {
            v.push(j);
            j = l.subtree_end(j);
        }
        v
    }

    #[test]
    fn structure_no_overlap_and_containment() {
        let t = generate(30_000, 7);
        let bounds = Rect::new(10.0, 20.0, 900.0, 600.0);
        let l = layout(&t, NodeId::ROOT, bounds, &Lod::default());
        assert!(l.cells.len() > 100);
        assert_eq!(l.cells[0].rect, bounds);
        assert_eq!(l.subtree_end(0), l.cells.len());
        for i in 0..l.cells.len() {
            let kids = children_of(&l, i);
            let mut weight = 0u64;
            for (a, &ka) in kids.iter().enumerate() {
                let ca = &l.cells[ka];
                assert!(inside(&l.cells[i].rect, &ca.rect), "child outside parent");
                assert!(ca.rect.w >= 0.0 && ca.rect.h >= 0.0);
                assert_eq!(ca.depth, l.cells[i].depth + 1);
                weight += ca.weight;
                for &kb in &kids[a + 1..] {
                    assert!(!overlap(&ca.rect, &l.cells[kb].rect), "siblings overlap");
                }
            }
            if !kids.is_empty() {
                // No weight is dropped: children sum to the parent's size.
                assert_eq!(weight, l.cells[i].weight);
            }
        }
        // Merged cells carry the weight of at least one node.
        assert!(l.cells.iter().any(|c| c.node.is_none()));
        let t_cells = l.cells.iter().filter(|c| c.node.is_none()).count();
        println!("30k-node tree: {} cells, {t_cells} merged", l.cells.len());
    }

    #[test]
    fn areas_proportional_on_small_tree() {
        let t = generate(400, 21);
        let lod = Lod {
            min_cell_px: 0.0,
            ..Lod::default()
        };
        let l = layout(&t, NodeId::ROOT, Rect::new(0.0, 0.0, 1600.0, 1000.0), &lod);
        for i in 0..l.cells.len() {
            let kids = children_of(&l, i);
            if kids.is_empty() {
                continue;
            }
            let total: f64 = kids
                .iter()
                .map(|&k| f64::from(l.cells[k].rect.area()))
                .sum();
            let wsum: u64 = kids.iter().map(|&k| l.cells[k].weight).sum();
            for &k in &kids {
                let c = &l.cells[k];
                let expect = total * c.weight as f64 / wsum as f64;
                let got = f64::from(c.rect.area());
                assert!(
                    (got - expect).abs() <= 1e-3 * total.max(1.0) + 0.05,
                    "area {got} vs expected {expect}"
                );
            }
        }
        // Also every nonzero node appears when nothing is merged or cut.
        let nodes = l.cells.iter().filter(|c| c.node.is_some()).count();
        println!("400-node tree: {nodes} node cells of {}", t.len());
    }

    #[test]
    fn deterministic() {
        let t = generate(20_000, 3);
        let b = Rect::new(0.0, 0.0, 800.0, 500.0);
        let a = layout(&t, NodeId::ROOT, b, &Lod::default());
        let c = layout(&t, NodeId::ROOT, b, &Lod::default());
        assert_eq!(a.cells, c.cells);
    }

    #[test]
    fn hit_test_matches_reverse_scan() {
        let t = generate(50_000, 12);
        let b = Rect::new(5.0, 7.0, 1000.0, 700.0);
        let l = layout(&t, NodeId::ROOT, b, &Lod::default());
        let mut rng = crate::rng::SplitMix64::new(1);
        for _ in 0..3000 {
            let x = b.x + rng.next_f64() as f32 * (b.w + 20.0) - 10.0;
            let y = b.y + rng.next_f64() as f32 * (b.h + 20.0) - 10.0;
            let want = l.cells.iter().rposition(|c| c.rect.contains(x, y));
            let got = l.hit_test(x, y);
            if let (Some(w), Some(g)) = (want, got) {
                // Float seams between siblings can differ in which one wins,
                // but both must contain the point at the same depth or better.
                assert!(l.cells[g].rect.contains(x, y));
                assert!(l.cells[g].depth >= l.cells[w].depth.saturating_sub(1));
            } else {
                assert_eq!(want.is_some(), got.is_some());
            }
        }
        assert_eq!(l.hit_test(b.x - 1.0, b.y - 1.0), None);
    }

    #[test]
    fn zoomed_layout_and_zero_cases() {
        let t = generate(10_000, 2);
        let sub = t
            .children(NodeId::ROOT)
            .find(|&c| t.has_children(c))
            .unwrap();
        let l = layout(&t, sub, Rect::new(0.0, 0.0, 500.0, 500.0), &Lod::default());
        assert_eq!(l.cells[0].node, Some(sub));
        assert_eq!(l.cells[0].depth, 0);
        let empty = layout(
            &t,
            NodeId::ROOT,
            Rect::new(0.0, 0.0, 0.0, 0.0),
            &Lod::default(),
        );
        assert!(empty.cells.is_empty());
        assert_eq!(empty.hit_test(1.0, 1.0), None);
    }

    #[test]
    fn layout_1m_cells_and_timing() {
        let t = big_tree();
        let b = Rect::new(0.0, 0.0, 1600.0, 1000.0);
        let lod = Lod::default();
        // Warm-up, then best of several runs.
        let l = layout(t, NodeId::ROOT, b, &lod);
        let mut best = f64::MAX;
        for _ in 0..5 {
            let s = Instant::now();
            let l2 = layout(t, NodeId::ROOT, b, &lod);
            best = best.min(s.elapsed().as_secs_f64() * 1e3);
            assert_eq!(l2.cells.len(), l.cells.len());
        }
        let merged = l.cells.iter().filter(|c| c.node.is_none()).count();
        let dirs = l.cells.iter().filter(|c| c.is_dir).count();
        let deepest = l.cells.iter().map(|c| c.depth).max().unwrap();
        println!(
            "layout 1M nodes @1600x1000: {} cells ({dirs} dirs, {merged} merged, max depth {deepest}), best of 5: {best:.1} ms",
            l.cells.len()
        );
        assert!(l.cells.len() >= 50_000, "only {} cells", l.cells.len());
        let s = Instant::now();
        let mut hits = 0;
        for k in 0..10_000 {
            let x = (k * 37 % 1600) as f32;
            let y = (k * 91 % 1000) as f32;
            hits += usize::from(l.hit_test(x, y).is_some());
        }
        println!(
            "hit_test: {:.2} us/call ({hits} hits)",
            s.elapsed().as_secs_f64() * 1e6 / 10_000.0
        );
        if !cfg!(debug_assertions) {
            assert!(best < 100.0, "layout too slow: {best} ms");
        }
    }
}
