//! Partial snapshot replacement after cleanup (ADR-0005 §9).
//!
//! [`Snapshot::with_subtrees_replaced`] rebuilds a complete snapshot from this
//! one plus freshly scanned subtrees. It is the in-memory half of CLEAN-050:
//! only the affected parent directories are scanned, but every aggregate,
//! hard-link attribution and side table must still equal a full rescan.
//!
//! The rebuild is deterministic and has no filesystem I/O. Nodes are emitted
//! in the same final preorder as [`crate::snapshot::SnapshotBuilder`] would
//! produce for the whole tree: children sorted by allocated total descending,
//! ties by name bytes ascending. Hard-link canonical names are chosen again
//! across the rebuilt tree from the stored `FileId`s (METR-011), so deleting a
//! canonical name promotes the smallest remaining name even when the names
//! live in different subtrees.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::SystemTime;

use crate::age::AgeHist;
use crate::ports::{EntryError, EntryErrorKind, FileId, FsToken};
use crate::snapshot::node::{NodeFlags, NodeId, NodeKind};
use crate::snapshot::side::SideTable;
use crate::snapshot::{FsInfo, NodePath, NodeSpec, Snapshot, SnapshotBuilder};

/// A node while rebuilding; own values are final, totals are aggregated.
struct Part {
    name: OsString,
    parent: Option<usize>,
    kind: NodeKind,
    /// Flags of the node itself, without propagated or hard-link flags.
    base_flags: NodeFlags,
    error_kind: Option<EntryErrorKind>,
    mtime: Option<SystemTime>,
    own_alloc: Option<u64>,
    own_apparent: u64,
    own_files: u32,
    own_dirs: u32,
    own_inodes: u32,
    own_incomplete: bool,
    symlink: Option<Result<PathBuf, EntryError>>,
    error: Option<EntryError>,
    file_id: Option<FileId>,
    /// The source node itself reported more hard links than names; kept
    /// separately because the flag is stripped from `base_flags` while the
    /// group is rebuilt (METR-012).
    external_links: bool,
    /// Raw filesystem token of this node; `None` if the scan did not know it.
    fs: Option<FsToken>,
    children: Vec<usize>,
    alloc_total: u64,
    apparent_total: u64,
    files: u32,
    dirs: u32,
    inodes: u32,
    flags: NodeFlags,
    subtree_len: u32,
    secondary: bool,
    canonical: Option<usize>,
    dir_age: Option<AgeHist>,
}

/// One source snapshot plus its reconstructed per-node filesystem tokens.
struct Source<'a> {
    snapshot: &'a Snapshot,
    raw_fs: Vec<Option<FsToken>>,
}

impl<'a> Source<'a> {
    fn new(snapshot: &'a Snapshot) -> Self {
        Self {
            snapshot,
            raw_fs: raw_filesystems(snapshot),
        }
    }
}

/// Own values of a hard-linked inode, taken from a name that was canonical in
/// one of the source snapshots.
#[derive(Debug, Clone, Copy)]
struct LinkSample {
    apparent: u64,
    alloc: Option<u64>,
    inodes: u32,
}

struct Visit {
    source: usize,
    id: NodeId,
    parent: Option<usize>,
    /// Whether replacements still apply below this node.
    replaceable: bool,
}

impl Snapshot {
    /// Returns this snapshot with the subtrees at `replacements` replaced.
    ///
    /// Each path is below the root of `self`; the empty path denotes the root.
    /// `Some(snapshot)` replaces the node's subtree with the replacement's
    /// tree, `None` removes the subtree. Paths that do not resolve are
    /// ignored; when paths nest, the outermost one wins (the first after
    /// sorting by path), and removing the root is ignored because a snapshot
    /// always has a root.
    ///
    /// Header data (`root_path`, `reference_time`, capabilities, elapsed time
    /// and warnings) comes from `self`; filesystems are merged by token. The
    /// result is validated by [`SnapshotBuilder`] and therefore satisfies every
    /// snapshot invariant. The method is infallible per ADR-0005 §9: a
    /// violation would mean a bug in the inputs, so the unchanged snapshot is
    /// returned instead of panicking.
    #[must_use]
    pub fn with_subtrees_replaced(&self, replacements: Vec<(NodePath, Option<Self>)>) -> Self {
        self.try_with_subtrees_replaced(replacements)
            .unwrap_or_else(|_| self.clone())
    }

    fn try_with_subtrees_replaced(
        &self,
        replacements: Vec<(NodePath, Option<Self>)>,
    ) -> Result<Self, crate::snapshot::SnapshotError> {
        let replacements = self.resolve_replacements(replacements);
        if replacements.is_empty() {
            return Ok(self.clone());
        }

        // Replacement snapshots are owned here for the whole rebuild; the
        // sources only borrow them while the temporary tree is built.
        let mut owned_replacements: Vec<Self> = Vec::new();
        // Target node -> source index of its replacement; absent entries are
        // untouched, present `None`-like entries were removals and are kept in
        // `removed` below.
        let mut replaced: HashMap<NodeId, usize> = HashMap::new();
        let mut removed: HashSet<NodeId> = HashSet::new();
        for (target, replacement) in replacements {
            match replacement {
                Some(snapshot) => {
                    replaced.insert(target, owned_replacements.len() + 1);
                    owned_replacements.push(snapshot);
                }
                None => {
                    removed.insert(target);
                }
            }
        }
        let mut sources = vec![Source::new(self)];
        sources.extend(owned_replacements.iter().map(Source::new));

        let mut nodes: Vec<Part> = Vec::new();
        let root_replacement = replaced.get(&NodeId::ROOT).copied();
        let start = root_replacement.map_or_else(
            || Visit {
                source: 0,
                id: NodeId::ROOT,
                parent: None,
                replaceable: true,
            },
            |source| Visit {
                source,
                id: NodeId::ROOT,
                parent: None,
                replaceable: false,
            },
        );
        let mut stack = vec![start];
        while let Some(visit) = stack.pop() {
            let source = &sources[visit.source];
            let Some(record) = source.snapshot.node(visit.id) else {
                continue;
            };
            let index = nodes.len();
            nodes.push(part(source, visit.id, record, visit.parent));
            if let Some(parent) = visit.parent
                && let Some(parent) = nodes.get_mut(parent)
            {
                parent.children.push(index);
            }
            let replaceable = visit.replaceable;
            let mut children: Vec<NodeId> = source.snapshot.children(visit.id).collect();
            while let Some(child) = children.pop() {
                if replaceable {
                    if removed.contains(&child) {
                        continue;
                    }
                    if let Some(&source) = replaced.get(&child) {
                        stack.push(Visit {
                            source,
                            id: NodeId::ROOT,
                            parent: Some(index),
                            replaceable: false,
                        });
                        continue;
                    }
                }
                stack.push(Visit {
                    source: visit.source,
                    id: child,
                    parent: Some(index),
                    replaceable,
                });
            }
        }

        choose_hardlinks(&mut nodes, &sources);
        aggregate(&mut nodes);
        sort_children(&mut nodes);
        let order = preorder(&nodes);
        subtree_lengths(&mut nodes, &order);
        rebuild_dir_age(&mut nodes, &order, self.reference_time);

        emit(self, &nodes, &order, &sources)
    }

