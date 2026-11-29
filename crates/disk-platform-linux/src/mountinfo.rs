//! `/proc/self/mountinfo` parsing and the Linux `MountTable` (ADR-0003).

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

use disk_core::ports::{FsToken, MountClass, MountInfo, MountTable, MountToken};
use rustix::fs::makedev;

/// Location of the mount table of the current process.
pub const MOUNTINFO_PATH: &str = "/proc/self/mountinfo";

/// Filesystem types treated as pseudo (ADR-0003).
const PSEUDO_FS: &[&[u8]] = &[
    b"proc",
    b"sysfs",
    b"cgroup",
    b"cgroup2",
    b"devtmpfs",
    b"devpts",
    b"securityfs",
    b"debugfs",
    b"tracefs",
    b"pstore",
    b"bpf",
    b"configfs",
    b"fusectl",
    b"mqueue",
    b"hugetlbfs",
    b"binfmt_misc",
    b"efivarfs",
];

/// Network filesystem types.
const NETWORK_FS: &[&[u8]] = &[
    b"nfs",
    b"nfs4",
    b"cifs",
    b"smb3",
    b"sshfs",
    b"fuse.sshfs",
    b"9p",
];

/// Classifies a filesystem type name as reported in mountinfo.
///
/// Per ADR-0003:
/// the pseudo list is [`MountClass::Pseudo`], `autofs` is
/// [`MountClass::Automount`], the network list is [`MountClass::Network`],
/// everything else is [`MountClass::Regular`].
#[must_use]
pub fn classify_fs_type(fs_type: &OsStr) -> MountClass {
    let t = fs_type.as_bytes();
    if t == b"autofs" {
        MountClass::Automount
    } else if PSEUDO_FS.contains(&t) {
        MountClass::Pseudo
    } else if NETWORK_FS.contains(&t) {
        MountClass::Network
    } else {
        MountClass::Regular
    }
}

/// One line of `/proc/self/mountinfo`, fully decoded (`proc(5)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    /// Unique mount id; equals `statx` `stx_mnt_id`.
    pub mount_id: u64,
    /// Mount id of the parent mount (itself for the root mount).
    pub parent_id: u64,
    /// Device major number of the filesystem (`st_dev`).
    pub major: u32,
    /// Device minor number of the filesystem (`st_dev`).
    pub minor: u32,
    /// Root of the mount inside its filesystem (`/` or a bind/subvolume path).
    pub root: PathBuf,
    /// Mount point relative to the process root.
    pub mount_point: PathBuf,
    /// Per-mount options (`rw,nosuid,…`).
    pub mount_options: OsString,
    /// Optional fields before the `-` separator (`shared:1`, `master:2`, …).
    pub optional_fields: Vec<OsString>,
    /// Filesystem type (`ext4`, `btrfs`, `fuse.sshfs`, …).
    pub fs_type: OsString,
    /// Mount source (device, `systemd-1`, `server:/export`, `none`, …).
    pub source: OsString,
    /// Per-superblock options (`rw,subvol=/@home,…`).
    pub super_options: OsString,
}

impl MountEntry {
    /// Converts to the port type: mount id → [`MountToken`], `major:minor` →
    /// [`FsToken`] (same encoding as `st_dev`), class per
    /// [`classify_fs_type`].
    #[must_use]
    pub fn to_info(&self) -> MountInfo {
        MountInfo {
            token: MountToken::new(self.mount_id),
            filesystem: FsToken::new(makedev(self.major, self.minor)),
            mount_point: self.mount_point.clone(),
            fs_type: self.fs_type.clone(),
            class: classify_fs_type(&self.fs_type),
        }
    }
}

/// A mountinfo line that could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{MOUNTINFO_PATH} line {line}: {reason}")]
pub struct MountInfoError {
    /// 1-based line number.
    pub line: usize,
    /// What is wrong with the line.
    pub reason: &'static str,
}

