//! `finalize`: the single deterministic pass after the walk (architecture §4.1).
//!
//! 1. Lay the raw records out in preorder with children sorted by name.
//!    Comparing two paths component by component as raw bytes then equals
//!    comparing their positions in this order, so the *first* name of a
//!    hard-linked file in it is the canonical one (ADR-0006).
//! 2. Deduplicate hard links; flag external links.
//! 3. Aggregate bottom-up, including the unique-inode count (METR-012).
//! 4. Re-order children by allocated total and build the immutable
//!    [`Snapshot`] through [`SnapshotBuilder`] (ADR-0005 §5).
//!
//! Nothing here depends on thread scheduling: the input is a set of
//! directory records whose content is fixed by the filesystem.

#![expect(
    clippy::redundant_pub_crate,
    reason = "conflicts with `unreachable_pub`: items are shared inside the crate only"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::SystemTime;

use disk_core::age::AgeHist;
use disk_core::ports::{Capabilities, EntryKind, FileId, FsToken, MountInfo, MountToken};
use disk_core::snapshot::{
    FsInfo, NodeFlags, NodeId, NodeKind, NodeSpec, ScanWarning, SideTable, Snapshot,
    SnapshotBuilder, SnapshotError,
};

use crate::to_u32;
use crate::walk::{DirRecord, LinkRec, Rec};

const NO_PARENT: u32 = u32::MAX;

/// A node during finalize, in name-sorted preorder.
struct Pre {
    parent: u32,
    subtree_len: u32,
    rec: Rec,
    total_apparent: u64,
    total_allocated: u64,
    files: u32,
    dirs: u32,
    inodes: u32,
}

impl Pre {
    const fn new(parent: u32, rec: Rec) -> Self {
        Self {
            parent,
            subtree_len: 1,
            rec,
            total_apparent: 0,
            total_allocated: 0,
            files: 0,
            dirs: 0,
            inodes: 0,
        }
    }
}

/// A hard-link candidate: identity, reported link count, preorder position.
type LinkEntry = (FileId, u64, u32);

/// Iteration state of one directory during the preorder build.
struct Frame {
    parent: u32,
    /// Entry indices sorted by name.
    order: Vec<u32>,
    cursor: usize,
    entries: Vec<Option<Rec>>,
    links: Vec<LinkRec>,
}

impl Frame {
    fn new(parent: u32, record: DirRecord) -> Self {
        let mut order: Vec<u32> = (0..to_u32(record.entries.len())).collect();
        order.sort_by(|&a, &b| {
            let name = |i: u32| {
                record
                    .entries
                    .get(i as usize)
                    .map(|r| r.name.as_encoded_bytes())
            };
            name(a).cmp(&name(b))
        });
        Self {
            parent,
            order,
            cursor: 0,
            entries: record.entries.into_iter().map(Some).collect(),
            links: record.links,
        }
    }
}

/// Name-sorted preorder plus the hard-link candidates in that order.
struct Layout {
    pre: Vec<Pre>,
    links: Vec<LinkEntry>,
}

/// Phase 1: raw records to a name-sorted preorder.
fn layout_by_name(
    root_rec: Rec,
    mut records: Vec<Option<DirRecord>>,
    total_entries: usize,
) -> Layout {
    let mut pre: Vec<Pre> = Vec::with_capacity(total_entries);
    let mut links: Vec<LinkEntry> = Vec::new();
    let root_child = root_rec.child;
    pre.push(Pre::new(NO_PARENT, root_rec));
    let mut stack: Vec<Frame> = Vec::new();

    // Pushes the frame of the directory at `idx`; a missing record cannot
    // happen after a complete walk, but is reported as incompleteness.
    let mut open_dir = |pre: &mut Vec<Pre>, stack: &mut Vec<Frame>, idx: u32, child: u32| {
        let record = records.get_mut(child as usize).and_then(Option::take);
        let Some(p) = pre.get_mut(idx as usize) else {
            return;
        };
        match record {
            Some(dr) => {
                if let Some(e) = dr.error.clone() {
                    p.rec.flags |= NodeFlags::INCOMPLETE;
                    p.rec.error = Some(e);
                }
                stack.push(Frame::new(idx, dr));
            }
            None => p.rec.flags |= NodeFlags::INCOMPLETE,
        }
    };
    if let Some(c) = root_child {
        open_dir(&mut pre, &mut stack, 0, c);
    }

    while let Some(top) = stack.last_mut() {
        let Some(&entry_idx) = top.order.get(top.cursor) else {
            let parent = top.parent;
            stack.pop();
            let len = to_u32(pre.len()) - parent;
            if let Some(p) = pre.get_mut(parent as usize) {
                p.subtree_len = len;
            }
            continue;
        };
        top.cursor += 1;
        let Some(rec) = top
            .entries
            .get_mut(entry_idx as usize)
            .and_then(Option::take)
        else {
            continue;
        };
        let idx = to_u32(pre.len());
        // `links` is ascending by entry index; we visit in name order.
        let link = top
            .links
            .binary_search_by_key(&entry_idx, |l| l.idx)
            .ok()
            .and_then(|pos| top.links.get(pos));
        if let Some(l) = link {
            links.push((l.file_id, l.link_count, idx));
        }
        let (parent, child) = (top.parent, rec.child);
        pre.push(Pre::new(parent, rec));
        if let Some(c) = child {
            open_dir(&mut pre, &mut stack, idx, c);
        }
    }
    Layout { pre, links }
}

