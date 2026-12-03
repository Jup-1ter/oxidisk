//! Real-filesystem tests of the freedesktop.org trash backend (CLEAN-030,
//! CLEAN-031, ADR-0009).
//!
//! Every item lives in a canonicalized `tempfile::TempDir`; the data home is
//! always passed to the constructor, so no test mutates `XDG_DATA_HOME` in the
//! test process.
#![cfg(target_os = "linux")]

mod common;

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use common::{RestoreMode, require_effective_permissions, temp_root};
use disk_core::ports::{
    FsToken, MountClass, MountInfo, MountTable, MountToken, TrashBackend, TrashSupport,
};
use disk_platform_linux::{DeviceProbe, LinuxTrash};

/// Device seam with synthetic `st_dev` values (ADR-0009 Consequences).
struct FakeDevices {
    /// Synthetic `st_dev` for named paths.
    devices: BTreeMap<PathBuf, u64>,
    /// Synthetic `st_dev` for everything else.
    default_device: u64,
}

impl FakeDevices {
    fn new(devices: impl IntoIterator<Item = (PathBuf, u64)>, default_device: u64) -> Self {
        Self {
            devices: devices.into_iter().collect(),
            default_device,
        }
    }
}

impl DeviceProbe for FakeDevices {
    fn device(&self, path: &Path) -> io::Result<u64> {
        Ok(self
            .devices
            .get(path)
            .copied()
            .unwrap_or(self.default_device))
    }
}

/// Mount table seam.
struct FakeMounts(Vec<MountInfo>);

impl MountTable for FakeMounts {
    fn mounts(&self) -> io::Result<Vec<MountInfo>> {
        Ok(self.0.clone())
    }
}

fn mount_at(mount_point: &Path, device: u64) -> MountInfo {
    MountInfo {
        token: MountToken::new(1),
        filesystem: FsToken::new(device),
        mount_point: mount_point.to_path_buf(),
        fs_type: OsString::from("ext4"),
        class: MountClass::Regular,
    }
}

/// Appends `suffix` to a raw name.
fn append(base: &OsStr, suffix: &[u8]) -> OsString {
    let mut bytes = base.as_bytes().to_vec();
    bytes.extend_from_slice(suffix);
    OsString::from_vec(bytes)
}

/// Independent RFC 2396 encoder for the expected `Path=` value.
fn test_percent_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for &byte in bytes {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' | b'/'
            )
        {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    out
}

fn assert_deletion_date(value: &str) {
    assert_eq!(value.len(), 19, "{value:?}");
    let bytes = value.as_bytes();
    assert_eq!(bytes[4], b'-', "{value:?}");
    assert_eq!(bytes[7], b'-', "{value:?}");
    assert_eq!(bytes[10], b'T', "{value:?}");
    assert_eq!(bytes[13], b':', "{value:?}");
    assert_eq!(bytes[16], b':', "{value:?}");
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 7 | 10 | 13 | 16) {
            continue;
        }
        assert!(byte.is_ascii_digit(), "{value:?}");
    }
}

#[expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test helpers panic on failure by design"
)]
fn info_text(path: &Path) -> String {
    String::from_utf8(fs::read(path).unwrap()).expect("the info file is ASCII after encoding")
}

#[expect(
    clippy::unwrap_used,
    reason = "test helpers panic on failure by design"
)]
fn assert_layout_mode(trash: &Path) {
    for directory in [trash.to_path_buf(), trash.join("files"), trash.join("info")] {
        let mode = fs::metadata(&directory).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "{}", directory.display());
    }
}

// covers: CLEAN-030, CLEAN-031
#[test]
fn home_trash_moves_item_and_writes_percent_encoded_info() {
    let (_tmp, root) = temp_root();
    let data_home = root.join("data");
    let item_dir = root.join("work");
    fs::create_dir_all(&item_dir).unwrap();

    let name = OsString::from_vec(b"n\xff a".to_vec());
    let item = item_dir.join(&name);
    fs::write(&item, b"payload").unwrap();

    let trash = LinuxTrash::new(&data_home);
    assert_eq!(
        trash.probe(&item),
        TrashSupport::Feasible {
            same_filesystem: true
        }
    );
    trash.trash(&item).unwrap();

    assert!(!item.exists());
    let trash_dir = data_home.join("Trash");
    assert_eq!(
        fs::read(trash_dir.join("files").join(&name)).unwrap(),
        b"payload"
    );
    assert_layout_mode(&trash_dir);

    let info = trash_dir.join("info").join(append(&name, b".trashinfo"));
    let text = info_text(&info);
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("[Trash Info]"));
    assert_eq!(
        lines.next(),
        Some(format!("Path={}", test_percent_encode(item.as_os_str().as_bytes())).as_str())
    );
    let date = lines.next().expect("DeletionDate line");
    let date = date
        .strip_prefix("DeletionDate=")
        .expect("DeletionDate key");
    assert_deletion_date(date);
    assert_eq!(lines.next(), None);
}

