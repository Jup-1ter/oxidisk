//! Search and filters over a snapshot (FIND-001…003).
//!
//! A [`Query`] is a conjunction of the conditions that are set; a query with
//! no conditions matches every node. [`matches`] scans the snapshot once in
//! preorder and returns a [`MatchSet`]: the matching nodes plus a bitset of
//! their ancestors, so a view can show the path to every match.
//!
//! Text matching is insensitive to the Unicode normalization form and, by
//! default, to case: both the needles and the names are NFC-normalized and
//! lowercased with [`str::to_lowercase`] (FIND-001). Non-UTF-8 names are
//! compared on their lossy form. The snapshot is never mutated (FIND-003).
//!
//! Full-path search uses the absolute path, so a needle may include the scan
//! root and path separators. Extension matching works on the bytes after the
//! last dot ([`extension_bytes`]); dotfiles and names ending in a dot have no
//! extension.

use std::time::SystemTime;

use unicode_normalization::UnicodeNormalization;

use crate::snapshot::{NodeId, NodeKind, Snapshot};
use crate::stats::extension_bytes;

/// Whether hidden (dot-prefixed) names are included (FIND-002).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum HiddenFilter {
    /// Hidden and visible entries.
    #[default]
    Any,
    /// Only dot-prefixed names.
    Hidden,
    /// Only names that do not start with a dot.
    Visible,
}

impl HiddenFilter {
    /// Whether an entry with the given hidden state passes the filter.
    #[must_use]
    pub const fn allows(self, hidden: bool) -> bool {
        match self {
            Self::Any => true,
            Self::Hidden => hidden,
            Self::Visible => !hidden,
        }
    }
}

/// Conditions of a search. Unset fields do not constrain the result.
///
/// The substring fields are independent constraints: a search UI normally
/// sets exactly one of them (its selected target), while a programmatic query
/// may require all of them. Every filter is combined with logical AND.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// Case-normalized name substring; `None` = any name.
    pub name_substring: Option<String>,
    /// Case-normalized substring of the absolute path; `None` = any path.
    pub path_substring: Option<String>,
    /// Case-normalized substring of the extension; `None` = any extension.
    ///
    /// The extension is the bytes after the last dot, without the dot.
    pub extension_substring: Option<String>,
    /// Minimum allocated size in bytes; applies to the subtree total, so a
    /// directory qualifies through its contents. `None` = any size.
    pub min_size: Option<u64>,
    /// Maximum allocated size in bytes, inclusive; applies to the subtree
    /// total like [`Self::min_size`]. `None` = any size.
    pub max_size: Option<u64>,
    /// Exact extension filter without the leading dot; case- and
    /// normalization-insensitive. An empty string matches no extension.
    /// `None` = any extension.
    pub extension: Option<String>,
    /// Exact kind of the entry; `None` = any kind.
    pub kind: Option<NodeKind>,
    /// Inclusive lower bound of the modification time; `None` = no bound.
    /// Entries with an unknown mtime do not match when either bound is set.
    pub mtime_after: Option<SystemTime>,
    /// Inclusive upper bound of the modification time; `None` = no bound.
    pub mtime_before: Option<SystemTime>,
    /// Whether hidden entries are included (FIND-002).
    pub hidden: HiddenFilter,
    /// Compare names case-sensitively. Normalization-insensitivity always
    /// applies (FIND-001).
    pub case_sensitive: bool,
}

