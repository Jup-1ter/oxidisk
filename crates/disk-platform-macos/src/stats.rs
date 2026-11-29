//! `FsStats` for macOS.

use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use disk_core::ports::{FsSpace, FsStats};

use crate::space::space_from_counts;
use crate::sys::c_bytes;

/// [`FsStats`] backed by `statfs(2)` (spec FS-001). See
/// [`space_from_counts`] for what APFS figures mean.
#[derive(Debug, Clone, Copy, Default)]
pub struct MacFsStats;

impl FsStats for MacFsStats {
    fn space(&self, path: &Path) -> io::Result<FsSpace> {
        let st = rustix::fs::statfs(path).map_err(io::Error::from)?;
        let fs_type = c_bytes(&st.f_fstypename);
        Ok(space_from_counts(
            u64::from(st.f_bsize),
            st.f_blocks,
            st.f_bfree,
            st.f_bavail,
            OsStr::from_bytes(&fs_type),
        ))
    }
}
