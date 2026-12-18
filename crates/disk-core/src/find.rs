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

use std::sync::atomic::{AtomicBool, Ordering};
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
    run(snapshot, query, None).unwrap_or_default()
}

/// Like [`matches`], but gives up when `cancel` is set.
///
/// The flag is read every [`CANCEL_CHECK_NODES`] nodes, so a cancelled search
/// over tens of millions of nodes stops within a few microseconds of work.
/// Returns `None` when it was cancelled; a result is never partial.
#[must_use]
pub fn matches_cancellable(
    snapshot: &Snapshot,
    query: &Query,
    cancel: &AtomicBool,
) -> Option<MatchSet> {
    run(snapshot, query, Some(cancel))
}

/// Nodes between two reads of the cancellation flag; a power of two.
pub const CANCEL_CHECK_NODES: usize = 4096;

/// Scratch strings of the match loop, reused for every node.
#[derive(Default)]
struct Scratch {
    text: String,
}

fn run(snapshot: &Snapshot, query: &Query, cancel: Option<&AtomicBool>) -> Option<MatchSet> {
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

    // Normalised path of the node being visited, grown and cut along the
    // preorder walk instead of being rebuilt from the root for every node.
    let mut path = PathWalk::default();
    let mut scratch = Scratch::default();

    for (count, (id, node)) in snapshot.nodes().enumerate() {
        if count & (CANCEL_CHECK_NODES - 1) == 0
            && cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return None;
        }
        let path_matches = path_needle
            .as_deref()
            .map(|needle| path.advance(snapshot, id, case_sensitive, needle));
        if query.min_size.is_some_and(|min| node.alloc_total() < min) {
            continue;
        }
        if query.max_size.is_some_and(|max| node.alloc_total() > max) {
            continue;
        }
        if query.kind.is_some_and(|kind| node.kind() != kind) {
            continue;
        }
        let name_bytes = snapshot.name_bytes(id);
        let hidden = name_bytes.is_some_and(|name| name.starts_with(b"."));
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
            let Some(extension) = name_bytes.and_then(extension_bytes) else {
                continue;
            };
            let extension = String::from_utf8_lossy(extension);
            normalize_into(&extension, case_sensitive, &mut scratch.text);
            if scratch.text != *filter {
                continue;
            }
        }
        if let Some(needle) = &needle {
            let Some(name) = name_bytes else {
                continue;
            };
            normalize_into(
                &String::from_utf8_lossy(name),
                case_sensitive,
                &mut scratch.text,
            );
            if !scratch.text.contains(needle.as_str()) {
                continue;
            }
        }
        if path_matches == Some(false) {
            continue;
        }
        if let Some(needle) = &extension_needle {
            let Some(extension) = name_bytes.and_then(extension_bytes) else {
                continue;
            };
            let extension = String::from_utf8_lossy(extension);
            normalize_into(&extension, case_sensitive, &mut scratch.text);
            if !scratch.text.contains(needle.as_str()) {
                continue;
            }
        }
        nodes.push(id);
        set_bit(&mut match_bits, id.index());
    }

    Some(MatchSet {
        nodes,
        ancestors: ancestors_of(snapshot, &match_bits),
    })
}

/// One ancestor of the node being visited.
struct PathFrame {
    /// Index of the node.
    index: usize,
    /// Length of the path buffer with this node at its end.
    length: usize,
    /// Whether the needle occurs in the path of this node.
    matched: bool,
}

/// The normalised path of the node being visited, kept along a preorder walk.
#[derive(Default)]
struct PathWalk {
    buffer: String,
    stack: Vec<PathFrame>,
    name: String,
}

