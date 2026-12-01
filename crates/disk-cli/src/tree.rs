//! Text tree of a snapshot (`scan --tree`).
//!
//! One line per shown node: name, allocated and apparent subtree totals, the
//! name and directory counts, an incomplete marker, and the age view:
//! directories show the share of allocated bytes per age bucket
//! (ADR-0007 §5), files show their own bucket.

use std::fmt::Write as _;

use disk_core::age::{BUCKET_LABELS, age_seconds, bucket_of};
use disk_core::snapshot::{NodeFlags, NodeId, NodeKind, Snapshot};

use crate::report::format_bytes;

/// Limits of the tree output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TreeOptions {
    /// Deepest level to print (the root is level 0); `None` = no limit.
    pub(crate) depth: Option<usize>,
    /// Maximum children per directory; `None` = all. Children are already
    /// ordered by allocated size, so the largest are kept.
    pub(crate) top: Option<usize>,
}

/// Renders the whole tree below (and including) the snapshot root.
pub(crate) fn render(snapshot: &Snapshot, options: TreeOptions) -> String {
    let mut out = String::new();
    let mut stack: Vec<Entry> = vec![Entry::Node {
        id: snapshot.root(),
        depth: 0,
    }];
    while let Some(entry) = stack.pop() {
        match entry {
            Entry::Node { id, depth } => {
                if snapshot.node(id).is_none() {
                    continue;
                }
                write_line(&mut out, snapshot, id, depth);
                if options.depth.is_some_and(|limit| depth >= limit) {
                    continue;
                }
                let mut children: Vec<NodeId> = snapshot.children(id).collect();
                let hidden = options
                    .top
                    .map_or(0, |top| children.len().saturating_sub(top));
                if hidden > 0 {
                    children.truncate(children.len() - hidden);
                    // Printed after the shown children, so it goes below them
                    // on the stack.
                    stack.push(Entry::More { depth, hidden });
                }
                for child in children.into_iter().rev() {
                    stack.push(Entry::Node {
                        id: child,
                        depth: depth.saturating_add(1),
                    });
                }
            }
            Entry::More { depth, hidden } => {
                let indent = "  ".repeat(depth.saturating_add(1));
                let _ = writeln!(out, "{indent}… {hidden} more");
            }
        }
    }
    out
}

/// One item of the render stack.
enum Entry {
    /// Print this node, then push its children.
    Node { id: NodeId, depth: usize },
    /// Print the "… n more" line of a truncated directory.
    More { depth: usize, hidden: usize },
}

fn write_line(out: &mut String, snapshot: &Snapshot, id: NodeId, depth: usize) {
    let Some(node) = snapshot.node(id) else {
        return;
    };
    let indent = "  ".repeat(depth);
    let mut name = if id == snapshot.root() {
        snapshot.root_path().display().to_string()
    } else {
        snapshot
            .name(id)
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
    };
    if node.kind() == NodeKind::Dir && id != snapshot.root() {
        name.push('/');
    }
    let alloc = if node.flags().contains(NodeFlags::ALLOC_UNKNOWN) {
        format!("{}+", format_bytes(node.alloc_total()))
    } else {
        format_bytes(node.alloc_total())
    };
    let incomplete = if node.flags().contains(NodeFlags::INCOMPLETE) {
        " [incomplete]"
    } else {
        ""
    };
    let _ = write!(
        out,
        "{indent}{name}  {alloc}  {}  {} files  {} dirs{incomplete}",
        format_bytes(node.apparent_total()),
        node.files(),
        node.dirs()
    );
    if let Some(age) = age_view(snapshot, id) {
        let _ = write!(out, "  age: {age}");
    }
    out.push('\n');
}

/// Age description of one line: bucket shares for directories, the own bucket
/// for files; `None` when the node carries no age information.
fn age_view(snapshot: &Snapshot, id: NodeId) -> Option<String> {
    let node = snapshot.node(id)?;
    if node.flags().intersects(NodeFlags::NOT_COUNTED) {
        return None;
    }
    if node.kind() == NodeKind::Dir {
        let hist = snapshot.dir_age(id)?;
        let total = hist.known_alloc().saturating_add(hist.unknown_alloc);
        if total == 0 {
            return None;
        }
        let mut parts = Vec::new();
        for (index, &bytes) in hist.alloc.iter().enumerate() {
            if bytes == 0 {
                continue;
            }
            let label = BUCKET_LABELS.get(index).copied().unwrap_or("?");
            parts.push(format!("{label} {}%", percent(bytes, total)));
        }
        if hist.unknown_alloc > 0 {
            parts.push(format!("unknown {}%", percent(hist.unknown_alloc, total)));
        }
        return Some(parts.join(" "));
    }
    let mtime = node.mtime()?;
    let age = age_seconds(snapshot.reference_time(), mtime);
    let bucket = bucket_of(age);
    Some(BUCKET_LABELS.get(bucket).copied().unwrap_or("?").to_owned())
}

