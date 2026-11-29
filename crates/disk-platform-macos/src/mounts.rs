//! Mount table records and their classification (spec SCAN-014, SCAN-017,
//! MAC-001; ADR-0003).
//!
//! [`FsRecord`] is the platform-neutral form of one `struct statfs` returned
//! by `getfsstat(2)`. Everything here is pure so it can be tested on any Unix.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use disk_core::ports::{FsToken, MountClass, MountInfo, MountToken};

use crate::paths::DATA_VOLUME;

/// `MNT_LOCAL` from `<sys/mount.h>`: the filesystem is stored on a local
/// device. Checked against `libc::MNT_LOCAL` by a macOS-only test.
pub const MNT_LOCAL: u32 = 0x0000_1000;

/// Pseudo filesystems on macOS (excluded by default, SCAN-014): the device
/// filesystem, file-descriptor filesystem and the `volfs` file-ID filesystem.
/// From memory; other pseudo types may exist (unverified).
const PSEUDO_FS: &[&[u8]] = &[b"devfs", b"fdesc", b"volfs"];

/// Network filesystem type names. Filesystems that are not `MNT_LOCAL` count
/// as network too, see [`classify_mount`].
const NETWORK_FS: &[&[u8]] = &[b"nfs", b"smbfs", b"afpfs", b"webdav", b"ftp", b"cifs"];

/// One mounted filesystem, as reported by `getfsstat(2)` (`struct statfs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsRecord {
    /// Device number of the filesystem: `f_fsid.val[0]`, which is expected to
    /// equal the `st_dev` of every file on it (unverified, testing.md §9).
    pub dev: u64,
    /// `f_fstypename` (`apfs`, `hfs`, `devfs`, `autofs`, `nfs`, …).
    pub fs_type: OsString,
    /// `f_mntonname`.
    pub mount_point: PathBuf,
    /// `f_flags` (`MNT_*`).
    pub flags: u32,
}

/// Classifies a mounted filesystem.
///
/// | Condition | Class |
/// |---|---|
/// | type `autofs` | [`MountClass::Automount`] |
/// | type `devfs`, `fdesc`, `volfs` | [`MountClass::Pseudo`] |
/// | a known network type, or `MNT_LOCAL` not set | [`MountClass::Network`] |
/// | anything else (`apfs`, `hfs`, `msdos`, `exfat`, …) | [`MountClass::Regular`] |
///
/// APFS volume roles (the sealed system volume, `/System/Volumes/VM`,
/// `Preboot`, …) are `Regular`: they are real volumes that hold data.
#[must_use]
pub fn classify_mount(fs_type: &OsStr, flags: u32) -> MountClass {
    let t = fs_type.as_bytes();
    if t == b"autofs" {
        MountClass::Automount
    } else if PSEUDO_FS.contains(&t) {
        MountClass::Pseudo
    } else if NETWORK_FS.contains(&t) || flags & MNT_LOCAL == 0 {
        MountClass::Network
    } else {
        MountClass::Regular
    }
}

/// The system and data volumes of one macOS installation, seen as one
/// mount.
///
/// Each of them has its own `st_dev`, and a firmlinked directory such as
/// `/Users` reports the data volume's device. Left alone, a scan of `/`
/// under "stay on mount" would stop at `/Users`, `/Applications`, … as at a
/// foreign mount. [`VolumeGroup::canonical`] maps the data volume's device to
/// the system volume's, so the firmlinks do not look like mount boundaries
/// (MAC-001). Every other device is unchanged. This deviates from the plain
/// "token = `st_dev`" of ADR-0003 and needs its approval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VolumeGroup {
    /// `(data device, system device)`, when both volumes are mounted and differ.
    merge: Option<(u64, u64)>,
}

