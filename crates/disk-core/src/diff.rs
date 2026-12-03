//! Comparison of two snapshots by relative path (DIFF-001, ADR-0012 §5).
//!
//! [`compare`] matches nodes by the pair (relative [`NodePath`], [`NodeKind`]),
//! never by [`NodeId`] and never by the absolute scan root. Two snapshots of
//! the same relative structure therefore compare equal even when their roots
//! were chosen differently. The empty path is the root of each snapshot.
//!
//! The result is a pure value: no I/O, no serde and no GUI state. It is
//! deterministic and in the new snapshot's preorder where an order is needed.

use std::collections::{HashMap, HashSet};

use crate::snapshot::{NodeId, NodeKind, NodePath, Snapshot};

/// Why two snapshots could not be compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DiffError {
    /// A node of one snapshot has no resolvable relative path.
    ///
    /// A snapshot produced by [`SnapshotBuilder`](crate::snapshot::SnapshotBuilder)
    /// always has one, so this reports a broken invariant instead of panicking.
    #[error("node {id} has no path in its snapshot")]
    UnresolvedPath {
        /// Offending node.
        id: NodeId,
    },
}

/// Subtree values of one node used by the comparison.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NodeValues {
    /// Allocated bytes of the subtree, this node included.
    pub alloc_total: u64,
    /// Apparent bytes of the subtree, this node included.
    pub apparent_total: u64,
    /// Non-directory names in the subtree.
    pub files: u32,
    /// Directories in the subtree, this node included if it is one.
    pub dirs: u32,
}

impl NodeValues {
    const fn from_node(node: &crate::snapshot::NodeRec) -> Self {
        Self {
            alloc_total: node.alloc_total(),
            apparent_total: node.apparent_total(),
            files: node.files(),
            dirs: node.dirs(),
        }
    }
}

/// One added or removed node, topmost in its side of the comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffEntry {
    /// Path below the scan root.
    pub path: NodePath,
    /// Kind of the entry.
    pub kind: NodeKind,
    /// Allocated bytes of the subtree in the snapshot that contains it.
    pub alloc_total: u64,
    /// Apparent bytes of the subtree in the snapshot that contains it.
    pub apparent_total: u64,
    /// Non-directory names in the subtree.
    pub files: u32,
    /// Directories in the subtree.
    pub dirs: u32,
}

/// One node with the same path and kind in both snapshots whose subtree values
/// differ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffEntryValues {
    /// Path below the scan root.
    pub path: NodePath,
    /// Kind of the entry.
    pub kind: NodeKind,
    /// Values in the old (baseline) snapshot.
    pub old: NodeValues,
    /// Values in the new (current) snapshot.
    pub new: NodeValues,
    /// `new.alloc_total - old.alloc_total`.
    pub alloc_delta: i128,
    /// `new.apparent_total - old.apparent_total`.
    pub apparent_delta: i128,
    /// `new.files - old.files`.
    pub files_delta: i64,
    /// `new.dirs - old.dirs`.
    pub dirs_delta: i64,
}

/// Old and new subtree values of one directory that exists in both snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryDelta {
    /// Path below the scan root (empty for the root).
    pub path: NodePath,
    /// Values in the old (baseline) snapshot.
    pub old: NodeValues,
    /// Values in the new (current) snapshot.
    pub new: NodeValues,
    /// `new.alloc_total - old.alloc_total`.
    pub alloc_delta: i128,
    /// `new.apparent_total - old.apparent_total`.
    pub apparent_delta: i128,
    /// `new.files - old.files`.
    pub files_delta: i64,
    /// `new.dirs - old.dirs`.
    pub dirs_delta: i64,
}

/// Totals of the whole comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffTotals {
    /// Root subtree values in the old (baseline) snapshot.
    pub old: NodeValues,
    /// Root subtree values in the new (current) snapshot.
    pub new: NodeValues,
    /// `new.alloc_total - old.alloc_total`.
    pub alloc_delta: i128,
    /// `new.apparent_total - old.apparent_total`.
    pub apparent_delta: i128,
    /// `new.files - old.files`.
    pub files_delta: i64,
    /// `new.dirs - old.dirs`.
    pub dirs_delta: i64,
    /// Summed allocated bytes of the topmost added entries.
    pub added_alloc_total: u64,
    /// Summed apparent bytes of the topmost added entries.
    pub added_apparent_total: u64,
    /// Summed allocated bytes of the topmost removed entries.
    pub removed_alloc_total: u64,
    /// Summed apparent bytes of the topmost removed entries.
    pub removed_apparent_total: u64,
}

