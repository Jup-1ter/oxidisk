//! `scan --errors`: per-entry failures grouped by kind (SCAN-032).

use std::fmt::Write as _;

use disk_core::ports::{EntryError, EntryErrorKind};
use disk_core::snapshot::Snapshot;

/// Output order; the names match the stable JSON names of the report.
const KINDS: [(&str, EntryErrorKind); 7] = [
    ("permission_denied", EntryErrorKind::PermissionDenied(None)),
    ("not_found", EntryErrorKind::NotFound),
    ("io", EntryErrorKind::Io),
    ("broken_symlink", EntryErrorKind::BrokenSymlink),
    ("changed_during_scan", EntryErrorKind::ChangedDuringScan),
    ("metadata_unavailable", EntryErrorKind::MetadataUnavailable),
    (
        "filesystem_unavailable",
        EntryErrorKind::FilesystemUnavailable,
    ),
];

/// Renders the errors with the path of every affected node.
pub(crate) fn render(snapshot: &Snapshot) -> String {
    let mut out = String::new();
    let total: u64 = KINDS
        .iter()
        .map(|(_, kind)| snapshot.errors_of_kind(*kind).count() as u64)
        .sum();
    let _ = writeln!(out, "errors: {total}");
    for (name, kind) in KINDS {
        let rows: Vec<(String, &EntryError)> = snapshot
            .errors_of_kind(kind)
            .map(|(id, error)| {
                let path = snapshot
                    .path(id)
                    .map_or_else(|| format!("<node {id}>"), |p| p.display().to_string());
                (path, error)
            })
            .collect();
        if rows.is_empty() {
            continue;
        }
        let _ = writeln!(out, "{name} ({})", rows.len());
        for (path, _) in rows {
            let _ = writeln!(out, "  {path}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::UNIX_EPOCH;

    use disk_core::ports::{AccessHint, Capabilities, EntryError, EntryErrorKind, FileId};
    use disk_core::snapshot::{NodeFlags, NodeSpec, SideTable, Snapshot, SnapshotBuilder};

    use super::*;

    /// `/scan` holding a broken symlink and an unreadable directory.
    fn fixture() -> Snapshot {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/scan"), UNIX_EPOCH, Capabilities::default());
        let root = builder
            .push_node(
                std::ffi::OsStr::new("scan"),
                NodeSpec {
                    parent: None,
                    subtree_len: 3,
                    flags: NodeFlags::INCOMPLETE,
                    files: 1,
                    dirs: 2,
                    inodes: 1,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let broken = builder
            .push_node(
                std::ffi::OsStr::new("broken"),
                NodeSpec {
                    parent: Some(root),
                    flags: NodeFlags::BROKEN_SYMLINK,
                    error: Some(EntryErrorKind::BrokenSymlink),
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        let locked = builder
            .push_node(
                std::ffi::OsStr::new("locked"),
                NodeSpec {
                    parent: Some(root),
                    flags: NodeFlags::INCOMPLETE,
                    error: Some(EntryErrorKind::PermissionDenied(Some(
                        AccessHint::Permissions,
                    ))),
                    inodes: 0,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        builder.set_file_ids(SideTable::from_rows(vec![(root, FileId::new(1, 1))]));
        builder.set_errors(SideTable::from_rows(vec![
            (
                broken,
                EntryError {
                    kind: EntryErrorKind::BrokenSymlink,
                    os_code: None,
                },
            ),
            (
                locked,
                EntryError {
                    kind: EntryErrorKind::PermissionDenied(Some(AccessHint::Permissions)),
                    os_code: Some(13),
                },
            ),
        ]));
        builder.build().unwrap()
    }

    #[test]
    fn lists_errors_by_kind_with_paths() {
        assert_eq!(
            render(&fixture()),
            "\
errors: 2
permission_denied (1)
  /scan/locked
broken_symlink (1)
  /scan/broken
"
        );
    }

    #[test]
    fn no_errors_is_a_single_line() {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/scan"), UNIX_EPOCH, Capabilities::default());
        let root = builder
            .push_node(std::ffi::OsStr::new("scan"), NodeSpec::dir())
            .unwrap();
        builder.set_file_ids(SideTable::from_rows(vec![(root, FileId::new(1, 1))]));
        let snapshot = builder.build().unwrap();
        assert_eq!(render(&snapshot), "errors: 0\n");
    }
}
