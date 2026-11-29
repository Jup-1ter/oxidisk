//! Hierarchical squarified layout with level of detail, hit testing and lookups.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::hash::Hash;
use std::iter;
use std::ops::Range;

use crate::geom::{Lod, Point, Rect};
use crate::num::{to_f32, weight_to_f64};
use crate::squarify::{Edges, squarify};

/// A weighted hierarchy to lay out. The snapshot implements it once per area metric; tests
/// and benchmarks implement it for synthetic data.
///
/// `children` returns an iterator (rather than a slice or a callback) because it needs no
/// allocation and no contiguous child storage: a preorder snapshot with subtree ranges, an
/// arena with child vectors and a procedural tree all fit with static dispatch. A callback
/// would be equally fast but cannot be consumed lazily; a slice would force every
/// implementation to materialize child ids. The cost is that the trait is not object safe.
///
/// Contract: `weight` is O(1) (aggregates are precomputed) and stable for the duration of one
/// [`layout`] call. A branch's own weight is only reported in its [`Cell`]; the space inside a
/// branch is divided according to the weights of its *children*, so the two need not agree.
pub trait WeightTree {
    /// Node identifier. Cheap to copy; used as a key in [`Layout::rect_of`].
    type Id: Copy + Eq + Hash;

    /// Weight of a node. Zero means "not shown": the node is omitted from the layout.
    fn weight(&self, id: Self::Id) -> u64;

    /// Children of a node, in any order. Layout sorts them by weight itself.
    fn children(&self, id: Self::Id) -> impl Iterator<Item = Self::Id>;
}

/// How a [`Cell`] is drawn and what it stands for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CellKind {
    /// A node drawn as one solid rectangle: a file, an empty directory, or a directory that
    /// level of detail did not expand (depth limit or too small).
    Leaf,
    /// A node that was expanded: its rectangle holds a header strip and child cells.
    Branch,
    /// A synthetic cell merging the siblings that were too small to draw. `node` is `None`
    /// and `weight` is the sum of the merged weights.
    Other,
}

/// One rectangle of a [`Layout`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell<Id> {
    /// The node this cell draws; `None` for [`CellKind::Other`].
    pub node: Option<Id>,
    /// Outer rectangle, including a branch's padding and header.
    pub rect: Rect,
    /// Depth below the layout root (the root is 0).
    pub depth: u16,
    /// The node's weight, or the summed weight of the merged nodes for `Other`.
    pub weight: u64,
    /// Drawing role.
    pub kind: CellKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Links {
    parent: Option<usize>,
    children: Range<usize>,
}

/// The result of [`layout`]: cells in breadth-first order, so every parent precedes its
/// children and the children of one cell occupy a contiguous index range.
#[derive(Clone, Debug)]
pub struct Layout<Id> {
    cells: Vec<Cell<Id>>,
    links: Vec<Links>,
    index: HashMap<Id, usize>,
}

impl<Id: Copy + Eq + Hash> Layout<Id> {
    /// All cells, parents before children (breadth-first). Empty when the root has weight
    /// zero or the bounds are invalid. Index 0 is the root cell.
    #[must_use]
    pub fn cells(&self) -> &[Cell<Id>] {
        &self.cells
    }

    /// The cell at `index`, if any.
    #[must_use]
    pub fn cell(&self, index: usize) -> Option<&Cell<Id>> {
        self.cells.get(index)
    }

    /// Index range of the children of the cell at `index`; empty for leaves and for an
    /// out-of-range index. Children are ordered by weight descending, ties in input order.
    #[must_use]
    pub fn children(&self, index: usize) -> Range<usize> {
        self.links
            .get(index)
            .map_or(0..0, |links| links.children.clone())
    }

    /// Index of the parent cell; `None` for the root and for an out-of-range index.
    #[must_use]
    pub fn parent(&self, index: usize) -> Option<usize> {
        self.links.get(index).and_then(|links| links.parent)
    }

    /// Indices of the ancestors of the cell at `index`, nearest first, ending with the root
    /// (index 0). Used for parent highlighting.
    pub fn ancestors(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        iter::successors(self.parent(index), |&i| self.parent(i))
    }

