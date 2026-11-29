//! Behaviour and property tests for the treemap engine (docs/testing.md §4).
//!
//! The synthetic tree, the geometric invariants and the brute-force hit test live here; the
//! property tests feed random trees, bounds and level-of-detail settings through them.

#![expect(
    clippy::expect_used,
    reason = "test helpers assert structural invariants with expect; they are not #[test] fns"
)]
#![expect(
    clippy::cast_precision_loss,
    reason = "test oracle: weights are far below 2^53 and tolerances are loose"
)]
#![expect(
    clippy::suboptimal_flops,
    reason = "test oracle arithmetic stays readable instead of using mul_add"
)]

use std::cell::Cell as Counter;
use std::sync::Arc;

use disk_treemap::{Cell, CellKind, Layout, LayoutCache, Lod, Point, Rect, WeightTree, layout};
use proptest::prelude::*;

// ---------------------------------------------------------------------------------------
// Synthetic tree
// ---------------------------------------------------------------------------------------

#[derive(Debug)]
struct Node {
    children: Vec<usize>,
    weight: u64,
}

/// Arena tree; node 0 is the root. Counts `children` calls to check bounded work.
#[derive(Debug)]
struct TestTree {
    nodes: Vec<Node>,
    children_calls: Counter<usize>,
}

impl TestTree {
    /// `parents[k]` is the parent of node `k + 1` and must be `<= k`. `own[i]` is the node's
    /// own weight; a node's reported weight is its own plus its descendants' (aggregation).
    fn from_parents(parents: &[usize], own: &[u64]) -> Self {
        let mut nodes: Vec<Node> = own
            .iter()
            .map(|&weight| Node {
                children: Vec::new(),
                weight,
            })
            .collect();
        for (k, &parent) in parents.iter().enumerate() {
            nodes[parent].children.push(k + 1);
        }
        for i in (1..nodes.len()).rev() {
            let parent = parents[i - 1];
            let w = nodes[i].weight;
            nodes[parent].weight += w;
        }
        Self {
            nodes,
            children_calls: Counter::new(0),
        }
    }

    /// Root with the given leaf children (the root's weight is their sum).
    fn star(weights: &[u64]) -> Self {
        let parents = vec![0; weights.len()];
        let mut own = vec![0];
        own.extend_from_slice(weights);
        Self::from_parents(&parents, &own)
    }

    /// Positive-weight children of `id`, in input order.
    fn visible_children(&self, id: usize) -> Vec<usize> {
        self.nodes[id]
            .children
            .iter()
            .copied()
            .filter(|&c| self.nodes[c].weight > 0)
            .collect()
    }
}

impl WeightTree for TestTree {
    type Id = usize;

    fn weight(&self, id: usize) -> u64 {
        self.nodes[id].weight
    }

    fn children(&self, id: usize) -> impl Iterator<Item = usize> {
        self.children_calls.set(self.children_calls.get() + 1);
        self.nodes[id].children.iter().copied()
    }
}

const fn no_gap_lod() -> Lod {
    Lod {
        max_depth: 16,
        min_cell_px: 0.0,
        padding_px: 0.0,
        header_px: 0.0,
    }
}

const fn rect(w: f32, h: f32) -> Rect {
    Rect::from_xywh(0.0, 0.0, w, h)
}

// ---------------------------------------------------------------------------------------
// Invariants
// ---------------------------------------------------------------------------------------

/// Pixel tolerance for edge positions (f32 rounding at coordinates up to a few thousand).
const EPS: f64 = 1e-2;

fn edges(r: &Rect) -> (f64, f64, f64, f64) {
    (
        f64::from(r.min.x),
        f64::from(r.min.y),
        f64::from(r.max.x),
        f64::from(r.max.y),
    )
}

/// Content rectangle of a branch, derived independently of the engine.
fn content_of(outer: &Rect, lod: &Lod) -> (f64, f64, f64, f64) {
    let (x0, y0, x1, y1) = edges(outer);
    let pad = f64::from(lod.padding_px);
    let header = f64::from(lod.header_px);
    (x0 + pad, y0 + pad + header, x1 - pad, y1 - pad)
}

