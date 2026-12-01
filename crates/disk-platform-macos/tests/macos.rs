//! Real-filesystem tests of the macOS ports. They compile only on macOS and
//! have NOT been run by any agent: the manual check in `docs/testing.md` §9
//! is pending. Every temporary tree lives in a canonicalized `tempfile`
//! directory (`/var` is a symlink to `/private/var`).
//!
//! Tests that need a location this process may not have (dataless files, a
//! TCC-protected directory) are `#[ignore]` and read their target from an
//! environment variable, so no test ever touches a protected path by itself.
#![cfg(target_os = "macos")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unnecessary_debug_formatting,
    reason = "test helpers panic on failure by design; Debug output keeps raw names visible"
)]

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use disk_core::ports::{
    AccessHint, DirReader, EntryErrorKind, EntryKind, FileId, FsStats, MountClass, MountInfo,
    MountTable, RawEntry, RawMeta,
};
use disk_platform_macos::entry::dev_bits;
use disk_platform_macos::mounts::MNT_LOCAL;
use disk_platform_macos::{MacDirReader, MacFsStats, MacMountTable};

fn temp_root() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    (tmp, root)
}

fn list(reader: &MacDirReader, path: &Path) -> Vec<RawEntry> {
    let (_, dir) = reader.root(path).unwrap();
    reader.read_dir(&dir.expect("a directory")).unwrap()
}

fn find<'a>(entries: &'a [RawEntry], name: &str) -> &'a RawEntry {
    entries
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("entry {name:?} not listed"))
}

fn meta(entry: &RawEntry) -> &RawMeta {
    entry
        .meta
        .as_ref()
        .unwrap_or_else(|e| panic!("{:?}: {e}", entry.name))
}

fn root_meta(reader: &MacDirReader, path: &str) -> RawMeta {
    reader.root(Path::new(path)).unwrap().0.meta.unwrap()
}

fn mounts() -> Vec<MountInfo> {
    MacMountTable.mounts().unwrap()
}

fn mount_at<'a>(table: &'a [MountInfo], point: &str) -> Option<&'a MountInfo> {
    table.iter().find(|m| m.mount_point == Path::new(point))
}

/// Path from the environment, or `None` after a skip notice.
///
/// The manual tests need a fixture on the developer's Mac (a TCC-protected
/// directory, an evicted iCloud file). Without the variable they are skipped
/// rather than failed, so `cargo test -- --ignored` still serves its other
/// purpose (mount tests on disk images, testing.md §9); the notice says how to
/// supply the target.
fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).or_else(|| {
        eprintln!("skipping: set {name}=<path> to run this manual test (testing.md §9)");
        None
    })
}

// covers: SCAN-010, SCAN-011, METR-001, METR-002, METR-010, METR-030
#[test]
fn lists_a_temp_tree_with_metadata() {
    let (_tmp, root) = temp_root();
    fs::write(root.join("data"), vec![7u8; 10_000]).unwrap();
    fs::write(root.join("empty"), b"").unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::hard_link(root.join("data"), root.join("data2")).unwrap();
    symlink("data", root.join("good")).unwrap();
    symlink("missing", root.join("bad")).unwrap();

    let reader = MacDirReader::new();
    let entries = list(&reader, &root);
    assert_eq!(entries.len(), 6);

    let data = find(&entries, "data");
    assert_eq!(data.kind, EntryKind::File);
    let m = meta(data);
    assert_eq!(m.apparent, 10_000);
    assert!(m.allocated.is_some_and(|a| a >= 10_000));
    assert_eq!(m.link_count, Some(2));
    assert_eq!(m.file_id, meta(find(&entries, "data2")).file_id);
    assert!(m.mtime.is_some());
    assert!(m.birth.is_some(), "APFS records a birth time");
    assert!(!m.flags.dataless && !m.flags.automount && !m.flags.volume_alias);

    assert_eq!(meta(find(&entries, "empty")).allocated, Some(0));
    assert_eq!(find(&entries, "sub").kind, EntryKind::Dir);

    let good = find(&entries, "good");
    assert_eq!(good.kind, EntryKind::Symlink);
    let info = meta(good).symlink.as_ref().unwrap();
    assert_eq!(info.target.as_ref().unwrap(), Path::new("data"));
    assert_eq!(info.target_exists, Some(true));
    let bad = meta(find(&entries, "bad")).symlink.as_ref().unwrap();
    assert_eq!(bad.target_exists, Some(false));

    // Everything in one directory is on one mount.
    let own = reader.root(&root).unwrap().0.meta.unwrap();
    for e in &entries {
        assert_eq!(meta(e).mount, own.mount, "{:?}", e.name);
        assert!(!meta(e).flags.mount_point);
    }
}

