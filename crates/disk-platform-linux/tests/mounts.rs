//! Mount table and `FsStats` against the real system (testing.md §3: the
//! privileged mount fixtures live in the VM layer, not here).
#![cfg(target_os = "linux")]

mod common;

use std::os::unix::fs::MetadataExt;

use common::{meta, temp_root};
use disk_core::ports::{DirReader, FsStats, FsToken, MountClass, MountTable};
use disk_platform_linux::{
    LinuxDirReader, LinuxFsStats, LinuxMountTable, MOUNTINFO_PATH, parse_mountinfo,
};

// covers: SCAN-014
#[test]
fn real_mountinfo_parses_every_line() {
    let data = std::fs::read(MOUNTINFO_PATH).unwrap();
    let lines = data
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .count();
    let entries = parse_mountinfo(&data).unwrap();
    assert!(lines > 0, "empty mount table");
    assert_eq!(entries.len(), lines, "every line must yield an entry");
    for e in &entries {
        assert!(!e.fs_type.is_empty(), "mount {}", e.mount_id);
        assert!(e.mount_point.is_absolute(), "mount {}", e.mount_id);
    }
    let infos = LinuxMountTable.mounts().unwrap();
    assert!(
        infos.len() >= entries.len().saturating_sub(5),
        "table may change between reads"
    );
}

// covers: SCAN-014
#[test]
fn proc_is_pseudo_in_the_real_table() {
    let mounts = LinuxMountTable.mounts().unwrap();
    if let Some(proc_mount) = mounts
        .iter()
        .find(|m| m.mount_point == std::path::Path::new("/proc"))
    {
        assert_eq!(proc_mount.class, MountClass::Pseudo);
    }
}

// covers: SCAN-014
#[test]
fn mount_table_agrees_with_statx_for_the_temp_directory() {
    let (_tmp, root) = temp_root();
    let reader = LinuxDirReader::new();
    let (entry, _) = reader.root(&root).unwrap();
    let m = meta(&entry);
    let mounts = LinuxMountTable.mounts().unwrap();
    // The mount holding the directory is the one with the longest mount
    // point that is a prefix of its path; the last such entry wins when
    // mounts are stacked on the same point.
    let holder = mounts
        .iter()
        .filter(|mi| root.starts_with(&mi.mount_point))
        .max_by_key(|mi| mi.mount_point.as_os_str().len())
        .map(|best| {
            mounts
                .iter()
                .rev()
                .find(|mi| mi.mount_point == best.mount_point)
                .unwrap()
        })
        .expect("some mount contains the temp directory");
    // On btrfs, st_dev is the subvolume's anonymous device while mountinfo
    // shows the superblock's major:minor, so the two differ by design
    // (observed: /nix/store 0:32 in mountinfo, st_dev 0:35). The scanner only
    // compares mountinfo tokens with each other, so this is not a defect.
    if holder.fs_type != "btrfs" {
        let st_dev = std::fs::metadata(&root).unwrap().dev();
        assert_eq!(
            holder.filesystem,
            FsToken::new(st_dev),
            "major:minor in mountinfo must equal st_dev ({:?})",
            holder.mount_point
        );
    }
    if reader.capabilities().mount_identity {
        assert_eq!(
            holder.token, m.mount,
            "mountinfo mount id must equal statx mnt_id ({:?})",
            holder.mount_point
        );
    }
}

// covers: FS-001
#[test]
fn fs_stats_reports_the_temp_filesystem() {
    let (_tmp, root) = temp_root();
    let space = LinuxFsStats.space(&root).unwrap();
    assert!(space.total > 0);
    assert!(space.used <= space.total);
    assert!(space.available <= space.free);
    assert_eq!(space.reserved, Some(space.free - space.available));
    assert!(LinuxFsStats.space(&root.join("missing")).is_err());
}