fn overlap(a: &Rect, b: &Rect) -> (f64, f64) {
    let (ax0, ay0, ax1, ay1) = edges(a);
    let (bx0, by0, bx1, by1) = edges(b);
    (ax1.min(bx1) - ax0.max(bx0), ay1.min(by1) - ay0.max(by0))
}

/// Asserts every structural and geometric invariant of a layout of `tree`.
fn check_layout(tree: &TestTree, lay: &Layout<usize>, bounds: Rect, lod: &Lod) {
    let cells = lay.cells();
    if tree.weight(0) == 0 {
        assert!(
            cells.is_empty(),
            "zero-weight root must give an empty layout"
        );
        return;
    }
    assert_eq!(cells[0].rect, bounds);
    assert_eq!(cells[0].depth, 0);
    assert_eq!(cells[0].node, Some(0));
    assert!(lay.parent(0).is_none());

    // Breadth-first structure: child ranges of consecutive cells tile 1..len in order.
    let mut expected_next = 1;
    for (i, cell) in cells.iter().enumerate() {
        let range = lay.children(i);
        if range.is_empty() {
            assert_ne!(cell.kind, CellKind::Branch, "branch without children");
            continue;
        }
        assert_eq!(range.start, expected_next, "child ranges are contiguous");
        expected_next = range.end;
        check_children(tree, lay, i, lod);
    }
    assert_eq!(expected_next, cells.len(), "every cell is somebody's child");

    // Zero-weight nodes are omitted; present nodes round-trip through rect_of.
    for (id, node) in tree.nodes.iter().enumerate() {
        if node.weight == 0 {
            assert!(lay.rect_of(id).is_none(), "zero weight node {id} present");
        }
    }
    for (i, cell) in cells.iter().enumerate() {
        assert!(cell.weight > 0, "zero weight cell");
        if let Some(id) = cell.node {
            assert_eq!(lay.index_of(id), Some(i));
            assert_eq!(cell.weight, tree.weight(id));
        }
        assert!(cell.rect.max.x >= cell.rect.min.x && cell.rect.max.y >= cell.rect.min.y);
    }
}

fn check_children(tree: &TestTree, lay: &Layout<usize>, at: usize, lod: &Lod) {
    let parent = lay.cells()[at];
    let range = lay.children(at);
    let kids = &lay.cells()[range.clone()];
    let id = parent.node.expect("only real nodes are expanded");
    assert_eq!(parent.kind, CellKind::Branch);
    assert!(parent.depth < lod.max_depth, "expanded beyond max_depth");

    let (cx0, cy0, cx1, cy1) = content_of(&parent.rect, lod);
    let (cw, ch) = (cx1 - cx0, cy1 - cy0);
    let content_area = cw * ch;
    let min_px = f64::from(lod.min_cell_px);
    assert!(
        cw >= min_px - EPS && ch >= min_px - EPS,
        "expanded a node whose content is below min_cell_px"
    );

    let visible = tree.visible_children(id);
    let total: u64 = visible.iter().map(|&c| tree.weight(c)).sum();
    let mut summed_weight = 0;
    let mut summed_area = 0.0;
    let mut others = 0;
    let mut prev: Option<(u64, usize)> = None;
    for (offset, kid) in kids.iter().enumerate() {
        assert_eq!(lay.parent(range.start + offset), Some(at));
        assert_eq!(kid.depth, parent.depth + 1);
        summed_weight += kid.weight;
        let (x0, y0, x1, y1) = edges(&kid.rect);
        // Inside the parent's content area (so inside the parent, respecting padding/header).
        assert!(
            x0 >= cx0 - EPS && y0 >= cy0 - EPS && x1 <= cx1 + EPS && y1 <= cy1 + EPS,
            "child {kid:?} outside content ({cx0},{cy0},{cx1},{cy1})"
        );
        assert!(parent.rect.contains_rect(&kid.rect));
        let area = kid.rect.area();
        summed_area += area;
        let perimeter = (x1 - x0) + (y1 - y0);
        let tolerance = perimeter * 2e-3 + content_area * 1e-6 + 1e-6;
        let ideal = content_area * kid.weight as f64 / total as f64;
        assert!(
            (area - ideal).abs() <= tolerance,
            "area {area} vs ideal {ideal} (tolerance {tolerance}) for {kid:?}"
        );
        // LOD: no drawn node is smaller than min_cell_px² (by ideal area). The merged
        // "other" cell is exempt: it carries the weight of everything that was too small.
        if kid.kind != CellKind::Other {
            assert!(ideal + tolerance >= min_px.powi(2), "cell below min size");
        }
        match kid.kind {
            CellKind::Other => {
                others += 1;
                assert!(kid.node.is_none());
                assert_eq!(offset + 1, kids.len(), "Other cell must come last");
            }
            CellKind::Leaf | CellKind::Branch => {
                let node = kid.node.expect("non-other cells carry a node");
                assert!(visible.contains(&node));
                // Sorted by weight descending; ties keep input (ascending id) order.
                if let Some((w, n)) = prev {
                    assert!(w > kid.weight || (w == kid.weight && n < node));
                }
                prev = Some((kid.weight, node));
            }
        }
    }
    assert!(others <= 1);
    // LOD never drops weight: merged cells carry the sum.
    assert_eq!(summed_weight, total, "weight lost under {id}");
    // The children tile the content area exactly (up to rounding).
    assert!(
        (summed_area - content_area).abs() <= content_area * 1e-3 + 1.0,
        "areas {summed_area} vs content {content_area}"
    );
    // No overlaps among siblings.
    for (a, ka) in kids.iter().enumerate() {
        for kb in &kids[a + 1..] {
            let (ow, oh) = overlap(&ka.rect, &kb.rect);
            assert!(ow <= EPS || oh <= EPS, "overlap {ka:?} / {kb:?}");
        }
    }
}

