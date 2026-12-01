//! Search and filters over a snapshot (FIND-001…003).
//!
//! A [`Query`] is a conjunction of the conditions that are set; a query with
//! no conditions matches every node. [`matches`] scans the snapshot once in
//! preorder and returns a [`MatchSet`]: the matching nodes plus a bitset of
//! their ancestors, so a view can show the path to every match.
//!
//! Name matching is insensitive to the Unicode normalization form and, by
//! default, to case: both the needle and the names are NFC-normalized and
//! lowercased with [`str::to_lowercase`] (FIND-001). Non-UTF-8 names are
//! compared on their lossy form. The snapshot is never mutated (FIND-003).

use unicode_normalization::UnicodeNormalization;

use crate::snapshot::{NodeId, Snapshot};

/// Conditions of a search. Unset fields do not constrain the result.
///
/// Version M6 extends this type with the remaining FIND-002 filters; the
/// three fields here are the M4 set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// Case-normalized name substring; `None` = any name.
    pub name_substring: Option<String>,
    /// Minimum allocated size in bytes; applies to the subtree total, so a
    /// directory qualifies through its contents. `None` = any size.
    pub min_size: Option<u64>,
    /// Compare names case-sensitively. Normalization-insensitivity always
    /// applies (FIND-001).
    pub case_sensitive: bool,
}

/// Result of [`matches`]: matching nodes in preorder and a bitset of their
/// ancestors.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchSet {
    nodes: Vec<NodeId>,
    /// Bit `i` is set when node `i` has a match somewhere below it, so the
    /// match itself is not an ancestor of itself.
    ancestors: Vec<u64>,
}

impl MatchSet {
    /// Matching nodes in preorder.
    #[must_use]
    pub fn nodes(&self) -> &[NodeId] {
        &self.nodes
    }

    /// Number of matching nodes.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether no node matched.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Raw ancestor bitset, indexed by node id: word `i / 64`, bit
    /// `i % 64`, exactly as [`Self::is_ancestor_of_match`] reads it.
    #[must_use]
    pub fn ancestors_of_matches(&self) -> &[u64] {
        &self.ancestors
    }

    /// Whether `id` has a match strictly below it in the tree and therefore
    /// lies on the path to one.
    #[must_use]
    pub fn is_ancestor_of_match(&self, id: NodeId) -> bool {
        bit(&self.ancestors, id.index())
    }
}

/// Applies `query` to `snapshot` (FIND-001, FIND-002).
///
/// The snapshot is only read; running the same query twice yields the same
/// result (FIND-003).
#[must_use]
pub fn matches(snapshot: &Snapshot, query: &Query) -> MatchSet {
    let len = snapshot.len();
    let words = len.div_ceil(64);
    let mut nodes = Vec::new();
    let mut match_bits = vec![0_u64; words];
    let needle = query
        .name_substring
        .as_deref()
        .map(|text| normalize(text, query.case_sensitive));

    for (id, node) in snapshot.nodes() {
        if query.min_size.is_some_and(|min| node.alloc_total() < min) {
            continue;
        }
        if let Some(needle) = &needle {
            let Some(name) = snapshot.name(id) else {
                continue;
            };
            if !normalize(&name.to_string_lossy(), query.case_sensitive).contains(needle.as_str()) {
                continue;
            }
        }
        nodes.push(id);
        set_bit(&mut match_bits, id.index());
    }

    MatchSet {
        nodes,
        ancestors: ancestors_of(snapshot, &match_bits),
    }
}

/// Propagates match bits upwards in one reverse pass: children have larger
/// indices than their parent, so a single sweep from the last node to the
/// root covers every subtree.
fn ancestors_of(snapshot: &Snapshot, match_bits: &[u64]) -> Vec<u64> {
    let mut ancestors = vec![0_u64; match_bits.len()];
    for index in (1..snapshot.len()).rev() {
        if !bit(match_bits, index) && !bit(&ancestors, index) {
            continue;
        }
        let Ok(index) = u32::try_from(index) else {
            continue;
        };
        if let Some(parent) = snapshot.parent(NodeId::from_index(index)) {
            set_bit(&mut ancestors, parent.index());
        }
    }
    ancestors
}

/// NFC-normalizes `text` and lowercases it unless `case_sensitive`.
fn normalize(text: &str, case_sensitive: bool) -> String {
    let normalized: String = text.nfc().collect();
    if case_sensitive {
        normalized
    } else {
        normalized.to_lowercase()
    }
}

/// Bit `index` of a bitset whose words are stored in node-id order.
fn bit(bits: &[u64], index: usize) -> bool {
    bits.get(index / 64)
        .is_some_and(|word| word & (1 << (index % 64)) != 0)
}

