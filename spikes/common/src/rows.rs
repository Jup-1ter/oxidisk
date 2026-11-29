//! Virtualized tree-view model: a flat vector of the currently visible rows.
//!
//! The model owns the expansion state and the sort order. Frontends only
//! build widgets for the slice of [`RowModel::rows`] that is on screen.

use crate::tree::{NodeId, SortKey, Tree};

/// One visible row of the tree view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    /// Node shown in this row.
    pub id: NodeId,
    /// Indentation depth (root is 0).
    pub depth: u16,
    /// True if the node is expanded (and has children).
    pub expanded: bool,
    /// True if the node has children (shows a disclosure triangle).
    pub has_children: bool,
}

/// Expansion state, sort order and the flat list of visible rows.
#[derive(Clone, Debug)]
pub struct RowModel {
    expanded: Vec<bool>,
    sort: SortKey,
    rows: Vec<Row>,
}

impl RowModel {
    /// Creates a model with only the root expanded.
    pub fn new(tree: &Tree) -> Self {
        let mut m = Self {
            expanded: vec![false; tree.len()],
            sort: SortKey::SizeDesc,
            rows: Vec::new(),
        };
        m.expanded[0] = tree.has_children(NodeId::ROOT);
        m.rebuild(tree);
        m
    }

    /// Visible rows in display order.
    #[inline]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Number of visible rows.
    #[inline]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// True if no rows are visible (never the case: the root is always shown).
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Current sort order.
    #[inline]
    pub fn sort(&self) -> SortKey {
        self.sort
    }

    /// True if `id` is expanded.
    #[inline]
    pub fn is_expanded(&self, id: NodeId) -> bool {
        self.expanded[id.index()]
    }

    fn row_for(&self, tree: &Tree, id: NodeId) -> Row {
        Row {
            id,
            depth: tree.depth(id),
            expanded: self.expanded[id.index()],
            has_children: tree.has_children(id),
        }
    }

    /// Appends the visible descendants of `id` (excluding `id`) to `out`.
    fn push_visible_children(&self, tree: &Tree, id: NodeId, out: &mut Vec<Row>) {
        // Explicit stack of pending sibling lists keeps this allocation-light
        // and free of recursion limits.
        let mut stack: Vec<std::vec::IntoIter<NodeId>> = Vec::new();
        let mut cur = self.children_in_order(tree, id).into_iter();
        loop {
            match cur.next() {
                Some(c) => {
                    out.push(self.row_for(tree, c));
                    if self.expanded[c.index()] && tree.has_children(c) {
                        stack.push(std::mem::replace(
                            &mut cur,
                            self.children_in_order(tree, c).into_iter(),
                        ));
                    }
                }
                None => match stack.pop() {
                    Some(parent_iter) => cur = parent_iter,
                    None => break,
                },
            }
        }
    }

    fn children_in_order(&self, tree: &Tree, id: NodeId) -> Vec<NodeId> {
        tree.children_sorted(id, self.sort)
    }

    fn rebuild(&mut self, tree: &Tree) {
        let mut rows = Vec::with_capacity(self.rows.len().max(64));
        rows.push(self.row_for(tree, NodeId::ROOT));
        if self.expanded[0] {
            self.push_visible_children(tree, NodeId::ROOT, &mut rows);
        }
        self.rows = rows;
    }

    /// Row index of `id`, if it is currently visible.
    pub fn index_of(&self, id: NodeId) -> Option<usize> {
        // Binary search is only valid in arena order (SizeDesc).
        if self.sort == SortKey::SizeDesc {
            return self.rows.binary_search_by_key(&id, |r| r.id).ok();
        }
        self.rows.iter().position(|r| r.id == id)
    }

    /// Toggles the row at `row_index`; out-of-range indices are ignored.
    pub fn toggle(&mut self, tree: &Tree, row_index: usize) {
        let Some(row) = self.rows.get(row_index).copied() else {
            return;
        };
        if row.expanded {
            self.collapse(tree, row.id);
        } else {
            self.expand(tree, row.id);
        }
    }

    /// Expands `id` if it is visible and has children.
    ///
    /// Rows for hidden ancestors are not changed; use [`RowModel::reveal`] to
    /// make a deep node visible.
    pub fn expand(&mut self, tree: &Tree, id: NodeId) {
        if !tree.has_children(id) || self.expanded[id.index()] {
            return;
        }
        self.expanded[id.index()] = true;
        let Some(i) = self.index_of(id) else { return };
        self.rows[i].expanded = true;
        let mut added = Vec::new();
        self.push_visible_children(tree, id, &mut added);
        self.rows.splice(i + 1..i + 1, added);
    }

    /// Collapses `id`, hiding its visible descendants (their own expansion
    /// state is kept).
    pub fn collapse(&mut self, _tree: &Tree, id: NodeId) {
        if !self.expanded[id.index()] {
            return;
        }
        self.expanded[id.index()] = false;
        let Some(i) = self.index_of(id) else { return };
        self.rows[i].expanded = false;
        let d = self.rows[i].depth;
        let end = self.rows[i + 1..]
            .iter()
            .position(|r| r.depth <= d)
            .map_or(self.rows.len(), |p| i + 1 + p);
        self.rows.drain(i + 1..end);
    }

    /// Changes the sort order; the expansion state is kept.
    pub fn set_sort(&mut self, tree: &Tree, sort: SortKey) {
        if self.sort != sort {
            self.sort = sort;
            self.rebuild(tree);
        }
    }

