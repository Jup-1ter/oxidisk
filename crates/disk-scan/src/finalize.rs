//! `finalize`: the single deterministic pass after the walk (architecture §4.1).
//!
//! 1. Lay the raw records out in preorder with children sorted by name.
//!    Comparing two paths component by component as raw bytes then equals
//!    comparing their positions in this order, so the *first* name of a
//!    hard-linked file in it is the canonical one (ADR-0006).
//! 2. Deduplicate hard links; flag external links.
//! 3. Aggregate bottom-up.
//! 4. Re-order children by size and emit the final preorder.
//!
//! Nothing here depends on thread scheduling: the input is a set of
//! directory records whose content is fixed by the filesystem.

#![expect(
    clippy::redundant_pub_crate,
    reason = "conflicts with `unreachable_pub`: items are shared inside the crate only"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use disk_core::names::NameArena;
use disk_core::ports::{EntryErrorKind, EntryKind, FileId};

use crate::event::ScanWarning;
use crate::model::{Node, NodeFlags, NodeId, ScanError, ScanResult, to_u32};
use crate::walk::{DirRecord, LinkRec, Rec};

/// The result would not fit the 32-bit node and name indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("scan result exceeds the supported size (u32 nodes or name bytes)")]
pub(crate) struct TooLarge;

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
fn dedup_links(pre: &mut [Pre], mut links: Vec<LinkEntry>) {
    links.sort_by_key(|&(id, _, idx)| (id, idx));
    for group in links.chunk_by(|a, b| a.0 == b.0) {
        let max_count = group.iter().map(|l| l.1).max().unwrap_or(0);
        let external = max_count > group.len() as u64;
        for (n, &(_, _, idx)) in group.iter().enumerate() {
            let Some(p) = pre.get_mut(idx as usize) else {
                continue;
            };
            if n > 0 {
                p.rec.flags |= NodeFlags::HARDLINK_SECONDARY;
            }
            if external {
                p.rec.flags |= NodeFlags::EXTERNAL_LINKS;
            }
        }
    }
}

/// Phase 3: bottom-up aggregation. Children have larger indices than their
/// parent, so one reverse pass suffices.
fn aggregate(pre: &mut [Pre]) {
    for i in (0..pre.len()).rev() {
        let Some(p) = pre.get_mut(i) else { continue };
        let is_dir = p.rec.kind == EntryKind::Dir;
        if !p.rec.flags.intersects(NodeFlags::NOT_COUNTED) {
            if is_dir {
                p.dirs = p.dirs.saturating_add(1);
            } else {
                p.files = p.files.saturating_add(1);
            }
            if !p.rec.flags.contains(NodeFlags::HARDLINK_SECONDARY) {
                p.total_apparent = p.total_apparent.saturating_add(p.rec.own_apparent);
                match p.rec.own_allocated {
                    Some(a) => p.total_allocated = p.total_allocated.saturating_add(a),
                    None => p.rec.flags |= NodeFlags::ALLOC_UNKNOWN,
                }
            }
        }
        let propagated = p.rec.flags.masked(NodeFlags::PROPAGATING);
        let (parent, app, alloc, files, dirs) = (
            p.parent,
            p.total_apparent,
            p.total_allocated,
            p.files,
            p.dirs,
        );
        if let Some(q) = pre.get_mut(parent as usize) {
            q.total_apparent = q.total_apparent.saturating_add(app);
            q.total_allocated = q.total_allocated.saturating_add(alloc);
            q.files = q.files.saturating_add(files);
            q.dirs = q.dirs.saturating_add(dirs);
            q.rec.flags |= propagated;
        }
    }
}

/// Phase 4a: final preorder with children by allocated total descending,
/// then apparent total descending, then name bytes. Returns the old index of
/// every node in the new order.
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
                .then(pb.total_apparent.cmp(&pa.total_apparent))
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

/// Phase 4b: moves the data into the final model in the given order.
///
/// `elapsed` is left at zero here; [`scan`](crate::scan) sets it after this
/// function returns, so the value covers the whole finalize pass (SCAN-022).
fn emit(
    mut pre: Vec<Pre>,
    order: &[u32],
    root_path: PathBuf,
    started_at: SystemTime,
    mut warnings: Vec<ScanWarning>,
) -> Result<ScanResult, TooLarge> {
    let n = pre.len();
    let mut new_of_old: Vec<u32> = vec![0; n];
    for (new, &old) in order.iter().enumerate() {
        if let Some(slot) = new_of_old.get_mut(old as usize) {
            *slot = to_u32(new);
        }
    }
    let name_bytes: usize = pre
        .iter()
        .map(|p| p.rec.name.as_encoded_bytes().len())
        .sum();
    let mut names = NameArena::with_capacity(n, name_bytes);
    let mut nodes: Vec<Node> = Vec::with_capacity(n);
    let mut symlinks = Vec::new();
    let mut errors = Vec::new();
    let mut error_counts: HashMap<EntryErrorKind, u64> = HashMap::new();
    for (new_idx, &old) in order.iter().enumerate() {
        let Some(p) = pre.get_mut(old as usize) else {
            continue;
        };
        names.push(&p.rec.name).map_err(|_| TooLarge)?;
        let id = NodeId(to_u32(new_idx));
        let parent = (p.parent != NO_PARENT)
            .then(|| new_of_old.get(p.parent as usize).copied())
            .flatten()
            .map(NodeId);
        if let Some(target) = p.rec.symlink.take() {
            symlinks.push((id, *target));
        }
        let error_kind = p.rec.error.as_ref().map(|e| e.kind);
        if let Some(e) = p.rec.error.take() {
            *error_counts.entry(e.kind).or_insert(0) += 1;
            errors.push(ScanError { node: id, error: e });
        }
        nodes.push(Node {
            parent,
            subtree_len: p.subtree_len,
            kind: p.rec.kind,
            flags: p.rec.flags,
            error: error_kind,
            mtime: p.rec.mtime,
            own_apparent: p.rec.own_apparent,
            own_allocated: p.rec.own_allocated,
            total_apparent: p.total_apparent,
            total_allocated: p.total_allocated,
            files: p.files,
            dirs: p.dirs,
        });
    }

    warnings.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    warnings.dedup();

    Ok(ScanResult {
        nodes,
        names,
        symlinks,
        errors,
        error_counts,
        warnings,
        root_path,
        started_at,
        elapsed: Duration::ZERO,
    })
}

/// Builds the final result from the walk's records.
pub(crate) fn finalize(
    root_rec: Rec,
    records: Vec<Option<DirRecord>>,
    root_path: PathBuf,
    started_at: SystemTime,
    warnings: Vec<ScanWarning>,
) -> Result<ScanResult, TooLarge> {
    let total_entries: usize = 1 + records
        .iter()
        .flatten()
        .map(|r| r.entries.len())
        .sum::<usize>();
    if u32::try_from(total_entries).is_err() {
        return Err(TooLarge);
    }
    let Layout { mut pre, links } = layout_by_name(root_rec, records, total_entries);
    dedup_links(&mut pre, links);
    aggregate(&mut pre);
    let order = order_by_size(&pre);
    emit(pre, &order, root_path, started_at, warnings)
}