/// Rounded share of `part` in `total`, in whole percent.
fn percent(part: u64, total: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    // u128 keeps the intermediate product exact for any u64 input.
    let scaled = u128::from(part) * 100 + u128::from(total) / 2;
    u64::try_from(scaled / u128::from(total)).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, UNIX_EPOCH};

    use disk_core::age::AgeHist;
    use disk_core::ports::{Capabilities, FileId};
    use disk_core::snapshot::{NodeFlags, NodeSpec, SideTable, SnapshotBuilder};

    use super::*;

    const DAY: u64 = 86_400;

    /// Root `/scan` with a big file and a directory holding an old and a new
    /// file; ages are relative to a fixed reference time (ADR-0007).
    fn fixture() -> Snapshot {
        let reference = UNIX_EPOCH + Duration::from_secs(100 * DAY);
        let at = |age: u64| Some(reference - Duration::from_secs(age));
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/scan"), reference, Capabilities::default());
        let root = builder
            .push_node(
                std::ffi::OsStr::new("scan"),
                NodeSpec {
                    parent: None,
                    subtree_len: 5,
                    alloc_total: 16_384,
                    apparent_total: 16_384,
                    files: 3,
                    dirs: 2,
                    inodes: 3,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let _big = builder
            .push_node(
                std::ffi::OsStr::new("big"),
                NodeSpec {
                    parent: Some(root),
                    mtime: at(10 * DAY),
                    alloc_total: 8192,
                    apparent_total: 8192,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        let sub = builder
            .push_node(
                std::ffi::OsStr::new("sub"),
                NodeSpec {
                    parent: Some(root),
                    subtree_len: 3,
                    alloc_total: 8192,
                    apparent_total: 8192,
                    files: 2,
                    inodes: 2,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        builder
            .push_node(
                std::ffi::OsStr::new("new"),
                NodeSpec {
                    parent: Some(sub),
                    mtime: at(3600),
                    alloc_total: 4096,
                    apparent_total: 4096,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        builder
            .push_node(
                std::ffi::OsStr::new("old"),
                NodeSpec {
                    parent: Some(sub),
                    mtime: at(10 * 365 * DAY),
                    alloc_total: 4096,
                    apparent_total: 4096,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        builder.set_file_ids(SideTable::from_rows(vec![
            (root, FileId::new(1, 1)),
            (sub, FileId::new(1, 2)),
        ]));
        let mut root_age = AgeHist::new();
        for (bytes, mtime) in [
            (8192, at(10 * DAY)),
            (4096, at(3600)),
            (4096, at(10 * 365 * DAY)),
        ] {
            root_age.add_entry(Some(bytes), mtime, reference);
        }
        let mut sub_age = AgeHist::new();
        for (bytes, mtime) in [(4096, at(3600)), (4096, at(10 * 365 * DAY))] {
            sub_age.add_entry(Some(bytes), mtime, reference);
        }
        builder.set_dir_age(SideTable::from_rows(vec![(root, root_age), (sub, sub_age)]));
        builder.build().unwrap()
    }

    #[test]
    fn renders_sizes_counts_age_shares_and_files() {
        let text = render(&fixture(), TreeOptions::default());
        assert_eq!(
            text,
            "\
/scan  16.0 KiB  16.0 KiB  3 files  2 dirs  age: < 1 day 25% < 1 month 50% ≥ 5 years 25%
  big  8.0 KiB  8.0 KiB  1 files  0 dirs  age: < 1 month
  sub/  8.0 KiB  8.0 KiB  2 files  1 dirs  age: < 1 day 50% ≥ 5 years 50%
    new  4.0 KiB  4.0 KiB  1 files  0 dirs  age: < 1 day
    old  4.0 KiB  4.0 KiB  1 files  0 dirs  age: ≥ 5 years
"
        );
    }

    #[test]
    fn depth_limits_the_levels_and_top_limits_children() {
        let snapshot = fixture();
        let shallow = render(
            &snapshot,
            TreeOptions {
                depth: Some(1),
                top: None,
            },
        );
        assert_eq!(shallow.lines().count(), 3);
        assert!(shallow.contains("  sub/"), "{shallow}");
        assert!(!shallow.contains("    new"), "{shallow}");

        let top = render(
            &snapshot,
            TreeOptions {
                depth: None,
                top: Some(1),
            },
        );
        assert!(top.contains("  big  8.0 KiB"), "{top}");
        assert!(!top.contains("sub/"), "{top}");
        assert!(top.contains("  … 1 more"), "{top}");
    }

    #[test]
    fn incomplete_and_unknown_allocations_are_marked() {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/scan"), UNIX_EPOCH, Capabilities::default());
        let flags = NodeFlags::INCOMPLETE | NodeFlags::ALLOC_UNKNOWN;
        let root = builder
            .push_node(
                std::ffi::OsStr::new("scan"),
                NodeSpec {
                    parent: None,
                    subtree_len: 2,
                    flags,
                    files: 1,
                    inodes: 0,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        builder
            .push_node(
                std::ffi::OsStr::new("bad"),
                NodeSpec {
                    parent: Some(root),
                    flags,
                    inodes: 0,
                    ..NodeSpec::file()
                },
            )
            .unwrap();
        builder.set_file_ids(SideTable::from_rows(vec![(root, FileId::new(1, 1))]));
        let snapshot = builder.build().unwrap();
        assert_eq!(
            render(&snapshot, TreeOptions::default()),
            "\
/scan  0 B+  0 B  1 files  1 dirs [incomplete]
  bad  0 B+  0 B  1 files  0 dirs [incomplete]
"
        );
    }

    #[test]
    fn percentages_round_to_the_nearest_whole() {
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(2, 3), 67);
        assert_eq!(percent(0, 0), 0);
        assert_eq!(percent(u64::MAX, u64::MAX), 100);
    }
}
