//! Path logic for firmlinks and automount guards (spec MAC-001, SCAN-017).
//!
//! Everything here is lexical: no filesystem access.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

/// Where the data volume is mounted on macOS (Catalina and later).
///
/// The sealed system volume is mounted at `/`, and the firmlinks (`/Users`,
/// `/Applications`, `/Library`, `/private`, `/opt`, `/usr/local`, …) make the
/// data volume's directories appear inside it. Unverified (testing.md §9).
pub const DATA_VOLUME: &str = "/System/Volumes/Data";

/// Whether a scan that starts at `root` would reach the data volume twice:
/// through the firmlinks and through [`DATA_VOLUME`] itself (MAC-001).
///
/// True when `root` is a proper ancestor of [`DATA_VOLUME`]: `/`, `/System`
/// or `/System/Volumes`. A scan of the data volume itself, or of anything
/// below a firmlink such as `/Users/me`, reaches it once.
#[must_use]
pub fn root_reaches_data_volume_twice(root: &Path) -> bool {
    let data: Vec<Component<'_>> = Path::new(DATA_VOLUME).components().collect();
    let root: Vec<Component<'_>> = root.components().collect();
    !root.is_empty() && root.len() < data.len() && data.starts_with(&root)
}

/// Whether the entry `name` of the directory `parent` is the root of the data
/// volume, that is `parent == /System/Volumes` and `name == Data`.
///
/// The reader flags such an entry as a volume alias when the scan started at
/// a root for which [`root_reaches_data_volume_twice`] holds. It cannot be
/// recognised by device number alone: every firmlinked directory such as
/// `/Users` is on the data volume's device too.
#[must_use]
pub fn is_data_volume_entry(parent: &Path, name: &OsStr) -> bool {
    Path::new(DATA_VOLUME).parent() == Some(parent)
        && Path::new(DATA_VOLUME).file_name() == Some(name)
}

/// Resolves the text of a symbolic link against the directory holding it and
/// removes `.` and `..` lexically (symlinks inside the path are not looked
/// at). `..` above the root stays at the root.
#[must_use]
pub fn resolve_link_target(link_dir: &Path, target: &Path) -> PathBuf {
    let joined = if target.is_absolute() {
        target.to_path_buf()
    } else {
        link_dir.join(target)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                // Never pops the root: `PathBuf::pop` keeps `/` when it is the
                // only component.
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Whether `path` is one of `points` or lies below one of them.
#[must_use]
pub fn is_under_any(path: &Path, points: &[PathBuf]) -> bool {
    points.iter().any(|p| path.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: MAC-001
    #[test]
    fn data_volume_is_reached_twice_only_from_its_ancestors() {
        for yes in ["/", "/System", "/System/Volumes", "/System/"] {
            assert!(root_reaches_data_volume_twice(Path::new(yes)), "{yes}");
        }
        for no in [
            "/System/Volumes/Data",
            "/System/Volumes/Data/Users",
            "/Users",
            "/Users/me",
            "/System/Library",
            "/System/Volumes/VM",
            "/private",
            "relative",
            "",
        ] {
            assert!(!root_reaches_data_volume_twice(Path::new(no)), "{no}");
        }
    }

    // covers: MAC-001
    #[test]
    fn only_the_data_volume_root_is_recognised() {
        assert!(is_data_volume_entry(
            Path::new("/System/Volumes"),
            OsStr::new("Data")
        ));
        assert!(is_data_volume_entry(
            Path::new("/System/Volumes/"),
            OsStr::new("Data")
        ));
        assert!(!is_data_volume_entry(
            Path::new("/System/Volumes"),
            OsStr::new("VM")
        ));
        assert!(!is_data_volume_entry(Path::new("/"), OsStr::new("Data")));
        assert!(!is_data_volume_entry(
            Path::new("/Users"),
            OsStr::new("Data")
        ));
        assert!(!is_data_volume_entry(
            Path::new("/System/Volumes/Data"),
            OsStr::new("Data")
        ));
    }

    // covers: SCAN-017
    #[test]
    fn link_targets_resolve_lexically() {
        let dir = Path::new("/Users/me/links");
        let cases = [
            ("/net/host/x", "/net/host/x"),
            ("../a/./b", "/Users/me/a/b"),
            ("c", "/Users/me/links/c"),
            ("../../../../..", "/"),
            ("/a//b/../c", "/a/c"),
        ];
        for (target, want) in cases {
            assert_eq!(
                resolve_link_target(dir, Path::new(target)),
                Path::new(want),
                "{target}"
            );
        }
    }

    // covers: SCAN-017
    #[test]
    fn under_any_matches_whole_components() {
        let points = [
            PathBuf::from("/System/Volumes/Data/net"),
            PathBuf::from("/net"),
        ];
        assert!(is_under_any(Path::new("/net"), &points));
        assert!(is_under_any(Path::new("/net/host/export"), &points));
        assert!(!is_under_any(Path::new("/network"), &points));
        assert!(!is_under_any(Path::new("/Users/net"), &points));
        assert!(!is_under_any(Path::new("/net"), &[]));
    }
}