/// Parses the contents of `/proc/self/mountinfo`.
///
/// Fields are separated by single spaces; spaces, tabs, newlines and
/// backslashes inside a field are written as octal escapes (`\040`, `\011`,
/// `\012`, `\134`) and decoded here. The optional fields end at a lone `-`.
/// Blank lines are skipped. Any other malformed line is an error, because
/// silently dropping a mount could make the scanner enter a pseudo
/// filesystem.
///
/// # Errors
/// [`MountInfoError`] with the line number of the first malformed line.
pub fn parse_mountinfo(data: &[u8]) -> Result<Vec<MountEntry>, MountInfoError> {
    let mut entries = Vec::new();
    for (index, line) in data.split(|&b| b == b'\n').enumerate() {
        if line.is_empty() {
            continue;
        }
        let entry = parse_line(line).map_err(|reason| MountInfoError {
            line: index + 1,
            reason,
        })?;
        entries.push(entry);
    }
    Ok(entries)
}

fn parse_line(line: &[u8]) -> Result<MountEntry, &'static str> {
    let fields: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
    if fields.len() < 6 {
        return Err("fewer than 6 fields");
    }
    let mount_id = parse_num(fields[0]).ok_or("bad mount id")?;
    let parent_id = parse_num(fields[1]).ok_or("bad parent id")?;
    let (major, minor) = {
        let (a, b) = split_once(fields[2], b':').ok_or("bad major:minor")?;
        (
            u32::try_from(parse_num(a).ok_or("bad major")?).map_err(|_| "major out of range")?,
            u32::try_from(parse_num(b).ok_or("bad minor")?).map_err(|_| "minor out of range")?,
        )
    };
    let separator = fields
        .iter()
        .enumerate()
        .skip(6)
        .find_map(|(i, f)| (*f == b"-").then_some(i))
        .ok_or("missing '-' separator")?;
    let tail = &fields[separator + 1..];
    if tail.len() < 3 {
        return Err("fewer than 3 fields after '-'");
    }
    Ok(MountEntry {
        mount_id,
        parent_id,
        major,
        minor,
        root: PathBuf::from(unescape(fields[3])),
        mount_point: PathBuf::from(unescape(fields[4])),
        mount_options: unescape(fields[5]),
        optional_fields: fields[6..separator].iter().map(|f| unescape(f)).collect(),
        fs_type: unescape(tail[0]),
        source: unescape(tail[1]),
        super_options: unescape(tail[2]),
    })
}

