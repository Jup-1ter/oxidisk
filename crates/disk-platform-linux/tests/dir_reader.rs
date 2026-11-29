//! Real-filesystem tests of `LinuxDirReader` (testing.md §2, §3).
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{RestoreMode, dir_of, find, list, meta, require_effective_permissions, temp_root};
use disk_core::ports::{AccessHint, DirReader, EntryErrorKind, EntryKind, FileId};
use disk_platform_linux::LinuxDirReader;
use rustix::fs::{CWD, FileType, Mode, mknodat};

// covers: SCAN-010, METR-001, METR-002
#[test]
fn empty_directory_lists_nothing() {
    let (_tmp, root) = temp_root();
    let reader = LinuxDirReader::new();
    assert_eq!(list(&reader, &root).len(), 0);
}

// covers: SCAN-010, SCAN-012, METR-001, METR-002
#[test]
fn regular_empty_and_hidden_files() {
    let (_tmp, root) = temp_root();
    fs::write(root.join("data"), vec![7u8; 10_000]).unwrap();
    fs::write(root.join("empty"), b"").unwrap();
    fs::write(root.join(".hidden"), b"x").unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    let reader = LinuxDirReader::new();
    let entries = list(&reader, &root);
    assert_eq!(entries.len(), 4);

    let data = find(&entries, "data");
    assert_eq!(data.kind, EntryKind::File);
    let m = meta(data);
    assert_eq!(m.apparent, 10_000);
    assert!(m.allocated.is_some_and(|a| a >= 10_000));
    assert_eq!(m.link_count, Some(1));
    assert!(m.file_id.is_some());
    assert!(m.symlink.is_none());
    assert!(m.mtime.is_some());

    let empty = meta(find(&entries, "empty"));
    assert_eq!(empty.apparent, 0);
    assert_eq!(
        empty.allocated,
        Some(0),
        "empty file: known to be 0, not unknown"
    );

    assert_eq!(find(&entries, ".hidden").kind, EntryKind::File);
    assert_eq!(find(&entries, "sub").kind, EntryKind::Dir);
}

// covers: METR-001, METR-002, SCAN-031
#[test]
fn sparse_file_has_apparent_much_larger_than_allocated() {
    let (_tmp, root) = temp_root();
    let size: u64 = 64 * 1024 * 1024;
    let mut f = File::create(root.join("sparse")).unwrap();
    f.write_all(&[1u8; 4096]).unwrap();
    f.seek(SeekFrom::Start(size - 1)).unwrap();
    f.write_all(&[1u8]).unwrap();
    drop(f);
    let reader = LinuxDirReader::new();
    let entries = list(&reader, &root);
    let m = meta(find(&entries, "sparse"));
    assert_eq!(m.apparent, size);
    let allocated = m.allocated.expect("kernel reports st_blocks");
    assert!(allocated >= 4096, "allocated {allocated}");
    assert!(
        allocated < size / 8,
        "allocated {allocated} is not much smaller than apparent {size}: \
         the temp filesystem does not support sparse files"
    );
    assert_eq!(allocated % 512, 0);
}

// covers: METR-010, SCAN-013
#[test]
fn hard_links_share_file_id_and_report_link_count() {
    let (_tmp, root) = temp_root();
    fs::write(root.join("a"), b"hello").unwrap();
    fs::hard_link(root.join("a"), root.join("b")).unwrap();
    fs::write(root.join("other"), b"hello").unwrap();
    let reader = LinuxDirReader::new();
    let entries = list(&reader, &root);
    let (a, b, other) = (
        meta(find(&entries, "a")),
        meta(find(&entries, "b")),
        meta(find(&entries, "other")),
    );
    assert!(a.file_id.is_some());
    assert_eq!(a.file_id, b.file_id);
    assert_ne!(a.file_id, other.file_id);
    assert_eq!(a.link_count, Some(2));
    assert_eq!(b.link_count, Some(2));
    assert_eq!(other.link_count, Some(1));
}

