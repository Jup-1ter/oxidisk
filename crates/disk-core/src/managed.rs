//! Managed regions: paths owned by a package manager (CLEAN-043, ADR-0011).
//!
//! A region is data, not code: a path prefix, the owner named in the UI, a
//! hint and exceptions. Matching is lexical and component-wise; it never
//! touches the filesystem and never follows symbolic links. Paths are compared
//! as the scanner produced them under the canonicalized scan root
//! (architecture §9).

use std::path::{Path, PathBuf};

/// One path range owned by a package manager (ADR-0011 §1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedRegion {
    /// Path prefix of the region; the prefix itself is managed.
    pub prefix: PathBuf,
    /// Owner named in the UI, for example `Nix`.
    pub owner: String,
    /// Suggested action; empty when the region has none.
    pub hint: String,
    /// Paths inside `prefix` that are not managed.
    pub except: Vec<PathBuf>,
}

impl ManagedRegion {
    /// Creates a region.
    #[must_use]
    pub fn new(
        prefix: impl Into<PathBuf>,
        owner: impl Into<String>,
        hint: impl Into<String>,
        except: Vec<PathBuf>,
    ) -> Self {
        Self {
            prefix: prefix.into(),
            owner: owner.into(),
            hint: hint.into(),
            except,
        }
    }

    /// Whether `path` is managed by this region.
    ///
    /// The path must equal or lie below [`Self::prefix`] (component-wise) and
    /// must equal or lie below no [`Self::except`] entry. `/usrx` is therefore
    /// not below `/usr`.
    #[must_use]
    pub fn contains(&self, path: &Path) -> bool {
        path.starts_with(&self.prefix) && !self.except.iter().any(|entry| path.starts_with(entry))
    }
}

/// An ordered list of managed regions (ADR-0011 §1).
///
/// The order is the matching order and is chosen by the code that builds the
/// list: the built-in regions come first and user regions are appended, so a
/// user region can neither shadow nor narrow a built-in one. The first region
/// that manages a path wins.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedRegions {
    regions: Vec<ManagedRegion>,
}

impl ManagedRegions {
    /// An empty list.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            regions: Vec::new(),
        }
    }

    /// Appends a region after the existing ones.
    pub fn push(&mut self, region: ManagedRegion) {
        self.regions.push(region);
    }

    /// The regions in matching order.
    #[must_use]
    pub fn regions(&self) -> &[ManagedRegion] {
        &self.regions
    }

    /// The first region that manages `path`, if any.
    ///
    /// A path excluded by an earlier region's `except` entry is still checked
    /// against the later regions.
    #[must_use]
    pub fn owner_of(&self, path: &Path) -> Option<&ManagedRegion> {
        self.regions.iter().find(|region| region.contains(path))
    }
}

impl Extend<ManagedRegion> for ManagedRegions {
    fn extend<T: IntoIterator<Item = ManagedRegion>>(&mut self, iter: T) {
        self.regions.extend(iter);
    }
}

impl FromIterator<ManagedRegion> for ManagedRegions {
    fn from_iter<T: IntoIterator<Item = ManagedRegion>>(iter: T) -> Self {
        Self {
            regions: iter.into_iter().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(prefix: &str, except: &[&str]) -> ManagedRegion {
        ManagedRegion::new(
            prefix,
            "owner",
            "hint",
            except.iter().map(PathBuf::from).collect(),
        )
    }

    // covers: CLEAN-043
    #[test]
    fn prefix_matches_itself_and_descendants_component_wise() {
        let regions = ManagedRegions::from_iter([region("/usr", &[])]);
        for managed in ["/usr", "/usr/", "/usr/bin", "/usr/bin/bash"] {
            assert!(
                regions.owner_of(Path::new(managed)).is_some(),
                "{managed} should be managed"
            );
        }
        for unmanaged in ["/usrx", "/usrx/bin", "/usr-old", "/bin", "/", ""] {
            assert!(
                regions.owner_of(Path::new(unmanaged)).is_none(),
                "{unmanaged} should not be managed"
            );
        }
    }

    // covers: CLEAN-043
    #[test]
    fn except_entries_exclude_their_subtrees() {
        let regions = ManagedRegions::from_iter([region("/usr", &["/usr/local"])]);
        assert!(regions.owner_of(Path::new("/usr/bin")).is_some());
        assert!(regions.owner_of(Path::new("/usr/locale")).is_some());
        assert!(regions.owner_of(Path::new("/usr/local")).is_none());
        assert!(regions.owner_of(Path::new("/usr/local/bin")).is_none());
    }

    // covers: CLEAN-043
    #[test]
    fn an_exception_does_not_hide_later_regions() {
        let regions = ManagedRegions::from_iter([
            region("/usr", &["/usr/local"]),
            ManagedRegion::new("/usr/local", "Homebrew", "use brew cleanup", Vec::new()),
        ]);
        let found = regions
            .owner_of(Path::new("/usr/local/bin/brew"))
            .expect("later region manages the excepted subtree");
        assert_eq!(found.owner, "Homebrew");
        assert_eq!(found.hint, "use brew cleanup");
    }

    // covers: CLEAN-043
    #[test]
    fn an_empty_list_manages_nothing() {
        assert!(ManagedRegions::new().owner_of(Path::new("/usr")).is_none());
    }

    // covers: CLEAN-043
    #[test]
    fn regions_keep_their_matching_order() {
        let first = region("/a", &[]);
        let second = region("/a/b", &[]);
        let regions = ManagedRegions::from_iter([first.clone(), second]);
        let found = regions.owner_of(Path::new("/a/b/c")).expect("managed");
        assert_eq!(found, &first);
    }
}
