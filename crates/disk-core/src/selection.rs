//! Selection and mark normalization (CLEAN-010).
//!
//! Marks and selections live beside the snapshot (architecture §2). A marked
//! directory dominates its marked descendants: the descendants are part of
//! the directory's subtree, so counting them again would double count bytes
//! and files. [`normalize`] turns any set of node ids into the outermost ids
//! in preorder, and [`total_of`] sums the totals of such a normalized set.

use crate::snapshot::{NodeId, Snapshot};

/// Sorts and deduplicates `ids` and drops every id inside the subtree of an
/// earlier (outer) one, so no two results are ancestor and descendant
/// (CLEAN-010).
///
/// Ids that do not belong to `snapshot` are dropped. The result is in
/// preorder. The complexity is O(n log n), dominated by the sort.
#[must_use]
pub fn normalize(snapshot: &Snapshot, ids: &[NodeId]) -> Vec<NodeId> {
    let mut sorted = ids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    let mut out = Vec::with_capacity(sorted.len());
    // End (exclusive) of the subtree covered by the last kept id.
    let mut covered_until = 0_u32;
    for id in sorted {
        let Some(node) = snapshot.node(id) else {
            continue;
        };
        if id.raw() < covered_until {
            continue;
        }
        covered_until = id.raw().saturating_add(node.subtree_len());
        out.push(id);
    }
    out
}