// covers: METR-010
#[test]
fn file_id_matches_stat_dev_and_ino() {
    use std::os::unix::fs::MetadataExt;
    let (_tmp, root) = temp_root();
    fs::write(root.join("f"), b"x").unwrap();
    let md = fs::symlink_metadata(root.join("f")).unwrap();
    let reader = LinuxDirReader::new();
    let entries = list(&reader, &root);
    assert_eq!(
        meta(find(&entries, "f")).file_id,
        Some(FileId::new(md.dev(), md.ino()))
    );
}

// covers: SCAN-011, SCAN-030
#[test]
fn symlinks_are_not_followed_and_targets_are_read() {
    let (_tmp, root) = temp_root();
    fs::write(root.join("file"), b"12345").unwrap();
    fs::create_dir(root.join("dir")).unwrap();
    fs::write(root.join("dir/inside"), b"x").unwrap();
    symlink("file", root.join("to_file")).unwrap();
    symlink("dir", root.join("to_dir")).unwrap();
    symlink("missing-target", root.join("broken")).unwrap();
    symlink(root.join("file"), root.join("absolute")).unwrap();
    symlink("loop", root.join("loop")).unwrap();
    let reader = LinuxDirReader::new();
    let entries = list(&reader, &root);

    for (name, target, exists) in [
        ("to_file", PathBuf::from("file"), true),
        ("to_dir", PathBuf::from("dir"), true),
        ("broken", PathBuf::from("missing-target"), false),
        ("absolute", root.join("file"), true),
        ("loop", PathBuf::from("loop"), false),
    ] {
        let e = find(&entries, name);
        assert_eq!(e.kind, EntryKind::Symlink, "{name}");
        let m = meta(e);
        // The link's own size is the length of its target, not the target's.
        assert_eq!(m.apparent, target.as_os_str().len() as u64, "{name}");
        let info = m.symlink.as_ref().unwrap_or_else(|| panic!("{name}"));
        assert_eq!(info.target.as_ref().unwrap(), &target, "{name}");
        assert_eq!(info.target_exists, Some(exists), "{name}");
    }
    // The link to a directory is a leaf: listing the root shows no `inside`.
    assert!(entries.iter().all(|e| e.name != "inside"));
    // Regular entries carry no symlink info.
    assert!(meta(find(&entries, "file")).symlink.is_none());
}

// covers: SCAN-011
#[test]
fn symlink_to_directory_cannot_be_opened_as_child() {
    let (_tmp, root) = temp_root();
    fs::create_dir(root.join("real")).unwrap();
    symlink("real", root.join("link")).unwrap();
    let reader = LinuxDirReader::new();
    let parent = dir_of(&reader, &root);
    let link = reader.open_child(&parent, OsStr::new("link")).unwrap();
    let err = reader.read_dir(&link).unwrap_err();
    assert_eq!(err.kind, EntryErrorKind::ChangedDuringScan);
}

// covers: SCAN-010
#[test]
fn fifo_and_socket_are_special_and_not_opened() {
    let (_tmp, root) = temp_root();
    // Opening a FIFO for reading would block forever; this test finishing
    // shows the reader never opens it.
    mknodat(
        CWD,
        root.join("fifo"),
        FileType::Fifo,
        Mode::from_bits_truncate(0o600),
        0,
    )
    .unwrap();
    let _listener = UnixListener::bind(root.join("sock")).unwrap();
    let reader = LinuxDirReader::new();
    let entries = list(&reader, &root);
    for name in ["fifo", "sock"] {
        let e = find(&entries, name);
        assert_eq!(e.kind, EntryKind::Special, "{name}");
        assert!(e.meta.is_ok(), "{name}");
    }
}

