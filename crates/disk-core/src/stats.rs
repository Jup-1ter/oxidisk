//! Largest files and directories and extension statistics of a snapshot
//! (spec STAT-001, STAT-002).
//!
//! [`largest`] makes one pass over the preorder node list and keeps a bounded
//! heap per list. The heap holds at most `limit` entries, so memory and work
//! are O(limit) and O(nodes × log(limit)); the snapshot is never sorted as a
//! whole. The weight is the allocated subtree total ([`NodeRec::alloc_total`]),
//! and ties are ordered by path bytes ascending, so the result is stable.
//!
//! [`extensions`] makes one pass over the regular files and aggregates their
//! own sizes by lowercased extension. Files without an extension (or with an
//! extension longer than [`MAX_EXTENSION`]) are counted only in the overall
//! total, not in an extension entry (STAT-002).

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use crate::snapshot::{NodeId, NodeKind, NodePath, NodeRec, Snapshot};

/// Longest extension accepted by [`extension_bytes`] and the category table,
/// in bytes (MAP-008).
pub const MAX_EXTENSION: usize = 16;

/// Aggregate sizes of a group of regular files (STAT-002).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Number of regular files.
    pub count: u64,
    /// Sum of the files' allocated bytes.
    pub allocated: u64,
    /// Sum of the files' apparent bytes.
    pub apparent: u64,
}

impl Stats {
    /// Adds one regular file's own sizes to the aggregate, saturating on
    /// overflow (STAT-002).
    pub const fn add_file(&mut self, allocated: u64, apparent: u64) {
        self.count = self.count.saturating_add(1);
        self.allocated = self.allocated.saturating_add(allocated);
        self.apparent = self.apparent.saturating_add(apparent);
    }

    /// `part` as a percentage of `whole`, in `0.0..=100.0`; `0.0` when `whole`
    /// is zero (STAT-002).
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "a display-only percentage does not need 64-bit integer precision"
    )]
    pub fn percentage(part: u64, whole: u64) -> f64 {
        if whole == 0 {
            return 0.0;
        }
        part as f64 / whole as f64 * 100.0
    }
}

/// One extension's aggregate (STAT-002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionEntry {
    /// Lowercased extension bytes without the leading dot.
    pub extension: Box<[u8]>,
    /// Aggregate of the regular files with this extension.
    pub stats: Stats,
    /// Largest file with this extension, used to navigate to a file. Ties are
    /// broken by path bytes ascending.
    pub file: NodeId,
}

/// Extension statistics of one snapshot (STAT-002).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extensions {
    /// Every regular file, including files without a counted extension.
    pub total: Stats,
    /// One entry per extension, allocated bytes descending, ties by extension
    /// bytes ascending.
    pub entries: Vec<ExtensionEntry>,
}

/// One entry of a largest list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LargestEntry {
    /// Node in the snapshot the list was built from.
    pub id: NodeId,
    /// Full path below the scan root; empty for the root.
    pub path: NodePath,
    /// Allocated bytes of the subtree.
    pub allocated: u64,
}

/// The largest files and the largest directories of one snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Largest {
    /// Regular files, allocated bytes descending, ties by path.
    pub files: Vec<LargestEntry>,
    /// Directories (the scan root included), allocated bytes descending, ties
    /// by path.
    pub dirs: Vec<LargestEntry>,
}

/// Returns the `limit` largest regular files and directories of `snapshot`.
///
/// `limit == 0` yields two empty lists; a limit larger than the population
/// yields every entry. Files and directories are kept apart: symbolic links
/// and special files are not included. The result is ordered by allocated
/// bytes descending and then by path bytes ascending (STAT-001).
#[must_use]
pub fn largest(snapshot: &Snapshot, limit: usize) -> Largest {
    if limit == 0 {
        return Largest::default();
    }
    let mut files = TopN::new(limit);
    let mut dirs = TopN::new(limit);
    for (id, node) in snapshot.nodes() {
        match node.kind() {
            NodeKind::File => files.offer(snapshot, id, node),
            NodeKind::Dir => dirs.offer(snapshot, id, node),
            NodeKind::Symlink | NodeKind::Special => {}
        }
    }
    Largest {
        files: files.finish(),
        dirs: dirs.finish(),
    }
}