impl PathWalk {
    /// Moves to the path of `id` and tells whether `needle` occurs in it.
    ///
    /// Nodes come in preorder, so the parent of `id` is on the stack: the
    /// buffer is cut back to the parent and extended by one name. A path that
    /// contains the needle makes every path below it contain it too, and a
    /// parent without a match leaves only the end of the new path to look at:
    /// an occurrence that is new must reach into the appended part, so it
    /// starts less than a needle length before it.
    fn advance(
        &mut self,
        snapshot: &Snapshot,
        id: NodeId,
        case_sensitive: bool,
        needle: &str,
    ) -> bool {
        let parent = snapshot.parent(id);
        if let Some(parent) = parent {
            while self
                .stack
                .last()
                .is_some_and(|frame| frame.index != parent.index())
            {
                self.stack.pop();
            }
        }
        let matched = if let (Some(_), Some(frame)) = (parent, self.stack.last()) {
            let (length, parent_matched) = (frame.length, frame.matched);
            self.buffer.truncate(length);
            if !self.buffer.ends_with(std::path::MAIN_SEPARATOR) {
                self.buffer.push(std::path::MAIN_SEPARATOR);
            }
            if let Some(name) = snapshot.name_bytes(id) {
                normalize_into(
                    &String::from_utf8_lossy(name),
                    case_sensitive,
                    &mut self.name,
                );
                self.buffer.push_str(&self.name);
            }
            if parent_matched {
                true
            } else {
                let mut start = length.saturating_sub(needle.len().saturating_sub(1));
                while !self.buffer.is_char_boundary(start) {
                    start -= 1;
                }
                self.buffer[start..].contains(needle)
            }
        } else {
            // The root, or a node whose parent was not seen: start over.
            self.stack.clear();
            self.buffer.clear();
            if let Some(path) = snapshot.path(id) {
                normalize_into(&path.to_string_lossy(), case_sensitive, &mut self.name);
                self.buffer.push_str(&self.name);
            }
            self.buffer.contains(needle)
        };
        self.stack.push(PathFrame {
            index: id.index(),
            length: self.buffer.len(),
            matched,
        });
        matched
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
    let mut out = String::with_capacity(text.len());
    normalize_into(text, case_sensitive, &mut out);
    out
}

/// [`normalize`] into a reusable buffer.
///
/// ASCII text is already in NFC and lowercases byte by byte, so the common
/// case needs neither the normalization pass nor a new allocation. Lowercasing
/// ASCII this way gives exactly what [`str::to_lowercase`] gives.
fn normalize_into(text: &str, case_sensitive: bool, out: &mut String) {
    out.clear();
    if text.is_ascii() {
        out.push_str(text);
        if !case_sensitive {
            out.make_ascii_lowercase();
        }
        return;
    }
    out.extend(text.nfc());
    if !case_sensitive {
        *out = out.to_lowercase();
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

    /// `/scan/a/B/f1` and `/scan/c/f2`: nesting several levels deep.
    fn nested() -> Snapshot {
        let mut builder = builder();
        let dir = |parent: Option<NodeId>, len: u32, dirs: u32, files: u32| NodeSpec {
            parent,
            subtree_len: len,
            dirs,
            files,
            inodes: files,
            alloc_total: u64::from(files),
            apparent_total: u64::from(files),
            ..NodeSpec::dir()
        };
        let file = |parent: NodeId| NodeSpec {
            parent: Some(parent),
            alloc_total: 1,
            apparent_total: 1,
            ..NodeSpec::file()
        };
        let root = builder
            .push_node(OsStr::new("scan"), dir(None, 6, 4, 2))
            .unwrap();
        let a = builder
            .push_node(OsStr::new("a"), dir(Some(root), 3, 2, 1))
            .unwrap();
        let b = builder
            .push_node(OsStr::new("B"), dir(Some(a), 2, 1, 1))
            .unwrap();
        builder.push_node(OsStr::new("f1"), file(b)).unwrap();
        let c = builder
            .push_node(OsStr::new("c"), dir(Some(root), 2, 1, 1))
            .unwrap();
        builder.push_node(OsStr::new("f2"), file(c)).unwrap();
        builder.set_file_ids(SideTable::from_rows(vec![
            (root, FileId::new(1, 1)),
            (a, FileId::new(1, 2)),
            (b, FileId::new(1, 3)),
            (c, FileId::new(1, 4)),
        ]));
        builder.build().unwrap()
    }

    // covers: FIND-001
    #[test]
    fn path_search_agrees_with_the_full_path_of_every_node() {
        let snapshot = nested();
        for needle in ["a/b", "/scan/c", "scan", "f2", "c/f", "/", "zzz", "b/f1"] {
            let query = Query {
                path_substring: Some(needle.to_owned()),
                ..Query::default()
            };
            let found: Vec<NodeId> = matches(&snapshot, &query).nodes().to_vec();
            let expected: Vec<NodeId> = snapshot
                .nodes()
                .filter(|(id, _)| {
                    snapshot
                        .path(*id)
                        .is_some_and(|path| path.to_string_lossy().to_lowercase().contains(needle))
                })
                .map(|(id, _)| id)
                .collect();
            assert_eq!(found, expected, "needle {needle:?}");
        }
    }

    /// `/scan/Ünï/ДОМ/File.TXT` and `/scan/Ünï/x`: names outside ASCII.
    fn non_ascii() -> Snapshot {
        let mut builder = builder();
        let dir = |parent: Option<NodeId>, len: u32, dirs: u32, files: u32| NodeSpec {
            parent,
            subtree_len: len,
            dirs,
            files,
            inodes: files,
            alloc_total: u64::from(files),
            apparent_total: u64::from(files),
            ..NodeSpec::dir()
        };
        let file = |parent: NodeId| NodeSpec {
            parent: Some(parent),
            alloc_total: 1,
            apparent_total: 1,
            ..NodeSpec::file()
        };
        let root = builder
            .push_node(OsStr::new("scan"), dir(None, 5, 3, 2))
            .unwrap();
        // "Ünï" written with combining marks: NFC must make it match.
        let u = builder
            .push_node(OsStr::new("U\u{308}ni\u{308}"), dir(Some(root), 4, 2, 2))
            .unwrap();
        let d = builder
            .push_node(OsStr::new("ДОМ"), dir(Some(u), 2, 1, 1))
            .unwrap();
        builder.push_node(OsStr::new("File.TXT"), file(d)).unwrap();
        builder.push_node(OsStr::new("x"), file(u)).unwrap();
        builder.set_file_ids(SideTable::from_rows(vec![
            (root, FileId::new(1, 1)),
            (u, FileId::new(1, 2)),
            (d, FileId::new(1, 3)),
        ]));
        builder.build().unwrap()
    }

    // covers: FIND-001
    #[test]
    fn path_search_handles_names_outside_ascii() {
        let snapshot = non_ascii();
        for needle in [
            "ünï",
            "ünï/дом",
            "дом/file",
            "e.txt",
            "ï/",
            "/scan/ü",
            "ом/f",
            "zz",
        ] {
            let query = Query {
                path_substring: Some(needle.to_owned()),
                ..Query::default()
            };
            let found: Vec<NodeId> = matches(&snapshot, &query).nodes().to_vec();
            let expected: Vec<NodeId> = snapshot
                .nodes()
                .filter(|(id, _)| {
                    snapshot.path(*id).is_some_and(|path| {
                        normalize(&path.to_string_lossy(), false)
                            .contains(&normalize(needle, false))
                    })
                })
                .map(|(id, _)| id)
                .collect();
            assert_eq!(found, expected, "needle {needle:?}");
        }
    }

    // covers: FIND-001
    #[test]
    fn name_and_extension_search_ignore_case_and_normalization_form() {
        let snapshot = non_ascii();
        let by_name = |text: &str| {
            let query = Query {
                name_substring: Some(text.to_owned()),
                ..Query::default()
            };
            matches(&snapshot, &query).len()
        };
        assert_eq!(by_name("ÜNÏ"), 1);
        assert_eq!(by_name("file.txt"), 1);
        assert_eq!(by_name("дом"), 1);
        let query = Query {
            extension: Some(".Txt".to_owned()),
            ..Query::default()
        };
        assert_eq!(matches(&snapshot, &query).len(), 1);
    }

    #[test]
    fn ascii_fast_path_equals_the_general_one() {
        for text in ["", "Plain.TXT", "MiXeD-123_/x", "ünï", "ÜNÏ ДОМ"] {
            for case_sensitive in [false, true] {
                let mut fast = String::new();
                normalize_into(text, case_sensitive, &mut fast);
                let general: String = text.nfc().collect();
                let general = if case_sensitive {
                    general
                } else {
                    general.to_lowercase()
                };
                assert_eq!(fast, general, "{text:?} {case_sensitive}");
            }
        }
    }

    // covers: FIND-003
    #[test]
    fn a_cancelled_search_returns_nothing_and_an_uncancelled_one_the_same_result() {
        let snapshot = nested();
        let query = Query {
            path_substring: Some("a/b".to_owned()),
            ..Query::default()
        };
        let cancelled = AtomicBool::new(true);
        assert_eq!(matches_cancellable(&snapshot, &query, &cancelled), None);
        let free = AtomicBool::new(false);
        assert_eq!(
            matches_cancellable(&snapshot, &query, &free),
            Some(matches(&snapshot, &query))
        );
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
