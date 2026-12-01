//! Mount policies, pseudo filesystems and automounts (SCAN-014, SCAN-017).

use disk_core::ports::{FsToken, MountClass, MountToken};
use disk_core::snapshot::NodeFlags;

use super::{at, config, exists, node, root, run};
use crate::fake::{DIR_SIZE, FakeFs, FakeFsBuilder};
use crate::{MountPolicy, ScanWarning};

const OTHER: MountToken = MountToken::new(2);
const BIND: MountToken = MountToken::new(3);
const PROC: MountToken = MountToken::new(4);
const AUTO: MountToken = MountToken::new(5);

fn fs_with_mounts() -> FakeFs {
    let mut b = FakeFsBuilder::new();
    b.file("/root_file", 10, Some(4096));
    // Another filesystem.
    b.mount(
        "/mnt/other",
        OTHER,
        FsToken::new(2),
        MountClass::Regular,
        "xfs",
    );
    b.file("/mnt/other/data", 1000, Some(4096));
    // A bind mount of the root filesystem (same FsToken, different mount).
    b.mount(
        "/mnt/bind",
        BIND,
        FsToken::new(1),
        MountClass::Regular,
        "ext4",
    );
    b.file("/mnt/bind/data", 2000, Some(4096));
    // Pseudo filesystem.
    b.mount("/proc", PROC, FsToken::new(4), MountClass::Pseudo, "proc");
    b.file("/proc/cpuinfo", 0, Some(0));
    // Untriggered automount.
    b.mount(
        "/net",
        AUTO,
        FsToken::new(5),
        MountClass::Automount,
        "autofs",
    );
    b.file("/net/host/share", 5, Some(4096));
    b.build().unwrap()
}

// covers: SCAN-014
#[test]
fn stay_on_mount_is_the_default_and_does_not_cross() {
    let fs = fs_with_mounts();
    let cfg = config(3);
    assert_eq!(cfg.mount_policy, MountPolicy::StayOnMount);
    let r = run(&fs, &cfg);
    for (p, flag) in [
        ("/mnt/other", NodeFlags::MOUNT_BOUNDARY),
        ("/mnt/bind", NodeFlags::MOUNT_BOUNDARY),
        ("/proc", NodeFlags::PSEUDO_SKIPPED),
        ("/net", NodeFlags::AUTOMOUNT),
    ] {
        let n = node(&r, at(&r, p));
        assert!(n.flags().contains(flag), "{p}");
        assert_eq!(
            (n.apparent_total(), n.alloc_total(), n.files(), n.dirs()),
            (0, 0, 0, 0),
            "{p}"
        );
        assert!(!fs.was_listed(p), "{p} must not be listed");
        assert_eq!(r.children(at(&r, p)).count(), 0);
    }
    // Recorded with their own size, but nothing counted: root + /mnt + file.
    assert_eq!(root(&r).apparent_total(), 10 + 2 * DIR_SIZE);
    assert_eq!((root(&r).files(), root(&r).dirs()), (1, 2));
    assert!(!root(&r).flags().contains(NodeFlags::INCOMPLETE));
}

// covers: SCAN-014
#[test]
fn stay_on_filesystem_enters_bind_mounts_of_the_same_filesystem_only() {
    let fs = fs_with_mounts();
    let mut cfg = config(2);
    cfg.mount_policy = MountPolicy::StayOnFilesystem;
    let r = run(&fs, &cfg);
    assert!(exists(&r, "/mnt/bind/data"));
    assert!(
        !node(&r, at(&r, "/mnt/bind"))
            .flags()
            .contains(NodeFlags::MOUNT_BOUNDARY)
    );
    assert!(
        node(&r, at(&r, "/mnt/other"))
            .flags()
            .contains(NodeFlags::MOUNT_BOUNDARY)
    );
    assert!(!fs.was_listed("/mnt/other"));
    assert!(
        node(&r, at(&r, "/proc"))
            .flags()
            .contains(NodeFlags::PSEUDO_SKIPPED)
    );
    assert!(
        node(&r, at(&r, "/net"))
            .flags()
            .contains(NodeFlags::AUTOMOUNT)
    );
}