/// Returns the regular files of `snapshot` aggregated by lowercased extension
/// (STAT-002).
///
/// The pass visits every node once. Files without an extension, names that
/// start with a dot, a trailing dot and extensions longer than
/// [`MAX_EXTENSION`] are counted only in [`Extensions::total`], not in an
/// entry. Extensions are ASCII case-folded, which keeps the entry key stable
/// for names such as `Photo.JPG` and `photo.jpg`.
///
/// Entries are ordered by allocated bytes descending and then by extension
/// bytes ascending. Each entry names the largest file with that extension
/// (allocated bytes, then path bytes ascending) so the UI can navigate to a
/// representative file.
#[must_use]
pub fn extensions(snapshot: &Snapshot) -> Extensions {
    let mut total = Stats::default();
    let mut groups: HashMap<Box<[u8]>, (Stats, NodeId)> = HashMap::new();
    for (id, node) in snapshot.nodes() {
        if node.kind() != NodeKind::File {
            continue;
        }
        let allocated = node.alloc_total();
        let apparent = node.apparent_total();
        total.add_file(allocated, apparent);
        let Some(extension) = snapshot.name_bytes(id).and_then(extension_bytes) else {
            continue;
        };
        if extension.len() > MAX_EXTENSION {
            continue;
        }
        let key = extension.to_ascii_lowercase().into_boxed_slice();
        let entry = groups.entry(key).or_insert_with(|| (Stats::default(), id));
        entry.0.add_file(allocated, apparent);
        if prefers(snapshot, id, entry.1) {
            entry.1 = id;
        }
    }
    let mut entries: Vec<ExtensionEntry> = groups
        .into_iter()
        .map(|(extension, (stats, file))| ExtensionEntry {
            extension,
            stats,
            file,
        })
        .collect();
    entries.sort_by(|a, b| {
        b.stats
            .allocated
            .cmp(&a.stats.allocated)
            .then_with(|| a.extension.cmp(&b.extension))
    });
    Extensions { total, entries }
}

/// Whether `candidate` should represent its group instead of `current`:
/// larger allocated bytes, then path bytes ascending (STAT-002).
fn prefers(snapshot: &Snapshot, candidate: NodeId, current: NodeId) -> bool {
    let Some(candidate_node) = snapshot.node(candidate) else {
        return false;
    };
    let Some(current_node) = snapshot.node(current) else {
        return true;
    };
    match candidate_node
        .alloc_total()
        .cmp(&current_node.alloc_total())
    {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => match (snapshot.node_path(candidate), snapshot.node_path(current)) {
            (Some(candidate), Some(current)) => candidate < current,
            (Some(_), None) => true,
            (None, Some(_) | None) => false,
        },
    }
}

/// The bytes after the last dot, if the name has an extension.
///
/// The name must not start with the dot and must not end with it, so dotfiles
/// and `name.` have no extension. The result is not yet length-checked or
/// case-folded; callers apply [`MAX_EXTENSION`] and ASCII case folding.
#[must_use]
pub fn extension_bytes(name: &[u8]) -> Option<&[u8]> {
    let dot = name.iter().rposition(|&byte| byte == b'.')?;
    if dot == 0 || dot + 1 == name.len() {
        return None;
    }
    name.get(dot + 1..)
}

/// A candidate ordered so that the worst entry is at the top of the heap.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    id: NodeId,
    path: NodePath,
    allocated: u64,
}

impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> Ordering {
        // `BinaryHeap` is a max-heap. The worst entry is the one this heap
        // should evict: lower allocated bytes first, then the lexicographically
        // larger path.
        other
            .allocated
            .cmp(&self.allocated)
            .then_with(|| self.path.cmp(&other.path))
            .then_with(|| self.id.cmp(&other.id))
    }
}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Bounded heap of the best candidates seen so far.
struct TopN {
    limit: usize,
    heap: BinaryHeap<Candidate>,
}

impl TopN {
    const fn new(limit: usize) -> Self {
        Self {
            limit,
            heap: BinaryHeap::new(),
        }
    }

    fn offer(&mut self, snapshot: &Snapshot, id: NodeId, node: &NodeRec) {
        let allocated = node.alloc_total();
        if self.heap.len() >= self.limit
            && self
                .heap
                .peek()
                .is_some_and(|worst| allocated < worst.allocated)
        {
            return;
        }
        let Some(path) = snapshot.node_path(id) else {
            return;
        };
        let candidate = Candidate {
            id,
            path,
            allocated,
        };
        if self.heap.len() < self.limit {
            self.heap.push(candidate);
        } else if self.heap.peek().is_some_and(|worst| candidate < *worst) {
            self.heap.pop();
            self.heap.push(candidate);
        }
    }