// covers: PLAT-003, SCAN-010
#[test]
fn unusual_names_round_trip_as_bytes() {
    let (_tmp, root) = temp_root();
    let names: Vec<OsString> = vec![
        OsString::from_vec(b"bad-\xff\xfe-utf8".to_vec()),
        OsString::from_vec(b"\x80".to_vec()),
        OsString::from("with space"),
        OsString::from(" leading and trailing "),
        OsString::from("new\nline"),
        OsString::from("tab\there"),
        OsString::from("bell\x07ctl\x1b[0m"),
        OsString::from("quote\"'`$(x)*?[a]"),
        OsString::from("back\\slash"),
        OsString::from("-dash"),
        OsString::from("юникод-名前-🦀-é"),
        OsString::from("e\u{301}"), // decomposed é, distinct from the precomposed form
        OsString::from("\u{e9}"),
        OsString::from("..."),
        OsString::from("x".repeat(255)),
    ];
    for n in &names {
        fs::write(root.join(n), n.as_bytes()).unwrap();
    }
    let reader = LinuxDirReader::new();
    let entries = list(&reader, &root);
    assert_eq!(entries.len(), names.len());
    for n in &names {
        let e = find(&entries, n);
        assert_eq!(meta(e).apparent, n.len() as u64, "{n:?}");
    }
}

// covers: SCAN-010, SCAN-020
#[test]
fn wide_directory_lists_every_entry_once() {
    let (_tmp, root) = temp_root();
    for i in 0..3000 {
        File::create(root.join(format!("f{i:05}"))).unwrap();
    }
    let reader = LinuxDirReader::new();
    let entries = list(&reader, &root);
    assert_eq!(entries.len(), 3000);
    let mut names: Vec<_> = entries.iter().map(|e| e.name.clone()).collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 3000);
    assert!(entries.iter().all(|e| e.meta.is_ok()));
}

// covers: METR-030, METR-031
#[test]
fn mtime_is_reported_exactly() {
    let (_tmp, root) = temp_root();
    let f = File::create(root.join("old")).unwrap();
    let when = UNIX_EPOCH + Duration::new(1_000_000_000, 123_000_000);
    f.set_modified(when).unwrap();
    drop(f);
    let reader = LinuxDirReader::new();
    let entries = list(&reader, &root);
    let m = meta(find(&entries, "old"));
    assert_eq!(m.mtime, Some(when));
    if let Some(birth) = m.birth {
        assert!(birth <= SystemTime::now() + Duration::from_secs(60));
    }
}

// covers: PLAT-004, METR-030
#[test]
fn capabilities_match_reported_values() {
    let (_tmp, root) = temp_root();
    fs::write(root.join("f"), b"x").unwrap();
    let reader = LinuxDirReader::new();
    let caps = reader.capabilities();
    assert!(caps.allocated_size);
    assert!(!caps.dataless_detection);
    let entries = list(&reader, &root);
    let m = meta(find(&entries, "f"));
    assert!(m.allocated.is_some());
    assert!(!m.flags.dataless);
    // The probe is made on `/`; the temp filesystem may differ, so only the
    // direction "entry has birth => capability was probed" is not asserted.
    eprintln!(
        "sandbox: mount_identity={} birth_time={} entry_birth={}",
        caps.mount_identity,
        caps.birth_time,
        m.birth.is_some()
    );
}

// covers: SCAN-014
#[test]
fn entries_in_one_directory_share_mount_token_and_are_not_mount_points() {
    let (_tmp, root) = temp_root();
    fs::create_dir(root.join("d")).unwrap();
    fs::write(root.join("d/f"), b"x").unwrap();
    fs::write(root.join("f"), b"x").unwrap();
    let reader = LinuxDirReader::new();
    let (root_entry, dir) = reader.root(&root).unwrap();
    let root_mount = meta(&root_entry).mount;
    let top = reader.read_dir(&dir.unwrap()).unwrap();
    let child = reader
        .open_child(&dir_of(&reader, &root), OsStr::new("d"))
        .unwrap();
    let nested = reader.read_dir(&child).unwrap();
    for e in top.iter().chain(&nested) {
        let m = meta(e);
        assert_eq!(m.mount, root_mount, "{:?}", e.name);
        assert!(!m.flags.mount_point, "{:?}", e.name);
        assert!(!m.flags.automount, "{:?}", e.name);
    }
}