fn parse_num(bytes: &[u8]) -> Option<u64> {
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

fn split_once(bytes: &[u8], sep: u8) -> Option<(&[u8], &[u8])> {
    let i = bytes.iter().position(|&b| b == sep)?;
    Some((&bytes[..i], &bytes[i + 1..]))
}

/// Decodes `\ooo` (three octal digits) escapes. A backslash that does not
/// start a valid escape is kept as is.
fn unescape(field: &[u8]) -> OsString {
    let mut out = Vec::with_capacity(field.len());
    let mut i = 0;
    while i < field.len() {
        if field[i] == b'\\'
            && let Some(digits) = field.get(i + 1..i + 4)
            && digits.iter().all(|d| (b'0'..=b'7').contains(d))
        {
            let value = digits
                .iter()
                .fold(0u32, |acc, d| acc * 8 + u32::from(d - b'0'));
            if let Ok(byte) = u8::try_from(value) {
                out.push(byte);
                i += 4;
                continue;
            }
        }
        out.push(field[i]);
        i += 1;
    }
    OsString::from_vec(out)
}

/// [`MountTable`] reading `/proc/self/mountinfo` (spec SCAN-014, SCAN-017).
#[derive(Debug, Clone, Copy, Default)]
pub struct LinuxMountTable;

impl MountTable for LinuxMountTable {
    fn mounts(&self) -> io::Result<Vec<MountInfo>> {
        let data = std::fs::read(MOUNTINFO_PATH)?;
        let entries =
            parse_mountinfo(&data).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(entries.iter().map(MountEntry::to_info).collect())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// NixOS-style table: root on ext4, `/nix/store` as a read-only bind
    /// mount of a subdirectory, Btrfs subvolumes of one filesystem, tmpfs,
    /// pseudo filesystems, systemd automounts, network mounts, escapes.
    const SAMPLE: &[u8] = b"\
24 29 0:22 / /sys rw,nosuid,nodev,noexec,relatime shared:7 - sysfs sysfs rw
25 29 0:23 / /proc rw,nosuid,nodev,noexec,relatime shared:13 - proc proc rw
26 29 0:5 / /dev rw,nosuid shared:8 - devtmpfs devtmpfs rw,size=1580392k,nr_inodes=3945098,mode=755
27 26 0:24 / /dev/pts rw,nosuid,noexec,relatime shared:9 - devpts devpts rw,gid=3,mode=620,ptmxmode=000
28 22 0:25 / /sys/fs/cgroup rw,nosuid,nodev,noexec,relatime shared:10 - cgroup2 cgroup2 rw,nsdelegate,memory_recursiveprot
29 1 259:2 / / rw,relatime shared:1 - ext4 /dev/disk/by-uuid/5f3c1e9a-0f0e-4b52-9a77-2f1d7c1b8a10 rw
30 29 259:2 /nix/store /nix/store ro,nosuid,nodev,relatime shared:1 - ext4 /dev/disk/by-uuid/5f3c1e9a-0f0e-4b52-9a77-2f1d7c1b8a10 rw
31 25 0:28 / /proc/sys/fs/binfmt_misc rw,relatime shared:14 - autofs systemd-1 rw,fd=30,pgrp=1,timeout=0,minproto=5,maxproto=5,direct,pipe_ino=15364
32 31 0:40 / /proc/sys/fs/binfmt_misc rw,nosuid,nodev,noexec,relatime shared:60 - binfmt_misc binfmt_misc rw
33 29 0:30 / /run rw,nosuid,nodev shared:11 - tmpfs tmpfs rw,size=7901960k,mode=755
34 29 0:41 / /tmp rw,nosuid,nodev - tmpfs tmpfs rw
40 29 0:42 /@root / rw,relatime shared:50 master:3 - btrfs /dev/mapper/cryptroot rw,ssd,space_cache=v2,subvolid=256,subvol=/@root
41 29 0:43 /@home /home rw,relatime shared:51 - btrfs /dev/mapper/cryptroot rw,ssd,space_cache=v2,subvolid=257,subvol=/@home
42 41 0:44 /@home/.snapshots /home/.snapshots rw,relatime shared:52 - btrfs /dev/mapper/cryptroot rw,ssd,space_cache=v2,subvolid=258,subvol=/@home/.snapshots
50 29 0:46 / /mnt/nas rw,relatime shared:70 - autofs systemd-1 rw,fd=45,pgrp=1,timeout=300,minproto=5,maxproto=5,direct,pipe_ino=21221
51 50 0:47 / /mnt/nas rw,relatime shared:71 - nfs4 nas.lan:/export rw,vers=4.2,rsize=1048576,wsize=1048576,namlen=255,hard,proto=tcp,timeo=600,retrans=2,sec=sys,clientaddr=192.168.1.5,local_lock=none,addr=192.168.1.10
52 29 0:48 / /mnt/win rw,relatime - cifs //win/share rw,vers=3.1.1,cache=strict,username=u
53 29 0:49 / /mnt/remote rw,nosuid,nodev,relatime - fuse.sshfs user@host:/home/user rw,user_id=1000,group_id=100
54 29 0:50 / /mnt/plan9 rw,relatime - 9p share rw,trans=virtio
55 29 8:17 / /mnt/My\\040Disk\\011Tab\\134Back rw,relatime shared:80 - vfat /dev/sdb1 rw,fmask=0022
56 29 8:18 / /mnt/two\\012lines rw,relatime - ext4 /dev/disk/by-label/My\\040Backup rw
57 29 0:51 / /sys/kernel/debug rw,nosuid,nodev,noexec,relatime shared:20 - debugfs debugfs rw
";

    fn find<'a>(entries: &'a [MountEntry], mount_point: &str) -> Vec<&'a MountEntry> {
        entries
            .iter()
            .filter(|e| e.mount_point == Path::new(mount_point))
            .collect()
    }

    // covers: SCAN-014
    #[test]
    fn parses_every_line_of_the_sample() {
        let entries = parse_mountinfo(SAMPLE).unwrap();
        assert_eq!(entries.len(), SAMPLE.split(|&b| b == b'\n').count() - 1);
    }

    // covers: SCAN-014
    #[test]
    fn decodes_basic_fields() {
        let entries = parse_mountinfo(SAMPLE).unwrap();
        let proc = find(&entries, "/proc")[0];
        assert_eq!(proc.mount_id, 25);
        assert_eq!(proc.parent_id, 29);
        assert_eq!((proc.major, proc.minor), (0, 23));
        assert_eq!(proc.root, Path::new("/"));
        assert_eq!(proc.fs_type, "proc");
        assert_eq!(proc.source, "proc");
        assert_eq!(proc.mount_options, "rw,nosuid,nodev,noexec,relatime");
        assert_eq!(proc.super_options, "rw");
        assert_eq!(proc.optional_fields, ["shared:13"]);
    }

    // covers: SCAN-014
    #[test]
    fn nix_store_bind_mount_keeps_root_and_filesystem() {
        let entries = parse_mountinfo(SAMPLE).unwrap();
        let root = find(&entries, "/")[0].to_info();
        let store_entry = find(&entries, "/nix/store")[0];
        let store = store_entry.to_info();
        assert_eq!(store_entry.root, Path::new("/nix/store"));
        assert_ne!(store.token, root.token, "distinct mounts");
        assert_eq!(store.filesystem, root.filesystem, "same filesystem");
        assert_eq!(store.filesystem, FsToken::new(makedev(259, 2)));
        assert_eq!(store.class, MountClass::Regular);
        assert_eq!(store_entry.mount_options, "ro,nosuid,nodev,relatime");
    }

    // covers: SCAN-014
    #[test]
    fn btrfs_subvolumes_are_separate_mounts_with_own_dev() {
        let entries = parse_mountinfo(SAMPLE).unwrap();
        let home = find(&entries, "/home")[0];
        let snaps = find(&entries, "/home/.snapshots")[0];
        assert_eq!(home.fs_type, "btrfs");
        assert_eq!(home.root, Path::new("/@home"));
        assert_eq!(home.source, "/dev/mapper/cryptroot");
        assert_eq!(
            home.super_options,
            "rw,ssd,space_cache=v2,subvolid=257,subvol=/@home"
        );
        assert_ne!(home.to_info().token, snaps.to_info().token);
        assert_ne!(home.to_info().filesystem, snaps.to_info().filesystem);
        assert_eq!(snaps.parent_id, home.mount_id);
    }

    // covers: SCAN-014
    #[test]
    fn multiple_and_missing_optional_fields() {
        let entries = parse_mountinfo(SAMPLE).unwrap();
        let rootfs = find(&entries, "/")
            .into_iter()
            .find(|e| e.fs_type == "btrfs")
            .unwrap();
        assert_eq!(rootfs.optional_fields, ["shared:50", "master:3"]);
        let tmp = find(&entries, "/tmp")[0];
        assert_eq!(tmp.optional_fields.len(), 0);
        assert_eq!(tmp.fs_type, "tmpfs");
        assert_eq!(tmp.mount_options, "rw,nosuid,nodev");
    }

    // covers: SCAN-014, SCAN-017
    #[test]
    fn classifies_by_filesystem_type() {
        let entries = parse_mountinfo(SAMPLE).unwrap();
        let class_of = |mp: &str, fs: &str| {
            find(&entries, mp)
                .into_iter()
                .find(|e| e.fs_type == fs)
                .unwrap_or_else(|| panic!("{mp} {fs}"))
                .to_info()
                .class
        };
        assert_eq!(class_of("/sys", "sysfs"), MountClass::Pseudo);
        assert_eq!(class_of("/proc", "proc"), MountClass::Pseudo);
        assert_eq!(class_of("/dev", "devtmpfs"), MountClass::Pseudo);
        assert_eq!(class_of("/dev/pts", "devpts"), MountClass::Pseudo);
        assert_eq!(class_of("/sys/fs/cgroup", "cgroup2"), MountClass::Pseudo);
        assert_eq!(class_of("/sys/kernel/debug", "debugfs"), MountClass::Pseudo);
        assert_eq!(
            class_of("/proc/sys/fs/binfmt_misc", "binfmt_misc"),
            MountClass::Pseudo
        );
        assert_eq!(
            class_of("/proc/sys/fs/binfmt_misc", "autofs"),
            MountClass::Automount
        );
        assert_eq!(class_of("/mnt/nas", "autofs"), MountClass::Automount);
        assert_eq!(class_of("/mnt/nas", "nfs4"), MountClass::Network);
        assert_eq!(class_of("/mnt/win", "cifs"), MountClass::Network);
        assert_eq!(class_of("/mnt/remote", "fuse.sshfs"), MountClass::Network);
        assert_eq!(class_of("/mnt/plan9", "9p"), MountClass::Network);
        assert_eq!(class_of("/", "ext4"), MountClass::Regular);
        assert_eq!(class_of("/run", "tmpfs"), MountClass::Regular);
        assert_eq!(class_of("/home", "btrfs"), MountClass::Regular);
        assert_eq!(class_of("/mnt/nas", "nfs4"), MountClass::Network);
    }

    // covers: SCAN-017
    #[test]
    fn systemd_automount_and_mounted_filesystem_share_a_mount_point() {
        let entries = parse_mountinfo(SAMPLE).unwrap();
        let nas = find(&entries, "/mnt/nas");
        assert_eq!(nas.len(), 2);
        assert_eq!(nas[0].fs_type, "autofs");
        assert_eq!(nas[0].source, "systemd-1");
        assert!(nas[0].super_options.to_string_lossy().contains("direct"));
        assert_eq!(nas[1].parent_id, nas[0].mount_id);
        assert_eq!(nas[1].source, "nas.lan:/export");
    }

    // covers: PLAT-003
    #[test]
    fn decodes_octal_escapes() {
        let entries = parse_mountinfo(SAMPLE).unwrap();
        let disk = entries.iter().find(|e| e.mount_id == 55).unwrap();
        assert_eq!(
            disk.mount_point.as_os_str().as_bytes(),
            b"/mnt/My Disk\tTab\\Back"
        );
        let lines = entries.iter().find(|e| e.mount_id == 56).unwrap();
        assert_eq!(lines.mount_point.as_os_str().as_bytes(), b"/mnt/two\nlines");
        assert_eq!(lines.source, "/dev/disk/by-label/My Backup");
    }

    // covers: PLAT-003
    #[test]
    fn escapes_may_form_non_utf8_names_and_stray_backslashes_survive() {
        let line = b"1 0 8:1 / /mnt/\\377\\376x rw - ext4 a\\zb\\12 rw\n";
        let entries = parse_mountinfo(line).unwrap();
        assert_eq!(
            entries[0].mount_point.as_os_str().as_bytes(),
            b"/mnt/\xff\xfex"
        );
        // `\z` and the truncated `\12` are not escapes and stay literal.
        assert_eq!(entries[0].source.as_bytes(), b"a\\zb\\12");
    }

    // covers: SCAN-014
    #[test]
    fn tolerates_blank_lines_and_missing_final_newline() {
        let data = b"\n1 0 8:1 / / rw - ext4 /dev/sda1 rw\n\n2 1 0:5 / /dev rw - devtmpfs d rw";
        let entries = parse_mountinfo(data).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].fs_type, "devtmpfs");
    }

    // covers: SCAN-014
    #[test]
    fn rejects_malformed_lines_with_line_number() {
        let cases: &[(&[u8], usize, &str)] = &[
            (b"1 0 8:1 / /", 1, "fewer than 6 fields"),
            (b"x 0 8:1 / / rw - ext4 a rw", 1, "bad mount id"),
            (b"1 0 8-1 / / rw - ext4 a rw", 1, "bad major:minor"),
            (
                b"1 0 8:1 / / rw shared:1 ext4 a rw",
                1,
                "missing '-' separator",
            ),
            (
                b"1 0 8:1 / / rw - ext4 a",
                1,
                "fewer than 3 fields after '-'",
            ),
            (
                b"1 0 8:1 / / rw - ext4 a rw\n2 1 8:1 / /x",
                2,
                "fewer than 6 fields",
            ),
        ];
        for (data, line, reason) in cases {
            let err = parse_mountinfo(data).unwrap_err();
            assert_eq!((err.line, err.reason), (*line, *reason), "{data:?}");
        }
    }

    // covers: SCAN-014
    #[test]
    fn classify_fs_type_defaults_to_regular() {
        for t in [
            "ext4",
            "xfs",
            "btrfs",
            "zfs",
            "overlay",
            "fuse.gvfsd-fuse",
            "erofs",
            "",
        ] {
            assert_eq!(classify_fs_type(OsStr::new(t)), MountClass::Regular, "{t}");
        }
        assert_eq!(classify_fs_type(OsStr::new("nfs")), MountClass::Network);
        assert_eq!(classify_fs_type(OsStr::new("smb3")), MountClass::Network);
        assert_eq!(classify_fs_type(OsStr::new("sshfs")), MountClass::Network);
        assert_eq!(classify_fs_type(OsStr::new("proc")), MountClass::Pseudo);
    }
}