    /// Index of the deepest cell containing `p`.
    ///
    /// Descends from the root through the child index ranges, so the cost is the sum of the
    /// sibling counts along one path, not the total number of cells. Rectangles are half-open
    /// (see [`Rect::contains`]); a point inside a branch's padding or header resolves to the
    /// branch itself.
    #[must_use]
    pub fn hit_test_index(&self, p: Point) -> Option<usize> {
        if !self.cells.first()?.rect.contains(p) {
            return None;
        }
        let mut current = 0;
        loop {
            let range = self.children(current);
            let start = range.start;
            let hit = self.cells[range]
                .iter()
                .position(|cell| cell.rect.contains(p));
            match hit {
                Some(offset) => current = start + offset,
                None => return Some(current),
            }
        }
    }

    /// The deepest cell containing `p`, or `None` outside the root rectangle.
    #[must_use]
    pub fn hit_test(&self, p: Point) -> Option<&Cell<Id>> {
        self.hit_test_index(p).map(|i| &self.cells[i])
    }

    /// Index of the cell drawing `id`, if the node is part of the layout. Nodes hidden by
    /// level of detail (merged into `Other` or inside an unexpanded leaf) are not found.
    #[must_use]
    pub fn index_of(&self, id: Id) -> Option<usize> {
        self.index.get(&id).copied()
    }

    /// Rectangle of the cell drawing `id`, for zoom animation and selection highlight.
    #[must_use]
    pub fn rect_of(&self, id: Id) -> Option<Rect> {
        self.index_of(id).map(|i| self.cells[i].rect)
    }
}

/// Rectangle available to the children of a branch occupying `outer`.
fn content_edges(outer: Edges, lod: &Lod) -> Edges {
    let pad = f64::from(lod.padding_px.max(0.0));
    let header = f64::from(lod.header_px.max(0.0));
    Edges {
        x0: outer.x0 + pad,
        y0: outer.y0 + pad + header,
        x1: outer.x1 - pad,
        y1: outer.y1 - pad,
    }
}

const fn to_rect(e: Edges) -> Rect {
    Rect {
        min: Point::new(to_f32(e.x0), to_f32(e.y0)),
        max: Point::new(to_f32(e.x1), to_f32(e.y1)),
    }
}

/// Reusable buffers for one layout run.
struct Scratch<Id> {
    /// Visible children of the node being expanded, in input order.
    kept: Vec<(Id, u64)>,
    weights: Vec<f64>,
}

/// Lays out the subtree under `root` inside `bounds`.
///
/// Algorithm: squarified treemap, applied hierarchically and breadth-first. For each node whose
/// area is large enough, the children with non-zero weight are sorted by weight descending
/// (a stable sort: **ties keep the order in which `children` yielded them**, so the caller
/// controls determinism) and tiled into the node's content rectangle (its rectangle minus
/// `padding_px` on all sides and a `header_px` strip on top). Children whose ideal area is
/// below `min_cell_px²` are summed into one trailing [`CellKind::Other`] cell, so level of
/// detail never loses weight. A node is expanded only if `depth < max_depth`, its content
/// rectangle has both sides of at least `min_cell_px`, and at least one child is large enough
/// to be drawn; otherwise it stays a [`CellKind::Leaf`] and its subtree is never visited.
/// Work is therefore bounded by the number of produced cells (plus, for each expanded node,
/// one pass over its children).
///
/// The output is a pure function of the inputs. Returns an empty layout when `bounds` is not
/// a finite, positive-size rectangle or when the root's weight is zero.
///
/// ```
/// use disk_treemap::{layout, Lod, Rect, WeightTree};
///
/// /// Node 0 is the root; nodes 1 and 2 are its children.
/// struct Tiny;
/// impl WeightTree for Tiny {
///     type Id = u8;
///     fn weight(&self, id: u8) -> u64 { [3, 2, 1][usize::from(id)] }
///     fn children(&self, id: u8) -> impl Iterator<Item = u8> {
///         if id == 0 { 1..3 } else { 0..0 }
///     }
/// }
///
/// let lod = Lod { padding_px: 0.0, header_px: 0.0, ..Lod::default() };
/// let result = layout(&Tiny, 0, Rect::from_xywh(0.0, 0.0, 30.0, 10.0), &lod);
/// assert_eq!(result.cells().len(), 3);
/// assert_eq!(result.rect_of(1).map(|r| r.width()), Some(20.0));
/// ```
#[must_use]
pub fn layout<T: WeightTree>(tree: &T, root: T::Id, bounds: Rect, lod: &Lod) -> Layout<T::Id> {
    let mut out = Layout {
        cells: Vec::new(),
        links: Vec::new(),
        index: HashMap::new(),
    };
    let root_weight = tree.weight(root);
    if !bounds.is_valid() || root_weight == 0 {
        return out;
    }

    let root_edges = Edges {
        x0: f64::from(bounds.min.x),
        y0: f64::from(bounds.min.y),
        x1: f64::from(bounds.max.x),
        y1: f64::from(bounds.max.y),
    };
    // Exact (f64) edges of each cell, parallel to `out.cells`; needed to expand a cell.
    let mut exact = vec![root_edges];
    out.cells.push(Cell {
        node: Some(root),
        rect: bounds,
        depth: 0,
        weight: root_weight,
        kind: CellKind::Leaf,
    });
    out.links.push(Links {
        parent: None,
        children: 0..0,
    });

    let mut scratch = Scratch {
        kept: Vec::new(),
        weights: Vec::new(),
    };
    let mut next = 0;
    while next < out.cells.len() {
        expand(tree, lod, next, &mut out, &mut exact, &mut scratch);
        next += 1;
    }

    out.index.reserve(out.cells.len());
    for (i, cell) in out.cells.iter().enumerate() {
        if let Some(id) = cell.node {
            out.index.insert(id, i);
        }
    }
    out
}