// covers: CLEAN-030
#[test]
fn a_name_collision_picks_dot_2_and_keeps_both_items() {
    let (_tmp, root) = temp_root();
    let data_home = root.join("data");
    let first_dir = root.join("first");
    let second_dir = root.join("second");
    fs::create_dir_all(&first_dir).unwrap();
    fs::create_dir_all(&second_dir).unwrap();
    fs::write(first_dir.join("file"), b"one").unwrap();
    fs::write(second_dir.join("file"), b"two").unwrap();

    let trash = LinuxTrash::new(&data_home);
    trash.trash(&first_dir.join("file")).unwrap();
    trash.trash(&second_dir.join("file")).unwrap();

    let files = data_home.join("Trash").join("files");
    assert_eq!(fs::read(files.join("file")).unwrap(), b"one");
    assert_eq!(fs::read(files.join("file.2")).unwrap(), b"two");
    let info = data_home.join("Trash").join("info");
    assert!(info.join("file.trashinfo").exists());
    assert!(info.join("file.2.trashinfo").exists());
}

// covers: CLEAN-030
#[test]
fn rename_failure_leaves_the_item_and_removes_the_info_file() {
    require_effective_permissions();
    let (_tmp, root) = temp_root();
    let data_home = root.join("data");
    let trash = LinuxTrash::new(&data_home);

    let first = root.join("first");
    fs::write(&first, b"warm up the layout").unwrap();
    trash.trash(&first).unwrap();

    let files = data_home.join("Trash").join("files");
    fs::set_permissions(&files, fs::Permissions::from_mode(0o500)).unwrap();
    let _restore = RestoreMode { path: files };

    let second = root.join("second");
    fs::write(&second, b"must stay").unwrap();
    let error = trash.trash(&second).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(second.exists(), "the item must be left in place");
    assert!(
        !data_home
            .join("Trash")
            .join("info")
            .join("second.trashinfo")
            .exists(),
        "the info file must be removed after a failed rename"
    );
}

// covers: CLEAN-030
#[test]
fn probe_is_infeasible_without_a_same_filesystem_trash() {
    let (_tmp, root) = temp_root();
    let data_home = root.join("data");
    let top = root.join("top");
    fs::create_dir_all(&top).unwrap();
    let item = top.join("file");
    fs::write(&item, b"x").unwrap();

    let trash = LinuxTrash::with_seams(
        &data_home,
        FakeMounts(Vec::new()),
        FakeDevices::new([(top, 1)], 2),
    );
    match trash.probe(&item) {
        TrashSupport::Infeasible { reason } => {
            assert!(reason.contains("no same-filesystem trash"), "{reason}");
        }
        other @ TrashSupport::Feasible { .. } => panic!("expected Infeasible, got {other:?}"),
    }
    assert!(!data_home.exists(), "probe must not create the home trash");
    assert!(trash.trash(&item).is_err());
    assert!(item.exists(), "there must be no permanent fallback");
}

// covers: CLEAN-030
#[test]
fn item_on_another_filesystem_uses_the_top_trash_with_a_relative_path() {
    let (_tmp, root) = temp_root();
    let data_home = root.join("data");
    let top = root.join("top");
    let item_dir = top.join("sub");
    fs::create_dir_all(&item_dir).unwrap();
    let item = item_dir.join("file");
    fs::write(&item, b"x").unwrap();

    let devices = FakeDevices::new([(top.clone(), 1), (item_dir, 1)], 2);
    let trash = LinuxTrash::with_seams(&data_home, FakeMounts(vec![mount_at(&top, 1)]), devices);

    assert_eq!(
        trash.probe(&item),
        TrashSupport::Feasible {
            same_filesystem: true
        }
    );
    let uid = rustix::process::getuid().as_raw();
    let private = top.join(format!(".Trash-{uid}"));
    assert!(!private.exists(), "probe must not create the top trash");

    trash.trash(&item).unwrap();
    assert!(!item.exists());
    assert_eq!(fs::read(private.join("files").join("file")).unwrap(), b"x");
    assert!(!data_home.exists(), "the home trash must not be used");

    let info = info_text(&private.join("info").join("file.trashinfo"));
    assert!(info.lines().any(|line| line == "Path=sub/file"), "{info}");
}