// covers: SCAN-011
#[test]
fn symlinked_root_is_not_followed() {
    let (_tmp, root) = temp_root();
    fs::create_dir(root.join("real")).unwrap();
    symlink("real", root.join("link")).unwrap();
    let reader = MacDirReader::new();
    let (entry, dir) = reader.root(&root.join("link")).unwrap();
    assert_eq!(entry.kind, EntryKind::Symlink);
    assert!(dir.is_none());
    let dir = reader.root(&root).unwrap().1.unwrap();
    assert!(reader.open_child(&dir, OsStr::new("real")).is_ok());
    // The link is rejected when the child is listed.
    let child = reader.open_child(&dir, OsStr::new("link")).unwrap();
    let err = reader.read_dir(&child).unwrap_err();
    assert_eq!(err.kind, EntryErrorKind::ChangedDuringScan);
}

// covers: SCAN-014
#[test]
fn mount_table_tokens_equal_the_tokens_of_entries() {
    // Assumes f_fsid.val[0] == st_dev (ADR-0003 on macOS); if this fails the
    // mount classes never reach the scanner.
    let table = mounts();
    let reader = MacDirReader::new();
    let (_tmp, root) = temp_root();
    let tmp_token = root_meta(&reader, root.to_str().unwrap()).mount;

    let longest = table
        .iter()
        .filter(|m| root.starts_with(&m.mount_point))
        .max_by_key(|m| m.mount_point.as_os_str().len())
        .expect("some mount contains the temp dir");
    assert_eq!(longest.token, tmp_token, "{longest:?}");

    let slash = mount_at(&table, "/").expect("a mount at /");
    assert_eq!(slash.token, root_meta(&reader, "/").mount);
    assert_eq!(slash.fs_type, "apfs");
    assert_eq!(slash.class, MountClass::Regular);
    assert!(reader.capabilities().mount_identity);
}

// covers: SCAN-014
#[test]
fn devfs_is_pseudo() {
    let table = mounts();
    let dev = mount_at(&table, "/dev").expect("a mount at /dev");
    assert_eq!(dev.fs_type, "devfs");
    assert_eq!(dev.class, MountClass::Pseudo);
    let reader = MacDirReader::new();
    let m = root_meta(&reader, "/dev");
    assert_eq!(m.mount, dev.token);
    assert!(m.flags.mount_point);
}

// covers: MAC-001
#[test]
fn firmlinked_directories_share_the_mount_of_the_system_volume() {
    let table = mounts();
    let data = mount_at(&table, "/System/Volumes/Data").expect("a data volume");
    let reader = MacDirReader::new();
    let st = |p: &str| rustix::fs::stat(p).unwrap();

    // Firmlink targets live on the data volume, so they report its device.
    // That device is not necessarily different from the system volume's;
    // both layouts exist and are handled:
    // - older APFS: `/` has its own device and the firmlink targets have the
    //   data volume's; the merge in `VolumeGroup` maps the latter to the
    //   former;
    // - observed on 2026-12-01 (macOS 26): every member of the volume group
    //   reports the same `st_dev`, and `/` and `/System/Volumes/Data` differ
    //   only in their `statfs` fsid. The merge then has nothing to do.
    let data_dev = dev_bits(st("/System/Volumes/Data").st_dev);
    for p in ["/Users", "/Applications"] {
        assert_eq!(
            dev_bits(st(p).st_dev),
            data_dev,
            "{p} is on the data volume"
        );
    }

    // Tokens: one logical mount, no boundary at the firmlink.
    let slash = root_meta(&reader, "/");
    assert_eq!(slash.mount, data.token);
    for p in ["/Users", "/Applications"] {
        let meta = root_meta(&reader, p);
        assert_eq!(meta.mount, slash.mount, "{p}");
        assert!(!meta.flags.mount_point, "{p}");
        // File identity keeps the raw device: inode numbers are per volume.
        let raw = st(p);
        assert_eq!(
            meta.file_id,
            Some(FileId::new(dev_bits(raw.st_dev), raw.st_ino)),
            "{p}"
        );
    }
}

// covers: MAC-001
#[test]
fn data_volume_is_an_alias_only_when_scanning_from_above() {
    let reader = MacDirReader::new();
    let (_, root_dir) = reader.root(Path::new("/")).unwrap();
    let root_dir = root_dir.unwrap();
    let system = reader
        .open_child(
            &reader.open_child(&root_dir, OsStr::new("System")).unwrap(),
            OsStr::new("Volumes"),
        )
        .unwrap();
    let volumes = reader.read_dir(&system).unwrap();
    for e in &volumes {
        let alias = e.meta.as_ref().is_ok_and(|m| m.flags.volume_alias);
        assert_eq!(alias, e.name == "Data", "{:?}", e.name);
    }

    // Scanning the data volume itself reaches everything once: no alias flags.
    let (_, data) = reader.root(Path::new("/System/Volumes/Data")).unwrap();
    let data = data.unwrap();
    for e in reader.read_dir(&data).unwrap() {
        assert!(!meta(&e).flags.volume_alias, "{:?}", e.name);
    }
    // And so does a scan of a firmlinked directory.
    for e in list(&reader, Path::new("/Users")) {
        assert!(!meta(&e).flags.volume_alias, "{:?}", e.name);
    }
}