/// Phase 2: the first name (in name-sorted preorder, i.e. the smallest path)
/// of each file identity is canonical; the others are secondary. If the
/// reported link count exceeds the names found, all names are flagged
/// external (ADR-0006, METR-012).
///
/// Returns the `(secondary, canonical)` pairs for the side table.
fn dedup_links(pre: &mut [Pre], links: &[LinkEntry]) -> Vec<(u32, u32)> {
    let mut sorted = links.to_vec();
    sorted.sort_by_key(|&(id, _, idx)| (id, idx));
    let mut secondaries = Vec::new();
    for group in sorted.chunk_by(|a, b| a.0 == b.0) {
        let max_count = group.iter().map(|l| l.1).max().unwrap_or(0);
        let external = max_count > group.len() as u64;
        let mut canonical: Option<u32> = None;
        for &(_, _, idx) in group {
            let Some(p) = pre.get_mut(idx as usize) else {
                continue;
            };
            match canonical {
                None => canonical = Some(idx),
                Some(c) => {
                    p.rec.flags |= NodeFlags::HARDLINK_SECONDARY;
                    secondaries.push((idx, c));
                }
            }
            if external {
                p.rec.flags |= NodeFlags::EXTERNAL_LINKS;
            }
        }
    }
    secondaries
}

/// Phase 3: bottom-up aggregation. Children have larger indices than their
/// parent, so one reverse pass suffices.
///
/// The age histogram is accumulated in a map keyed by preorder index: a file
/// adds its own entry directly to its parent's histogram (creating it on
/// demand), and a finished directory merges its histogram into its parent's.
/// Only directories keep an entry, so the map costs one histogram per
/// directory, not per node (ADR-0007 §5).
///
/// Returns the final histogram of every directory, keyed by preorder index
/// (ADR-0007: parent = Σ children + own files).
fn aggregate(pre: &mut [Pre], reference_time: SystemTime) -> HashMap<u32, AgeHist> {
    let mut dir_age: HashMap<u32, AgeHist> = HashMap::new();
    for i in (0..pre.len()).rev() {
        let Some(p) = pre.get_mut(i) else { continue };
        let is_dir = p.rec.kind == EntryKind::Dir;
        let secondary = p.rec.flags.contains(NodeFlags::HARDLINK_SECONDARY);
        if !p.rec.flags.intersects(NodeFlags::NOT_COUNTED) {
            if is_dir {
                p.dirs = p.dirs.saturating_add(1);
            } else {
                p.files = p.files.saturating_add(1);
                // A failure to read the metadata leaves no size and no
                // identity: such a name is not a unique inode (METR-012) and
                // carries no age (ADR-0007 §4).
                if !secondary && p.rec.meta_known {
                    p.inodes = p.inodes.saturating_add(1);
                    dir_age.entry(p.parent).or_default().add_entry(
                        p.rec.own_allocated,
                        p.rec.mtime,
                        reference_time,
                    );
                }
            }
            if !secondary {
                p.total_apparent = p.total_apparent.saturating_add(p.rec.own_apparent);
                match p.rec.own_allocated {
                    Some(a) => p.total_allocated = p.total_allocated.saturating_add(a),
                    None => p.rec.flags |= NodeFlags::ALLOC_UNKNOWN,
                }
            }
        }
        let mut propagated = NodeFlags::EMPTY;
        if p.rec.flags.contains(NodeFlags::INCOMPLETE) {
            propagated.insert(NodeFlags::INCOMPLETE);
        }
        if p.rec.flags.contains(NodeFlags::ALLOC_UNKNOWN) {
            propagated.insert(NodeFlags::ALLOC_UNKNOWN);
        }
        let (parent, app, alloc, files, dirs, inodes) = (
            p.parent,
            p.total_apparent,
            p.total_allocated,
            p.files,
            p.dirs,
            p.inodes,
        );
        if let Some(q) = pre.get_mut(parent as usize) {
            q.total_apparent = q.total_apparent.saturating_add(app);
            q.total_allocated = q.total_allocated.saturating_add(alloc);
            q.files = q.files.saturating_add(files);
            q.dirs = q.dirs.saturating_add(dirs);
            q.inodes = q.inodes.saturating_add(inodes);
            q.rec.flags |= propagated;
        }
        if is_dir {
            // The subtree is complete here: take the accumulated histogram,
            // merge it into the parent's and keep it for the side table.
            let index = to_u32(i);
            let hist = dir_age.remove(&index).unwrap_or_default();
            if parent != NO_PARENT {
                dir_age.entry(parent).or_default().merge(&hist);
            }
            dir_age.insert(index, hist);
        }
    }
    dir_age
}