/// Deepest cell containing `p` by scanning every cell.
fn brute_force_hit(lay: &Layout<usize>, p: Point) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, cell) in lay.cells().iter().enumerate() {
        if cell.rect.contains(p) && best.is_none_or(|b| cell.depth > lay.cells()[b].depth) {
            best = Some(i);
        }
    }
    best
}

// ---------------------------------------------------------------------------------------
// Property tests
// ---------------------------------------------------------------------------------------

fn arb_weight() -> impl Strategy<Value = u64> {
    prop_oneof![
        3 => Just(0_u64),
        4 => 1_u64..100,
        3 => 1_u64..(1 << 20),
        1 => 1_u64..(1 << 40),
    ]
}

fn arb_tree() -> impl Strategy<Value = TestTree> {
    (1_usize..150).prop_flat_map(|n| {
        (
            1_usize..=n,
            prop::collection::vec(any::<usize>(), n - 1),
            prop::collection::vec(arb_weight(), n),
        )
            .prop_map(|(window, raw, own)| {
                // A small window makes deep chains, a large one wide shallow trees.
                let parents: Vec<usize> = raw
                    .iter()
                    .enumerate()
                    .map(|(k, &r)| k - r % window.min(k + 1))
                    .collect();
                TestTree::from_parents(&parents, &own)
            })
    })
}

fn arb_bounds() -> impl Strategy<Value = Rect> {
    (
        -100.0_f32..100.0,
        -100.0_f32..100.0,
        1.0_f32..2500.0,
        1.0_f32..1500.0,
    )
        .prop_map(|(x, y, w, h)| Rect::from_xywh(x, y, w, h))
}

