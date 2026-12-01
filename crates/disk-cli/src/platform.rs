//! Platform wiring: the `DirReader` and `MountTable` for the host OS.

use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

/// Runs a scan with the host's reader and mount table.
///
/// # Errors
/// Fails if the mount table cannot be read, or the platform has no reader yet.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn scan(
    config: &ScanConfig,
    cancel: &CancelToken,
    on_event: &(dyn Fn(ScanEvent) + Sync),
) -> anyhow::Result<ScanOutcome> {
    use anyhow::Context as _;
    use disk_core::ports::MountTable as _;
    #[cfg(target_os = "linux")]
    use disk_platform_linux::{LinuxDirReader as HostDirReader, LinuxMountTable as HostMountTable};
    #[cfg(target_os = "macos")]
    use disk_platform_macos::{MacDirReader as HostDirReader, MacMountTable as HostMountTable};

    // Without the table pseudo filesystems would not be recognised.
    let mounts = HostMountTable
        .mounts()
        .context("cannot read the mount table")?;
    let reader = HostDirReader::new();
    Ok(disk_scan::scan(&reader, &mounts, config, cancel, on_event))
}

/// Whether `error` means "this platform has no scanner yet".
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) const fn is_unsupported(_error: &anyhow::Error) -> bool {
    false
}

/// Marker error: no scanner for this platform.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod unsupported {
    /// Marker error: no scanner for this platform.
    #[derive(Debug)]
    pub(super) struct Unsupported;

    impl std::fmt::Display for Unsupported {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("scanning is not supported yet on this platform")
        }
    }

    impl std::error::Error for Unsupported {}
}

/// Always fails: see the `unsupported` module.
///
/// # Errors
/// Always returns the "unsupported" error.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn scan(
    _config: &ScanConfig,
    _cancel: &CancelToken,
    _on_event: &(dyn Fn(ScanEvent) + Sync),
) -> anyhow::Result<ScanOutcome> {
    Err(unsupported::Unsupported.into())
}

/// Whether `error` means "this platform has no scanner yet".
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn is_unsupported(error: &anyhow::Error) -> bool {
    error.is::<unsupported::Unsupported>()
}
