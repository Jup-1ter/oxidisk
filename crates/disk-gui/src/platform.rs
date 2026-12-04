//! Composition root: the host's platform services (ADR-0015).
//!
//! One `cfg` selects the reader, mount table, metadata reader, filesystem
//! statistics and configuration directories. Other targets get no platform,
//! and the binary reports that instead of starting with a broken scanner.

#[cfg(target_os = "linux")]
use std::sync::Arc;

use disk_app::{Platform, ScanBackend};
use disk_core::ports::{EntryError, EntryErrorKind, MountTable as _};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

#[cfg(target_os = "linux")]
use std::path::Path;

#[cfg(target_os = "linux")]
use disk_platform_linux::{
    LinuxConfigDirs as HostConfigDirs, LinuxDirReader as HostDirReader,
    LinuxFsStats as HostFsStats, LinuxMetadata as HostMetadata, LinuxMountTable as HostMountTable,
    LinuxOpener as HostOpener, LinuxTrash, UnixRemover, builtin_managed_regions,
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
    let platform = Platform::new(Box::new(HostScan))
        .with_metadata(Box::new(HostMetadata))
        .with_fs_stats(Box::new(HostFsStats))
        .with_mounts(Box::new(HostMountTable))
        .with_opener(Box::new(HostOpener))
        .with_config(Box::new(HostConfigDirs));
    // Linux has built-in regions and a guarded remover; macOS keeps the empty
    // default and no destructive path while it is suspended (ADR-0016,
    // PLAT-004).
    #[cfg(target_os = "linux")]
    let platform = platform
        .with_managed_regions(builtin_managed_regions(Path::new("/")))
        .with_remover(Arc::new(UnixRemover::new()))
        .with_cleanup_enabled(true);
    #[cfg(target_os = "linux")]
    let platform = match LinuxTrash::from_env() {
        Some(trash) => platform.with_trash(Arc::new(trash)),
        None => platform,
    };
    Some(platform)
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    // covers: CLEAN-043
    #[test]
    fn the_linux_platform_carries_the_builtin_regions_with_all_hints() {
        let platform = platform().expect("linux has a platform");
        let hints: Vec<&str> = platform
            .managed_regions
            .regions()
            .iter()
            .map(|region| region.hint.as_str())
            .collect();
        assert_eq!(hints, ["use nix-collect-garbage", "", "", ""]);
    }
}