impl Query {
    /// Whether no condition is set, so the query matches every node.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.name_substring.is_none()
            && self.path_substring.is_none()
            && self.extension_substring.is_none()
            && self.min_size.is_none()
            && self.max_size.is_none()
            && self.extension.is_none()
            && self.kind.is_none()
            && self.mtime_after.is_none()
            && self.mtime_before.is_none()
            && matches!(self.hidden, HiddenFilter::Any)
    }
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
    let case_sensitive = query.case_sensitive;
    let needle = query
        .name_substring
        .as_deref()
        .map(|text| normalize(text, case_sensitive));
    let path_needle = query
        .path_substring
        .as_deref()
        .map(|text| normalize(text, case_sensitive));
    let extension_needle = query
        .extension_substring
        .as_deref()
        .map(|text| normalize_extension(text, case_sensitive));
    let extension_filter = query
        .extension
        .as_deref()
        .map(|text| normalize_extension(text, case_sensitive));

    for (id, node) in snapshot.nodes() {
        if query.min_size.is_some_and(|min| node.alloc_total() < min) {
            continue;
        }
        if query.max_size.is_some_and(|max| node.alloc_total() > max) {
            continue;
        }
        if query.kind.is_some_and(|kind| node.kind() != kind) {
            continue;
        }
        let hidden = snapshot
            .name_bytes(id)
            .is_some_and(|name| name.starts_with(b"."));
        if !query.hidden.allows(hidden) {
            continue;
        }
        if query.mtime_after.is_some() || query.mtime_before.is_some() {
            let Some(mtime) = node.mtime() else {
                continue;
            };
            if query.mtime_after.is_some_and(|after| mtime < after) {
                continue;
            }
            if query.mtime_before.is_some_and(|before| mtime > before) {
                continue;
            }
        }
        if let Some(filter) = &extension_filter {
            let Some(extension) = snapshot.name_bytes(id).and_then(extension_bytes) else {
                continue;
            };
            let extension = String::from_utf8_lossy(extension);
            if normalize(&extension, case_sensitive) != *filter {
                continue;
            }
        }
        if let Some(needle) = &needle {
            let Some(name) = snapshot.name(id) else {
                continue;
            };
            if !normalize(&name.to_string_lossy(), case_sensitive).contains(needle.as_str()) {
                continue;
            }
        }
        if let Some(needle) = &path_needle {
            let Some(path) = snapshot.path(id) else {
                continue;
            };
            if !normalize(&path.to_string_lossy(), case_sensitive).contains(needle.as_str()) {
                continue;
            }
        }
        if let Some(needle) = &extension_needle {
            let Some(extension) = snapshot.name_bytes(id).and_then(extension_bytes) else {
                continue;
            };
            let extension = String::from_utf8_lossy(extension);
            if !normalize(&extension, case_sensitive).contains(needle.as_str()) {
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

/// Normalizes an extension needle or filter: NFC, optional case folding and
/// no leading dot (so `.rs` and `rs` are the same filter).
fn normalize_extension(text: &str, case_sensitive: bool) -> String {
    normalize(text.strip_prefix('.').unwrap_or(text), case_sensitive)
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
    use std::time::{Duration, UNIX_EPOCH};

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

    /// `/scan` with flat children of the given kind, size and mtime.
    fn with_entries(entries: &[(&str, NodeKind, u64, Option<u64>)]) -> Snapshot {
        let mut builder = builder();
        let count = u32::try_from(entries.len()).unwrap();
        let total: u64 = entries.iter().map(|(_, _, size, _)| size).sum();
        let files = u32::try_from(
            entries
                .iter()
                .filter(|(_, kind, _, _)| *kind != NodeKind::Dir)
                .count(),
        )
        .unwrap();
        let dirs = u32::try_from(
            entries
                .iter()
                .filter(|(_, kind, _, _)| *kind == NodeKind::Dir)
                .count(),
        )
        .unwrap();
        let inodes = files;
        let root = builder
            .push_node(
                OsStr::new("scan"),
                NodeSpec {
                    parent: None,
                    subtree_len: count.saturating_add(1),
                    alloc_total: total,
                    apparent_total: total,
                    files,
                    dirs: dirs.saturating_add(1),
                    inodes,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let mut dir_ids = vec![(root, FileId::new(1, 1))];
        for (name, kind, size, mtime) in entries {
            let spec = if *kind == NodeKind::Dir {
                NodeSpec {
                    parent: Some(root),
                    kind: *kind,
                    mtime: mtime.map(|secs| UNIX_EPOCH + Duration::from_secs(secs)),
                    alloc_total: *size,
                    apparent_total: *size,
                    ..NodeSpec::dir()
                }
            } else {
                NodeSpec {
                    parent: Some(root),
                    kind: *kind,
                    mtime: mtime.map(|secs| UNIX_EPOCH + Duration::from_secs(secs)),
                    alloc_total: *size,
                    apparent_total: *size,
                    ..NodeSpec::file()
                }
            };
            let id = builder.push_node(OsStr::new(name), spec).unwrap();
            if *kind == NodeKind::Dir {
                dir_ids.push((id, FileId::new(1, dir_ids.len() as u64 + 1)));
            }
        }
        dir_ids.sort();
        builder.set_file_ids(SideTable::from_rows(dir_ids));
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

    fn flat(entries: &[(&str, NodeKind, u64, Option<u64>)]) -> Snapshot {
        with_entries(entries)
    }

    fn secs(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    /// Independent predicate for the brute-force test; deliberately does not
    /// call [`matches`].
    fn matched(snapshot: &Snapshot, id: NodeId, query: &Query) -> bool {
        let Some(node) = snapshot.node(id) else {
            return false;
        };
        let Some(name) = snapshot.name_bytes(id) else {
            return false;
        };
        if query.min_size.is_some_and(|min| node.alloc_total() < min)
            || query.max_size.is_some_and(|max| node.alloc_total() > max)
            || query.kind.is_some_and(|kind| node.kind() != kind)
            || !query.hidden.allows(name.starts_with(b"."))
        {
            return false;
        }
        if query.mtime_after.is_some() || query.mtime_before.is_some() {
            let Some(mtime) = node.mtime() else {
                return false;
            };
            if query.mtime_after.is_some_and(|after| mtime < after)
                || query.mtime_before.is_some_and(|before| mtime > before)
            {
                return false;
            }
        }
        let extension = extension_bytes(name);
        if let Some(filter) = &query.extension
            && extension.map(|e| normalize(&String::from_utf8_lossy(e), query.case_sensitive))
                != Some(normalize(
                    filter.strip_prefix('.').unwrap_or(filter),
                    query.case_sensitive,
                ))
        {
            return false;
        }
        if let Some(needle) = &query.name_substring
            && !normalize(&String::from_utf8_lossy(name), query.case_sensitive)
                .contains(&normalize(needle, query.case_sensitive))
        {
            return false;
        }
        if let Some(needle) = &query.path_substring {
            let Some(path) = snapshot.path(id) else {
                return false;
            };
            if !normalize(&path.to_string_lossy(), query.case_sensitive)
                .contains(&normalize(needle, query.case_sensitive))
            {
                return false;
            }
        }
        if let Some(needle) = &query.extension_substring
            && !extension.is_some_and(|e| {
                normalize(&String::from_utf8_lossy(e), query.case_sensitive).contains(&normalize(
                    needle.strip_prefix('.').unwrap_or(needle),
                    query.case_sensitive,
                ))
            })
        {
            return false;
        }
        true
    }

    #[test]
    fn path_search_uses_the_full_absolute_path() {
        // covers: FIND-001
        let snapshot = with_files(&["caf\u{e9}.txt", "notes"], 1);
        for needle in ["/SCAN/CAFE\u{301}", "/scan/caf\u{e9}"] {
            let set = matches(
                &snapshot,
                &Query {
                    path_substring: Some(needle.to_owned()),
                    ..Query::default()
                },
            );
            assert_eq!(names(&snapshot, &set), ["caf\u{e9}.txt"], "{needle:?}");
        }
        let root = matches(
            &snapshot,
            &Query {
                path_substring: Some("/SCAN/".to_owned()),
                ..Query::default()
            },
        );
        assert_eq!(names(&snapshot, &root), ["caf\u{e9}.txt", "notes"]);
        assert_eq!(
            matches(
                &snapshot,
                &Query {
                    path_substring: Some("/scan/notes".to_owned()),
                    ..Query::default()
                },
            )
            .nodes()
            .len(),
            1
        );
    }

    #[test]
    fn extension_search_and_filter_use_the_last_suffix() {
        // covers: FIND-001, FIND-002
        let snapshot = flat(&[
            ("report.TXT", NodeKind::File, 1, None),
            ("notes.txt", NodeKind::File, 1, None),
            ("archive.tar.gz", NodeKind::File, 1, None),
            (".hidden", NodeKind::File, 1, None),
            ("trailing.", NodeKind::File, 1, None),
            ("noext", NodeKind::File, 1, None),
        ]);

        let search = |needle: &str| {
            matches(
                &snapshot,
                &Query {
                    extension_substring: Some(needle.to_owned()),
                    ..Query::default()
                },
            )
        };
        assert_eq!(
            names(&snapshot, &search("TXT")),
            ["report.TXT", "notes.txt"]
        );
        assert_eq!(names(&snapshot, &search("gz")), ["archive.tar.gz"]);

        let filter = |needle: &str| {
            matches(
                &snapshot,
                &Query {
                    extension: Some(needle.to_owned()),
                    ..Query::default()
                },
            )
        };
        assert_eq!(
            names(&snapshot, &filter("TXT")),
            ["report.TXT", "notes.txt"]
        );
        assert_eq!(names(&snapshot, &filter(".GZ")), ["archive.tar.gz"]);
        assert!(filter("tar.gz").is_empty());
        assert!(filter("").is_empty());
    }

    #[test]
    fn extension_matching_is_case_sensitive_only_when_requested() {
        // covers: FIND-001, FIND-002
        let snapshot = flat(&[
            ("report.TXT", NodeKind::File, 1, None),
            ("notes.txt", NodeKind::File, 1, None),
        ]);
        let exact = matches(
            &snapshot,
            &Query {
                extension: Some("TXT".to_owned()),
                case_sensitive: true,
                ..Query::default()
            },
        );
        assert_eq!(names(&snapshot, &exact), ["report.TXT"]);
        let insensitive = matches(
            &snapshot,
            &Query {
                extension: Some("TXT".to_owned()),
                ..Query::default()
            },
        );
        assert_eq!(names(&snapshot, &insensitive), ["report.TXT", "notes.txt"]);
    }

    #[test]
    fn maximum_size_is_inclusive_and_uses_subtree_totals() {
        // covers: FIND-002
        let snapshot = flat(&[
            ("hundred", NodeKind::File, 100, None),
            ("thousand", NodeKind::File, 1000, None),
            ("big", NodeKind::File, 5000, None),
        ]);
        let set = matches(
            &snapshot,
            &Query {
                max_size: Some(1000),
                ..Query::default()
            },
        );
        assert_eq!(names(&snapshot, &set), ["hundred", "thousand"]);

        let range = matches(
            &snapshot,
            &Query {
                min_size: Some(100),
                max_size: Some(1000),
                ..Query::default()
            },
        );
        assert_eq!(names(&snapshot, &range), ["hundred", "thousand"]);
    }

    #[test]
    fn kind_hidden_and_symlink_filters_select_the_expected_entries() {
        // covers: FIND-002
        let snapshot = flat(&[
            ("dir", NodeKind::Dir, 1, None),
            ("file", NodeKind::File, 1, None),
            ("link", NodeKind::Symlink, 1, None),
            ("device", NodeKind::Special, 1, None),
            (".hidden", NodeKind::File, 1, None),
        ]);

        let kind = |kind| {
            matches(
                &snapshot,
                &Query {
                    kind: Some(kind),
                    ..Query::default()
                },
            )
        };
        assert_eq!(names(&snapshot, &kind(NodeKind::Dir)), ["scan", "dir"]);
        assert_eq!(names(&snapshot, &kind(NodeKind::File)), ["file", ".hidden"]);
        assert_eq!(names(&snapshot, &kind(NodeKind::Symlink)), ["link"]);
        assert_eq!(names(&snapshot, &kind(NodeKind::Special)), ["device"]);

        let hidden = matches(
            &snapshot,
            &Query {
                hidden: HiddenFilter::Hidden,
                ..Query::default()
            },
        );
        assert_eq!(names(&snapshot, &hidden), [".hidden"]);
        let visible = matches(
            &snapshot,
            &Query {
                hidden: HiddenFilter::Visible,
                ..Query::default()
            },
        );
        assert_eq!(
            names(&snapshot, &visible),
            ["scan", "dir", "file", "link", "device"]
        );
        let file_only = matches(
            &snapshot,
            &Query {
                kind: Some(NodeKind::File),
                hidden: HiddenFilter::Visible,
                ..Query::default()
            },
        );
        assert_eq!(names(&snapshot, &file_only), ["file"]);
    }

    #[test]
    fn mtime_range_is_inclusive_and_excludes_unknown_times() {
        // covers: FIND-002
        let snapshot = flat(&[
            ("old", NodeKind::File, 1, Some(100)),
            ("mid", NodeKind::File, 1, Some(200)),
            ("unknown", NodeKind::File, 1, None),
        ]);
        let both = matches(
            &snapshot,
            &Query {
                mtime_after: Some(secs(100)),
                mtime_before: Some(secs(200)),
                ..Query::default()
            },
        );
        assert_eq!(names(&snapshot, &both), ["old", "mid"]);
        let after = matches(
            &snapshot,
            &Query {
                mtime_after: Some(secs(150)),
                ..Query::default()
            },
        );
        assert_eq!(names(&snapshot, &after), ["mid"]);
        let before = matches(
            &snapshot,
            &Query {
                mtime_before: Some(secs(150)),
                ..Query::default()
            },
        );
        assert_eq!(names(&snapshot, &before), ["old"]);
    }

    #[test]
    fn every_filter_is_a_conjunction() {
        // covers: FIND-001, FIND-002
        let snapshot = flat(&[
            ("keep.txt", NodeKind::File, 100, Some(200)),
            ("keep.rs", NodeKind::File, 100, Some(200)),
            ("large.txt", NodeKind::File, 5000, Some(200)),
            (".keep.txt", NodeKind::File, 100, Some(200)),
            ("old.txt", NodeKind::File, 100, Some(10)),
        ]);
        let set = matches(
            &snapshot,
            &Query {
                name_substring: Some("KEEP".to_owned()),
                min_size: Some(100),
                max_size: Some(100),
                extension: Some(".TXT".to_owned()),
                kind: Some(NodeKind::File),
                mtime_after: Some(secs(100)),
                mtime_before: Some(secs(300)),
                hidden: HiddenFilter::Visible,
                ..Query::default()
            },
        );
        assert_eq!(names(&snapshot, &set), ["keep.txt"]);
    }

    #[test]
    fn is_empty_tracks_every_condition() {
        // covers: FIND-001, FIND-002
        assert!(Query::default().is_empty());
        let fields: [Query; 9] = [
            Query {
                name_substring: Some("a".to_owned()),
                ..Query::default()
            },
            Query {
                path_substring: Some("a".to_owned()),
                ..Query::default()
            },
            Query {
                extension_substring: Some("a".to_owned()),
                ..Query::default()
            },
            Query {
                min_size: Some(1),
                ..Query::default()
            },
            Query {
                max_size: Some(1),
                ..Query::default()
            },
            Query {
                extension: Some("a".to_owned()),
                ..Query::default()
            },
            Query {
                kind: Some(NodeKind::File),
                ..Query::default()
            },
            Query {
                mtime_after: Some(UNIX_EPOCH),
                ..Query::default()
            },
            Query {
                hidden: HiddenFilter::Hidden,
                ..Query::default()
            },
        ];
        for query in fields {
            assert!(!query.is_empty());
        }
    }

    #[test]
    fn filters_match_a_brute_force_scan() {
        // covers: FIND-001, FIND-002, FIND-003
        let snapshot = flat(&[
            ("alpha.txt", NodeKind::File, 100, Some(50)),
            ("beta.rs", NodeKind::File, 900, Some(150)),
            (".hidden", NodeKind::File, 1200, None),
            ("caf\u{e9}.TXT", NodeKind::File, 2500, Some(250)),
            ("dir", NodeKind::Dir, 4000, Some(200)),
            ("link", NodeKind::Symlink, 1, Some(100)),
        ]);

        let cases = [
            Query {
                name_substring: Some("A".to_owned()),
                ..Query::default()
            },
            Query {
                path_substring: Some("SCAN/CAF".to_owned()),
                ..Query::default()
            },
            Query {
                extension_substring: Some("TXT".to_owned()),
                ..Query::default()
            },
            Query {
                extension: Some(".TXT".to_owned()),
                ..Query::default()
            },
            Query {
                min_size: Some(1000),
                max_size: Some(2500),
                ..Query::default()
            },
            Query {
                kind: Some(NodeKind::Dir),
                ..Query::default()
            },
            Query {
                hidden: HiddenFilter::Hidden,
                ..Query::default()
            },
            Query {
                mtime_after: Some(secs(100)),
                mtime_before: Some(secs(200)),
                ..Query::default()
            },
            Query {
                name_substring: Some("a".to_owned()),
                extension: Some("txt".to_owned()),
                kind: Some(NodeKind::File),
                hidden: HiddenFilter::Visible,
                mtime_after: Some(secs(0)),
                mtime_before: Some(secs(300)),
                ..Query::default()
            },
        ];

        for query in cases {
            let expected: Vec<NodeId> = snapshot
                .nodes()
                .filter_map(|(id, _)| matched(&snapshot, id, &query).then_some(id))
                .collect();
            let set = matches(&snapshot, &query);
            assert_eq!(set.nodes(), expected, "{query:?}");
            for (id, _) in snapshot.nodes() {
                let expected_ancestor = expected
                    .iter()
                    .any(|&matched| matched != id && snapshot.is_ancestor(id, matched));
                assert_eq!(
                    set.is_ancestor_of_match(id),
                    expected_ancestor,
                    "{query:?} at {id:?}"
                );
            }
        }
    }
}
