//! `Opener` through `xdg-open` (MAC-007).
//!
//! `org.freedesktop.FileManager1.ShowItems` would select the item, but that
//! D-Bus interface is not approved yet; opening the parent directory in the
//! default file manager is enough to show where the item is.

use std::io;
use std::path::Path;
use std::process::Command;

use disk_core::ports::Opener;

/// Reveals an item by opening its parent directory.
#[derive(Debug, Clone, Copy, Default)]
pub struct LinuxOpener;

impl Opener for LinuxOpener {
    fn reveal(&self, path: &Path) -> io::Result<()> {
        // `xdg-open` returns immediately after starting the file manager, so
        // the UI does not wait; a detached thread reaps the child.
        let mut child = Command::new("xdg-open").arg(reveal_target(path)).spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

/// Directory that `xdg-open` should show for `path`.
fn reveal_target(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: MAC-007
    #[test]
    fn reveal_opens_the_parent_directory() {
        assert_eq!(reveal_target(Path::new("/a/b")), Path::new("/a"));
        assert_eq!(reveal_target(Path::new("/a")), Path::new("/"));
        assert_eq!(reveal_target(Path::new("/")), Path::new("/"));
        assert_eq!(reveal_target(Path::new("relative")), Path::new("relative"));
    }
}
