//! Sparse per-node side tables (ADR-0005 §6).
//!
//! Most nodes have no side data (no error, no symlink, no file identity), so
//! side data lives in sorted `(NodeId, T)` vectors instead of in the fixed
//! node record. Lookup is a binary search; the builder rejects rows that are
//! not strictly ascending.

use std::mem::size_of;

use crate::snapshot::node::NodeId;

/// A `Vec<(NodeId, T)>` sorted by node id and without duplicates.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SideTable<T>(Vec<(NodeId, T)>);

/// Why a side table is not usable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(super) enum SideTableError {
    #[error("row for a node id outside the snapshot")]
    OutOfRange,
    #[error("rows are not sorted by node id")]
    Unsorted,
    #[error("more than one row for the same node")]
    Duplicate,
}

impl<T> SideTable<T> {
    /// An empty table.
    #[must_use]
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// Takes already sorted rows (validated by
    /// [`SnapshotBuilder::build`](crate::snapshot::SnapshotBuilder::build)).
    #[must_use]
    pub const fn from_rows(rows: Vec<(NodeId, T)>) -> Self {
        Self(rows)
    }

    /// Value of node `id`, if it has a row.
    #[must_use]
    pub fn get(&self, id: NodeId) -> Option<&T> {
        self.0
            .binary_search_by_key(&id, |(node, _)| *node)
            .ok()
            .and_then(|index| self.0.get(index))
            .map(|(_, value)| value)
    }

    /// Number of rows.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the table has no rows.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Rows in ascending node order.
    pub fn iter(&self) -> impl Iterator<Item = (NodeId, &T)> {
        self.0.iter().map(|(node, value)| (*node, value))
    }

    /// Heap bytes held by the table (capacity, not length).
    #[expect(
        clippy::missing_const_for_fn,
        reason = "`Vec::capacity` is not a const fn"
    )]
    pub(crate) fn memory_usage(&self) -> usize {
        self.0.capacity() * size_of::<(NodeId, T)>()
    }

    /// Rows as a slice, for persistence.
    #[must_use]
    pub fn rows(&self) -> &[(NodeId, T)] {
        &self.0
    }

    pub(super) fn validate(&self, node_count: usize) -> Result<(), SideTableError> {
        let mut previous: Option<NodeId> = None;
        for (id, _) in &self.0 {
            if id.index() >= node_count {
                return Err(SideTableError::OutOfRange);
            }
            if let Some(prev) = previous {
                match id.cmp(&prev) {
                    std::cmp::Ordering::Less => return Err(SideTableError::Unsorted),
                    std::cmp::Ordering::Equal => return Err(SideTableError::Duplicate),
                    std::cmp::Ordering::Greater => {}
                }
            }
            previous = Some(*id);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn id(index: u32) -> NodeId {
        NodeId::from_index(index)
    }

    #[test]
    fn lookup_is_a_binary_search_over_sorted_rows() {
        let table = SideTable::from_rows(vec![(id(1), "a"), (id(4), "b"), (id(9), "c")]);
        assert_eq!(table.get(id(4)), Some(&"b"));
        assert_eq!(table.get(id(2)), None);
        assert_eq!(table.len(), 3);
        assert!(!table.is_empty());
        assert_eq!(
            table.iter().map(|(n, _)| n).collect::<Vec<_>>(),
            [id(1), id(4), id(9)]
        );
        assert_eq!(table.rows().len(), 3);
    }

    #[test]
    fn validation_rejects_bad_tables() {
        assert_eq!(
            SideTable::from_rows(vec![(id(1), 0), (id(0), 0)]).validate(3),
            Err(SideTableError::Unsorted)
        );
        assert_eq!(
            SideTable::from_rows(vec![(id(1), 0), (id(1), 0)]).validate(3),
            Err(SideTableError::Duplicate)
        );
        assert_eq!(
            SideTable::from_rows(vec![(id(3), 0)]).validate(3),
            Err(SideTableError::OutOfRange)
        );
        assert_eq!(
            SideTable::from_rows(vec![(id(0), 0), (id(2), 0)]).validate(3),
            Ok(())
        );
    }
}
