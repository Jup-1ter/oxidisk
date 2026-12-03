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

use disk_core::managed::ManagedRegion;

use crate::map::{Category, ColourScheme, Metric};
use crate::theme::Theme;

/// Directory below the platform config directory.
pub const APP_DIR: &str = "disk-analyzer";

/// File name of the settings file.
pub const FILE_NAME: &str = "settings.toml";

/// Default number of entries of the largest files and directories lists
/// (STAT-001).
pub const DEFAULT_TOP_N: usize = 20;

/// Smallest supported number of entries of the largest lists (STAT-001).
pub const MIN_TOP_N: usize = 1;

/// Largest supported number of entries of the largest lists (STAT-001).
pub const MAX_TOP_N: usize = 1000;

/// Smallest supported fixed histogram bin width, in apparent bytes
/// (STAT-003).
pub const MIN_SIZE_BIN_WIDTH: u64 = 1;

/// Default width used by the UI when switching from log2 to fixed-width bins
/// (STAT-003).
pub const DEFAULT_FIXED_SIZE_BIN_WIDTH: u64 = 1024;

/// Clamps a fixed histogram bin width to at least [`MIN_SIZE_BIN_WIDTH`]
/// (STAT-003).
#[must_use]
pub const fn clamp_size_bin_width(width: u64) -> u64 {
    if width < MIN_SIZE_BIN_WIDTH {
        MIN_SIZE_BIN_WIDTH
    } else {
        width
    }
}

/// Clamps `top_n` to the supported `MIN_TOP_N..=MAX_TOP_N` range (STAT-001).
#[must_use]
pub const fn clamp_top_n(top_n: usize) -> usize {
    if top_n < MIN_TOP_N {
        MIN_TOP_N
    } else if top_n > MAX_TOP_N {
        MAX_TOP_N
    } else {
        top_n
    }
}

/// Persistent application settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Treemap area metric.
    pub metric: Metric,
    /// Treemap colour scheme.
    pub colour: ColourScheme,
    /// Light or dark theme (UX-001).
    pub theme: Theme,
    /// Number of entries of the largest files and directories lists
    /// (STAT-001); clamped to `MIN_TOP_N..=MAX_TOP_N` when loaded and set.
    pub top_n: usize,
    /// Size distribution histogram bin width in apparent bytes (STAT-003).
    ///
    /// `None` (the default) uses log2 bins; `Some(width)` uses fixed-width
    /// linear bins from zero. The width is clamped to at least
    /// [`MIN_SIZE_BIN_WIDTH`] when loaded and set.
    pub size_bin_width: Option<u64>,
    /// Extension to category overrides for the Type scheme (MAP-008).
    pub categories: BTreeMap<String, Category>,
    /// Package extension overrides (MAC-004): `true` adds an extension,
    /// `false` removes a built-in one.
    pub package_extensions: BTreeMap<String, bool>,
    /// Managed regions added by the user (CLEAN-043, PKG-003, ADR-0011 §4).
    /// They are appended to the platform's built-in set; users cannot remove
    /// built-in regions in v1.
    #[serde(rename = "managed_region")]
    pub managed_regions: Vec<ManagedRegionSettings>,
    /// Keys of a newer version; they are reported and dropped on save.
    #[serde(flatten, skip_serializing)]
    pub unknown: BTreeMap<String, toml::Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            metric: Metric::default(),
            colour: ColourScheme::default(),
            theme: Theme::default(),
            top_n: DEFAULT_TOP_N,
            size_bin_width: None,
            categories: BTreeMap::new(),
            package_extensions: BTreeMap::new(),
            managed_regions: Vec::new(),
            unknown: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// Loads settings from `path`; a missing file yields the defaults.
    ///
    /// `top_n` is clamped to `MIN_TOP_N..=MAX_TOP_N` on load, so an old or
    /// hand-edited file cannot produce a list the UI cannot handle (STAT-001).
    ///
    /// # Errors
    /// Returns an error if the file exists but cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, SettingsError> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str::<Self>(&text)
                .map(|mut settings| {
                    settings.top_n = clamp_top_n(settings.top_n);
                    settings.size_bin_width = settings.size_bin_width.map(clamp_size_bin_width);
                    settings
                })
                .map_err(SettingsError::Parse),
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

    /// Usable managed regions added by the user, in file order.
    ///
    /// [`App::new`](crate::App::new) appends them after the platform's
    /// built-in set (ADR-0011 §4); nothing here can remove a built-in region.
    ///
    /// A table whose prefix is empty or not absolute is dropped before
    /// matching and reported as a notice: an empty prefix would manage every
    /// path, and a relative prefix never matches the scanner's absolute paths.
    /// [`Self::invalid_managed_region_prefixes`] lists the dropped prefixes.
    #[must_use]
    pub fn user_managed_regions(&self) -> Vec<ManagedRegion> {
        self.managed_regions
            .iter()
            .filter(|region| region.has_usable_prefix())
            .map(ManagedRegion::from)
            .collect()
    }

    /// Prefixes of the `[[managed_region]]` tables that
    /// [`Self::user_managed_regions`] drops, in file order.
    ///
    /// These regions are not matched: an empty prefix would manage every path,
    /// and a relative prefix never matches a scanned absolute path.
    #[must_use]
    pub fn invalid_managed_region_prefixes(&self) -> Vec<&Path> {
        self.managed_regions
            .iter()
            .filter(|region| !region.has_usable_prefix())
            .map(|region| region.prefix.as_path())
            .collect()
    }
}