impl VolumeGroup {
    /// Finds the system volume (mounted at `/`) and the data volume (mounted
    /// at [`DATA_VOLUME`]) in the mount table. Without both, nothing is merged.
    #[must_use]
    pub fn from_records(records: &[FsRecord]) -> Self {
        let dev_at = |point: &Path| {
            records
                .iter()
                .find(|r| r.mount_point == point)
                .map(|r| r.dev)
        };
        let merge = match (dev_at(Path::new(DATA_VOLUME)), dev_at(Path::new("/"))) {
            (Some(data), Some(system)) if data != system => Some((data, system)),
            _ => None,
        };
        Self { merge }
    }

    /// The device number to use in tokens for `dev`.
    #[must_use]
    pub const fn canonical(self, dev: u64) -> u64 {
        match self.merge {
            Some((data, system)) if dev == data => system,
            _ => dev,
        }
    }

    /// The [`MountToken`] of a file or mount on device `dev`.
    #[must_use]
    pub const fn token(self, dev: u64) -> MountToken {
        MountToken::new(self.canonical(dev))
    }
}

/// Converts a record to the port type: token and filesystem identity come
/// from the (canonical) device number, class from [`classify_mount`].
#[must_use]
pub fn record_to_info(record: &FsRecord, group: VolumeGroup) -> MountInfo {
    let dev = group.canonical(record.dev);
    MountInfo {
        token: MountToken::new(dev),
        filesystem: FsToken::new(dev),
        mount_point: record.mount_point.clone(),
        fs_type: record.fs_type.clone(),
        class: classify_mount(&record.fs_type, record.flags),
    }
}

/// Decoded view of a mount table that the reader needs while scanning.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MountFacts {
    /// Volume merge, see [`VolumeGroup`].
    pub group: VolumeGroup,
    /// Raw device numbers of `autofs` mounts: a directory on one of them is
    /// an untriggered automount point (SCAN-017).
    pub autofs_devs: Vec<u64>,
    /// Where the `autofs` mounts are attached. Used to avoid following
    /// symbolic links into them, which would trigger the automounter. A mount
    /// under the data volume is listed with and without that prefix.
    pub autofs_points: Vec<PathBuf>,
}

impl MountFacts {
    /// Extracts the facts from a mount table.
    #[must_use]
    pub fn from_records(records: &[FsRecord]) -> Self {
        let mut facts = Self {
            group: VolumeGroup::from_records(records),
            ..Self::default()
        };
        for r in records
            .iter()
            .filter(|r| classify_mount(&r.fs_type, r.flags) == MountClass::Automount)
        {
            if !facts.autofs_devs.contains(&r.dev) {
                facts.autofs_devs.push(r.dev);
            }
            facts.autofs_points.push(r.mount_point.clone());
            // The same directory is also reachable without the data volume
            // prefix (`/net` for `/System/Volumes/Data/net`).
            if let Ok(rest) = r.mount_point.strip_prefix(DATA_VOLUME)
                && !rest.as_os_str().is_empty()
            {
                facts.autofs_points.push(Path::new("/").join(rest));
            }
        }
        facts
    }