/// Sets bit `index`; out-of-range indices are ignored.
fn set_bit(bits: &mut [u64], index: usize) {
    if let Some(word) = bits.get_mut(index / 64) {
        *word |= 1 << (index % 64);
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::PathBuf;
    use std::time::UNIX_EPOCH;

    use crate::ports::{Capabilities, FileId};
    use crate::snapshot::{NodeSpec, SideTable, SnapshotBuilder};

    use super::*;

    /// Builder with `/scan` as the root.
    fn builder() -> SnapshotBuilder {
        SnapshotBuilder::new(PathBuf::from("/scan"), UNIX_EPOCH, Capabilities::default())
    }

    /// `/scan` with three file children carrying the given names and sizes.
    fn with_files(names: &[&str], size: u64) -> Snapshot {
        let mut builder = builder();
        let count = u32::try_from(names.len()).unwrap();
        let root = builder
            .push_node(
                OsStr::new("scan"),
                NodeSpec {
                    parent: None,
                    subtree_len: count.saturating_add(1),
                    alloc_total: size.saturating_mul(u64::from(count)),
                    apparent_total: size.saturating_mul(u64::from(count)),
                    files: count,
                    inodes: count,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        for name in names {
            builder
                .push_node(
                    OsStr::new(name),
                    NodeSpec {
                        parent: Some(root),
                        alloc_total: size,
                        apparent_total: size,
                        ..NodeSpec::file()
                    },
                )
                .unwrap();
        }
        builder.set_file_ids(SideTable::from_rows(vec![(root, FileId::new(1, 1))]));
        builder.build().unwrap()
    }

    fn query_name(needle: &str) -> Query {
        Query {
            name_substring: Some(needle.to_owned()),
            ..Query::default()
        }
    }

    fn names(snapshot: &Snapshot, set: &MatchSet) -> Vec<String> {
        set.nodes()
            .iter()
            .filter_map(|id| snapshot.name(*id))
            .map(|name| name.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn composed_and_decomposed_names_both_match() {
        // "café" composed (U+00E9) and decomposed (e + U+0301).
        let snapshot = with_files(&["caf\u{e9}.txt", "cafe\u{301}.txt"], 1);
        for needle in ["caf\u{e9}", "cafe\u{301}", "CAF\u{c9}"] {
            let set = matches(&snapshot, &query_name(needle));
            assert_eq!(set.len(), 2, "needle {needle:?}");
        }
    }

    #[test]
    fn case_is_ignored_unless_requested() {
        let snapshot = with_files(&["Readme", "notes"], 1);
        assert_eq!(
            names(&snapshot, &matches(&snapshot, &query_name("readme"))),
            ["Readme"]
        );
        assert_eq!(
            names(&snapshot, &matches(&snapshot, &query_name("README"))),
            ["Readme"]
        );
        let sensitive = Query {
            name_substring: Some("readme".to_owned()),
            case_sensitive: true,
            ..Query::default()
        };
        assert!(matches(&snapshot, &sensitive).is_empty());
        let exact = Query {
            name_substring: Some("Readme".to_owned()),
            case_sensitive: true,
            ..Query::default()
        };
        assert_eq!(names(&snapshot, &matches(&snapshot, &exact)), ["Readme"]);
    }

    #[test]
    fn non_utf8_names_are_compared_on_their_lossy_form() {
        use std::os::unix::ffi::OsStrExt as _;

        let raw = OsStr::from_bytes(b"bad\xff\xfename");
        let mut builder = builder();
        let root = builder
            .push_node(
                OsStr::new("scan"),
                NodeSpec {
                    parent: None,
                    subtree_len: 2,
                    alloc_total: 1,
                    apparent_total: 1,
                    files: 1,
                    inodes: 1,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        builder
            .push_node(
                raw,
                NodeSpec {
                    parent: Some(root),
                    alloc_total: 1,
                    apparent_total: 1,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        builder.set_file_ids(SideTable::from_rows(vec![(root, FileId::new(1, 1))]));
        let snapshot = builder.build().unwrap();
        assert_eq!(matches(&snapshot, &query_name("bad")).len(), 1);
        assert_eq!(matches(&snapshot, &query_name("name")).len(), 1);
        assert!(matches(&snapshot, &query_name("other")).is_empty());
    }

    #[test]
    fn min_size_uses_the_subtree_total_of_directories() {
        let mut builder = builder();
        let root = builder
            .push_node(
                OsStr::new("scan"),
                NodeSpec {
                    parent: None,
                    subtree_len: 4,
                    alloc_total: 5100,
                    apparent_total: 5100,
                    files: 3,
                    dirs: 2,
                    inodes: 3,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let dir = builder
            .push_node(
                OsStr::new("big"),
                NodeSpec {
                    parent: Some(root),
                    subtree_len: 2,
                    alloc_total: 5000,
                    apparent_total: 5000,
                    files: 1,
                    inodes: 1,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        builder
            .push_node(
                OsStr::new("inside"),
                NodeSpec {
                    parent: Some(dir),
                    alloc_total: 5000,
                    apparent_total: 5000,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        builder
            .push_node(
                OsStr::new("small"),
                NodeSpec {
                    parent: Some(root),
                    alloc_total: 100,
                    apparent_total: 100,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        builder.set_file_ids(SideTable::from_rows(vec![
            (root, FileId::new(1, 1)),
            (dir, FileId::new(1, 2)),
        ]));
        let snapshot = builder.build().unwrap();

        let set = matches(
            &snapshot,
            &Query {
                min_size: Some(1000),
                ..Query::default()
            },
        );
        assert_eq!(names(&snapshot, &set), ["scan", "big", "inside"]);
        let exactly = matches(
            &snapshot,
            &Query {
                min_size: Some(5000),
                ..Query::default()
            },
        );
        assert_eq!(names(&snapshot, &exactly), ["scan", "big", "inside"]);
    }

    #[test]
    fn ancestors_bitset_marks_the_path_but_not_the_match() {
        let mut builder = builder();
        let root = builder
            .push_node(
                OsStr::new("scan"),
                NodeSpec {
                    parent: None,
                    subtree_len: 4,
                    alloc_total: 4,
                    apparent_total: 4,
                    files: 1,
                    dirs: 3,
                    inodes: 1,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let outer = builder
            .push_node(
                OsStr::new("outer"),
                NodeSpec {
                    parent: Some(root),
                    subtree_len: 3,
                    alloc_total: 4,
                    apparent_total: 4,
                    files: 1,
                    inodes: 1,
                    dirs: 2,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let inner = builder
            .push_node(
                OsStr::new("inner"),
                NodeSpec {
                    parent: Some(outer),
                    subtree_len: 2,
                    alloc_total: 4,
                    apparent_total: 4,
                    files: 1,
                    inodes: 1,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let target = builder
            .push_node(
                OsStr::new("target"),
                NodeSpec {
                    parent: Some(inner),
                    alloc_total: 4,
                    apparent_total: 4,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        builder.set_file_ids(SideTable::from_rows(vec![
            (root, FileId::new(1, 1)),
            (outer, FileId::new(1, 2)),
            (inner, FileId::new(1, 3)),
        ]));
        let snapshot = builder.build().unwrap();

        let set = matches(&snapshot, &query_name("target"));
        assert_eq!(set.nodes(), [target]);
        assert!(set.is_ancestor_of_match(root));
        assert!(set.is_ancestor_of_match(outer));
        assert!(set.is_ancestor_of_match(inner));
        assert!(
            !set.is_ancestor_of_match(target),
            "a node is not its own ancestor"
        );

        // A matching directory is listed, and its own bit stays clear unless
        // another match lies below it.
        let set = matches(&snapshot, &query_name("inner"));
        assert_eq!(set.nodes(), [inner]);
        assert!(set.is_ancestor_of_match(root));
        assert!(set.is_ancestor_of_match(outer));
        assert!(!set.is_ancestor_of_match(inner));

        // With a match inside a matching directory, that directory is on the
        // path to the match and its bit is set too.
        let set = matches(&snapshot, &query_name("t"));
        assert_eq!(names(&snapshot, &set), ["outer", "target"]);
        assert!(set.is_ancestor_of_match(outer));
        assert!(set.is_ancestor_of_match(inner));
    }

    #[test]
    fn an_empty_query_matches_every_node_in_preorder() {
        let snapshot = with_files(&["a", "b"], 1);
        let set = matches(&snapshot, &Query::default());
        let ids: Vec<_> = snapshot.nodes().map(|(id, _)| id).collect();
        assert_eq!(set.nodes(), ids);
        // The root has matches below it; the leaves have none.
        assert!(set.is_ancestor_of_match(NodeId::ROOT));
        for (id, _) in snapshot.nodes().skip(1) {
            assert!(!set.is_ancestor_of_match(id));
        }
    }

    #[test]
    fn searching_does_not_mutate_the_snapshot() {
        let snapshot = with_files(&["caf\u{e9}", "notes"], 1);
        let before: Vec<_> = snapshot.nodes().map(|(id, node)| (id, *node)).collect();
        let first = matches(&snapshot, &query_name("caf\u{e9}"));
        let second = matches(&snapshot, &query_name("caf\u{e9}"));
        assert_eq!(first, second);
        let after: Vec<_> = snapshot.nodes().map(|(id, node)| (id, *node)).collect();
        assert_eq!(before, after);
    }
}
