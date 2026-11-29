//! `FsStats` for Linux.

use std::io;
use std::path::Path;

use disk_core::ports::{FsSpace, FsStats};

/// [`FsStats`] backed by `statvfs(3)` (spec FS-001).
#[derive(Debug, Clone, Copy, Default)]
pub struct LinuxFsStats;

impl FsStats for LinuxFsStats {
    fn space(&self, path: &Path) -> io::Result<FsSpace> {
        disk_platform_unix::statvfs_space(path)
    }
}