fn arb_lod() -> impl Strategy<Value = Lod> {
    (
        0_u16..10,
        prop_oneof![Just(0.0_f32), 0.0_f32..12.0],
        prop_oneof![Just(0.0_f32), 0.0_f32..4.0],
        prop_oneof![Just(0.0_f32), 0.0_f32..16.0],
    )
        .prop_map(|(max_depth, min_cell_px, padding_px, header_px)| Lod {
            max_depth,
            min_cell_px,
            padding_px,
            header_px,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    // covers: MAP-004, MAP-005 (no overlaps, containment, non-negative sizes, proportional
    // area, tiling, zero weights omitted, merged cells carry the sum, depth and size LOD)
    #[test]
    fn geometry_invariants(tree in arb_tree(), bounds in arb_bounds(), lod in arb_lod()) {
        let lay = layout(&tree, 0, bounds, &lod);
        check_layout(&tree, &lay, bounds, &lod);
    }

    // covers: MAP-004 (deterministic output for equal input), MAP-005 (bounded work)
    #[test]
    fn deterministic_and_bounded(tree in arb_tree(), bounds in arb_bounds(), lod in arb_lod()) {
        let first = layout(&tree, 0, bounds, &lod);
        tree.children_calls.set(0);
        let second = layout(&tree, 0, bounds, &lod);
        prop_assert_eq!(first.cells(), second.cells());
        // At most one `children` call per cell: unexpanded and tiny nodes are never visited.
        prop_assert!(tree.children_calls.get() <= second.cells().len());
    }

    // covers: MAP-005 (hit testing on laid-out cells; agrees with a linear scan)
    #[test]
    fn hit_test_matches_brute_force(
        tree in arb_tree(),
        bounds in arb_bounds(),
        lod in arb_lod(),
        probes in prop::collection::vec((0.0_f32..1.0, 0.0_f32..1.0), 24),
    ) {
        let lay = layout(&tree, 0, bounds, &lod);
        let mut points: Vec<Point> = probes
            .iter()
            .map(|&(u, v)| Point::new(
                bounds.min.x - 5.0 + u * (bounds.width() + 10.0),
                bounds.min.y - 5.0 + v * (bounds.height() + 10.0),
            ))
            .collect();
        // Cell corners and centres exercise shared edges.
        for cell in lay.cells().iter().take(40) {
            points.push(cell.rect.min);
            points.push(Point::new(
                cell.rect.min.x + cell.rect.width() / 2.0,
                cell.rect.min.y + cell.rect.height() / 2.0,
            ));
        }
        for p in points {
            prop_assert_eq!(lay.hit_test_index(p), brute_force_hit(&lay, p), "point {:?}", p);
            let via_cell = lay.hit_test(p).copied();
            prop_assert_eq!(via_cell, brute_force_hit(&lay, p).map(|i| lay.cells()[i]));
        }
    }

    // covers: MAP-004 (hierarchical: ancestors lead to the root through containing cells)
    #[test]
    fn ancestors_contain_descendants(tree in arb_tree(), bounds in arb_bounds(), lod in arb_lod()) {
        let lay = layout(&tree, 0, bounds, &lod);
        for (i, cell) in lay.cells().iter().enumerate() {
            let mut last_depth = cell.depth;
            for a in lay.ancestors(i) {
                let ancestor = lay.cells()[a];
                prop_assert_eq!(ancestor.depth + 1, last_depth);
                prop_assert!(ancestor.rect.contains_rect(&cell.rect));
                last_depth = ancestor.depth;
            }
            prop_assert_eq!(last_depth, 0);
        }
    }
}

// ---------------------------------------------------------------------------------------
// Behaviour tests
// ---------------------------------------------------------------------------------------

fn approx(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn squarified_example_matches_hand_computation() {
    // covers: MAP-004
    // Weights 3, 2, 1 in 30x10: strips of widths 15, 10 and 5, each full height.
    let tree = TestTree::star(&[3, 2, 1]);
    let lay = layout(&tree, 0, rect(30.0, 10.0), &no_gap_lod());
    let widths: Vec<f32> = lay.cells()[1..].iter().map(|c| c.rect.width()).collect();
    assert_eq!(lay.cells().len(), 4);
    assert!(approx(widths[0], 15.0) && approx(widths[1], 10.0) && approx(widths[2], 5.0));
    assert!(
        lay.cells()[1..]
            .iter()
            .all(|c| approx(c.rect.height(), 10.0))
    );
}

#[test]
fn padding_and_header_are_reserved() {
    // covers: MAP-004
    let tree = TestTree::star(&[5]);
    let lod = Lod {
        max_depth: 4,
        min_cell_px: 0.0,
        padding_px: 2.0,
        header_px: 10.0,
    };
    let lay = layout(&tree, 0, rect(100.0, 100.0), &lod);
    assert_eq!(lay.cells()[0].kind, CellKind::Branch);
    assert_eq!(lay.cells()[1].rect, Rect::from_xywh(2.0, 12.0, 96.0, 86.0));
}

#[test]
fn zero_weight_root_and_invalid_bounds_give_empty_layout() {
    // covers: MAP-004
    let empty = TestTree::star(&[0, 0]);
    assert_eq!(
        layout(&empty, 0, rect(10.0, 10.0), &no_gap_lod())
            .cells()
            .len(),
        0
    );
    let tree = TestTree::star(&[1, 2]);
    for bad in [
        rect(0.0, 10.0),
        rect(10.0, -1.0),
        rect(f32::NAN, 10.0),
        rect(f32::INFINITY, 10.0),
    ] {
        assert_eq!(layout(&tree, 0, bad, &no_gap_lod()).cells().len(), 0);
    }
}

#[test]
fn zero_weight_children_are_omitted() {
    // covers: MAP-004
    let tree = TestTree::star(&[4, 0, 2, 0]);
    let lay = layout(&tree, 0, rect(60.0, 20.0), &no_gap_lod());
    assert_eq!(lay.cells().len(), 3);
    assert!(lay.rect_of(2).is_none() && lay.rect_of(4).is_none());
    check_layout(&tree, &lay, rect(60.0, 20.0), &no_gap_lod());
}

#[test]
fn equal_weights_keep_input_order() {
    // covers: MAP-004 (deterministic ties)
    let tree = TestTree::star(&[7, 7, 7, 7, 7]);
    let lay = layout(&tree, 0, rect(100.0, 100.0), &no_gap_lod());
    let order: Vec<usize> = lay.cells()[1..].iter().filter_map(|c| c.node).collect();
    assert_eq!(order, [1, 2, 3, 4, 5]);
}

#[test]
fn children_sorted_by_weight_descending() {
    // covers: MAP-004
    let tree = TestTree::star(&[1, 9, 4, 9]);
    let lay = layout(&tree, 0, rect(100.0, 100.0), &no_gap_lod());
    let order: Vec<usize> = lay.cells()[1..].iter().filter_map(|c| c.node).collect();
    assert_eq!(order, [2, 4, 3, 1]);
}

#[test]
fn small_siblings_merge_into_other_with_summed_weight() {
    // covers: MAP-005
    let mut weights = vec![1_000_000];
    weights.extend([1; 10]);
    let tree = TestTree::star(&weights);
    let lod = Lod {
        min_cell_px: 4.0,
        ..no_gap_lod()
    };
    let lay = layout(&tree, 0, rect(100.0, 100.0), &lod);
    assert_eq!(lay.cells().len(), 3);
    let other = lay.cells()[2];
    assert_eq!(other.kind, CellKind::Other);
    assert_eq!(other.node, None);
    assert_eq!(other.weight, 10);
    assert_eq!(lay.cells()[1].weight, 1_000_000);
    // Hidden nodes are not addressable.
    assert!(lay.rect_of(2).is_none());
    check_layout(&tree, &lay, rect(100.0, 100.0), &lod);
}

#[test]
fn node_with_only_tiny_children_stays_a_leaf() {
    // covers: MAP-005
    let tree = TestTree::star(&[1; 50]);
    let lod = Lod {
        min_cell_px: 20.0,
        ..no_gap_lod()
    };
    let lay = layout(&tree, 0, rect(100.0, 100.0), &lod);
    assert_eq!(lay.cells().len(), 1);
    assert_eq!(lay.cells()[0].kind, CellKind::Leaf);
}

#[test]
fn max_depth_limits_expansion() {
    // covers: MAP-005
    // 0 -> 1 -> 2 -> 3 chain.
    let tree = TestTree::from_parents(&[0, 1, 2], &[0, 0, 0, 5]);
    for depth in 0..=4_u16 {
        let lod = Lod {
            max_depth: depth,
            ..no_gap_lod()
        };
        let lay = layout(&tree, 0, rect(50.0, 50.0), &lod);
        assert_eq!(
            lay.cells().len(),
            usize::from(depth.min(3)) + 1,
            "depth {depth}"
        );
        assert!(lay.cells().iter().all(|c| c.depth <= depth));
    }
}

#[test]
fn small_rect_is_not_expanded() {
    // covers: MAP-005, PERF-004 (work bounded by visible cells)
    let tree = TestTree::from_parents(&[0, 1, 1, 2, 2], &[0, 0, 3, 3, 1, 1]);
    let lod = Lod {
        min_cell_px: 30.0,
        ..no_gap_lod()
    };
    tree.children_calls.set(0);
    let lay = layout(&tree, 0, rect(40.0, 40.0), &lod);
    // Root and node 1 (both 40x40) are expanded. Node 1 splits into node 2 (ideal area 1000)
    // and node 3 (600 < 30², merged into "other"). Node 2 is 25 px high, below min_cell_px,
    // so it stays a leaf and its children are never even requested.
    assert_eq!(lay.cells().len(), 4);
    assert_eq!(lay.cells()[2].node, Some(2));
    assert_eq!(lay.cells()[2].kind, CellKind::Leaf);
    assert_eq!(lay.cells()[3].kind, CellKind::Other);
    assert_eq!(tree.children_calls.get(), 2);
    assert!(lay.rect_of(4).is_none() && lay.rect_of(5).is_none());
}

#[test]
fn hit_test_resolves_deepest_cell_and_padding() {
    // covers: MAP-005
    let tree = TestTree::from_parents(&[0, 1], &[0, 0, 5]);
    let lod = Lod {
        max_depth: 8,
        min_cell_px: 0.0,
        padding_px: 5.0,
        header_px: 10.0,
    };
    let lay = layout(&tree, 0, rect(100.0, 100.0), &lod);
    // Deepest cell (node 2) is in the middle.
    let hit = lay.hit_test(Point::new(50.0, 50.0));
    assert_eq!(hit.and_then(|c| c.node), Some(2));
    // Root header and padding resolve to the root; node 1's padding to node 1.
    assert_eq!(
        lay.hit_test(Point::new(1.0, 1.0)).and_then(|c| c.node),
        Some(0)
    );
    assert_eq!(
        lay.hit_test(Point::new(50.0, 10.0)).and_then(|c| c.node),
        Some(0)
    );
    assert_eq!(
        lay.hit_test(Point::new(7.0, 20.0)).and_then(|c| c.node),
        Some(1)
    );
    // Outside, and on the exclusive far edge.
    assert!(lay.hit_test(Point::new(-1.0, 50.0)).is_none());
    assert!(lay.hit_test(Point::new(100.0, 50.0)).is_none());
    assert!(lay.hit_test(Point::new(f32::NAN, 50.0)).is_none());
}

#[test]
fn hit_test_on_empty_layout_is_none() {
    // covers: MAP-005
    let tree = TestTree::star(&[0]);
    let lay = layout(&tree, 0, rect(10.0, 10.0), &no_gap_lod());
    assert!(lay.hit_test(Point::new(1.0, 1.0)).is_none());
    assert!(lay.hit_test_index(Point::new(1.0, 1.0)).is_none());
}

#[test]
fn ancestors_walk_up_to_the_root() {
    // covers: MAP-004
    let tree = TestTree::from_parents(&[0, 1, 2], &[0, 0, 0, 5]);
    let lay = layout(&tree, 0, rect(80.0, 80.0), &no_gap_lod());
    let leaf = lay.index_of(3);
    assert_eq!(leaf, Some(3));
    let chain: Vec<usize> = lay.ancestors(3).collect();
    assert_eq!(chain, [2, 1, 0]);
    assert_eq!(lay.ancestors(0).count(), 0);
    assert_eq!(lay.ancestors(99).count(), 0);
}

#[test]
fn rect_of_matches_cell_rect() {
    // covers: MAP-004
    let tree = TestTree::star(&[3, 2, 1]);
    let lay = layout(&tree, 0, rect(30.0, 10.0), &no_gap_lod());
    for (i, cell) in lay.cells().iter().enumerate() {
        if let Some(id) = cell.node {
            assert_eq!(lay.rect_of(id), Some(cell.rect));
            assert_eq!(lay.index_of(id), Some(i));
        }
    }
}

#[test]
fn subtree_root_layout() {
    // covers: MAP-004 (zoom: layout of a non-root node)
    let tree = TestTree::from_parents(&[0, 1, 1], &[0, 0, 3, 4]);
    let lay = layout(&tree, 1, rect(70.0, 10.0), &no_gap_lod());
    assert_eq!(lay.cells()[0].node, Some(1));
    assert_eq!(lay.cells().len(), 3);
}

#[test]
fn extreme_weights_do_not_overflow() {
    // covers: MAP-004
    let tree = TestTree::star(&[u64::MAX / 4, u64::MAX / 4, 1]);
    let lod = Lod {
        min_cell_px: 2.0,
        ..no_gap_lod()
    };
    let lay = layout(&tree, 0, rect(100.0, 100.0), &lod);
    assert_eq!(lay.cells().len(), 4);
    assert_eq!(lay.cells()[3].kind, CellKind::Other);
    assert_eq!(lay.cells()[3].weight, 1);
}

// ---------------------------------------------------------------------------------------
// Cache
// ---------------------------------------------------------------------------------------

#[test]
fn cache_hits_on_same_key_and_ignores_sub_pixel_bounds_noise() {
    // covers: MAP-004 (cache keyed by root, bounds, metric, lod)
    let tree = TestTree::star(&[3, 2, 1]);
    let lod = Lod::default();
    let mut cache = LayoutCache::new(4);
    let a = cache.get_or_layout(&tree, 0, rect(300.0, 200.0), 0_u8, &lod);
    let b = cache.get_or_layout(&tree, 0, rect(300.2, 199.8), 0_u8, &lod);
    assert!(Arc::ptr_eq(&a, &b));
    assert_eq!(cache.len(), 1);
    // The cached layout was computed for the rounded bounds.
    assert_eq!(a.cells()[0].rect, rect(300.0, 200.0));
}

#[test]
fn cache_misses_on_each_key_component() {
    // covers: MAP-004
    let tree = TestTree::from_parents(&[0, 0, 1], &[0, 1, 2, 3]);
    let lod = Lod::default();
    let mut cache = LayoutCache::new(8);
    let base = cache.get_or_layout(&tree, 0, rect(300.0, 200.0), 0_u8, &lod);
    let other_root = cache.get_or_layout(&tree, 1, rect(300.0, 200.0), 0_u8, &lod);
    let other_bounds = cache.get_or_layout(&tree, 0, rect(301.0, 200.0), 0_u8, &lod);
    let other_metric = cache.get_or_layout(&tree, 0, rect(300.0, 200.0), 1_u8, &lod);
    let other_lod = cache.get_or_layout(
        &tree,
        0,
        rect(300.0, 200.0),
        0_u8,
        &Lod {
            min_cell_px: 9.0,
            ..lod
        },
    );
    for other in [&other_root, &other_bounds, &other_metric, &other_lod] {
        assert!(!Arc::ptr_eq(&base, other));
    }
    assert_eq!(cache.len(), 5);
}

#[test]
fn cache_evicts_least_recently_used_and_clears() {
    // covers: MAP-004
    let tree = TestTree::star(&[3, 2, 1]);
    let lod = Lod::default();
    let mut cache = LayoutCache::new(2);
    let a = cache.get_or_layout(&tree, 0, rect(100.0, 100.0), 0_u8, &lod);
    let _b = cache.get_or_layout(&tree, 0, rect(200.0, 100.0), 0_u8, &lod);
    // Touch `a`, then insert a third: `b` is evicted, `a` survives.
    let a_again = cache.get_or_layout(&tree, 0, rect(100.0, 100.0), 0_u8, &lod);
    assert!(Arc::ptr_eq(&a, &a_again));
    let _c = cache.get_or_layout(&tree, 0, rect(300.0, 100.0), 0_u8, &lod);
    assert_eq!(cache.len(), 2);
    let a_third = cache.get_or_layout(&tree, 0, rect(100.0, 100.0), 0_u8, &lod);
    assert!(Arc::ptr_eq(&a, &a_third));
    cache.clear();
    assert!(cache.is_empty());
    let fresh = cache.get_or_layout(&tree, 0, rect(100.0, 100.0), 0_u8, &lod);
    assert!(!Arc::ptr_eq(&a, &fresh));
}

#[test]
fn cell_is_plain_data() {
    // covers: MAP-005 (Cell shape: node, rect, depth, weight, kind)
    let c: Cell<u32> = Cell {
        node: None,
        rect: Rect::default(),
        depth: 1,
        weight: 2,
        kind: CellKind::Other,
    };
    assert_eq!(c, c);
}