// covers: SCAN-014
#[test]
fn cross_all_enters_regular_mounts_but_not_pseudo_or_automounts() {
    let fs = fs_with_mounts();
    let mut cfg = config(2);
    cfg.mount_policy = MountPolicy::CrossAll;
    let r = run(&fs, &cfg);
    assert!(exists(&r, "/mnt/other/data"));
    assert!(exists(&r, "/mnt/bind/data"));
    assert!(
        node(&r, at(&r, "/proc"))
            .flags()
            .contains(NodeFlags::PSEUDO_SKIPPED)
    );
    assert!(!fs.was_listed("/proc"));
    // SCAN-017: automounts are never entered in M1, whatever the policy.
    assert!(
        node(&r, at(&r, "/net"))
            .flags()
            .contains(NodeFlags::AUTOMOUNT)
    );
    assert!(!fs.was_listed("/net"));
}

// covers: SCAN-014
#[test]
fn pseudo_filesystems_are_entered_only_on_request() {
    let fs = fs_with_mounts();
    let mut cfg = config(2);
    cfg.mount_policy = MountPolicy::CrossAll;
    cfg.include_pseudo = true;
    let r = run(&fs, &cfg);
    assert!(exists(&r, "/proc/cpuinfo"));
    assert!(
        !node(&r, at(&r, "/proc"))
            .flags()
            .contains(NodeFlags::PSEUDO_SKIPPED)
    );

    // include_pseudo does not override a mount policy that forbids crossing.
    let mut cfg = config(2);
    cfg.include_pseudo = true;
    let r = run(&fs, &cfg);
    assert!(
        node(&r, at(&r, "/proc"))
            .flags()
            .contains(NodeFlags::MOUNT_BOUNDARY)
    );
}

// covers: SCAN-014
#[test]
fn scanning_inside_a_mount_uses_that_mount_as_the_boundary() {
    let fs = fs_with_mounts();
    let mut cfg = config(2);
    cfg.root = "/mnt/other".into();
    let r = run(&fs, &cfg);
    assert!(exists(&r, "/data"));
    assert_eq!(root(&r).files(), 1);

    // The root of a pseudo filesystem can be scanned explicitly.
    cfg.root = "/proc".into();
    let r = run(&fs, &cfg);
    assert!(exists(&r, "/cpuinfo"));
}

// covers: SCAN-017
#[test]
fn automount_flag_on_the_entry_is_enough_to_skip_it() {
    let mut b = FakeFsBuilder::new();
    b.file("/auto/inside", 1, Some(4096));
    b.flags(
        "/auto",
        disk_core::ports::EntryFlags {
            automount: true,
            ..Default::default()
        },
    );
    let fs = b.build().unwrap();
    let mut cfg = config(1);
    cfg.mount_policy = MountPolicy::CrossAll;
    let r = run(&fs, &cfg);
    assert!(
        node(&r, at(&r, "/auto"))
            .flags()
            .contains(NodeFlags::AUTOMOUNT)
    );
    assert!(!fs.was_listed("/auto"));
}

// covers: MAC-001
#[test]
fn volume_aliases_are_never_entered() {
    let mut b = FakeFsBuilder::new();
    b.file("/System/Volumes/Data/f", 1, Some(4096));
    b.volume_alias("/System/Volumes/Data");
    let fs = b.build().unwrap();
    let mut cfg = config(1);
    cfg.mount_policy = MountPolicy::CrossAll;
    let r = run(&fs, &cfg);
    assert!(
        node(&r, at(&r, "/System/Volumes/Data"))
            .flags()
            .contains(NodeFlags::MOUNT_BOUNDARY)
    );
    assert!(!fs.was_listed("/System/Volumes/Data"));
}

// covers: SCAN-014
#[test]
fn unknown_mounts_count_as_other_filesystems_and_warn() {
    let mut b = FakeFsBuilder::new();
    b.file("/mystery/f", 1, Some(4096));
    b.mount_token_only("/mystery", MountToken::new(99));
    let fs = b.build().unwrap();

    let mut cfg = config(1);
    cfg.mount_policy = MountPolicy::StayOnFilesystem;
    let r = run(&fs, &cfg);
    assert!(
        node(&r, at(&r, "/mystery"))
            .flags()
            .contains(NodeFlags::MOUNT_BOUNDARY)
    );
    assert_eq!(
        r.warnings(),
        [ScanWarning::UnknownMount {
            path: "/mystery".into()
        }]
    );

    // CrossAll needs no filesystem identity.
    cfg.mount_policy = MountPolicy::CrossAll;
    let r = run(&fs, &cfg);
    assert!(exists(&r, "/mystery/f"));
    assert_eq!(r.warnings(), []);
}