    /// Whether `dev` is the device of an `autofs` mount.
    #[must_use]
    pub fn is_autofs_dev(&self, dev: u64) -> bool {
        self.autofs_devs.contains(&dev)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: u32 = MNT_LOCAL;

    fn rec(dev: u64, fs: &str, at: &str, flags: u32) -> FsRecord {
        FsRecord {
            dev,
            fs_type: OsString::from(fs),
            mount_point: PathBuf::from(at),
            flags,
        }
    }

    /// A table shaped like a default macOS install (from memory).
    fn sample() -> Vec<FsRecord> {
        vec![
            rec(0x1000_0001, "apfs", "/", LOCAL | 0x1),
            rec(0x1000_0002, "devfs", "/dev", LOCAL),
            rec(0x1000_0003, "apfs", "/System/Volumes/Data", LOCAL),
            rec(0x1000_0004, "apfs", "/System/Volumes/VM", LOCAL),
            rec(0x1000_0005, "autofs", "/System/Volumes/Data/home", 0),
            rec(0x1000_0006, "autofs", "/System/Volumes/Data/net", 0),
            rec(0x1000_0007, "nfs", "/System/Volumes/Data/net/srv", 0),
            rec(0x1000_0008, "hfs", "/Volumes/Disk Image", LOCAL),
            rec(0x1000_0009, "macfuse", "/Volumes/fuse", 0),
        ]
    }

    // covers: SCAN-014, SCAN-017
    #[test]
    fn classifies_by_type_and_locality() {
        use MountClass::{Automount, Network, Pseudo, Regular};
        let cases = [
            ("apfs", LOCAL, Regular),
            ("hfs", LOCAL, Regular),
            ("msdos", LOCAL, Regular),
            ("exfat", LOCAL, Regular),
            ("devfs", LOCAL, Pseudo),
            ("devfs", 0, Pseudo),
            ("fdesc", 0, Pseudo),
            ("volfs", LOCAL, Pseudo),
            ("autofs", 0, Automount),
            ("autofs", LOCAL, Automount),
            ("nfs", 0, Network),
            ("smbfs", 0, Network),
            ("afpfs", 0, Network),
            ("webdav", 0, Network),
            // Unknown type: not local means network, local means regular.
            ("macfuse", 0, Network),
            ("macfuse", LOCAL, Regular),
        ];
        for (fs, flags, want) in cases {
            assert_eq!(
                classify_mount(OsStr::new(fs), flags),
                want,
                "{fs} {flags:#x}"
            );
        }
    }

    // covers: MAC-001
    #[test]
    fn data_volume_is_merged_into_the_system_volume() {
        let g = VolumeGroup::from_records(&sample());
        assert_eq!(g.canonical(0x1000_0003), 0x1000_0001);
        assert_eq!(g.canonical(0x1000_0001), 0x1000_0001);
        assert_eq!(g.canonical(0x1000_0004), 0x1000_0004);
        assert_eq!(g.token(0x1000_0003), g.token(0x1000_0001));
        assert_ne!(g.token(0x1000_0004), g.token(0x1000_0001));
    }

    // covers: MAC-001
    #[test]
    fn nothing_is_merged_without_both_volumes_or_when_they_coincide() {
        let only_root = vec![rec(1, "apfs", "/", LOCAL)];
        let only_data = vec![rec(2, "apfs", DATA_VOLUME, LOCAL)];
        let same = vec![
            rec(1, "apfs", "/", LOCAL),
            rec(1, "apfs", DATA_VOLUME, LOCAL),
        ];
        for table in [only_root, only_data, same, Vec::new()] {
            let g = VolumeGroup::from_records(&table);
            assert_eq!(g, VolumeGroup::default());
            assert_eq!(g.canonical(2), 2);
        }
    }

    // covers: SCAN-014, MAC-001
    #[test]
    fn records_convert_to_mount_info_with_canonical_tokens() {
        let table = sample();
        let g = VolumeGroup::from_records(&table);
        let data = record_to_info(&table[2], g);
        let root = record_to_info(&table[0], g);
        assert_eq!(data.token, root.token);
        assert_eq!(data.filesystem, root.filesystem);
        assert_eq!(data.mount_point, Path::new(DATA_VOLUME));
        assert_eq!(data.fs_type, "apfs");
        assert_eq!(data.class, MountClass::Regular);
        let dev = record_to_info(&table[1], g);
        assert_eq!(dev.class, MountClass::Pseudo);
        assert_eq!(dev.token, MountToken::new(0x1000_0002));
        assert_eq!(record_to_info(&table[6], g).class, MountClass::Network);
    }

    // covers: SCAN-017
    #[test]
    fn autofs_mounts_are_collected() {
        let f = MountFacts::from_records(&sample());
        assert_eq!(f.autofs_devs, [0x1000_0005, 0x1000_0006]);
        assert!(f.is_autofs_dev(0x1000_0006));
        assert!(!f.is_autofs_dev(0x1000_0007));
        assert_eq!(
            f.autofs_points,
            [
                PathBuf::from("/System/Volumes/Data/home"),
                PathBuf::from("/home"),
                PathBuf::from("/System/Volumes/Data/net"),
                PathBuf::from("/net"),
            ]
        );
    }
}
