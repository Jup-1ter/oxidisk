//! Marked paths (CLEAN-010, CLEAN-012).

use std::collections::BTreeMap;
use std::collections::btree_map::{IntoKeys, Keys};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use disk_core::ports::FileId;
use disk_core::snapshot::{NodeId, NodeKind, NodePath, Snapshot};

/// What the user saw when a path was marked (CLEAN-012).
///
/// The snapshot stores a [`FileId`] only for directories and for files with
/// more than one link, so the stamp falls back to size and modification time
/// for the other files. Directory size and time change with every write below
/// them, so they never decide the identity of a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkStamp {
    kind: NodeKind,
    file_id: Option<FileId>,
    apparent: u64,
    mtime: Option<SystemTime>,
}

impl MarkStamp {
    /// The stamp of node `id` in `snapshot`; `None` for an unknown node.
    #[must_use]
    pub fn of(snapshot: &Snapshot, id: NodeId) -> Option<Self> {
        let record = snapshot.node(id)?;
        Some(Self {
            kind: record.kind(),
            file_id: snapshot.file_id(id),
            apparent: record.apparent_total(),
            mtime: record.mtime(),
        })
    }

    /// Whether `now` still describes the entry that was marked.
    fn identifies(&self, now: &Self) -> bool {
        if self.kind != now.kind {
            return false;
        }
        match (self.file_id, now.file_id) {
            (Some(before), Some(after)) if before != after => return false,
            (Some(_), None) | (None, Some(_)) => return false,
            (None, None) if self.kind == NodeKind::Dir => return false,
            _ => {}
        }
        self.kind == NodeKind::Dir
            || (self.apparent == now.apparent && self.mtime.is_some() && self.mtime == now.mtime)
    }
}

/// How a reconciliation treated the marks (CLEAN-012).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reconciled {
    /// Marks that still point at the entry that was marked.
    pub kept: usize,
    /// Kept directories whose size differs from the size at marking time.
    pub changed: usize,
    /// Removed: the path lies outside the new scan root.
    pub outside: usize,
    /// Removed: the path no longer exists.
    pub missing: usize,
    /// Removed: another entry now lies at the path, or the identity of the
    /// marked one cannot be verified.
    pub replaced: usize,
}

impl Reconciled {
    /// Number of removed marks.
    #[must_use]
    pub const fn removed(&self) -> usize {
        self.outside + self.missing + self.replaced
    }
}

/// A set of marked paths, keyed by their path below the scan root
/// (CLEAN-010).
///
/// Marks live beside the snapshot. A mark made through the app carries the
/// [`MarkStamp`] of what was marked; [`Marks::reconcile`] checks it against
/// every new snapshot, so a mark never silently moves to another entry
/// (CLEAN-012). [`crate::plan`] resolves them against a snapshot and refuses
/// those that no longer exist. The set is ordered by path, which makes plans
/// deterministic.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    paths: BTreeMap<NodePath, Option<MarkStamp>>,
}

