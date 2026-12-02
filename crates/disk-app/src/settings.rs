//! Settings stored as TOML (CFG-001, ADR-0015).
//!
//! Every field has a default, so a partial file is valid; keys that this
//! version does not know are collected and reported as a notice instead of
//! failing the load. Saves are atomic: a temporary file in the same directory
//! is renamed over the target.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::map::{Category, ColourScheme, Metric};
use crate::theme::Theme;

/// Directory below the platform config directory.
pub const APP_DIR: &str = "disk-analyzer";

/// File name of the settings file.
pub const FILE_NAME: &str = "settings.toml";

/// Persistent application settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Treemap area metric.
    pub metric: Metric,
    /// Treemap colour scheme.
    pub colour: ColourScheme,
    /// Light or dark theme (UX-001).
    pub theme: Theme,
    /// Extension to category overrides for the Type scheme (MAP-008).
    pub categories: BTreeMap<String, Category>,
    /// Package extension overrides (MAC-004): `true` adds an extension,
    /// `false` removes a built-in one.
    pub package_extensions: BTreeMap<String, bool>,
    /// Keys of a newer version; they are reported and dropped on save.
    #[serde(flatten, skip_serializing)]
    pub unknown: BTreeMap<String, toml::Value>,
}

impl Settings {
    /// Loads settings from `path`; a missing file yields the defaults.
    ///
    /// # Errors
    /// Returns an error if the file exists but cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, SettingsError> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(SettingsError::Parse),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(SettingsError::Read(error)),
        }
    }

    /// Writes the settings to `path`, creating the parent directory.
    ///
    /// # Errors
    /// Returns an error if the file cannot be serialized, written or renamed.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut tmp_name = path.file_name().map_or_else(
            || std::ffi::OsString::from(FILE_NAME),
            std::ffi::OsStr::to_os_string,
        );
        tmp_name.push(".tmp");
        let tmp = path.with_file_name(tmp_name);
        std::fs::write(&tmp, text)?;
        if let Err(error) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(error);
        }
        Ok(())
    }

    /// Keys that this version does not know, sorted.
    #[must_use]
    pub fn unknown_keys(&self) -> Vec<String> {
        self.unknown.keys().cloned().collect()
    }
}

/// Location of the settings file for a config directory.
#[must_use]
pub fn path_in(config_dir: &Path) -> PathBuf {
    config_dir.join(APP_DIR).join(FILE_NAME)
}

/// Why the settings file could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// The file exists but cannot be read.
    #[error("cannot read settings: {0}")]
    Read(#[source] io::Error),
    /// The file is not valid TOML or has a wrong value.
    #[error("invalid settings: {0}")]
    Parse(#[source] toml::de::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: CFG-001
    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        let settings = Settings {
            metric: Metric::Files,
            colour: ColourScheme::Age,
            theme: Theme::Dark,
            categories: BTreeMap::from([("foo".to_owned(), Category::Cache)]),
            package_extensions: BTreeMap::from([("mybundle".to_owned(), true)]),
            unknown: BTreeMap::new(),
        };
        settings.save(&path).unwrap();
        assert!(path.exists());
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded, settings);
        assert_eq!(loaded.unknown_keys(), Vec::<String>::new());
    }

    // covers: CFG-001
    #[test]
    fn missing_files_yield_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            Settings::load(&path_in(dir.path())).unwrap(),
            Settings::default()
        );
    }

    // covers: CFG-001
    #[test]
    fn unknown_keys_are_reported_and_not_saved_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            "metric = \"apparent\"\nfuture = 1\nnested = { a = 2 }\n",
        )
        .unwrap();

        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.metric, Metric::Apparent);
        assert_eq!(loaded.unknown_keys(), ["future", "nested"]);

        loaded.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("future"), "{text}");
        assert!(!text.contains("nested"), "{text}");
    }

    // covers: CFG-001
    #[test]
    fn invalid_values_are_parse_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "metric = \"parsecs\"\n").unwrap();
        assert!(matches!(
            Settings::load(&path),
            Err(SettingsError::Parse(_))
        ));
    }
}
