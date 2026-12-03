//! Marked paths (CLEAN-010).

use std::collections::BTreeSet;

use disk_core::snapshot::NodePath;

/// A set of marked paths, keyed by their identity below the scan root
/// (CLEAN-010).
///
/// Marks live beside the snapshot, so they survive a rescan; [`crate::plan`]
/// resolves them against a snapshot and refuses those that no longer exist.
/// The set is ordered by path, which makes plans deterministic.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    paths: BTreeSet<NodePath>,
}

impl Marks {
    /// An empty set.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            paths: BTreeSet::new(),
        }
    }

    /// Adds a path; returns whether it was not marked before.
    pub fn insert(&mut self, path: NodePath) -> bool {
        self.paths.insert(path)
    }

    /// Removes a path; returns whether it was marked.
    pub fn remove(&mut self, path: &NodePath) -> bool {
        self.paths.remove(path)
    }

    /// Whether `path` is marked.
    #[must_use]
    pub fn contains(&self, path: &NodePath) -> bool {
        self.paths.contains(path)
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
        self.paths.iter()
    }
}

impl FromIterator<NodePath> for Marks {
    fn from_iter<T: IntoIterator<Item = NodePath>>(iter: T) -> Self {
        Self {
            paths: iter.into_iter().collect(),
        }
    }
}

impl Extend<NodePath> for Marks {
    fn extend<T: IntoIterator<Item = NodePath>>(&mut self, iter: T) {
        self.paths.extend(iter);
    }
}

impl IntoIterator for Marks {
    type Item = NodePath;
    type IntoIter = std::collections::btree_set::IntoIter<NodePath>;

    fn into_iter(self) -> Self::IntoIter {
        self.paths.into_iter()
    }
}

impl<'a> IntoIterator for &'a Marks {
    type Item = &'a NodePath;
    type IntoIter = std::collections::btree_set::Iter<'a, NodePath>;

    fn into_iter(self) -> Self::IntoIter {
        self.paths.iter()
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