impl Marks {
    /// An empty set.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            paths: BTreeMap::new(),
        }
    }

    /// Adds a path without a stamp; returns whether it was not marked before.
    ///
    /// A mark without a stamp cannot be verified and is removed by
    /// [`Marks::reconcile`].
    pub fn insert(&mut self, path: NodePath) -> bool {
        self.insert_stamped(path, None)
    }

    /// Adds a path with the stamp of the marked entry; returns whether it was
    /// not marked before.
    pub fn insert_stamped(&mut self, path: NodePath, stamp: Option<MarkStamp>) -> bool {
        if self.paths.contains_key(&path) {
            return false;
        }
        self.paths.insert(path, stamp);
        true
    }

    /// Removes a path; returns whether it was marked.
    pub fn remove(&mut self, path: &NodePath) -> bool {
        self.paths.remove(path).is_some()
    }

    /// Whether `path` is marked.
    #[must_use]
    pub fn contains(&self, path: &NodePath) -> bool {
        self.paths.contains_key(path)
    }

    /// Removes all marks.
    pub fn clear(&mut self) {
        self.paths.clear();
    }

    /// Number of marks.
    #[must_use]
    pub fn len(&self) -> usize {
        self.paths.len()
    }

    /// Whether no path is marked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    /// The marked paths in path order.
    pub fn iter(&self) -> impl Iterator<Item = &NodePath> {
        self.paths.keys()
    }

    /// Moves the marks of a snapshot rooted at `old_root` to `new` and removes
    /// every mark that no longer names the entry that was marked
    /// (CLEAN-012).
    ///
    /// A mark survives when its absolute path lies below the root of `new`,
    /// resolves there, and the entry there is the marked one. The kept marks
    /// are re-keyed relative to the new root and keep their original stamp,
    /// so a later reconciliation still compares with what the user saw.
    pub fn reconcile(&mut self, old_root: &Path, new: &Snapshot) -> Reconciled {
        let mut result = Reconciled::default();
        let mut kept = BTreeMap::new();
        for (path, stamp) in std::mem::take(&mut self.paths) {
            let mut absolute = PathBuf::from(old_root);
            absolute.extend(path.as_os_strings());
            let Ok(relative) = absolute.strip_prefix(new.root_path()) else {
                result.outside += 1;
                continue;
            };
            if relative.as_os_str().is_empty() {
                // The scan root itself is never a deletion target.
                result.outside += 1;
                continue;
            }
            let moved = NodePath::from_components(relative.iter().map(OsString::from));
            let Some(id) = new.resolve(&moved) else {
                result.missing += 1;
                continue;
            };
            let (Some(before), Some(now)) = (stamp, MarkStamp::of(new, id)) else {
                result.replaced += 1;
                continue;
            };
            if !before.identifies(&now) {
                result.replaced += 1;
                continue;
            }
            result.kept += 1;
            if before.kind == NodeKind::Dir && before.apparent != now.apparent {
                result.changed += 1;
            }
            kept.insert(moved, stamp);
        }
        self.paths = kept;
        result
    }
}

impl FromIterator<NodePath> for Marks {
    fn from_iter<T: IntoIterator<Item = NodePath>>(iter: T) -> Self {
        Self {
            paths: iter.into_iter().map(|path| (path, None)).collect(),
        }
    }
}

impl Extend<NodePath> for Marks {
    fn extend<T: IntoIterator<Item = NodePath>>(&mut self, iter: T) {
        for path in iter {
            self.insert(path);
        }
    }
}

impl IntoIterator for Marks {
    type Item = NodePath;
    type IntoIter = IntoKeys<NodePath, Option<MarkStamp>>;

    fn into_iter(self) -> Self::IntoIter {
        self.paths.into_keys()
    }
}

impl<'a> IntoIterator for &'a Marks {
    type Item = &'a NodePath;
    type IntoIter = Keys<'a, NodePath, Option<MarkStamp>>;

    fn into_iter(self) -> Self::IntoIter {
        self.paths.keys()
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    fn path(name: &str) -> NodePath {
        NodePath::from_components([OsString::from(name)])
    }

    // covers: CLEAN-010
    #[test]
    fn marks_are_a_set_of_paths() {
        let mut marks = Marks::new();
        assert!(marks.is_empty());
        assert!(marks.insert(path("a")));
        assert!(!marks.insert(path("a")), "a mark is stored once");
        assert!(marks.insert(path("b")));
        assert_eq!(marks.len(), 2);
        assert!(marks.contains(&path("a")));
        assert!(!marks.contains(&path("c")));

        let collected: Marks = [path("b"), path("a")].into_iter().collect();
        assert_eq!(collected, marks);

        assert!(marks.remove(&path("a")));
        assert!(!marks.remove(&path("a")));
        assert_eq!(marks.iter().collect::<Vec<_>>(), [&path("b")]);

        marks.clear();
        assert!(marks.is_empty());
    }

    // covers: CLEAN-010
    #[test]
    fn iteration_yields_paths_in_order() {
        let mut marks = Marks::new();
        marks.extend([path("b"), path("a")]);
        assert_eq!(
            (&marks).into_iter().collect::<Vec<_>>(),
            [&path("a"), &path("b")]
        );
        assert_eq!(
            marks.into_iter().collect::<Vec<_>>(),
            [path("a"), path("b")]
        );
    }
}