/// Phase 4a: final preorder with children by allocated total descending,
/// ties by name bytes ascending, then original preorder (ADR-0005 §5).
/// Returns the old index of every node in the new order.
fn order_by_size(pre: &[Pre]) -> Vec<u32> {
    let mut order: Vec<u32> = Vec::with_capacity(pre.len());
    let mut todo: Vec<u32> = vec![0];
    let mut kids: Vec<u32> = Vec::new();
    while let Some(old) = todo.pop() {
        order.push(old);
        let Some(p) = pre.get(old as usize) else {
            continue;
        };
        let end = old + p.subtree_len;
        kids.clear();
        let mut c = old + 1;
        while c < end {
            kids.push(c);
            c += pre.get(c as usize).map_or(1, |q| q.subtree_len.max(1));
        }
        kids.sort_by(|&a, &b| {
            let (Some(pa), Some(pb)) = (pre.get(a as usize), pre.get(b as usize)) else {
                return a.cmp(&b);
            };
            pb.total_allocated
                .cmp(&pa.total_allocated)
                .then_with(|| {
                    pa.rec
                        .name
                        .as_encoded_bytes()
                        .cmp(pb.rec.name.as_encoded_bytes())
                })
                .then(a.cmp(&b))
        });
        todo.extend(kids.iter().rev());
    }
    order
}

/// Filesystem list of a snapshot plus the token → index lookup used while
/// emitting nodes (ADR-0005 §6).
#[derive(Default)]
struct FsIndex {
    index: HashMap<FsToken, u32>,
    list: Vec<FsInfo>,
}

impl FsIndex {
    /// Index of `token` in the filesystem list, appending it on first use.
    fn index_of(&mut self, token: FsToken, info: &MountInfo) -> u32 {
        if let Some(&index) = self.index.get(&token) {
            return index;
        }
        let index = to_u32(self.list.len());
        self.list.push(FsInfo {
            token,
            mount_point: info.mount_point.clone(),
            fs_type: info.fs_type.clone(),
        });
        self.index.insert(token, index);
        index
    }
}

