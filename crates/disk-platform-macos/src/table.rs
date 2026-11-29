//! `MountTable` for macOS.

use std::io;

use disk_core::ports::{MountInfo, MountTable};

use crate::mounts::{VolumeGroup, record_to_info};
use crate::sys;

/// [`MountTable`] backed by `getfsstat(2)` with `MNT_NOWAIT` (spec SCAN-014,
/// SCAN-017, MAC-001; ADR-0003).
///
/// Tokens are the canonical device numbers of [`VolumeGroup`], the same ones
/// [`crate::MacDirReader`] puts into `RawMeta::mount`. The data volume has the
/// same token as the system volume.
#[derive(Debug, Clone, Copy, Default)]
pub struct MacMountTable;

impl MountTable for MacMountTable {
    fn mounts(&self) -> io::Result<Vec<MountInfo>> {
        let records = sys::list_mounts()?;
        let group = VolumeGroup::from_records(&records);
        Ok(records.iter().map(|r| record_to_info(r, group)).collect())
    }
}