    /// Expands every directory (one row per node: 1M rows for a 1M tree).
    pub fn expand_all(&mut self, tree: &Tree) {
        for (i, e) in self.expanded.iter_mut().enumerate() {
            *e = tree.has_children(NodeId(i as u32));
        }
        if self.sort == SortKey::SizeDesc {
            // Arena order equals display order: build rows in one linear pass.
            self.rows.clear();
            self.rows.reserve(tree.len());
            for i in 0..tree.len() as u32 {
                let id = NodeId(i);
                self.rows.push(self.row_for(tree, id));
            }
        } else {
            self.rebuild(tree);
        }
    }

    /// Collapses everything except the root.
    pub fn collapse_all(&mut self, tree: &Tree) {
        self.expanded.fill(false);
        self.expanded[0] = tree.has_children(NodeId::ROOT);
        self.rebuild(tree);
    }

    /// Expands all ancestors of `id` and returns the row index of `id`.
    pub fn reveal(&mut self, tree: &Tree, id: NodeId) -> usize {
        let mut chain = Vec::with_capacity(16);
        let mut cur = tree.parent(id);
        while let Some(p) = cur {
            if !self.expanded[p.index()] {
                chain.push(p);
            }
            cur = tree.parent(p);
        }
        // Top-down so each expansion finds its row already visible.
        for p in chain.into_iter().rev() {
            self.expand(tree, p);
        }
        self.index_of(id).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{generate, testutil::big_tree};
    use std::time::Instant;

    /// Reference: rebuild rows from scratch by recursive walk.
    fn reference(m: &RowModel, tree: &Tree) -> Vec<Row> {
        fn walk(m: &RowModel, tree: &Tree, id: NodeId, out: &mut Vec<Row>) {
            out.push(m.row_for(tree, id));
            if m.is_expanded(id) {
                for c in tree.children_sorted(id, m.sort()) {
                    walk(m, tree, c, out);
                }
            }
        }
        let mut v = Vec::new();
        walk(m, tree, NodeId::ROOT, &mut v);
        v
    }

    #[test]
    fn starts_with_root_expanded() {
        let t = generate(5_000, 1);
        let m = RowModel::new(&t);
        assert_eq!(m.len(), 1 + t.child_count(NodeId::ROOT));
        assert_eq!(m.rows()[0].id, NodeId::ROOT);
        assert!(m.rows()[0].expanded);
        assert_eq!(m.index_of(NodeId::ROOT), Some(0));
    }

    #[test]
    fn incremental_ops_match_reference() {
        let t = generate(20_000, 4);
        for sort in [SortKey::SizeDesc, SortKey::NameAsc] {
            let mut m = RowModel::new(&t);
            m.set_sort(&t, sort);
            let mut rng = crate::rng::SplitMix64::new(11);
            for step in 0..300 {
                let n = m.len();
                let i = rng.below(n as u64) as usize;
                match step % 3 {
                    0 | 1 => m.toggle(&t, i),
                    _ => {
                        let id = NodeId(rng.below(t.len() as u64) as u32);
                        let idx = m.reveal(&t, id);
                        assert_eq!(m.rows()[idx].id, id);
                    }
                }
                assert_eq!(
                    m.rows(),
                    &reference(&m, &t)[..],
                    "step {step} sort {sort:?}"
                );
            }
            m.expand_all(&t);
            assert_eq!(m.len(), t.len());
            assert_eq!(m.rows(), &reference(&m, &t)[..]);
            m.collapse_all(&t);
            assert_eq!(m.rows(), &reference(&m, &t)[..]);
            assert_eq!(m.len(), 1 + t.child_count(NodeId::ROOT));
        }
    }

    #[test]
    fn sort_keeps_expansion() {
        let t = generate(5_000, 8);
        let mut m = RowModel::new(&t);
        let first_dir = t
            .children(NodeId::ROOT)
            .find(|&c| t.has_children(c))
            .unwrap();
        m.expand(&t, first_dir);
        let before = m.len();
        m.set_sort(&t, SortKey::NameAsc);
        assert_eq!(m.len(), before);
        assert!(m.is_expanded(first_dir));
        m.set_sort(&t, SortKey::SizeDesc);
        assert_eq!(m.len(), before);
    }

    #[test]
    fn reveal_deep_node() {
        let t = generate(50_000, 6);
        let deep = (0..t.len() as u32)
            .map(NodeId)
            .find(|&i| t.depth(i) >= 6)
            .unwrap();
        let mut m = RowModel::new(&t);
        let idx = m.reveal(&t, deep);
        assert_eq!(m.rows()[idx].id, deep);
        assert_eq!(m.index_of(deep), Some(idx));
        let mut a = t.parent(deep);
        while let Some(p) = a {
            assert!(m.is_expanded(p));
            a = t.parent(p);
        }
    }

    #[test]
    fn expand_all_1m_timing() {
        let t = big_tree();
        let mut m = RowModel::new(t);
        let start = Instant::now();
        m.expand_all(t);
        let el = start.elapsed();
        println!(
            "expand_all (size desc, 1M rows): {:.1} ms",
            el.as_secs_f64() * 1e3
        );
        assert_eq!(m.len(), t.len());
        let start = Instant::now();
        m.set_sort(t, SortKey::NameAsc);
        let el2 = start.elapsed();
        println!(
            "set_sort NameAsc with 1M rows: {:.1} ms",
            el2.as_secs_f64() * 1e3
        );
        assert_eq!(m.len(), t.len());
        let start = Instant::now();
        m.collapse_all(t);
        println!(
            "collapse_all: {:.1} ms",
            start.elapsed().as_secs_f64() * 1e3
        );
        if !cfg!(debug_assertions) {
            assert!(el.as_millis() < 500);
        }
    }
}