// covers: CLEAN-030
#[test]
fn mountinfo_device_differs_from_the_mount_point_st_dev() {
    let (_tmp, root) = temp_root();
    let data_home = root.join("data");
    let top = root.join("top");
    fs::create_dir_all(&top).unwrap();
    let item = top.join("file");
    fs::write(&item, b"x").unwrap();

    // The btrfs shape (ADR-0003): mountinfo reports the superblock's
    // `major:minor` (99), while the subvolume's `st_dev` is 1 for both the
    // mount point and the item's parent. The mount must be found by the
    // mount point's `st_dev`, not by the mountinfo token.
    let trash = LinuxTrash::with_seams(
        &data_home,
        FakeMounts(vec![mount_at(&top, 99)]),
        FakeDevices::new([(top.clone(), 1)], 2),
    );
    assert_eq!(
        trash.probe(&item),
        TrashSupport::Feasible {
            same_filesystem: true
        }
    );
    trash.trash(&item).unwrap();

    let uid = rustix::process::getuid().as_raw();
    assert_eq!(
        fs::read(top.join(format!(".Trash-{uid}")).join("files").join("file")).unwrap(),
        b"x"
    );
    assert!(!data_home.exists(), "the home trash must not be used");
}

// covers: CLEAN-030
#[test]
fn uses_dot_trash_uid_when_dot_trash_is_a_real_sticky_directory() {
    let (_tmp, root) = temp_root();
    let data_home = root.join("data");
    let top = root.join("top");
    let shared = top.join(".Trash");
    fs::create_dir_all(&shared).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
    let item = top.join("file");
    fs::write(&item, b"x").unwrap();

    let trash = LinuxTrash::with_seams(
        &data_home,
        FakeMounts(vec![mount_at(&top, 1)]),
        FakeDevices::new([(top.clone(), 1)], 2),
    );
    trash.trash(&item).unwrap();

    let uid = rustix::process::getuid().as_raw();
    assert_eq!(
        fs::read(shared.join(uid.to_string()).join("files").join("file")).unwrap(),
        b"x"
    );
    assert!(!top.join(format!(".Trash-{uid}")).exists());
}

// covers: CLEAN-030
#[test]
fn a_symlink_named_dot_trash_is_not_followed() {
    let (_tmp, root) = temp_root();
    let data_home = root.join("data");
    let top = root.join("top");
    let elsewhere = top.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    symlink(&elsewhere, top.join(".Trash")).unwrap();
    let item = top.join("file");
    fs::write(&item, b"x").unwrap();

    let trash = LinuxTrash::with_seams(
        &data_home,
        FakeMounts(vec![mount_at(&top, 1)]),
        FakeDevices::new([(top.clone(), 1)], 2),
    );
    trash.trash(&item).unwrap();

    let uid = rustix::process::getuid().as_raw();
    assert_eq!(
        fs::read(top.join(format!(".Trash-{uid}")).join("files").join("file")).unwrap(),
        b"x"
    );
    assert!(
        !elsewhere.join(uid.to_string()).exists(),
        "the symlinked directory must not receive files"
    );
}

// covers: CLEAN-030
#[test]
fn a_dot_trash_without_the_sticky_bit_falls_back_to_the_private_trash() {
    let (_tmp, root) = temp_root();
    let data_home = root.join("data");
    let top = root.join("top");
    let shared = top.join(".Trash");
    fs::create_dir_all(&shared).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
    let item = top.join("file");
    fs::write(&item, b"x").unwrap();

    let trash = LinuxTrash::with_seams(
        &data_home,
        FakeMounts(vec![mount_at(&top, 1)]),
        FakeDevices::new([(top.clone(), 1)], 2),
    );
    trash.trash(&item).unwrap();

    let uid = rustix::process::getuid().as_raw();
    assert_eq!(
        fs::read(top.join(format!(".Trash-{uid}")).join("files").join("file")).unwrap(),
        b"x"
    );
    assert!(!shared.join(uid.to_string()).exists());
}

// covers: CLEAN-030
#[test]
fn a_symlink_item_is_moved_as_a_link_and_its_target_stays() {
    let (_tmp, root) = temp_root();
    let data_home = root.join("data");
    let target = root.join("target");
    fs::write(&target, b"hello").unwrap();
    let link = root.join("link");
    symlink("target", &link).unwrap();

    let trash = LinuxTrash::new(&data_home);
    assert_eq!(
        trash.probe(&link),
        TrashSupport::Feasible {
            same_filesystem: true
        }
    );
    trash.trash(&link).unwrap();

    assert!(!link.exists(), "the link must be gone");
    assert_eq!(fs::read(&target).unwrap(), b"hello");
    let trashed = data_home.join("Trash").join("files").join("link");
    let metadata = fs::symlink_metadata(&trashed).unwrap();
    assert!(metadata.file_type().is_symlink());
    assert_eq!(fs::read_link(&trashed).unwrap(), Path::new("target"));
}