/// Difference between two snapshots (DIFF-001).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    /// Topmost nodes whose (path, kind) exists only in the new snapshot.
    pub added: Vec<DiffEntry>,
    /// Topmost nodes whose (path, kind) exists only in the old snapshot.
    pub removed: Vec<DiffEntry>,
    /// Nodes with the same (path, kind) whose subtree values differ, plus
    /// their ancestors, in the new snapshot's preorder.
    pub changed: Vec<DiffEntryValues>,
    /// Every directory present in both snapshots, in the new snapshot's
    /// preorder.
    pub directories: Vec<DirectoryDelta>,
    /// Whole-snapshot totals and the added/removed sums.
    pub totals: DiffTotals,
}

/// Compares `old` (the baseline) with `new` (the current snapshot).
///
/// Nodes are matched by (relative path, kind). A node is reported as added or
/// removed only when it is topmost: a directory entry covers its whole subtree,
/// so its children are not listed as well. A kind change at one path is a
/// removal of the old kind and an addition of the new one. A node is changed
/// when it exists with the same path and kind in both and any subtree value
/// differs; ancestors above a changed node are reported too.
///
/// # Errors
/// [`DiffError::UnresolvedPath`] when a snapshot node has no relative path.
pub fn compare(old: &Snapshot, new: &Snapshot) -> Result<Diff, DiffError> {
    let old_entries = Entries::collect(old)?;
    let new_entries = Entries::collect(new)?;

    let added = topmost(new, &new_entries, &old_entries);
    let removed = topmost(old, &old_entries, &new_entries);
    let changed = changed(new, &new_entries, &old_entries);
    let directories = directories(&new_entries, &old_entries);
    let totals = totals(&old_entries, &new_entries, &added, &removed);

    Ok(Diff {
        added,
        removed,
        changed,
        directories,
        totals,
    })
}

/// One collected node in preorder.
#[derive(Debug, Clone)]
struct Entry {
    id: NodeId,
    path: NodePath,
    kind: NodeKind,
    values: NodeValues,
}

/// All nodes of one snapshot keyed by (path, kind), plus their preorder.
#[derive(Debug)]
struct Entries {
    map: HashMap<(NodePath, NodeKind), NodeValues>,
    order: Vec<Entry>,
}

impl Entries {
    fn collect(snapshot: &Snapshot) -> Result<Self, DiffError> {
        let mut map = HashMap::with_capacity(snapshot.len());
        let mut order = Vec::with_capacity(snapshot.len());
        for (id, node) in snapshot.nodes() {
            let path = snapshot
                .node_path(id)
                .ok_or(DiffError::UnresolvedPath { id })?;
            let kind = node.kind();
            let values = NodeValues::from_node(node);
            map.insert((path.clone(), kind), values);
            order.push(Entry {
                id,
                path,
                kind,
                values,
            });
        }
        Ok(Self { map, order })
    }
}

/// Topmost entries of `own` whose (path, kind) is missing from `other`.
fn topmost(snapshot: &Snapshot, own: &Entries, other: &Entries) -> Vec<DiffEntry> {
    let mut only = HashSet::with_capacity(own.order.len());
    for entry in &own.order {
        if !other.map.contains_key(&(entry.path.clone(), entry.kind)) {
            only.insert((entry.path.clone(), entry.kind));
        }
    }

    let mut top = Vec::new();
    for entry in &own.order {
        if !only.contains(&(entry.path.clone(), entry.kind)) {
            continue;
        }
        let parent_only = snapshot.parent(entry.id).is_some_and(|parent| {
            own.order
                .get(parent.index())
                .is_some_and(|parent| only.contains(&(parent.path.clone(), parent.kind)))
        });
        if !parent_only {
            top.push(DiffEntry {
                path: entry.path.clone(),
                kind: entry.kind,
                alloc_total: entry.values.alloc_total,
                apparent_total: entry.values.apparent_total,
                files: entry.values.files,
                dirs: entry.values.dirs,
            });
        }
    }
    top
}

