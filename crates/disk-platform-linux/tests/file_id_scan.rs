//! The scanned `FileId` carries the Linux device (METR-010, METR-011,
//! CLEAN-041).
//!
//! Real-filesystem test: everything is created inside a `tempfile` directory.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

mod common;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::MetadataExt;

use common::temp_root;
use disk_core::ports::{FileId, MountTable};
use disk_core::snapshot::{NodeId, Snapshot};
use disk_platform_linux::{LinuxDirReader, LinuxMountTable};
use disk_scan::{CancelToken, ScanConfig, ScanOutcome};

/// The snapshot child of `parent` called `name`.
fn child(snapshot: &Snapshot, parent: NodeId, name: &str) -> NodeId {
    snapshot
        .children(parent)
        .find(|&id| snapshot.name(id) == Some(OsStr::new(name)))
        .unwrap_or_else(|| panic!("no node {name}"))
}

// covers: METR-010, METR-011, CLEAN-041
#[test]
fn scanned_file_id_is_lstat_device_and_inode() {
    let (_tmp, root) = temp_root();
    fs::create_dir(root.join("dir")).unwrap();
    fs::write(root.join("a"), b"hello").unwrap();
    // A second name makes `a` a hard-link candidate, so the snapshot keeps
    // its identity (ADR-0005 item 6). The `nlink > 1` condition is unchanged.
    fs::hard_link(root.join("a"), root.join("b")).unwrap();

    let mounts = LinuxMountTable.mounts().unwrap();
    let config = ScanConfig::new(&root);
    let out = disk_scan::scan(
        &LinuxDirReader::new(),
        &mounts,
        &config,
        &CancelToken::new(),
        &|_| {},
    );
    let ScanOutcome::Completed(snapshot) = out else {
        panic!("scan did not complete: {out:?}");
    };

    // The volume field is `st_dev` and the index is `st_ino` (ADR-0005 item
    // 10); the `FileId` fields are private, so compare with `FileId::new`.
    let file = child(&snapshot, NodeId::ROOT, "a");
    let md = fs::symlink_metadata(root.join("a")).unwrap();
    assert_eq!(
        snapshot.file_id(file),
        Some(FileId::new(md.dev(), md.ino()))
    );

    // Directories always keep their identity (ADR-0005 item 6).
    let dir = child(&snapshot, NodeId::ROOT, "dir");
    let md = fs::symlink_metadata(root.join("dir")).unwrap();
    assert_eq!(snapshot.file_id(dir), Some(FileId::new(md.dev(), md.ino())));
}
