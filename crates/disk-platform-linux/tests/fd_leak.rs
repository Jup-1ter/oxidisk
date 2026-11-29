//! Descriptor hygiene (ADR-0002): `read_dir` closes its descriptor before
//! returning. This is its own test binary with a single test, so no other
//! test thread opens descriptors while it counts.
#![cfg(target_os = "linux")]

mod common;

use std::fs;

use common::{dir_of, temp_root};
use disk_core::ports::DirReader;
use disk_platform_linux::LinuxDirReader;

fn open_fds() -> std::io::Result<usize> {
    fs::read_dir("/proc/self/fd").map(Iterator::count)
}

// covers: SCAN-020
#[test]
fn read_dir_does_not_leak_or_hold_descriptors() {
    let (_tmp, root) = temp_root();
    fs::create_dir(root.join("sub")).unwrap();
    for i in 0..50 {
        fs::write(root.join(format!("f{i}")), b"x").unwrap();
    }
    let reader = LinuxDirReader::new();
    let dir = dir_of(&reader, &root);
    // Warm-up so lazily opened descriptors (if any) are counted in the baseline.
    reader.read_dir(&dir).unwrap();
    let before = open_fds().unwrap();
    for _ in 0..200 {
        let _entries = reader.read_dir(&dir).unwrap();
        // Pending handles hold no descriptor.
        let _child = reader.open_child(&dir, "sub".as_ref()).unwrap();
        assert_eq!(open_fds().unwrap(), before);
    }
}
