//! Helpers shared by the integration tests. Real-filesystem tests create
//! everything inside a canonicalized `tempfile` directory and nowhere else.
#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::trivially_copy_pass_by_ref,
    clippy::panic,
    clippy::unnecessary_debug_formatting,
    reason = "test helpers panic on failure by design; each test binary uses a different subset"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use disk_core::ports::{DirReader, RawEntry, RawMeta};
use disk_platform_linux::{LinuxDir, LinuxDirReader};

/// Creates a temporary directory whose path has no symlink components.
pub fn temp_root() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    (tmp, root)
}

/// Fails loudly when permission tests could pass vacuously (testing.md §3):
/// either the process is root, or `chmod 000` does not actually deny access
/// (for example `CAP_DAC_OVERRIDE`).
pub fn require_effective_permissions() {
    assert!(
        !rustix::process::geteuid().is_root(),
        "running as root (euid 0): permission tests would pass vacuously; \
         run the test suite as an unprivileged user"
    );
    let probe = tempfile::tempdir().unwrap();
    let locked = probe.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let readable = fs::read_dir(&locked).is_ok();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        !readable,
        "chmod 000 did not deny reading a directory (CAP_DAC_OVERRIDE?): \
         permission tests would pass vacuously"
    );
}

/// Restores permissions on drop so the temp directory can be removed even if
/// an assertion fails.
pub struct RestoreMode {
    pub path: PathBuf,
}

impl Drop for RestoreMode {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o700));
    }
}

/// Opens `path` as the scan root and lists it.
pub fn list(reader: &LinuxDirReader, path: &Path) -> Vec<RawEntry> {
    let (_, dir) = reader.root(path).unwrap();
    reader.read_dir(&dir.expect("root is a directory")).unwrap()
}

/// Root directory handle of `path`.
pub fn dir_of(reader: &LinuxDirReader, path: &Path) -> LinuxDir {
    reader.root(path).unwrap().1.expect("root is a directory")
}

/// Finds the entry called `name`.
pub fn find(entries: &[RawEntry], name: impl AsRef<std::ffi::OsStr>) -> &RawEntry {
    let name = name.as_ref();
    entries
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("entry {name:?} not listed"))
}

/// Metadata of an entry that must have it.
pub fn meta(entry: &RawEntry) -> &RawMeta {
    entry
        .meta
        .as_ref()
        .unwrap_or_else(|e| panic!("{:?}: {e}", entry.name))
}
