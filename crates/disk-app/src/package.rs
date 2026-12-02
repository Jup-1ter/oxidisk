//! Package (bundle) detection by directory extension (MAC-004).
//!
//! A package is a directory whose last extension is in a configurable list,
//! for example `.app` or `.photoslibrary`. Detection uses the name only, so
//! it costs no extra I/O; the caller decides whether the node is a directory.

use std::collections::HashSet;
use std::ffi::OsStr;

/// Longest extension the table accepts, in bytes.
pub const MAX_EXTENSION: usize = 16;

/// Extensions that mark a directory as a package by default.
///
/// The list covers bundles that macOS treats as a single item in Finder:
/// applications, frameworks, plug-ins, preference panes, Quick Look
/// generators and the media libraries.
const DEFAULTS: &[&str] = &[
    "app",
    "appex",
    "aplibrary",
    "bundle",
    "fcpbundle",
    "framework",
    "imovielibrary",
    "kext",
    "logicx",
    "mdimporter",
    "musiclibrary",
    "photoslibrary",
    "playground",
    "plugin",
    "prefpane",
    "qlgenerator",
    "saver",
    "tvlibrary",
    "xcodeproj",
    "xcworkspace",
    "xpc",
];

/// Set of directory extensions that mark a package (MAC-004).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageTable {
    extensions: HashSet<Box<[u8]>>,
}

impl Default for PackageTable {
    fn default() -> Self {
        let mut table = Self {
            extensions: HashSet::new(),
        };
        for extension in DEFAULTS {
            let _ = table.set_extension(extension, true);
        }
        table
    }
}

impl PackageTable {
    /// Creates the built-in table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a directory name marks a package.
    #[must_use]
    pub fn is_package(&self, name: &OsStr) -> bool {
        let Some(extension) = extension_bytes(name.as_encoded_bytes()) else {
            return false;
        };
        if extension.len() > MAX_EXTENSION {
            return false;
        }
        let mut lower = [0_u8; MAX_EXTENSION];
        for (slot, &byte) in lower.iter_mut().zip(extension) {
            *slot = byte.to_ascii_lowercase();
        }
        self.extensions.contains(&lower[..extension.len()] as &[u8])
    }

    /// Adds (`enabled`) or removes an extension.
    ///
    /// Returns the normalized extension, or `None` if it is empty, not ASCII,
    /// longer than [`MAX_EXTENSION`], or contains a dot or whitespace.
    pub fn set_extension(&mut self, extension: &str, enabled: bool) -> Option<String> {
        let extension = normalize(extension)?;
        let key = extension.as_bytes().to_vec().into_boxed_slice();
        if enabled {
            self.extensions.insert(key);
        } else {
            self.extensions.remove(&key);
        }
        Some(extension)
    }
}

/// Normalizes an extension: no leading dot, ASCII lowercase.
///
/// Returns `None` if the result is empty, not ASCII, longer than
/// [`MAX_EXTENSION`], or contains a dot or whitespace.
#[must_use]
pub fn normalize(extension: &str) -> Option<String> {
    let extension = extension.trim_start_matches('.');
    if extension.is_empty()
        || !extension.is_ascii()
        || extension.len() > MAX_EXTENSION
        || extension.contains(['.', ' ', '\t'])
    {
        return None;
    }
    Some(extension.to_ascii_lowercase())
}

/// The bytes after the last dot, if the name has an extension.
fn extension_bytes(name: &[u8]) -> Option<&[u8]> {
    let dot = name.iter().rposition(|&byte| byte == b'.')?;
    if dot == 0 || dot + 1 == name.len() {
        return None;
    }
    name.get(dot + 1..)
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: MAC-004
    #[test]
    fn built_in_extensions_mark_packages_case_insensitively() {
        let table = PackageTable::new();
        assert!(table.is_package(OsStr::new("Safari.app")));
        assert!(table.is_package(OsStr::new("Photos Library.photoslibrary")));
        assert!(table.is_package(OsStr::new("Plugin.BUNDLE")));
        assert!(!table.is_package(OsStr::new("notes.txt")));
        assert!(!table.is_package(OsStr::new("README")));
        assert!(!table.is_package(OsStr::new(".app")));
        assert!(!table.is_package(OsStr::new("trailing.")));
        assert!(!table.is_package(OsStr::new("archive.tar.gz")));
    }

    // covers: MAC-004
    #[test]
    fn extensions_can_be_added_and_removed() {
        let mut table = PackageTable::new();
        assert_eq!(
            table.set_extension(".MYBUNDLE", true),
            Some("mybundle".to_owned())
        );
        assert!(table.is_package(OsStr::new("x.myBundle")));
        assert_eq!(table.set_extension("app", false), Some("app".to_owned()));
        assert!(!table.is_package(OsStr::new("Safari.app")));
        assert_eq!(table.set_extension("", true), None);
        assert_eq!(table.set_extension("toolongextension12", true), None);
        assert_eq!(table.set_extension("é", true), None);
        assert_eq!(table.set_extension("two.dots", true), None);
        assert_eq!(table.set_extension("two words", true), None);
    }
}
