//! `ConfigDirs` per the XDG Base Directory specification (CFG-001).

use std::path::PathBuf;

use disk_core::ports::ConfigDirs;

/// [`ConfigDirs`] from `XDG_CONFIG_HOME` and `XDG_CACHE_HOME`.
///
/// Relative values are ignored, as the specification requires, and the
/// `~/.config` / `~/.cache` fallbacks need `HOME`.
#[derive(Debug, Clone, Copy, Default)]
pub struct LinuxConfigDirs;

impl ConfigDirs for LinuxConfigDirs {
    fn config_dir(&self) -> Option<PathBuf> {
        xdg_dir("XDG_CONFIG_HOME", ".config")
    }

    fn cache_dir(&self) -> Option<PathBuf> {
        xdg_dir("XDG_CACHE_HOME", ".cache")
    }
}

/// An absolute `var`, or `$HOME/fallback`; `None` without either.
fn xdg_dir(var: &str, fallback: &str) -> Option<PathBuf> {
    if let Some(value) = std::env::var_os(var) {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return Some(path);
        }
    }
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(fallback))
}