// covers: SCAN-014, SCAN-017
#[test]
fn mount_points_below_slash_are_flagged() {
    let reader = LinuxDirReader::new();
    let entries = list(&reader, Path::new("/"));
    // `/proc` is a separate mount in every environment that has it, and has
    // its own st_dev, so the flag must be set with or without STATX_MNT_ID.
    if let Some(proc_entry) = entries.iter().find(|e| e.name == "proc") {
        let m = meta(proc_entry);
        assert!(m.flags.mount_point, "/proc must be a mount point");
        assert!(!m.flags.automount);
    }
    let (root_entry, _) = reader.root(Path::new("/proc")).unwrap();
    if reader.capabilities().mount_identity {
        assert!(
            meta(&root_entry).flags.mount_point,
            "root() reports a mount root through STATX_ATTR_MOUNT_ROOT"
        );
    }
}

// covers: SCAN-011, SCAN-001
#[test]
fn symlink_as_scan_root_is_reported_as_symlink_without_handle() {
    let (_tmp, root) = temp_root();
    fs::create_dir(root.join("real")).unwrap();
    fs::write(root.join("real/f"), b"x").unwrap();
    symlink("real", root.join("link")).unwrap();
    symlink("nowhere", root.join("dangling")).unwrap();
    let reader = LinuxDirReader::new();

    let (entry, dir) = reader.root(&root.join("link")).unwrap();
    assert_eq!(entry.kind, EntryKind::Symlink);
    assert!(dir.is_none());
    assert_eq!(entry.name, "link");
    let info = meta(&entry).symlink.as_ref().unwrap();
    assert_eq!(info.target.as_ref().unwrap(), Path::new("real"));
    assert_eq!(info.target_exists, Some(true));

    let (entry, dir) = reader.root(&root.join("dangling")).unwrap();
    assert_eq!(entry.kind, EntryKind::Symlink);
    assert!(dir.is_none());
    assert_eq!(
        meta(&entry).symlink.as_ref().unwrap().target_exists,
        Some(false)
    );
}

// covers: SCAN-001, SCAN-030
#[test]
fn root_of_each_kind() {
    let (_tmp, root) = temp_root();
    fs::write(root.join("file"), b"abc").unwrap();
    let reader = LinuxDirReader::new();

    let (entry, dir) = reader.root(&root).unwrap();
    assert_eq!(entry.kind, EntryKind::Dir);
    assert!(dir.is_some());

    let (entry, dir) = reader.root(&root.join("file")).unwrap();
    assert_eq!(entry.kind, EntryKind::File);
    assert_eq!(meta(&entry).apparent, 3);
    assert!(dir.is_none());

    let err = reader.root(&root.join("missing")).unwrap_err();
    assert_eq!(err.kind, EntryErrorKind::NotFound);
    assert_eq!(err.os_code, Some(libc_enoent()));
}

const fn libc_enoent() -> i32 {
    2
}

// covers: SCAN-001
#[test]
fn relative_root_path_works() {
    let reader = LinuxDirReader::new();
    let (entry, dir) = reader.root(Path::new(".")).unwrap();
    assert_eq!(entry.kind, EntryKind::Dir);
    assert!(dir.is_some());
}

// covers: SCAN-030
#[test]
fn unreadable_directory_is_permission_denied() {
    require_effective_permissions();
    let (_tmp, root) = temp_root();
    let locked = root.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("inside"), b"x").unwrap();
    let reader = LinuxDirReader::new();

    // The parent lists the directory fine; only descending fails.
    let top = list(&reader, &root);
    assert_eq!(find(&top, "locked").kind, EntryKind::Dir);

    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let _restore = RestoreMode {
        path: locked.clone(),
    };
    let parent = dir_of(&reader, &root);
    let child = reader.open_child(&parent, OsStr::new("locked")).unwrap();
    let err = reader.read_dir(&child).unwrap_err();
    assert_eq!(
        err.kind,
        EntryErrorKind::PermissionDenied(Some(AccessHint::Permissions))
    );
    assert_eq!(err.os_code, Some(13));

    // As a scan root, the directory itself can still be stat'ed (the parent
    // is searchable) but not listed.
    let (entry, dir) = reader.root(&locked).unwrap();
    assert_eq!(entry.kind, EntryKind::Dir);
    let err = reader.read_dir(&dir.unwrap()).unwrap_err();
    assert!(matches!(err.kind, EntryErrorKind::PermissionDenied(_)));
}

