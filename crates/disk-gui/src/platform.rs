//! Composition root: the host's platform services (ADR-0015).
//!
//! One `cfg` selects the reader, mount table, metadata reader, filesystem
//! statistics and configuration directories. Other targets get no platform,
//! and the binary reports that instead of starting with a broken scanner.

use disk_app::{Platform, ScanBackend};
use disk_core::ports::{EntryError, EntryErrorKind, MountTable as _};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

#[cfg(target_os = "linux")]
use disk_platform_linux::{
    LinuxConfigDirs as HostConfigDirs, LinuxDirReader as HostDirReader,
    LinuxFsStats as HostFsStats, LinuxMetadata as HostMetadata, LinuxMountTable as HostMountTable,
    LinuxOpener as HostOpener,
};
#[cfg(target_os = "macos")]
use disk_platform_macos::{
    MacConfigDirs as HostConfigDirs, MacDirReader as HostDirReader, MacFsStats as HostFsStats,
    MacMetadata as HostMetadata, MacMountTable as HostMountTable, MacOpener as HostOpener,
};

/// Platform services for the host OS, or `None` when it has no scanner yet.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[must_use]
pub fn platform() -> Option<Platform> {
    Some(
        Platform::new(Box::new(HostScan))
            .with_metadata(Box::new(HostMetadata))
            .with_fs_stats(Box::new(HostFsStats))
            .with_opener(Box::new(HostOpener))
            .with_config(Box::new(HostConfigDirs)),
    )
}

/// Platform services for the host OS, or `None` when it has no scanner yet.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[must_use]
pub fn platform() -> Option<Platform> {
    None
}

/// Blocks the scanning thread with the host reader and mount table.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct HostScan;

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl ScanBackend for HostScan {
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        // Without the table pseudo filesystems would not be recognised, so a
        // failure here is a scan failure rather than a silently different walk.
        let mounts = match HostMountTable.mounts() {
            Ok(mounts) => mounts,
            Err(error) => {
                return ScanOutcome::Failed(EntryError {
                    kind: EntryErrorKind::FilesystemUnavailable,
                    os_code: error.raw_os_error(),
                });
            }
        };
        let reader = HostDirReader::new();
        disk_scan::scan(&reader, &mounts, config, cancel, on_event)
    }
}
