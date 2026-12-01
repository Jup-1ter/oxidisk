//! Non-fatal scan warnings (spec SCAN-016).

use std::path::PathBuf;

use crate::ports::EntryErrorKind;

/// Something noteworthy that is not an error of one entry (spec SCAN-016).
///
/// The list is part of the snapshot so the CLI and the app can show it after
/// the scan; it is sorted by path and deduplicated by the builder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanWarning {
    /// An entry disappeared or changed between listing and inspection.
    EntryVanished {
        /// Path of the entry.
        path: PathBuf,
        /// `NotFound` or `ChangedDuringScan`.
        kind: EntryErrorKind,
    },
    /// An entry has more than one hard link but no file identity, so it could
    /// not be deduplicated and was counted normally (ADR-0006).
    MissingFileId {
        /// Path of the entry.
        path: PathBuf,
        /// Reported link count.
        link_count: u64,
    },
    /// A mount token that is not in the mount list was met while the policy
    /// needed its filesystem; it was treated as a different filesystem.
    UnknownMount {
        /// Path of the mount point.
        path: PathBuf,
    },
}

impl ScanWarning {
    /// Deterministic sort key (path, variant).
    #[must_use]
    pub fn sort_key(&self) -> (&std::path::Path, u8) {
        match self {
            Self::EntryVanished { path, .. } => (path, 0),
            Self::MissingFileId { path, .. } => (path, 1),
            Self::UnknownMount { path } => (path, 2),
        }
    }
}
