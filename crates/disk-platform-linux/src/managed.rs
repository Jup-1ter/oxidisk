//! Built-in managed regions for Linux (CLEAN-043, ADR-0011 §3).

use std::path::{Path, PathBuf};

use disk_core::managed::{ManagedRegion, ManagedRegions};

/// The built-in managed regions of the Linux filesystem rooted at `root`.
///
/// `root` is the filesystem root, not the scan root: the composition root
/// passes `/`, and tests pass a fake root so the expected paths are independent
/// of the host layout. Every built-in prefix and exception is resolved below
/// `root`.
///
/// The set is fixed by ADR-0011 §3 and needs no filesystem access. The hint is
/// empty where the ADR names none.
#[must_use]
pub fn builtin_managed_regions(root: &Path) -> ManagedRegions {
    let at = |absolute: &str| -> PathBuf { root.join(absolute.trim_start_matches('/')) };

    ManagedRegions::from_iter([
        ManagedRegion::new(
            at("/nix/store"),
            "Nix",
            "use nix-collect-garbage",
            Vec::new(),
        ),
        ManagedRegion::new(at("/nix/var/nix"), "Nix", "", Vec::new()),
        ManagedRegion::new(
            at("/usr"),
            "system package manager",
            "",
            [
                "/usr/local",
                "/bin",
                "/sbin",
                "/lib",
                "/lib32",
                "/lib64",
                "/boot",
                "/etc",
                "/var/lib/dpkg",
                "/var/lib/rpm",
                "/var/lib/pacman",
            ]
            .into_iter()
            .map(at)
            .collect(),
        ),
        ManagedRegion::new(at("/run/current-system"), "NixOS", "", Vec::new()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: CLEAN-043
    #[test]
    fn builtin_set_is_the_adr_0011_linux_set() {
        let regions = builtin_managed_regions(Path::new("/"));
        let prefixes: Vec<&Path> = regions
            .regions()
            .iter()
            .map(|region| region.prefix.as_path())
            .collect();
        assert_eq!(
            prefixes,
            ["/nix/store", "/nix/var/nix", "/usr", "/run/current-system"].map(Path::new)
        );

        let owners: Vec<&str> = regions
            .regions()
            .iter()
            .map(|region| region.owner.as_str())
            .collect();
        assert_eq!(owners, ["Nix", "Nix", "system package manager", "NixOS"]);
        assert_eq!(regions.regions()[0].hint, "use nix-collect-garbage");
        let hints: Vec<&str> = regions
            .regions()
            .iter()
            .map(|region| region.hint.as_str())
            .collect();
        assert_eq!(
            hints,
            ["use nix-collect-garbage", "", "", ""],
            "only /nix/store has a hint"
        );
        assert_eq!(
            regions.regions()[2].except,
            [
                "/usr/local",
                "/bin",
                "/sbin",
                "/lib",
                "/lib32",
                "/lib64",
                "/boot",
                "/etc",
                "/var/lib/dpkg",
                "/var/lib/rpm",
                "/var/lib/pacman",
            ]
            .map(PathBuf::from)
        );
    }

    // covers: CLEAN-043
    #[test]
    fn matching_uses_component_boundaries_and_exceptions() {
        let regions = builtin_managed_regions(Path::new("/"));
        for managed in [
            "/nix/store/abc",
            "/nix/var/nix/profiles",
            "/usr/bin/bash",
            "/run/current-system/sw",
        ] {
            assert!(
                regions.owner_of(Path::new(managed)).is_some(),
                "{managed} should be managed"
            );
        }
        for unmanaged in [
            "/usrx",
            "/nix/storex",
            "/usr/local/bin/brew",
            "/bin/sh",
            "/home/u",
        ] {
            assert!(
                regions.owner_of(Path::new(unmanaged)).is_none(),
                "{unmanaged} should not be managed"
            );
        }
    }

    // covers: CLEAN-043
    #[test]
    fn a_fake_root_prefixes_the_whole_set() {
        let root = Path::new("/fake/root");
        let regions = builtin_managed_regions(root);

        let usr = regions
            .owner_of(Path::new("/fake/root/usr/bin"))
            .expect("managed below the fake root");
        assert_eq!(usr.owner, "system package manager");
        assert!(
            regions
                .owner_of(Path::new("/fake/root/usr/local"))
                .is_none()
        );
        assert!(regions.owner_of(Path::new("/fake/root/usrx")).is_none());
        assert!(
            regions.owner_of(Path::new("/usr/bin")).is_none(),
            "the unrooted path is outside the fake root"
        );
    }
}
