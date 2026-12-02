//! `ConfigDirs` in the macOS Library layout (CFG-001).

use std::path::PathBuf;

use disk_core::ports::ConfigDirs;

/// [`ConfigDirs`] from `HOME`, using `~/Library/Application Support` and
/// `~/Library/Caches`.
#[derive(Debug, Clone, Copy, Default)]
pub struct MacConfigDirs;

impl ConfigDirs for MacConfigDirs {
    fn config_dir(&self) -> Option<PathBuf> {
        home().map(|home| home.join("Library").join("Application Support"))
    }

    fn cache_dir(&self) -> Option<PathBuf> {
        home().map(|home| home.join("Library").join("Caches"))
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: CFG-001
    #[test]
    fn config_and_cache_dirs_use_the_library_layout() {
        let Some(home) = home() else {
            return;
        };
        assert_eq!(
            MacConfigDirs.config_dir(),
            Some(home.join("Library").join("Application Support"))
        );
        assert_eq!(
            MacConfigDirs.cache_dir(),
            Some(home.join("Library").join("Caches"))
        );
    }
}