    /// Resolves paths, drops unknown and nested replacements, and returns the
    /// targets in path order.
    fn resolve_replacements(
        &self,
        replacements: Vec<(NodePath, Option<Self>)>,
    ) -> Vec<(NodeId, Option<Self>)> {
        let mut resolved: Vec<(NodePath, NodeId, Option<Self>)> = replacements
            .into_iter()
            .filter_map(|(path, replacement)| {
                let id = self.resolve(&path)?;
                if path.is_empty() && replacement.is_none() {
                    // A snapshot always has a root; removing it is meaningless.
                    return None;
                }
                Some((path, id, replacement))
            })
            .collect();
        resolved.sort_by(|a, b| a.0.cmp(&b.0));
        let mut accepted: Vec<(NodeId, Option<Self>)> = Vec::new();
        let mut targets: Vec<NodeId> = Vec::new();
        for (_, id, replacement) in resolved {
            if targets
                .iter()
                .any(|&ancestor| self.is_ancestor(ancestor, id))
            {
                continue;
            }
            targets.push(id);
            accepted.push((id, replacement));
        }
        accepted
    }
}

/// Builds one temporary node from `record`.
fn part(
    source: &Source<'_>,
    id: NodeId,
    record: &crate::snapshot::NodeRec,
    parent: Option<usize>,
) -> Part {
    let snapshot = source.snapshot;
    let mut child_files = 0_u32;
    let mut child_dirs = 0_u32;
    let mut child_inodes = 0_u32;
    for child in snapshot.children(id) {
        if let Some(child) = snapshot.node(child) {
            child_files = child_files.saturating_add(child.files());
            child_dirs = child_dirs.saturating_add(child.dirs());
            child_inodes = child_inodes.saturating_add(child.inodes());
        }
    }
    let child_incomplete = snapshot
        .children(id)
        .filter_map(|child| snapshot.node(child))
        .any(|child| child.flags().contains(NodeFlags::INCOMPLETE));
    let has_non_broken_error = snapshot
        .errors()
        .get(id)
        .is_some_and(|error| error.kind != EntryErrorKind::BrokenSymlink);
    let external_links = record.flags().contains(NodeFlags::EXTERNAL_LINKS);
    let own_incomplete = record.flags().contains(NodeFlags::INCOMPLETE)
        && (has_non_broken_error || !child_incomplete);
    let base_flags = record
        .flags()
        .without(NodeFlags::HARDLINK_SECONDARY)
        .without(NodeFlags::EXTERNAL_LINKS)
        .without(NodeFlags::INCOMPLETE)
        .without(NodeFlags::ALLOC_UNKNOWN);

    Part {
        name: snapshot.name(id).map_or_else(OsString::new, OsString::from),
        parent,
        kind: record.kind(),
        base_flags,
        error_kind: record.error(),
        mtime: record.mtime(),
        own_alloc: snapshot.own_alloc(id),
        own_apparent: snapshot.own_apparent(id).unwrap_or(0),
        own_files: record.files().saturating_sub(child_files),
        own_dirs: record.dirs().saturating_sub(child_dirs),
        own_inodes: record.inodes().saturating_sub(child_inodes),
        own_incomplete,
        symlink: snapshot.symlinks().get(id).cloned(),
        error: snapshot.errors().get(id).cloned(),
        file_id: snapshot.file_ids().get(id).copied(),
        external_links,
        fs: source.raw_fs.get(id.index()).copied().flatten(),
        children: Vec::new(),
        alloc_total: 0,
        apparent_total: 0,
        files: 0,
        dirs: 0,
        inodes: 0,
        flags: base_flags,
        subtree_len: 1,
        secondary: false,
        canonical: None,
        dir_age: None,
    }
}

/// Reconstructs the raw filesystem token of every node.
///
/// ADR-0005 §6 stores a row only where a node's filesystem differs from its
/// parent's *raw* token, and a node whose metadata was unavailable has no
/// token at all. Walking preorder, a row gives the token and no row inherits
/// the parent's raw token; this reproduces what `finalize` emitted.
fn raw_filesystems(snapshot: &Snapshot) -> Vec<Option<FsToken>> {
    let mut raw = vec![None; snapshot.len()];
    for (id, _) in snapshot.nodes() {
        let row = snapshot
            .filesystems()
            .get(id)
            .and_then(|index| usize::try_from(*index).ok())
            .and_then(|index| snapshot.fs().get(index))
            .map(|info| info.token);
        raw[id.index()] =
            row.or_else(|| snapshot.parent(id).and_then(|parent| raw[parent.index()]));
    }
    raw
}

/// Adequate own inodes of a canonical source name (METR-012).
fn source_own_inodes(source: &Source<'_>, id: NodeId) -> u32 {
    let Some(record) = source.snapshot.node(id) else {
        return 0;
    };
    let children: u32 = source
        .snapshot
        .children(id)
        .filter_map(|child| source.snapshot.node(child))
        .fold(0, |sum, child| sum.saturating_add(child.inodes()));
    record.inodes().saturating_sub(children)
}