/// Sums allocated and apparent bytes over a normalized selection.
///
/// `normalized` must come from [`normalize`] (or be an antichain in the same
/// sense); otherwise a descendant is added on top of its ancestor and the
/// result counts it twice. Unknown ids are ignored.
#[must_use]
pub fn total_of(snapshot: &Snapshot, normalized: &[NodeId]) -> (u64, u64) {
    let mut alloc = 0_u64;
    let mut apparent = 0_u64;
    for &id in normalized {
        if let Some(node) = snapshot.node(id) {
            alloc = alloc.saturating_add(node.alloc_total());
            apparent = apparent.saturating_add(node.apparent_total());
        }
    }
    (alloc, apparent)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::PathBuf;
    use std::time::UNIX_EPOCH;

    use proptest::prelude::*;

    use crate::ports::{Capabilities, FileId};
    use crate::snapshot::{NodeSpec, SideTable, Snapshot, SnapshotBuilder};

    use super::*;

    /// `/root` → `a/` → `b/` → `c`, plus a file `d` beside `a`.
    ///
    /// `a`, `b` and `c` all have 50 bytes, `d` has 10; the root sums to 60.
    fn fixture() -> Snapshot {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/root"), UNIX_EPOCH, Capabilities::default());
        let root = builder
            .push_node(
                OsStr::new("root"),
                NodeSpec {
                    parent: None,
                    subtree_len: 5,
                    alloc_total: 60,
                    apparent_total: 60,
                    files: 1,
                    dirs: 3,
                    inodes: 1,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let a = builder
            .push_node(
                OsStr::new("a"),
                NodeSpec {
                    parent: Some(root),
                    subtree_len: 3,
                    alloc_total: 50,
                    apparent_total: 50,
                    files: 1,
                    dirs: 2,
                    inodes: 1,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let b = builder
            .push_node(
                OsStr::new("b"),
                NodeSpec {
                    parent: Some(a),
                    subtree_len: 2,
                    alloc_total: 50,
                    apparent_total: 50,
                    files: 1,
                    dirs: 1,
                    inodes: 1,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let _c = builder
            .push_node(
                OsStr::new("c"),
                NodeSpec {
                    parent: Some(b),
                    alloc_total: 50,
                    apparent_total: 50,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        let _d = builder
            .push_node(
                OsStr::new("d"),
                NodeSpec {
                    parent: Some(root),
                    alloc_total: 10,
                    apparent_total: 10,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        builder.set_file_ids(SideTable::from_rows(vec![
            (root, FileId::new(1, 1)),
            (a, FileId::new(1, 2)),
            (b, FileId::new(1, 3)),
        ]));
        builder.build().unwrap()
    }

    #[test]
    fn outermost_ids_win_in_preorder() {
        let snapshot = fixture();
        let (root, a, b, c, d) = (
            NodeId::ROOT,
            NodeId::from_index(1),
            NodeId::from_index(2),
            NodeId::from_index(3),
            NodeId::from_index(4),
        );
        assert_eq!(
            normalize(&snapshot, &[b, d, c, a, d]),
            [a, d],
            "b and c lie inside a; duplicates collapse"
        );
        assert_eq!(normalize(&snapshot, &[root, a, d]), [root]);
        assert_eq!(normalize(&snapshot, &[d, a]), [a, d], "result is sorted");
        assert_eq!(total_of(&snapshot, &[a, d]), (60, 60));
    }

    #[test]
    fn empty_and_foreign_inputs_are_handled() {
        let snapshot = fixture();
        assert_eq!(normalize(&snapshot, &[]), []);
        assert_eq!(total_of(&snapshot, &[]), (0, 0));

        let foreign = NodeId::from_index(99);
        assert_eq!(normalize(&snapshot, &[foreign]), []);
        assert_eq!(total_of(&snapshot, &[foreign]), (0, 0));
    }

    /// A random preorder tree of directories, used by the property test.
    struct RandomTree {
        parent: Vec<Option<usize>>,
        own: Vec<u64>,
        subtree_len: Vec<u32>,
        total: Vec<u64>,
    }

    impl RandomTree {
        /// Builds a valid preorder tree from raw per-node depth hints.
        fn new(raw_depths: &[usize]) -> Self {
            let n = raw_depths.len();
            let mut depths = Vec::with_capacity(n);
            depths.push(0);
            for &raw in &raw_depths[1..] {
                let previous = depths.last().copied().unwrap_or(0);
                depths.push(raw.min(previous + 1).max(1));
            }

            let mut parent = vec![None; n];
            // `path[d]` is the last node seen at depth `d`.
            let mut path: Vec<usize> = vec![0];
            for i in 1..n {
                let depth = depths[i];
                path.truncate(depth);
                parent[i] = path.last().copied();
                path.push(i);
            }

            let own: Vec<u64> = (0..n).map(|i| (i as u64 * 37) % 1000 + 1).collect();
            let mut subtree_len = vec![1_u32; n];
            let mut total = own.clone();
            for i in (1..n).rev() {
                let Some(p) = parent[i] else {
                    continue;
                };
                subtree_len[p] = subtree_len[p].saturating_add(subtree_len[i]);
                total[p] = total[p].saturating_add(total[i]);
            }
            Self {
                parent,
                own,
                subtree_len,
                total,
            }
        }

        fn len(&self) -> usize {
            self.parent.len()
        }

        fn snapshot(&self) -> Snapshot {
            let mut builder =
                SnapshotBuilder::new(PathBuf::from("/root"), UNIX_EPOCH, Capabilities::default());
            let mut ids = Vec::with_capacity(self.len());
            let mut file_ids = Vec::with_capacity(self.len());
            for i in 0..self.len() {
                let name = if i == 0 {
                    "root".to_owned()
                } else {
                    format!("n{i}")
                };
                let id = builder
                    .push_node(
                        OsStr::new(&name),
                        NodeSpec {
                            parent: self.parent[i].map(|p| ids[p]),
                            subtree_len: self.subtree_len[i],
                            alloc_total: self.total[i],
                            apparent_total: self.total[i],
                            files: 0,
                            dirs: self.subtree_len[i],
                            inodes: 0,
                            ..NodeSpec::dir()
                        },
                    )
                    .unwrap();
                ids.push(id);
                file_ids.push((id, FileId::new(1, i as u64 + 1)));
            }
            builder.set_file_ids(SideTable::from_rows(file_ids));
            builder.build().unwrap()
        }

        /// Union of the selected subtrees, summed from own sizes.
        fn union_total(&self, picked: &[NodeId]) -> u64 {
            let mut covered = vec![false; self.len()];
            for id in picked {
                let start = id.index();
                let end = start.saturating_add(self.subtree_len[start] as usize);
                if let Some(slice) = covered.get_mut(start..end) {
                    slice.fill(true);
                }
            }
            covered
                .iter()
                .zip(&self.own)
                .filter(|(covered, _)| **covered)
                .map(|(_, own)| *own)
                .sum()
        }
    }

    proptest! {
        #[test]
        fn normalized_selection_is_a_covering_antichain(
            raw_depths in proptest::collection::vec(0_usize..8, 1..30),
            picks in proptest::collection::vec(any::<bool>(), 1..30),
        ) {
            let tree = RandomTree::new(&raw_depths);
            let snapshot = tree.snapshot();
            let picked: Vec<NodeId> = (0..tree.len().min(picks.len()))
                .filter(|&i| picks[i])
                .map(|i| NodeId::from_index(u32::try_from(i).unwrap()))
                .collect();

            let normalized = normalize(&snapshot, &picked);

            // No id in the result is an ancestor or descendant of another.
            for (i, &outer) in normalized.iter().enumerate() {
                for &inner in &normalized[i + 1..] {
                    prop_assert!(!snapshot.is_ancestor(outer, inner));
                    prop_assert!(!snapshot.is_ancestor(inner, outer));
                }
            }
            // No id is invented, and every picked id is still covered.
            for &id in &normalized {
                prop_assert!(picked.contains(&id));
            }
            for &id in &picked {
                prop_assert!(
                    normalized
                        .iter()
                        .any(|&outer| outer == id || snapshot.is_ancestor(outer, id))
                );
            }
            // Totals equal the union of the selected subtrees.
            let (alloc, apparent) = total_of(&snapshot, &normalized);
            let expected = tree.union_total(&picked);
            prop_assert_eq!(alloc, expected);
            prop_assert_eq!(apparent, expected);
            // Normalizing an already normalized selection changes nothing.
            prop_assert_eq!(normalize(&snapshot, &normalized), normalized);
        }
    }
}