/// Phase 4b: builds the immutable snapshot in the given order.
///
/// The elapsed time is left at zero: [`scan`](crate::scan) measures it after
/// this function returns, so the value covers the whole finalize pass
/// (SCAN-022).
#[expect(
    clippy::too_many_arguments,
    reason = "one internal call site; a context struct would only move the fields"
)]
fn emit(
    mut pre: Vec<Pre>,
    order: &[u32],
    dir_age: &HashMap<u32, AgeHist>,
    links: &[LinkEntry],
    secondaries: &[(u32, u32)],
    mounts: &[MountInfo],
    capabilities: Capabilities,
    root_path: PathBuf,
    reference_time: SystemTime,
    warnings: Vec<ScanWarning>,
) -> Result<Snapshot, SnapshotError> {
    let n = pre.len();
    let name_bytes: usize = pre
        .iter()
        .map(|p| p.rec.name.as_encoded_bytes().len())
        .sum();
    let mut builder = SnapshotBuilder::new(root_path, reference_time, capabilities);
    builder.reserve(n, name_bytes);

    let mounts: HashMap<MountToken, &MountInfo> = mounts.iter().map(|m| (m.token, m)).collect();
    let mut new_of_old: Vec<NodeId> = vec![NodeId::ROOT; n];
    let mut fs_of_old: Vec<Option<FsToken>> = vec![None; n];
    let mut fs_table = FsIndex::default();
    let mut symlinks: Vec<(NodeId, Result<PathBuf, disk_core::ports::EntryError>)> = Vec::new();
    let mut errors = Vec::new();
    let mut file_ids: Vec<(NodeId, FileId)> = Vec::new();
    let mut filesystems: Vec<(NodeId, u32)> = Vec::new();
    let mut age_rows: Vec<(NodeId, AgeHist)> = Vec::new();

    for &old in order {
        let Some(p) = pre.get_mut(old as usize) else {
            continue;
        };
        let parent = if p.parent == NO_PARENT {
            None
        } else {
            new_of_old.get(p.parent as usize).copied()
        };
        let id = builder.push_node(
            &p.rec.name,
            NodeSpec {
                parent,
                subtree_len: p.subtree_len,
                kind: NodeKind::from(p.rec.kind),
                flags: p.rec.flags,
                error: p.rec.error.as_ref().map(|e| e.kind),
                mtime: p.rec.mtime,
                alloc_total: p.total_allocated,
                apparent_total: p.total_apparent,
                files: p.files,
                dirs: p.dirs,
                inodes: p.inodes,
            },
        )?;
        new_of_old[old as usize] = id;
        if let Some(target) = p.rec.symlink.take() {
            symlinks.push((id, *target));
        }
        if let Some(error) = p.rec.error.take() {
            errors.push((id, error));
        }
        if p.rec.kind == EntryKind::Dir
            && let Some(file_id) = p.rec.file_id
        {
            file_ids.push((id, file_id));
        }
        if let Some(age) = dir_age.get(&old) {
            age_rows.push((id, age.clone()));
        }

        // Filesystem of the node; a row is stored where it differs from the
        // parent's (ADR-0005 §6). Unknown tokens stay unknown (SCAN-031).
        let mount = p.rec.mount.and_then(|token| mounts.get(&token).copied());
        let fs_token = mount.map(|m| m.filesystem);
        fs_of_old[old as usize] = fs_token;
        let parent_fs = if p.parent == NO_PARENT {
            None
        } else {
            fs_of_old.get(p.parent as usize).copied().flatten()
        };
        if let (Some(token), Some(info)) = (fs_token, mount) {
            let index = fs_table.index_of(token, info);
            if parent_fs != Some(token) {
                filesystems.push((id, index));
            }
        }
    }

    for &(file_id, _, old) in links {
        if let Some(id) = new_of_old.get(old as usize) {
            file_ids.push((*id, file_id));
        }
    }
    let mut hardlinks: Vec<(NodeId, NodeId)> = secondaries
        .iter()
        .map(|&(secondary, canonical)| {
            (
                new_of_old[secondary as usize],
                new_of_old[canonical as usize],
            )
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
    builder.set_fs(fs_table.list);
    builder.set_warnings(warnings);
    builder.build()
}

/// Builds the final snapshot from the walk's records.
pub(crate) fn finalize(
    root_rec: Rec,
    records: Vec<Option<DirRecord>>,
    mounts: &[MountInfo],
    capabilities: Capabilities,
    root_path: PathBuf,
    reference_time: SystemTime,
    warnings: Vec<ScanWarning>,
) -> Result<Snapshot, SnapshotError> {
    let total_entries: usize = 1 + records
        .iter()
        .flatten()
        .map(|r| r.entries.len())
        .sum::<usize>();
    if u32::try_from(total_entries).is_err() {
        return Err(SnapshotError::TooManyNodes);
    }
    let Layout { mut pre, links } = layout_by_name(root_rec, records, total_entries);
    let secondaries = dedup_links(&mut pre, &links);
    let dir_age = aggregate(&mut pre, reference_time);
    let order = order_by_size(&pre);
    emit(
        pre,
        &order,
        &dir_age,
        &links,
        &secondaries,
        mounts,
        capabilities,
        root_path,
        reference_time,
        warnings,
    )
}