/// Re-runs the canonical choice over every hard-linked group (METR-011), and
/// re-applies the group's external-links flag.
fn choose_hardlinks(nodes: &mut [Part], sources: &[Source<'_>]) {
    let mut samples: HashMap<FileId, LinkSample> = HashMap::new();
    // Prefer freshly rescanned subtrees; fall back to this snapshot, which
    // still holds the old canonical name even when that name was deleted.
    for source in sources.iter().skip(1) {
        collect_samples(source, &mut samples);
    }
    collect_samples(&sources[0], &mut samples);

    let mut self_external: HashMap<FileId, bool> = HashMap::new();
    let mut self_counts: HashMap<FileId, usize> = HashMap::new();
    for (id, node) in sources[0].snapshot.nodes() {
        if node.kind() == NodeKind::Dir {
            continue;
        }
        let Some(file_id) = sources[0].snapshot.file_ids().get(id) else {
            continue;
        };
        *self_counts.entry(*file_id).or_insert(0) += 1;
        let external = node.flags().contains(NodeFlags::EXTERNAL_LINKS);
        let entry = self_external.entry(*file_id).or_insert(false);
        *entry |= external;
    }

    // Names of each file identity per source. A rescan's external flag is
    // decidable only when that source found every name of the rebuilt group:
    // otherwise the other names may live in an untouched subtree and the
    // inode may not be external after all (METR-012).
    let source_counts: Vec<HashMap<FileId, usize>> = sources
        .iter()
        .map(|source| {
            let mut counts: HashMap<FileId, usize> = HashMap::new();
            for (id, node) in source.snapshot.nodes() {
                if node.kind() == NodeKind::Dir {
                    continue;
                }
                if let Some(file_id) = source.snapshot.file_ids().get(id) {
                    *counts.entry(*file_id).or_insert(0) += 1;
                }
            }
            counts
        })
        .collect();

    let mut groups: HashMap<FileId, Vec<usize>> = HashMap::new();
    for (index, node) in nodes.iter().enumerate() {
        if node.kind == NodeKind::Dir {
            continue;
        }
        if let Some(file_id) = node.file_id {
            groups.entry(file_id).or_default().push(index);
        }
    }

    for (file_id, mut group) in groups {
        group.sort_by_key(|&index| path_key(nodes, index));
        let Some(&canonical) = group.first() else {
            continue;
        };
        let sample = samples.get(&file_id).copied();
        let replacement_external = group.iter().any(|&index| nodes[index].external_links)
            && source_counts
                .iter()
                .enumerate()
                .skip(1)
                .any(|(_source, counts)| counts.get(&file_id).copied() == Some(group.len()));
        let self_group = self_counts.get(&file_id).copied();
        // A group that was not external in `self` and whose only remaining
        // name came from a subtree that was not rescanned has lost its other
        // names: the inode now has one link, so a full rescan would see a
        // plain file (it still stores the file identity of such a file).
        let single_plain = group.len() == 1
            && self_group.is_some_and(|count| count > 1)
            && !self_external.get(&file_id).copied().unwrap_or(false)
            && !replacement_external;
        let external = if single_plain {
            false
        } else {
            // A rescan that found every name of the group decides whether the
            // inode is external, regardless of how many names the group has.
            // Old evidence still keeps the flag for untouched members.
            self_external.get(&file_id).copied().unwrap_or(false) || replacement_external
        };
        for &index in &group {
            let is_canonical = index == canonical;
            if let Some(node) = nodes.get_mut(index) {
                if is_canonical {
                    node.secondary = false;
                    node.flags = node.flags.without(NodeFlags::HARDLINK_SECONDARY);
                    if let Some(sample) = sample {
                        node.own_apparent = sample.apparent;
                        node.own_alloc = sample.alloc;
                        node.own_inodes = sample.inodes;
                    }
                } else {
                    node.secondary = true;
                    node.flags.insert(NodeFlags::HARDLINK_SECONDARY);
                    node.own_apparent = 0;
                    node.own_alloc = Some(0);
                    node.own_inodes = 0;
                    node.own_incomplete = false;
                    node.canonical = Some(canonical);
                }
                if single_plain {
                    node.canonical = None;
                    node.secondary = false;
                    node.flags = node.flags.without(NodeFlags::HARDLINK_SECONDARY);
                }
                if external {
                    node.base_flags.insert(NodeFlags::EXTERNAL_LINKS);
                    node.flags.insert(NodeFlags::EXTERNAL_LINKS);
                }
            }
        }
    }
}

fn collect_samples(source: &Source<'_>, samples: &mut HashMap<FileId, LinkSample>) {
    for (id, record) in source.snapshot.nodes() {
        if record.kind() == NodeKind::Dir || record.flags().contains(NodeFlags::HARDLINK_SECONDARY)
        {
            continue;
        }
        let Some(file_id) = source.snapshot.file_ids().get(id) else {
            continue;
        };
        let inodes = source_own_inodes(source, id);
        if inodes == 0 {
            continue;
        }
        samples.entry(*file_id).or_insert_with(|| LinkSample {
            apparent: source.snapshot.own_apparent(id).unwrap_or(0),
            alloc: source.snapshot.own_alloc(id),
            inodes,
        });
    }
}

/// Raw-byte path of a temporary node, used for the canonical choice.
fn path_key(nodes: &[Part], mut index: usize) -> Vec<Vec<u8>> {
    let mut parts = Vec::new();
    while let Some(node) = nodes.get(index) {
        parts.push(node.name.as_os_str().as_encoded_bytes().to_vec());
        match node.parent {
            Some(parent) => index = parent,
            None => break,
        }
    }
    parts.reverse();
    parts
}

/// Aggregates totals, counts and propagating flags bottom-up.
fn aggregate(nodes: &mut [Part]) {
    for index in (0..nodes.len()).rev() {
        let (parent, counted) = {
            let node = &nodes[index];
            (
                node.parent,
                !node.base_flags.intersects(NodeFlags::NOT_COUNTED),
            )
        };
        if let Some(node) = nodes.get_mut(index) {
            if counted {
                node.files = node.files.saturating_add(node.own_files);
                node.dirs = node.dirs.saturating_add(node.own_dirs);
                node.inodes = node.inodes.saturating_add(node.own_inodes);
                node.apparent_total = node.apparent_total.saturating_add(node.own_apparent);
                match node.own_alloc {
                    Some(alloc) => node.alloc_total = node.alloc_total.saturating_add(alloc),
                    None => node.flags.insert(NodeFlags::ALLOC_UNKNOWN),
                }
            }
            if node.own_incomplete {
                node.flags.insert(NodeFlags::INCOMPLETE);
            }
        }
        let Some(parent) = parent else { continue };
        let data = {
            let node = &nodes[index];
            (
                node.alloc_total,
                node.apparent_total,
                node.files,
                node.dirs,
                node.inodes,
                node.flags.masked(NodeFlags::PROPAGATING),
            )
        };
        if let Some(parent_node) = nodes.get_mut(parent) {
            parent_node.alloc_total = parent_node.alloc_total.saturating_add(data.0);
            parent_node.apparent_total = parent_node.apparent_total.saturating_add(data.1);
            parent_node.files = parent_node.files.saturating_add(data.2);
            parent_node.dirs = parent_node.dirs.saturating_add(data.3);
            parent_node.inodes = parent_node.inodes.saturating_add(data.4);
            parent_node.flags.insert(data.5);
        }
    }
}

/// Sorts every sibling list by allocated total descending, then name bytes
/// ascending (ADR-0005 §5).
fn sort_children(nodes: &mut [Part]) {
    for index in 0..nodes.len() {
        let mut children = std::mem::take(&mut nodes[index].children);
        children.sort_by(|&a, &b| {
            nodes[b]
                .alloc_total
                .cmp(&nodes[a].alloc_total)
                .then_with(|| {
                    nodes[a]
                        .name
                        .as_os_str()
                        .as_encoded_bytes()
                        .cmp(nodes[b].name.as_os_str().as_encoded_bytes())
                })
        });
        nodes[index].children = children;
    }
}

/// Final preorder of temporary node indices.
fn preorder(nodes: &[Part]) -> Vec<usize> {
    let mut order = Vec::with_capacity(nodes.len());
    let mut stack = vec![0];
    while let Some(index) = stack.pop() {
        order.push(index);
        if let Some(node) = nodes.get(index) {
            for &child in node.children.iter().rev() {
                stack.push(child);
            }
        }
    }
    order
}

/// Fills `subtree_len` from the final preorder.
fn subtree_lengths(nodes: &mut [Part], order: &[usize]) {
    for node in nodes.iter_mut() {
        node.subtree_len = 1;
    }
    for &index in order.iter().rev() {
        if let Some(parent) = nodes[index].parent {
            let length = nodes[index].subtree_len;
            if let Some(parent) = nodes.get_mut(parent) {
                parent.subtree_len = parent.subtree_len.saturating_add(length);
            }
        }
    }
}

/// Rebuilds every directory histogram against `reference_time` (ADR-0007).
fn rebuild_dir_age(nodes: &mut [Part], order: &[usize], reference_time: SystemTime) {
    let mut accumulated: Vec<Option<AgeHist>> = (0..nodes.len()).map(|_| None).collect();
    for &index in order.iter().rev() {
        if nodes[index].kind == NodeKind::Dir {
            let hist = accumulated[index].take().unwrap_or_default();
            nodes[index].dir_age = Some(hist.clone());
            if let Some(parent) = nodes[index].parent
                && let Some(parent) = accumulated.get_mut(parent)
            {
                parent.get_or_insert_with(AgeHist::new).merge(&hist);
            }
        } else if !nodes[index].secondary
            && !nodes[index].base_flags.intersects(NodeFlags::NOT_COUNTED)
            && nodes[index].own_inodes > 0
            && let Some(parent) = nodes[index].parent
            && let Some(parent) = accumulated.get_mut(parent)
        {
            parent.get_or_insert_with(AgeHist::new).add_entry(
                nodes[index].own_alloc,
                nodes[index].mtime,
                reference_time,
            );
        }
    }
}

/// Emits the final preorder through the builder.
fn emit(
    original: &Snapshot,
    nodes: &[Part],
    order: &[usize],
    sources: &[Source<'_>],
) -> Result<Snapshot, crate::snapshot::SnapshotError> {
    let name_bytes: usize = nodes
        .iter()
        .map(|node| node.name.as_os_str().as_encoded_bytes().len())
        .sum();
    let mut builder = SnapshotBuilder::new(
        original.root_path().to_path_buf(),
        original.reference_time(),
        original.capabilities(),
    );
    builder.reserve(nodes.len(), name_bytes);
    builder.set_elapsed(original.summary().elapsed);
    builder.set_warnings(original.warnings().to_vec());

    let mut fs_infos: HashMap<FsToken, FsInfo> = HashMap::new();
    for source in sources {
        for info in source.snapshot.fs() {
            fs_infos.entry(info.token).or_insert_with(|| info.clone());
        }
    }
    let mut fs_list: Vec<FsInfo> = Vec::new();
    let mut fs_index: HashMap<FsToken, u32> = HashMap::new();

    let mut out_ids = vec![NodeId::ROOT; nodes.len()];
    let mut symlinks: Vec<(NodeId, Result<PathBuf, EntryError>)> = Vec::new();
    let mut errors: Vec<(NodeId, EntryError)> = Vec::new();
    let mut file_ids: Vec<(NodeId, FileId)> = Vec::new();
    let mut filesystems: Vec<(NodeId, u32)> = Vec::new();
    let mut age_rows: Vec<(NodeId, AgeHist)> = Vec::new();
    let mut secondaries: Vec<(usize, usize)> = Vec::new();

    for &index in order {
        let node = &nodes[index];
        let parent = node.parent.map(|parent| out_ids[parent]);
        let id = builder.push_node(
            &node.name,
            NodeSpec {
                parent,
                subtree_len: node.subtree_len,
                kind: node.kind,
                flags: node.flags,
                error: node.error_kind,
                mtime: node.mtime,
                alloc_total: node.alloc_total,
                apparent_total: node.apparent_total,
                files: node.files,
                dirs: node.dirs,
                inodes: node.inodes,
            },
        )?;
        out_ids[index] = id;

        if let Some(target) = &node.symlink {
            symlinks.push((id, target.clone()));
        }
        if let Some(error) = &node.error {
            errors.push((id, error.clone()));
        }
        if let Some(file_id) = node.file_id {
            file_ids.push((id, file_id));
        }
        if let Some(age) = &node.dir_age {
            age_rows.push((id, age.clone()));
        }
        if let Some(canonical) = node.canonical {
            secondaries.push((index, canonical));
        }

        let parent_fs = node.parent.and_then(|parent| nodes[parent].fs);
        if node.fs != parent_fs
            && let Some(token) = node.fs
            && let Some(info) = fs_infos.get(&token)
        {
            let index = *fs_index.entry(token).or_insert_with(|| {
                let index = u32::try_from(fs_list.len()).unwrap_or(u32::MAX);
                fs_list.push(info.clone());
                index
            });
            filesystems.push((id, index));
        }
    }

    let mut hardlinks: Vec<(NodeId, NodeId)> = secondaries
        .into_iter()
        .filter_map(|(secondary, canonical)| {
            Some((*out_ids.get(secondary)?, *out_ids.get(canonical)?))
        })
        .collect();

    symlinks.sort_by_key(|(id, _)| *id);
    errors.sort_by_key(|(id, _)| *id);
    hardlinks.sort_by_key(|(id, _)| *id);
    file_ids.sort_by_key(|(id, _)| *id);
    filesystems.sort_by_key(|(id, _)| *id);
    age_rows.sort_by_key(|(id, _)| *id);

    builder.set_symlinks(SideTable::from_rows(symlinks));
    builder.set_errors(SideTable::from_rows(errors));
    builder.set_hardlinks(SideTable::from_rows(hardlinks));
    builder.set_file_ids(SideTable::from_rows(file_ids));
    builder.set_dir_age(SideTable::from_rows(age_rows));
    builder.set_filesystems(SideTable::from_rows(filesystems));
    builder.set_fs(fs_list);
    builder.build()
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::too_many_lines,
        clippy::many_single_char_names,
        reason = "test fixtures panic on failure by design and read as tree diagrams"
    )]

    use std::ffi::OsStr;
    use std::path::Path;
    use std::time::{Duration, UNIX_EPOCH};

    use crate::ports::Capabilities;

    use super::*;

    const REFERENCE_SECS: u64 = 1_800_000_000;
    const MTIME_SECS: u64 = 1_700_000_000;

    fn reference_time() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(REFERENCE_SECS)
    }

    fn mtime() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(MTIME_SECS)
    }

    fn path(components: &[&str]) -> NodePath {
        NodePath::from_components(components.iter().map(OsString::from))
    }

    fn tree_builder(root: &str) -> SnapshotBuilder {
        let mut builder = SnapshotBuilder::new(
            PathBuf::from(root),
            reference_time(),
            Capabilities {
                allocated_size: true,
                ..Capabilities::default()
            },
        );
        builder.set_fs(vec![FsInfo {
            token: FsToken::new(1),
            mount_point: PathBuf::from("/"),
            fs_type: OsString::from("ext4"),
        }]);
        builder
    }

    fn dir_spec(
        parent: Option<NodeId>,
        subtree_len: u32,
        files: u32,
        dirs: u32,
        inodes: u32,
        alloc_total: u64,
        apparent_total: u64,
    ) -> NodeSpec {
        NodeSpec {
            parent,
            subtree_len,
            alloc_total,
            apparent_total,
            files,
            dirs,
            inodes,
            ..NodeSpec::dir()
        }
    }

    fn file_spec(parent: NodeId, alloc_total: u64, apparent_total: u64) -> NodeSpec {
        NodeSpec {
            parent: Some(parent),
            mtime: Some(mtime()),
            alloc_total,
            apparent_total,
            ..NodeSpec::file()
        }
    }

    fn secondary_spec(parent: NodeId) -> NodeSpec {
        NodeSpec {
            parent: Some(parent),
            mtime: Some(mtime()),
            flags: NodeFlags::HARDLINK_SECONDARY,
            files: 1,
            inodes: 0,
            alloc_total: 0,
            apparent_total: 0,
            ..NodeSpec::file()
        }
    }

    fn hist(allocs: &[u64]) -> AgeHist {
        let mut hist = AgeHist::new();
        for &alloc in allocs {
            hist.add_entry(Some(alloc), Some(mtime()), reference_time());
        }
        hist
    }

    fn finish(
        mut builder: SnapshotBuilder,
        mut file_ids: Vec<(NodeId, FileId)>,
        mut ages: Vec<(NodeId, AgeHist)>,
        mut hardlinks: Vec<(NodeId, NodeId)>,
        mut symlinks: Vec<(NodeId, Result<PathBuf, EntryError>)>,
    ) -> Snapshot {
        builder.set_filesystems(SideTable::from_rows(vec![(NodeId::ROOT, 0)]));
        file_ids.sort_by_key(|(id, _)| *id);
        builder.set_file_ids(SideTable::from_rows(file_ids));
        ages.sort_by_key(|(id, _)| *id);
        builder.set_dir_age(SideTable::from_rows(ages));
        hardlinks.sort_by_key(|(id, _)| *id);
        builder.set_hardlinks(SideTable::from_rows(hardlinks));
        symlinks.sort_by_key(|(id, _)| *id);
        builder.set_symlinks(SideTable::from_rows(symlinks));
        builder.build().unwrap()
    }

    /// Old tree before cleanup; `gone/deep` is removed, `b/y` unchanged.
    fn old_tree() -> Snapshot {
        let mut b = tree_builder("/scan");
        let root = b
            .push_node(OsStr::new(""), dir_spec(None, 8, 4, 4, 4, 160, 320))
            .unwrap();
        let a = b
            .push_node(OsStr::new("a"), dir_spec(Some(root), 3, 2, 1, 2, 100, 200))
            .unwrap();
        let _x = b.push_node(OsStr::new("x"), file_spec(a, 60, 100)).unwrap();
        let _old = b
            .push_node(OsStr::new("old"), file_spec(a, 40, 100))
            .unwrap();
        let gone = b
            .push_node(OsStr::new("gone"), dir_spec(Some(root), 2, 1, 1, 1, 40, 80))
            .unwrap();
        let _deep = b
            .push_node(OsStr::new("deep"), file_spec(gone, 40, 80))
            .unwrap();
        let bdir = b
            .push_node(OsStr::new("b"), dir_spec(Some(root), 2, 1, 1, 1, 20, 40))
            .unwrap();
        let y = b
            .push_node(OsStr::new("y"), file_spec(bdir, 20, 40))
            .unwrap();
        finish(
            b,
            vec![
                (root, FileId::new(2, 0)),
                (a, FileId::new(2, 1)),
                (gone, FileId::new(2, 3)),
                (bdir, FileId::new(2, 2)),
            ],
            vec![
                (root, hist(&[60, 40, 40, 20])),
                (a, hist(&[60, 40])),
                (gone, hist(&[40])),
                (bdir, hist(&[20])),
            ],
            Vec::new(),
            vec![(y, Ok(PathBuf::from("somewhere")))],
        )
    }

    /// Rescan of `/scan/a` after `old` was deleted and `added` was created.
    fn rescan_a() -> Snapshot {
        let mut b = tree_builder("/scan/a");
        let a = b
            .push_node(OsStr::new("a"), dir_spec(None, 3, 2, 1, 2, 130, 240))
            .unwrap();
        let _x = b.push_node(OsStr::new("x"), file_spec(a, 60, 100)).unwrap();
        let _added = b
            .push_node(OsStr::new("added"), file_spec(a, 70, 140))
            .unwrap();
        finish(
            b,
            vec![(a, FileId::new(2, 1))],
            vec![(a, hist(&[60, 70]))],
            Vec::new(),
            Vec::new(),
        )
    }

    /// Rescan of `/scan/b` after `new-file` was created.
    fn rescan_b() -> Snapshot {
        let mut b = tree_builder("/scan/b");
        let bdir = b
            .push_node(OsStr::new("b"), dir_spec(None, 3, 2, 1, 2, 50, 100))
            .unwrap();
        let y = b
            .push_node(OsStr::new("y"), file_spec(bdir, 20, 40))
            .unwrap();
        let _new = b
            .push_node(OsStr::new("new-file"), file_spec(bdir, 30, 60))
            .unwrap();
        finish(
            b,
            vec![(bdir, FileId::new(2, 2))],
            vec![(bdir, hist(&[20, 30]))],
            Vec::new(),
            vec![(y, Ok(PathBuf::from("somewhere")))],
        )
    }

    /// Expected full rescan after the cleanup.
    fn added_tree() -> Snapshot {
        let mut b = tree_builder("/scan");
        let root = b
            .push_node(OsStr::new(""), dir_spec(None, 7, 4, 3, 4, 180, 340))
            .unwrap();
        let a = b
            .push_node(OsStr::new("a"), dir_spec(Some(root), 3, 2, 1, 2, 130, 240))
            .unwrap();
        let _added = b
            .push_node(OsStr::new("added"), file_spec(a, 70, 140))
            .unwrap();
        let _x = b.push_node(OsStr::new("x"), file_spec(a, 60, 100)).unwrap();
        let bdir = b
            .push_node(OsStr::new("b"), dir_spec(Some(root), 3, 2, 1, 2, 50, 100))
            .unwrap();
        let _new = b
            .push_node(OsStr::new("new-file"), file_spec(bdir, 30, 60))
            .unwrap();
        let y = b
            .push_node(OsStr::new("y"), file_spec(bdir, 20, 40))
            .unwrap();
        finish(
            b,
            vec![
                (root, FileId::new(2, 0)),
                (a, FileId::new(2, 1)),
                (bdir, FileId::new(2, 2)),
            ],
            vec![
                (root, hist(&[70, 60, 30, 20])),
                (a, hist(&[70, 60])),
                (bdir, hist(&[30, 20])),
            ],
            Vec::new(),
            vec![(y, Ok(PathBuf::from("somewhere")))],
        )
    }

    // covers: CLEAN-050, METR-011, METR-012
    #[test]
    fn replacement_equals_a_full_rescan_after_deleting_and_adding_entries() {
        let old = old_tree();
        let result = old.with_subtrees_replaced(vec![
            (path(&["a"]), Some(rescan_a())),
            (path(&["b"]), Some(rescan_b())),
            (path(&["gone"]), None),
        ]);
        let expected = added_tree();
        assert!(result.same_content_as(&expected));
        assert_eq!(result.summary(), expected.summary());
        assert!(result.resolve(&path(&["gone"])).is_none());
        assert_eq!(result.file_id(result.root()), Some(FileId::new(2, 0)));
    }

    // covers: CLEAN-050
    #[test]
    fn replacing_the_root_replaces_the_whole_tree() {
        let old = old_tree();
        let expected = added_tree();
        let result = old.with_subtrees_replaced(vec![(NodePath::new(), Some(expected.clone()))]);
        assert!(result.same_content_as(&expected));
        assert_eq!(result.root_path(), Path::new("/scan"));
    }

    // covers: CLEAN-050
    #[test]
    fn removing_the_root_is_ignored() {
        let old = old_tree();
        let result = old.with_subtrees_replaced(vec![(NodePath::new(), None)]);
        assert!(result.same_content_as(&old));
    }

    // covers: CLEAN-050
    #[test]
    fn unknown_and_nested_replacements_are_ignored() {
        let old = old_tree();
        let result = old.with_subtrees_replaced(vec![
            (path(&["missing"]), Some(added_tree())),
            (path(&["a"]), Some(rescan_a())),
            (path(&["a", "x"]), None),
        ]);
        let outer = old.with_subtrees_replaced(vec![(path(&["a"]), Some(rescan_a()))]);
        assert!(result.same_content_as(&outer));
    }

    /// Old tree with two hard-link groups, both canonical names inside `/a`:
    /// `a/link` ↔ `b/link` and `a/link2` ↔ `a/bee2` ↔ `b/cee2`.
    fn hardlink_old() -> Snapshot {
        let mut b = tree_builder("/scan");
        let root = b
            .push_node(OsStr::new(""), dir_spec(None, 8, 5, 3, 2, 100, 200))
            .unwrap();
        let a = b
            .push_node(OsStr::new("a"), dir_spec(Some(root), 4, 3, 1, 2, 100, 200))
            .unwrap();
        let link = b
            .push_node(OsStr::new("link"), file_spec(a, 60, 120))
            .unwrap();
        let link2 = b
            .push_node(OsStr::new("link2"), file_spec(a, 40, 80))
            .unwrap();
        let bee2 = b.push_node(OsStr::new("bee2"), secondary_spec(a)).unwrap();
        let bdir = b
            .push_node(OsStr::new("b"), dir_spec(Some(root), 3, 2, 1, 0, 0, 0))
            .unwrap();
        let cee2 = b
            .push_node(OsStr::new("cee2"), secondary_spec(bdir))
            .unwrap();
        let blink = b
            .push_node(OsStr::new("link"), secondary_spec(bdir))
            .unwrap();
        finish(
            b,
            vec![
                (root, FileId::new(2, 0)),
                (a, FileId::new(2, 1)),
                (bdir, FileId::new(2, 2)),
                (link, FileId::new(1, 42)),
                (link2, FileId::new(1, 43)),
                (bee2, FileId::new(1, 43)),
                (cee2, FileId::new(1, 43)),
                (blink, FileId::new(1, 42)),
            ],
            vec![
                (root, hist(&[60, 40])),
                (a, hist(&[60, 40])),
                (bdir, AgeHist::new()),
            ],
            vec![(bee2, link2), (cee2, link2), (blink, link)],
            Vec::new(),
        )
    }

    /// Rescan of `/a` after both canonical names were deleted; `bee2` is the
    /// only name the subtree still sees.
    fn hardlink_rescan_a() -> Snapshot {
        let mut b = tree_builder("/scan/a");
        let a = b
            .push_node(OsStr::new("a"), dir_spec(None, 2, 1, 1, 1, 40, 80))
            .unwrap();
        let bee2 = b
            .push_node(
                OsStr::new("bee2"),
                NodeSpec {
                    parent: Some(a),
                    mtime: Some(mtime()),
                    flags: NodeFlags::EXTERNAL_LINKS,
                    alloc_total: 40,
                    apparent_total: 80,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        finish(
            b,
            vec![(a, FileId::new(2, 1)), (bee2, FileId::new(1, 43))],
            vec![(a, hist(&[40]))],
            Vec::new(),
            Vec::new(),
        )
    }

    /// Expected full rescan: `b/link` is a plain one-link file again (it keeps
    /// its file identity), and `a/bee2` is the canonical name of the second
    /// group.
    fn hardlink_expected() -> Snapshot {
        let mut b = tree_builder("/scan");
        let root = b
            .push_node(OsStr::new(""), dir_spec(None, 6, 3, 3, 2, 100, 200))
            .unwrap();
        let bdir = b
            .push_node(OsStr::new("b"), dir_spec(Some(root), 3, 2, 1, 1, 60, 120))
            .unwrap();
        let blink = b
            .push_node(OsStr::new("link"), file_spec(bdir, 60, 120))
            .unwrap();
        let cee2 = b
            .push_node(OsStr::new("cee2"), secondary_spec(bdir))
            .unwrap();
        let a = b
            .push_node(OsStr::new("a"), dir_spec(Some(root), 2, 1, 1, 1, 40, 80))
            .unwrap();
        let bee2 = b
            .push_node(OsStr::new("bee2"), file_spec(a, 40, 80))
            .unwrap();
        let _ = blink;
        finish(
            b,
            vec![
                (root, FileId::new(2, 0)),
                (bdir, FileId::new(2, 2)),
                (a, FileId::new(2, 1)),
                (blink, FileId::new(1, 42)),
                (bee2, FileId::new(1, 43)),
                (cee2, FileId::new(1, 43)),
            ],
            vec![
                (root, hist(&[60, 40])),
                (bdir, hist(&[60])),
                (a, hist(&[40])),
            ],
            vec![(cee2, bee2)],
            Vec::new(),
        )
    }

    // covers: CLEAN-050, METR-011, METR-012
    #[test]
    fn deleting_a_canonical_hard_link_promotes_the_smallest_remaining_name() {
        let old = hardlink_old();
        let result = old.with_subtrees_replaced(vec![(path(&["a"]), Some(hardlink_rescan_a()))]);
        let expected = hardlink_expected();
        assert!(result.same_content_as(&expected));

        let link = result.resolve(&path(&["b", "link"])).unwrap();
        assert!(result.hardlink_canonical(link).is_none());
        assert!(
            !result
                .node(link)
                .unwrap()
                .flags()
                .contains(NodeFlags::HARDLINK_SECONDARY)
        );
        assert_eq!(result.node(link).unwrap().alloc_total(), 60);
        assert_eq!(
            result.file_id(link),
            Some(FileId::new(1, 42)),
            "a plain file keeps its identity, as after a full scan"
        );

        let bee2 = result.resolve(&path(&["a", "bee2"])).unwrap();
        let cee2 = result.resolve(&path(&["b", "cee2"])).unwrap();
        assert!(result.hardlink_canonical(bee2).is_none());
        assert_eq!(result.hardlink_canonical(cee2), Some(bee2));
        assert_eq!(result.node(bee2).unwrap().alloc_total(), 40);
        assert_eq!(result.node(cee2).unwrap().alloc_total(), 0);
        assert!(
            !result
                .node(bee2)
                .unwrap()
                .flags()
                .contains(NodeFlags::EXTERNAL_LINKS)
        );
    }

    /// Old tree where `/a/x` is a single name of its inode, initially with no
    /// link outside the scan root.
    fn external_old() -> Snapshot {
        let mut b = tree_builder("/scan");
        let root = b
            .push_node(OsStr::new(""), dir_spec(None, 5, 2, 3, 2, 30, 30))
            .unwrap();
        let bdir = b
            .push_node(OsStr::new("b"), dir_spec(Some(root), 2, 1, 1, 1, 20, 20))
            .unwrap();
        let y = b
            .push_node(OsStr::new("y"), file_spec(bdir, 20, 20))
            .unwrap();
        let a = b
            .push_node(OsStr::new("a"), dir_spec(Some(root), 2, 1, 1, 1, 10, 10))
            .unwrap();
        let x = b.push_node(OsStr::new("x"), file_spec(a, 10, 10)).unwrap();
        finish(
            b,
            vec![
                (root, FileId::new(2, 0)),
                (a, FileId::new(2, 1)),
                (bdir, FileId::new(2, 2)),
                (x, FileId::new(1, 7)),
                (y, FileId::new(1, 8)),
            ],
            vec![
                (root, hist(&[10, 20])),
                (a, hist(&[10])),
                (bdir, hist(&[20])),
            ],
            Vec::new(),
            Vec::new(),
        )
    }

    /// Rescan of `/a` after a new hard link to `x` appeared outside the scan
    /// root; only this subtree can report the external link.
    fn external_rescan_a() -> Snapshot {
        let mut b = tree_builder("/scan/a");
        let a = b
            .push_node(OsStr::new("a"), dir_spec(None, 2, 1, 1, 1, 10, 10))
            .unwrap();
        let x = b
            .push_node(
                OsStr::new("x"),
                NodeSpec {
                    parent: Some(a),
                    mtime: Some(mtime()),
                    flags: NodeFlags::EXTERNAL_LINKS,
                    alloc_total: 10,
                    apparent_total: 10,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        finish(
            b,
            vec![(a, FileId::new(2, 1)), (x, FileId::new(1, 7))],
            vec![(a, hist(&[10]))],
            Vec::new(),
            Vec::new(),
        )
    }

    /// Expected full rescan: `x` now has an external link and `y` is
    /// unchanged.
    fn external_expected() -> Snapshot {
        let mut b = tree_builder("/scan");
        let root = b
            .push_node(OsStr::new(""), dir_spec(None, 5, 2, 3, 2, 30, 30))
            .unwrap();
        let bdir = b
            .push_node(OsStr::new("b"), dir_spec(Some(root), 2, 1, 1, 1, 20, 20))
            .unwrap();
        let y = b
            .push_node(OsStr::new("y"), file_spec(bdir, 20, 20))
            .unwrap();
        let a = b
            .push_node(OsStr::new("a"), dir_spec(Some(root), 2, 1, 1, 1, 10, 10))
            .unwrap();
        let x = b
            .push_node(
                OsStr::new("x"),
                NodeSpec {
                    parent: Some(a),
                    mtime: Some(mtime()),
                    flags: NodeFlags::EXTERNAL_LINKS,
                    alloc_total: 10,
                    apparent_total: 10,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        finish(
            b,
            vec![
                (root, FileId::new(2, 0)),
                (a, FileId::new(2, 1)),
                (bdir, FileId::new(2, 2)),
                (x, FileId::new(1, 7)),
                (y, FileId::new(1, 8)),
            ],
            vec![
                (root, hist(&[10, 20])),
                (a, hist(&[10])),
                (bdir, hist(&[20])),
            ],
            Vec::new(),
            Vec::new(),
        )
    }

    // covers: METR-011, METR-012, CLEAN-050
    #[test]
    fn external_links_known_only_from_the_rescan_survive_replacement() {
        let old = external_old();
        let result = old.with_subtrees_replaced(vec![(path(&["a"]), Some(external_rescan_a()))]);
        let expected = external_expected();
        assert!(result.same_content_as(&expected));

        let x = result.resolve(&path(&["a", "x"])).unwrap();
        assert!(
            result
                .node(x)
                .unwrap()
                .flags()
                .contains(NodeFlags::EXTERNAL_LINKS)
        );
        let y = result.resolve(&path(&["b", "y"])).unwrap();
        assert!(
            !result
                .node(y)
                .unwrap()
                .flags()
                .contains(NodeFlags::EXTERNAL_LINKS)
        );
    }

    /// Old tree where `/a/x` is the only name of its inode and has no link
    /// outside the scan root.
    fn external_multi_old() -> Snapshot {
        let mut b = tree_builder("/scan");
        let root = b
            .push_node(OsStr::new(""), dir_spec(None, 3, 1, 2, 1, 10, 10))
            .unwrap();
        let a = b
            .push_node(OsStr::new("a"), dir_spec(Some(root), 2, 1, 1, 1, 10, 10))
            .unwrap();
        let x = b.push_node(OsStr::new("x"), file_spec(a, 10, 10)).unwrap();
        finish(
            b,
            vec![
                (root, FileId::new(2, 0)),
                (a, FileId::new(2, 1)),
                (x, FileId::new(1, 7)),
            ],
            vec![(root, hist(&[10])), (a, hist(&[10]))],
            Vec::new(),
            Vec::new(),
        )
    }

    /// Rescan of `/a` after `/a/x2` was added and a new link to the inode
    /// appeared outside the scan root; both names now report `EXTERNAL_LINKS`.
    fn external_multi_rescan_a() -> Snapshot {
        let mut b = tree_builder("/scan/a");
        let a = b
            .push_node(OsStr::new("a"), dir_spec(None, 3, 2, 1, 1, 10, 10))
            .unwrap();
        let x = b
            .push_node(
                OsStr::new("x"),
                NodeSpec {
                    parent: Some(a),
                    mtime: Some(mtime()),
                    flags: NodeFlags::EXTERNAL_LINKS,
                    alloc_total: 10,
                    apparent_total: 10,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        let x2 = b
            .push_node(
                OsStr::new("x2"),
                NodeSpec {
                    flags: NodeFlags::EXTERNAL_LINKS | NodeFlags::HARDLINK_SECONDARY,
                    ..secondary_spec(a)
                },
            )
            .unwrap();
        finish(
            b,
            vec![
                (a, FileId::new(2, 1)),
                (x, FileId::new(1, 7)),
                (x2, FileId::new(1, 7)),
            ],
            vec![(a, hist(&[10]))],
            vec![(x2, x)],
            Vec::new(),
        )
    }

    /// Expected full rescan with both names of the external group.
    fn external_multi_expected() -> Snapshot {
        let mut b = tree_builder("/scan");
        let root = b
            .push_node(OsStr::new(""), dir_spec(None, 4, 2, 2, 1, 10, 10))
            .unwrap();
        let a = b
            .push_node(OsStr::new("a"), dir_spec(Some(root), 3, 2, 1, 1, 10, 10))
            .unwrap();
        let x = b
            .push_node(
                OsStr::new("x"),
                NodeSpec {
                    parent: Some(a),
                    mtime: Some(mtime()),
                    flags: NodeFlags::EXTERNAL_LINKS,
                    alloc_total: 10,
                    apparent_total: 10,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        let x2 = b
            .push_node(
                OsStr::new("x2"),
                NodeSpec {
                    flags: NodeFlags::EXTERNAL_LINKS | NodeFlags::HARDLINK_SECONDARY,
                    ..secondary_spec(a)
                },
            )
            .unwrap();
        finish(
            b,
            vec![
                (root, FileId::new(2, 0)),
                (a, FileId::new(2, 1)),
                (x, FileId::new(1, 7)),
                (x2, FileId::new(1, 7)),
            ],
            vec![(root, hist(&[10])), (a, hist(&[10]))],
            vec![(x2, x)],
            Vec::new(),
        )
    }

    // covers: METR-011, METR-012, CLEAN-050
    #[test]
    fn external_links_known_only_from_a_multi_name_rescan_survive_replacement() {
        let old = external_multi_old();
        let result =
            old.with_subtrees_replaced(vec![(path(&["a"]), Some(external_multi_rescan_a()))]);
        let expected = external_multi_expected();
        assert!(result.same_content_as(&expected));

        let x = result.resolve(&path(&["a", "x"])).unwrap();
        let x2 = result.resolve(&path(&["a", "x2"])).unwrap();
        assert_eq!(result.hardlink_canonical(x), None);
        assert_eq!(result.hardlink_canonical(x2), Some(x));
        for id in [x, x2] {
            assert!(
                result
                    .node(id)
                    .unwrap()
                    .flags()
                    .contains(NodeFlags::EXTERNAL_LINKS)
            );
        }
    }
}