// covers: SCAN-030, SCAN-033
#[test]
fn listable_but_not_searchable_directory_gives_per_entry_errors() {
    require_effective_permissions();
    let (_tmp, root) = temp_root();
    let dir = root.join("readonly");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("a"), b"x").unwrap();
    fs::write(dir.join("b"), b"x").unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o400)).unwrap();
    let _restore = RestoreMode { path: dir.clone() };
    let reader = LinuxDirReader::new();
    let (_, handle) = reader.root(&dir).unwrap();
    let entries = reader.read_dir(&handle.unwrap()).unwrap();
    assert_eq!(entries.len(), 2);
    for e in &entries {
        let err = e.meta.as_ref().unwrap_err();
        assert_eq!(
            err.kind,
            EntryErrorKind::PermissionDenied(Some(AccessHint::Permissions)),
            "{:?}",
            e.name
        );
        // Name known, type unknown from the listing or from d_type: never
        // opened as a directory unless the filesystem said so.
        assert!(matches!(e.kind, EntryKind::File | EntryKind::Special));
    }
}

// covers: SCAN-016, SCAN-030
#[test]
fn directory_removed_or_replaced_after_listing() {
    let (_tmp, root) = temp_root();
    fs::create_dir(root.join("gone")).unwrap();
    fs::create_dir(root.join("swapped")).unwrap();
    fs::create_dir(root.join("elsewhere")).unwrap();
    fs::write(root.join("elsewhere/secret"), b"x").unwrap();
    let reader = LinuxDirReader::new();
    let parent = dir_of(&reader, &root);
    let gone = reader.open_child(&parent, OsStr::new("gone")).unwrap();
    let swapped = reader.open_child(&parent, OsStr::new("swapped")).unwrap();
    let file = {
        fs::write(root.join("becomes-file"), b"x").unwrap();
        reader
            .open_child(&parent, OsStr::new("becomes-file"))
            .unwrap()
    };

    fs::remove_dir(root.join("gone")).unwrap();
    fs::remove_dir(root.join("swapped")).unwrap();
    symlink("elsewhere", root.join("swapped")).unwrap();

    assert_eq!(
        reader.read_dir(&gone).unwrap_err().kind,
        EntryErrorKind::NotFound
    );
    assert_eq!(
        reader.read_dir(&swapped).unwrap_err().kind,
        EntryErrorKind::ChangedDuringScan,
        "a symlink swapped in for a directory must not be followed"
    );
    assert_eq!(
        reader.read_dir(&file).unwrap_err().kind,
        EntryErrorKind::ChangedDuringScan
    );
}

// covers: SCAN-010
#[test]
fn nested_traversal_via_open_child() {
    let (_tmp, root) = temp_root();
    fs::create_dir_all(root.join("a/b/c")).unwrap();
    fs::write(root.join("a/b/c/leaf"), b"1234").unwrap();
    let reader = LinuxDirReader::new();
    let mut dir = dir_of(&reader, &root);
    for name in ["a", "b", "c"] {
        let entries = reader.read_dir(&dir).unwrap();
        assert_eq!(find(&entries, name).kind, EntryKind::Dir);
        dir = reader.open_child(&dir, OsStr::new(name)).unwrap();
    }
    let entries = reader.read_dir(&dir).unwrap();
    assert_eq!(meta(find(&entries, "leaf")).apparent, 4);
    assert_eq!(dir.path(), root.join("a/b/c"));
}