/// A user-defined managed region from a `[[managed_region]]` table
/// (ADR-0011 §4, PKG-003).
///
/// The fields mirror [`ManagedRegion`]; `disk-core` has no `serde` dependency,
/// so the settings layer owns this type.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ManagedRegionSettings {
    /// Path prefix of the region; the prefix itself is managed.
    pub prefix: PathBuf,
    /// Owner named in the UI.
    pub owner: String,
    /// Suggested action; empty when the region has none.
    pub hint: String,
    /// Paths inside `prefix` that are not managed.
    pub except: Vec<PathBuf>,
}

impl ManagedRegionSettings {
    /// Whether the prefix can be matched safely: non-empty and absolute.
    fn has_usable_prefix(&self) -> bool {
        !self.prefix.as_os_str().is_empty() && self.prefix.is_absolute()
    }
}

impl From<&ManagedRegionSettings> for ManagedRegion {
    fn from(settings: &ManagedRegionSettings) -> Self {
        Self {
            prefix: settings.prefix.clone(),
            owner: settings.owner.clone(),
            hint: settings.hint.clone(),
            except: settings.except.clone(),
        }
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
            top_n: 7,
            size_bin_width: Some(4096),
            categories: BTreeMap::from([("foo".to_owned(), Category::Cache)]),
            package_extensions: BTreeMap::from([("mybundle".to_owned(), true)]),
            managed_regions: Vec::new(),
            unknown: BTreeMap::new(),
        };
        settings.save(&path).unwrap();
        assert!(path.exists());
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded, settings);
        assert_eq!(loaded.unknown_keys(), Vec::<String>::new());
    }

    // covers: STAT-001, CFG-001
    #[test]
    fn top_n_defaults_and_is_clamped_on_load() {
        assert_eq!(Settings::default().top_n, DEFAULT_TOP_N);

        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        // A partial file without `top_n` keeps the default.
        std::fs::write(&path, "metric = \"apparent\"\n").unwrap();
        assert_eq!(Settings::load(&path).unwrap().top_n, DEFAULT_TOP_N);

        std::fs::write(&path, "top_n = 0\n").unwrap();
        assert_eq!(Settings::load(&path).unwrap().top_n, MIN_TOP_N);

        std::fs::write(&path, "top_n = 5000\n").unwrap();
        assert_eq!(Settings::load(&path).unwrap().top_n, MAX_TOP_N);

        std::fs::write(&path, "top_n = 7\n").unwrap();
        assert_eq!(Settings::load(&path).unwrap().top_n, 7);
    }

    // covers: STAT-003, CFG-001
    #[test]
    fn size_bin_width_defaults_to_log2_and_clamps_on_load() {
        assert_eq!(Settings::default().size_bin_width, None);

        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        std::fs::write(&path, "metric = \"apparent\"\n").unwrap();
        assert_eq!(Settings::load(&path).unwrap().size_bin_width, None);

        std::fs::write(&path, "size_bin_width = 0\n").unwrap();
        assert_eq!(
            Settings::load(&path).unwrap().size_bin_width,
            Some(MIN_SIZE_BIN_WIDTH)
        );

        std::fs::write(&path, "size_bin_width = 4096\n").unwrap();
        assert_eq!(Settings::load(&path).unwrap().size_bin_width, Some(4096));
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

    // covers: PKG-003
    #[test]
    fn managed_region_tables_are_read_and_converted() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            concat!(
                "[[managed_region]]\n",
                "prefix = \"/opt/foo\"\n",
                "owner = \"Foo\"\n",
                "hint = \"use foo clean\"\n",
                "except = [\"/opt/foo/keep\"]\n",
                "\n",
                "[[managed_region]]\n",
                "prefix = \"/opt/bar\"\n",
                "owner = \"Bar\"\n",
            ),
        )
        .unwrap();

        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.managed_regions.len(), 2);
        assert_eq!(
            loaded.managed_regions[0],
            ManagedRegionSettings {
                prefix: PathBuf::from("/opt/foo"),
                owner: "Foo".to_owned(),
                hint: "use foo clean".to_owned(),
                except: vec![PathBuf::from("/opt/foo/keep")],
            }
        );
        assert_eq!(loaded.managed_regions[1].prefix, PathBuf::from("/opt/bar"));
        assert_eq!(loaded.managed_regions[1].hint, "");
        assert_eq!(loaded.managed_regions[1].except, Vec::<PathBuf>::new());

        let regions = loaded.user_managed_regions();
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].owner, "Foo");
        assert!(regions[0].contains(Path::new("/opt/foo/cache")));
        assert!(!regions[0].contains(Path::new("/opt/foo/keep/x")));
        assert!(regions[1].contains(Path::new("/opt/bar")));
    }

    // covers: PKG-003
    #[test]
    fn malformed_managed_region_tables_are_rejected_or_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        std::fs::write(&path, "[[managed_region]]\nprefix = 42\n").unwrap();
        assert!(matches!(
            Settings::load(&path),
            Err(SettingsError::Parse(_))
        ));

        // An unknown key is ignored by serde, so the table has no prefix and
        // is dropped as unusable instead of managing every path.
        std::fs::write(
            &path,
            concat!(
                "[[managed_region]]\n",
                "prefx = \"/opt/foo\"\n",
                "owner = \"Foo\"\n",
                "\n",
                "[[managed_region]]\n",
                "prefix = \"opt/rel\"\n",
                "owner = \"Rel\"\n",
            ),
        )
        .unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.managed_regions.len(), 2);
        assert_eq!(loaded.user_managed_regions(), Vec::new());
        assert_eq!(
            loaded.invalid_managed_region_prefixes(),
            vec![Path::new(""), Path::new("opt/rel")]
        );
    }

    // covers: PKG-003
    #[test]
    fn managed_region_tables_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        let settings = Settings {
            managed_regions: vec![ManagedRegionSettings {
                prefix: PathBuf::from("/opt/foo"),
                owner: "Foo".to_owned(),
                hint: String::new(),
                except: vec![PathBuf::from("/opt/foo/keep")],
            }],
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[[managed_region]]"), "{text}");
        assert_eq!(Settings::load(&path).unwrap(), settings);
    }
}
