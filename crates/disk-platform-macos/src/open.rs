//! `Opener` through `NSWorkspace` (MAC-007).

use std::io;
use std::path::Path;

use disk_core::ports::Opener;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSArray, NSString, NSURL};

/// Reveals an item in Finder.
#[derive(Debug, Clone, Copy, Default)]
pub struct MacOpener;

impl Opener for MacOpener {
    fn reveal(&self, path: &Path) -> io::Result<()> {
        let path = path.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the path cannot be represented as UTF-8",
            )
        })?;
        let path = NSString::from_str(path);
        let url = NSURL::fileURLWithPath(&path);
        let urls = NSArray::from_retained_slice(&[url]);
        NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&urls);
        Ok(())
    }
}