    fn finish(self) -> Vec<LargestEntry> {
        let mut entries: Vec<LargestEntry> = self
            .heap
            .into_iter()
            .map(|candidate| LargestEntry {
                id: candidate.id,
                path: candidate.path,
                allocated: candidate.allocated,
            })
            .collect();
        entries.sort_by(|a, b| {
            b.allocated
                .cmp(&a.allocated)
                .then_with(|| a.path.cmp(&b.path))
        });
        entries
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        reason = "test helpers panic on failure by design"
    )]

    use std::ffi::{OsStr, OsString};
    use std::path::PathBuf;
    use std::time::UNIX_EPOCH;

    use crate::ports::{Capabilities, FileId};
    use crate::snapshot::{NodeSpec, SideTable, Snapshot, SnapshotBuilder};

    use super::*;

    /// Small deterministic generator for fake preorder trees.
    struct Random(u64);

    impl Random {
        const fn new(seed: u64) -> Self {
            Self(seed | 1)
        }

        fn next(&mut self) -> u64 {
            let mut value = self.0;
            value ^= value << 13;
            value ^= value >> 7;
            value ^= value << 17;
            self.0 = value;
            value
        }

        fn below(&mut self, upper: u64) -> u64 {
            self.next() % upper
        }
    }

    struct GenNode {
        name: OsString,
        kind: NodeKind,
        allocated: u64,
        children: Vec<usize>,
    }

    fn grow(nodes: &mut Vec<GenNode>, rng: &mut Random, depth: u32, counter: &mut usize) -> usize {
        let index = nodes.len();
        let number = *counter;
        *counter = counter.saturating_add(1);
        let kind = if depth == 0 || rng.below(10) < 6 {
            NodeKind::Dir
        } else {
            NodeKind::File
        };
        // A small set of sizes makes ties common.
        let sizes = [0_u64, 0, 7, 64, 64, 1000];
        let allocated = sizes[usize::try_from(rng.below(sizes.len() as u64)).unwrap()];
        // Files use a small set of extensions (some absent, one too long) so
        // the extension statistics see a realistic mix; directories get a
        // plain name.
        let suffixes = ["", ".rs", ".JPG", ".tar.gz", ".verylongextension", ".a"];
        let suffix = if kind == NodeKind::File {
            suffixes[usize::try_from(rng.below(suffixes.len() as u64)).unwrap()]
        } else {
            ""
        };
        nodes.push(GenNode {
            name: OsString::from(format!("n{number}{suffix}")),
            kind,
            allocated,
            children: Vec::new(),
        });
        if kind == NodeKind::Dir && depth < 3 {
            let children = rng.below(4);
            for _ in 0..children {
                let child = grow(nodes, rng, depth.saturating_add(1), counter);
                nodes[index].children.push(child);
            }
        }
        index
    }

    struct Counts {
        files: Vec<u32>,
        dirs: Vec<u32>,
        inodes: Vec<u32>,
    }

    fn compute_totals(
        nodes: &[GenNode],
        index: usize,
        lengths: &mut [u32],
        totals: &mut [u64],
        counts: &mut Counts,
    ) -> (u64, u32) {
        let mut total = nodes[index].allocated;
        let mut length = 1_u32;
        let (mut files, mut dirs, mut inodes) = match nodes[index].kind {
            NodeKind::File => (1_u32, 0_u32, 1_u32),
            NodeKind::Dir => (0, 1, 0),
            NodeKind::Symlink | NodeKind::Special => (0, 0, 0),
        };
        for &child in &nodes[index].children {
            let (child_total, child_length) = compute_totals(nodes, child, lengths, totals, counts);
            total = total.saturating_add(child_total);
            length = length.saturating_add(child_length);
            files = files.saturating_add(counts.files[child]);
            dirs = dirs.saturating_add(counts.dirs[child]);
            inodes = inodes.saturating_add(counts.inodes[child]);
        }
        lengths[index] = length;
        totals[index] = total;
        counts.files[index] = files;
        counts.dirs[index] = dirs;
        counts.inodes[index] = inodes;
        (total, length)
    }

    fn flatten(
        nodes: &[GenNode],
        index: usize,
        parent: Option<usize>,
        out: &mut Vec<(usize, Option<usize>)>,
    ) {
        let out_index = out.len();
        out.push((index, parent));
        for &child in &nodes[index].children {
            flatten(nodes, child, Some(out_index), out);
        }
    }

    fn random_snapshot(seed: u64) -> Snapshot {
        let mut rng = Random::new(seed);
        let mut nodes = Vec::new();
        let mut counter = 0_usize;
        let root = grow(&mut nodes, &mut rng, 0, &mut counter);
        let mut lengths = vec![1_u32; nodes.len()];
        let mut totals = vec![0_u64; nodes.len()];
        let mut counts = Counts {
            files: vec![0; nodes.len()],
            dirs: vec![0; nodes.len()],
            inodes: vec![0; nodes.len()],
        };
        compute_totals(&nodes, root, &mut lengths, &mut totals, &mut counts);
        let mut flat = Vec::new();
        flatten(&nodes, root, None, &mut flat);

        let mut builder = SnapshotBuilder::new(
            PathBuf::from("/random"),
            UNIX_EPOCH,
            Capabilities::default(),
        );
        let mut file_ids = Vec::new();
        for (out_index, &(index, parent)) in flat.iter().enumerate() {
            let node = &nodes[index];
            let id = builder
                .push_node(
                    &node.name,
                    NodeSpec {
                        parent: parent
                            .map(|parent| NodeId::from_index(u32::try_from(parent).unwrap())),
                        subtree_len: lengths[index],
                        kind: node.kind,
                        alloc_total: totals[index],
                        apparent_total: totals[index],
                        files: counts.files[index],
                        dirs: counts.dirs[index],
                        inodes: counts.inodes[index],
                        ..NodeSpec::default()
                    },
                )
                .unwrap();
            if node.kind == NodeKind::Dir {
                file_ids.push((id, FileId::new(1, out_index as u64 + 1)));
            }
        }
        builder.set_file_ids(SideTable::from_rows(file_ids));
        builder.build().unwrap()
    }

    fn brute(snapshot: &Snapshot, limit: usize, kind: NodeKind) -> Vec<LargestEntry> {
        let mut all: Vec<LargestEntry> = snapshot
            .nodes()
            .filter(|(_, node)| node.kind() == kind)
            .map(|(id, node)| LargestEntry {
                id,
                path: snapshot.node_path(id).unwrap(),
                allocated: node.alloc_total(),
            })
            .collect();
        all.sort_by(|a, b| {
            b.allocated
                .cmp(&a.allocated)
                .then_with(|| a.path.cmp(&b.path))
        });
        all.truncate(limit);
        all
    }

    /// Extension statistics from a plain map, independent of `extensions`.
    fn brute_extensions(snapshot: &Snapshot) -> Extensions {
        use std::collections::BTreeMap;

        let mut total = Stats::default();
        let mut groups: BTreeMap<Vec<u8>, (Stats, NodeId)> = BTreeMap::new();
        for (id, node) in snapshot.nodes() {
            if node.kind() != NodeKind::File {
                continue;
            }
            let allocated = node.alloc_total();
            let apparent = node.apparent_total();
            total.add_file(allocated, apparent);
            let Some(name) = snapshot.name_bytes(id) else {
                continue;
            };
            let Some(dot) = name.iter().rposition(|&byte| byte == b'.') else {
                continue;
            };
            if dot == 0 || dot + 1 == name.len() {
                continue;
            }
            let extension = &name[dot + 1..];
            if extension.len() > MAX_EXTENSION {
                continue;
            }
            let key = extension.to_ascii_lowercase();
            let entry = groups.entry(key).or_insert_with(|| (Stats::default(), id));
            entry.0.add_file(allocated, apparent);
            let current_allocated = snapshot.node(entry.1).unwrap().alloc_total();
            let replace = allocated > current_allocated
                || (allocated == current_allocated
                    && snapshot.node_path(id).unwrap() < snapshot.node_path(entry.1).unwrap());
            if replace {
                entry.1 = id;
            }
        }
        let mut entries: Vec<ExtensionEntry> = groups
            .into_iter()
            .map(|(extension, (stats, file))| ExtensionEntry {
                extension: extension.into_boxed_slice(),
                stats,
                file,
            })
            .collect();
        entries.sort_by(|a, b| {
            b.stats
                .allocated
                .cmp(&a.stats.allocated)
                .then_with(|| a.extension.cmp(&b.extension))
        });
        Extensions { total, entries }
    }

    // covers: STAT-002
    #[test]
    fn extension_stats_match_brute_force_on_random_trees() {
        for seed in 0..64_u64 {
            let snapshot = random_snapshot(seed);
            assert_eq!(extensions(&snapshot), brute_extensions(&snapshot));
        }
    }

    // covers: STAT-002
    #[test]
    fn extension_entries_exclude_unusable_names_but_keep_the_total() {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/ext"), UNIX_EPOCH, Capabilities::default());
        let root = builder
            .push_node(
                OsStr::new("ext"),
                NodeSpec {
                    parent: None,
                    subtree_len: 8,
                    kind: NodeKind::Dir,
                    alloc_total: 285,
                    apparent_total: 436,
                    files: 7,
                    dirs: 1,
                    inodes: 7,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let files = [
            ("noext", 100, 200),
            (".hidden", 10, 20),
            ("trailing.", 20, 30),
            ("long.verylongextension", 30, 40),
            ("one.rs", 50, 60),
            ("two.RS", 70, 80),
            ("a.txt", 5, 6),
        ];
        let mut file_ids = vec![(root, FileId::new(1, 1))];
        for (index, (name, allocated, apparent)) in files.iter().enumerate() {
            let id = builder
                .push_node(
                    OsStr::new(name),
                    NodeSpec {
                        parent: Some(root),
                        alloc_total: *allocated,
                        apparent_total: *apparent,
                        ..NodeSpec::file()
                    },
                )
                .unwrap();
            file_ids.push((id, FileId::new(1, index as u64 + 2)));
        }
        builder.set_file_ids(SideTable::from_rows(file_ids));
        let snapshot = builder.build().unwrap();

        let got = extensions(&snapshot);
        assert_eq!(
            got.total,
            Stats {
                count: 7,
                allocated: 285,
                apparent: 436
            },
            "every regular file counts, with or without an extension"
        );
        assert_eq!(got.entries.len(), 2);
        assert_eq!(got.entries[0].extension.as_ref(), b"rs");
        assert_eq!(
            got.entries[0].stats,
            Stats {
                count: 2,
                allocated: 120,
                apparent: 140
            }
        );
        assert_eq!(
            snapshot.node_path(got.entries[0].file).unwrap(),
            NodePath::from_components([OsString::from("two.RS")])
        );
        assert_eq!(got.entries[1].extension.as_ref(), b"txt");
        assert_eq!(
            got.entries[1].stats,
            Stats {
                count: 1,
                allocated: 5,
                apparent: 6
            }
        );
        assert_eq!(
            Stats::percentage(got.entries[0].stats.allocated, got.total.allocated),
            120.0 / 285.0 * 100.0
        );
        assert_eq!(
            Stats::percentage(got.entries[1].stats.allocated, got.total.allocated),
            5.0 / 285.0 * 100.0
        );
    }

    // covers: STAT-002
    #[test]
    fn extension_ties_are_sorted_by_bytes_and_use_the_stable_representative() {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/ties"), UNIX_EPOCH, Capabilities::default());
        let root = builder
            .push_node(
                OsStr::new("ties"),
                NodeSpec {
                    parent: None,
                    subtree_len: 4,
                    kind: NodeKind::Dir,
                    alloc_total: 30,
                    apparent_total: 30,
                    files: 3,
                    dirs: 1,
                    inodes: 3,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let mut file_ids = vec![(root, FileId::new(1, 1))];
        for (index, name) in ["b.zzz", "a.aaa", "c.aaa"].iter().enumerate() {
            let id = builder
                .push_node(
                    OsStr::new(name),
                    NodeSpec {
                        parent: Some(root),
                        alloc_total: 10,
                        apparent_total: 10,
                        ..NodeSpec::file()
                    },
                )
                .unwrap();
            file_ids.push((id, FileId::new(1, index as u64 + 2)));
        }
        builder.set_file_ids(SideTable::from_rows(file_ids));
        let snapshot = builder.build().unwrap();

        let got = extensions(&snapshot);
        assert_eq!(
            got.entries
                .iter()
                .map(|entry| entry.extension.as_ref())
                .collect::<Vec<_>>(),
            [b"aaa".as_slice(), b"zzz".as_slice()]
        );
        assert_eq!(
            snapshot.node_path(got.entries[0].file).unwrap(),
            NodePath::from_components([OsString::from("a.aaa")]),
            "the earlier path represents the tied extension"
        );
        assert_eq!(Stats::percentage(1, 0), 0.0);
    }

    // covers: STAT-002, MAP-008
    #[test]
    fn extension_bytes_follow_the_category_table_rule() {
        assert_eq!(extension_bytes(b"main.rs"), Some(b"rs".as_slice()));
        assert_eq!(
            extension_bytes(b"archive.tar.gz"),
            Some(b"gz".as_slice()),
            "only the last dot counts"
        );
        assert_eq!(extension_bytes(b"README"), None);
        assert_eq!(extension_bytes(b".bashrc"), None);
        assert_eq!(extension_bytes(b"trailing."), None);
        assert!(
            extension_bytes(b"x.verylongextension").is_some_and(|ext| ext.len() > MAX_EXTENSION)
        );
    }

    // covers: STAT-001
    #[test]
    fn largest_matches_brute_force_on_random_trees() {
        for seed in 0..64_u64 {
            let snapshot = random_snapshot(seed);
            let file_population = snapshot
                .nodes()
                .filter(|(_, node)| node.kind() == NodeKind::File)
                .count();
            let dir_population = snapshot
                .nodes()
                .filter(|(_, node)| node.kind() == NodeKind::Dir)
                .count();
            for limit in [0_usize, 1, 2, 7, file_population + 3, dir_population + 3] {
                let got = largest(&snapshot, limit);
                assert_eq!(got.files, brute(&snapshot, limit, NodeKind::File));
                assert_eq!(got.dirs, brute(&snapshot, limit, NodeKind::Dir));
                for entry in &got.files {
                    assert_eq!(
                        snapshot.node(entry.id).unwrap().kind(),
                        NodeKind::File,
                        "a file list contains only files"
                    );
                }
                for entry in &got.dirs {
                    assert_eq!(
                        snapshot.node(entry.id).unwrap().kind(),
                        NodeKind::Dir,
                        "a directory list contains only directories"
                    );
                }
            }
        }
    }

    // covers: STAT-001
    #[test]
    fn empty_tree_and_zero_limit_yield_empty_lists() {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/empty"), UNIX_EPOCH, Capabilities::default());
        let root = builder
            .push_node(
                OsStr::new("empty"),
                NodeSpec {
                    parent: None,
                    subtree_len: 1,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        builder.set_file_ids(SideTable::from_rows(vec![(root, FileId::new(1, 1))]));
        let snapshot = builder.build().unwrap();

        assert_eq!(largest(&snapshot, 0), Largest::default());
        assert_eq!(largest(&snapshot, 5).files, Vec::new());
        assert_eq!(largest(&snapshot, 5).dirs.len(), 1, "the root is a dir");
    }

    // covers: STAT-001
    #[test]
    fn ties_are_ordered_by_path_bytes() {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/ties"), UNIX_EPOCH, Capabilities::default());
        let root = builder
            .push_node(
                OsStr::new("ties"),
                NodeSpec {
                    parent: None,
                    subtree_len: 7,
                    kind: NodeKind::Dir,
                    alloc_total: 100,
                    apparent_total: 100,
                    files: 5,
                    dirs: 2,
                    inodes: 5,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let mut file_ids = vec![(root, FileId::new(1, 1))];
        let files = ["c", "a", "b"];
        for (index, name) in files.iter().enumerate() {
            let id = builder
                .push_node(
                    OsStr::new(name),
                    NodeSpec {
                        parent: Some(root),
                        alloc_total: 10,
                        apparent_total: 10,
                        ..NodeSpec::file()
                    },
                )
                .unwrap();
            file_ids.push((id, FileId::new(1, index as u64 + 2)));
        }
        let dir = builder
            .push_node(
                OsStr::new("d"),
                NodeSpec {
                    parent: Some(root),
                    subtree_len: 3,
                    kind: NodeKind::Dir,
                    alloc_total: 70,
                    apparent_total: 70,
                    files: 2,
                    dirs: 2,
                    inodes: 2,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        file_ids.push((dir, FileId::new(1, 10)));
        for name in ["z", "y"] {
            let id = builder
                .push_node(
                    OsStr::new(name),
                    NodeSpec {
                        parent: Some(dir),
                        alloc_total: 5,
                        apparent_total: 5,
                        ..NodeSpec::file()
                    },
                )
                .unwrap();
            file_ids.push((id, FileId::new(1, 11)));
        }
        builder.set_file_ids(SideTable::from_rows(file_ids));
        let snapshot = builder.build().unwrap();

        let got = largest(&snapshot, 3);
        assert_eq!(
            got.files
                .iter()
                .map(|entry| entry.path.as_os_strings()[0].clone())
                .collect::<Vec<_>>(),
            [
                OsString::from("a"),
                OsString::from("b"),
                OsString::from("c")
            ]
        );
        assert_eq!(got.dirs[0].path, NodePath::new(), "the root leads");
        assert_eq!(
            got.dirs
                .iter()
                .skip(1)
                .map(|entry| entry.path.as_os_strings()[0].clone())
                .collect::<Vec<_>>(),
            [OsString::from("d")]
        );
    }
}