// covers: SCAN-017
#[test]
fn autofs_mount_points_are_flagged_and_not_entered() {
    let table = mounts();
    let autofs: Vec<_> = table
        .iter()
        .filter(|m| m.class == MountClass::Automount)
        .collect();
    assert!(
        !autofs.is_empty(),
        "no autofs mount found; a default macOS mounts /System/Volumes/Data/home and /net"
    );
    let reader = MacDirReader::new();
    for m in autofs {
        let meta = reader.root(&m.mount_point).unwrap().0.meta.unwrap();
        assert!(meta.flags.automount, "{:?}", m.mount_point);
        assert!(meta.flags.mount_point, "{:?}", m.mount_point);
        assert_eq!(meta.mount, m.token, "{:?}", m.mount_point);
    }
}

// covers: MAC-002, SCAN-030
#[test]
fn ordinary_permission_denial_is_not_a_privacy_denial() {
    assert!(
        !rustix::process::geteuid().is_root(),
        "running as root: permission tests would pass vacuously"
    );
    let (_tmp, root) = temp_root();
    let locked = root.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let reader = MacDirReader::new();
    let dir = reader.root(&locked).unwrap().1.unwrap();
    let err = reader.read_dir(&dir).unwrap_err();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        err.kind,
        EntryErrorKind::PermissionDenied(Some(AccessHint::Permissions))
    );
}

// covers: MAC-002
#[test]
#[ignore = "manual: needs a TCC-protected directory the test process has no access to"]
fn tcc_protected_directory_gets_the_privacy_hint() {
    // DISK_ANALYZER_TCC_DIR=~/Library/Mail, run from a terminal without Full
    // Disk Access. The directory itself must be listable by `ls -ld`.
    let Some(dir) = env_path("DISK_ANALYZER_TCC_DIR") else {
        return;
    };
    let reader = MacDirReader::new();
    let handle = match reader.root(&dir) {
        Ok((_, Some(d))) => d,
        Ok(_) => panic!("{dir:?} is not a directory"),
        Err(e) => {
            // The denial may already happen on stat.
            assert_eq!(
                e.kind,
                EntryErrorKind::PermissionDenied(Some(AccessHint::PrivacyProtection)),
                "{e:?}"
            );
            return;
        }
    };
    let err = reader.read_dir(&handle).unwrap_err();
    assert_eq!(
        err.kind,
        EntryErrorKind::PermissionDenied(Some(AccessHint::PrivacyProtection)),
        "{err:?}"
    );
}

// covers: MAC-003
#[test]
#[ignore = "manual: needs an evicted (dataless) iCloud Drive or File Provider file"]
fn dataless_file_is_flagged_and_not_materialised() {
    // DISK_ANALYZER_DATALESS_FILE=<an evicted file>; check it stays evicted
    // afterwards with `ls -lO <file>` (flag `dataless`).
    let Some(file) = env_path("DISK_ANALYZER_DATALESS_FILE") else {
        return;
    };
    let reader = MacDirReader::new();
    let entries = list(&reader, file.parent().unwrap());
    let e = find(&entries, file.file_name().unwrap().to_str().unwrap());
    let m = meta(e);
    assert!(m.flags.dataless, "SF_DATALESS not set: wrong bit?");
    assert!(m.apparent > 0);
    assert!(m.allocated.is_some_and(|a| a < m.apparent));
}

// covers: MAC-001, MAC-003
#[test]
#[ignore = "manual probe: prints the facts ADR-0003 relies on (cargo test -- --ignored --nocapture)"]
fn probe_firmlink_facts() {
    for p in [
        "/",
        "/Users",
        "/Applications",
        "/private",
        "/System/Volumes/Data",
        // A path on the sealed system volume and a separate APFS volume:
        // both tell whether firmlinks/the volume group change `st_dev` or
        // whether every volume keeps its own.
        "/usr",
        "/nix",
        "/net",
    ] {
        match rustix::fs::lstat(p) {
            Ok(st) => println!(
                "{p}: st_dev={:#x} st_ino={} st_flags={:#x}",
                dev_bits(st.st_dev),
                st.st_ino,
                st.st_flags
            ),
            Err(e) => println!("{p}: {e}"),
        }
    }
    for m in mounts() {
        println!(
            "{:?} {:?} token={:?} class={:?}",
            m.mount_point, m.fs_type, m.token, m.class
        );
    }
}

// covers: FS-001
#[test]
fn fs_stats_of_the_root_and_a_temp_dir() {
    let (_tmp, root) = temp_root();
    for path in [Path::new("/"), root.as_path()] {
        let s = MacFsStats.space(path).unwrap();
        assert!(s.total > 0, "{path:?}");
        assert!(s.used <= s.total && s.free <= s.total && s.available <= s.total);
        assert_eq!(s.reserved, None, "APFS has no reserved blocks: {path:?}");
    }
    assert_eq!(
        MacFsStats.space(&root.join("none")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}

#[test]
fn constants_match_libc() {
    assert_eq!(i64::from(MNT_LOCAL), i64::from(libc::MNT_LOCAL));
}