/// Nodes with changed subtree values, their ancestors included, in preorder.
fn changed(snapshot: &Snapshot, new: &Entries, old: &Entries) -> Vec<DiffEntryValues> {
    let mut matched = vec![false; new.order.len()];
    let mut flags = vec![false; new.order.len()];
    for (index, entry) in new.order.iter().enumerate() {
        if let Some(old_values) = old.map.get(&(entry.path.clone(), entry.kind)) {
            matched[index] = true;
            flags[index] = *old_values != entry.values;
        }
    }

    // Ancestors above a changed node are changed too. The preorder guarantees
    // that walking parents terminates at the root.
    let mut ancestors = Vec::new();
    for (index, entry) in new.order.iter().enumerate() {
        if !flags[index] {
            continue;
        }
        let mut current = entry.id;
        ancestors.clear();
        while let Some(parent) = snapshot.parent(current) {
            ancestors.push(parent);
            current = parent;
        }
        for parent in ancestors.iter().copied() {
            if matched.get(parent.index()).copied().unwrap_or(false)
                && let Some(flag) = flags.get_mut(parent.index())
            {
                *flag = true;
            }
        }
    }

    let mut out = Vec::new();
    for (index, entry) in new.order.iter().enumerate() {
        let Some(old_values) = old.map.get(&(entry.path.clone(), entry.kind)) else {
            continue;
        };
        if !matched[index] || !flags[index] {
            continue;
        }
        out.push(DiffEntryValues {
            path: entry.path.clone(),
            kind: entry.kind,
            old: *old_values,
            new: entry.values,
            alloc_delta: size_delta(old_values.alloc_total, entry.values.alloc_total),
            apparent_delta: size_delta(old_values.apparent_total, entry.values.apparent_total),
            files_delta: count_delta(old_values.files, entry.values.files),
            dirs_delta: count_delta(old_values.dirs, entry.values.dirs),
        });
    }
    out
}

/// Directories present in both snapshots, with old/new values and deltas.
fn directories(new: &Entries, old: &Entries) -> Vec<DirectoryDelta> {
    let mut out = Vec::new();
    for entry in &new.order {
        if entry.kind != NodeKind::Dir {
            continue;
        }
        let Some(old_values) = old.map.get(&(entry.path.clone(), entry.kind)) else {
            continue;
        };
        out.push(DirectoryDelta {
            path: entry.path.clone(),
            old: *old_values,
            new: entry.values,
            alloc_delta: size_delta(old_values.alloc_total, entry.values.alloc_total),
            apparent_delta: size_delta(old_values.apparent_total, entry.values.apparent_total),
            files_delta: count_delta(old_values.files, entry.values.files),
            dirs_delta: count_delta(old_values.dirs, entry.values.dirs),
        });
    }
    out
}

/// Whole-snapshot totals and the summed topmost added and removed entries.
fn totals(old: &Entries, new: &Entries, added: &[DiffEntry], removed: &[DiffEntry]) -> DiffTotals {
    let old_values = old
        .order
        .first()
        .map_or_else(NodeValues::default, |entry| entry.values);
    let new_values = new
        .order
        .first()
        .map_or_else(NodeValues::default, |entry| entry.values);
    let mut added_alloc_total = 0_u64;
    let mut added_apparent_total = 0_u64;
    for entry in added {
        added_alloc_total = added_alloc_total.saturating_add(entry.alloc_total);
        added_apparent_total = added_apparent_total.saturating_add(entry.apparent_total);
    }
    let mut removed_alloc_total = 0_u64;
    let mut removed_apparent_total = 0_u64;
    for entry in removed {
        removed_alloc_total = removed_alloc_total.saturating_add(entry.alloc_total);
        removed_apparent_total = removed_apparent_total.saturating_add(entry.apparent_total);
    }
    DiffTotals {
        old: old_values,
        new: new_values,
        alloc_delta: size_delta(old_values.alloc_total, new_values.alloc_total),
        apparent_delta: size_delta(old_values.apparent_total, new_values.apparent_total),
        files_delta: count_delta(old_values.files, new_values.files),
        dirs_delta: count_delta(old_values.dirs, new_values.dirs),
        added_alloc_total,
        added_apparent_total,
        removed_alloc_total,
        removed_apparent_total,
    }
}

/// `new - old` for a size, in `i128` so nothing overflows.
fn size_delta(old: u64, new: u64) -> i128 {
    i128::from(new) - i128::from(old)
}

/// `new - old` for a count, in `i64` so nothing overflows.
fn count_delta(old: u32, new: u32) -> i64 {
    i64::from(new) - i64::from(old)
}

#[cfg(test)]
mod tests;