/// Expands the cell at `at` into child cells if level of detail allows.
fn expand<T: WeightTree>(
    tree: &T,
    lod: &Lod,
    at: usize,
    out: &mut Layout<T::Id>,
    exact: &mut Vec<Edges>,
    scratch: &mut Scratch<T::Id>,
) {
    let cell = out.cells[at];
    let Some(node) = cell.node else { return };
    if cell.depth >= lod.max_depth {
        return;
    }
    let content = content_edges(exact[at], lod);
    let (w, h) = (content.width(), content.height());
    let min_px = f64::from(lod.min_cell_px.max(0.0));
    if w.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
        || h.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
        || w < min_px
        || h < min_px
    {
        return;
    }

    scratch.kept.clear();
    let mut total = 0.0;
    for child in tree.children(node) {
        let weight = tree.weight(child);
        if weight > 0 {
            total += weight_to_f64(weight);
            scratch.kept.push((child, weight));
        }
    }
    if scratch.kept.is_empty() {
        return;
    }

    // Children whose ideal area is below min_px² merge into "other". The test is monotone in
    // the weight, so one pass splits the list; only the large part is sorted.
    let area_per_weight = w * h / total;
    let min_area = min_px * min_px;
    let mut other_weight: u64 = 0;
    let mut other_count = 0_usize;
    scratch.kept.retain(|&(_, weight)| {
        if weight_to_f64(weight) * area_per_weight < min_area {
            other_weight = other_weight.saturating_add(weight);
            other_count += 1;
            false
        } else {
            true
        }
    });
    if scratch.kept.is_empty() {
        return;
    }
    // Stable: equal weights keep the order `children` yielded them in.
    scratch.kept.sort_by_key(|&(_, weight)| Reverse(weight));

    scratch.weights.clear();
    scratch.weights.extend(
        scratch
            .kept
            .iter()
            .map(|&(_, weight)| weight_to_f64(weight)),
    );
    if other_count > 0 {
        scratch.weights.push(weight_to_f64(other_weight));
    }

    let first = out.cells.len();
    let depth = cell.depth + 1;
    let kept = &scratch.kept;
    squarify(&scratch.weights, content, |i, edges| {
        let (node, weight, kind) = match kept.get(i) {
            Some(&(id, weight)) => (Some(id), weight, CellKind::Leaf),
            None => (None, other_weight, CellKind::Other),
        };
        out.cells.push(Cell {
            node,
            rect: to_rect(edges),
            depth,
            weight,
            kind,
        });
        out.links.push(Links {
            parent: Some(at),
            children: 0..0,
        });
        exact.push(edges);
    });
    out.cells[at].kind = CellKind::Branch;
    out.links[at].children = first..out.cells.len();
}
