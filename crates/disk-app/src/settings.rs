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

use crate::map::{Category, ColourScheme, DEFAULT_OLDER_THAN, MAX_OLDER_THAN, Metric};
use crate::theme::Theme;
use crate::tree::Column;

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

/// Clamps the [`Metric::OlderThan`] threshold to a valid age bucket bound
/// (MAP-003, METR-032).
#[must_use]
pub const fn clamp_older_than(older_than: usize) -> usize {
    if older_than > MAX_OLDER_THAN {
        MAX_OLDER_THAN
    } else {
        older_than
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

/// Tree table column order and visibility (TREE-004).
///
/// Both lists are keyed by the stable [`Column`] identity. Keys of a newer
/// version are dropped on load; columns missing from an older file are
/// appended in the default order by [`Self::order`], so a partial or hand-edited
/// file can never make the table lose a TREE-001 column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TreeColumns {
    /// Display order, including hidden columns so showing one restores its
    /// place.
    #[serde(deserialize_with = "deserialize_column_list")]
    pub order: Vec<Column>,
    /// Columns the user hid; hidden columns keep their data and position.
    #[serde(deserialize_with = "deserialize_column_list")]
    pub hidden: Vec<Column>,
}

impl Default for TreeColumns {
    fn default() -> Self {
        Self {
            order: Column::ALL.to_vec(),
            hidden: Vec::new(),
        }
    }
}

impl TreeColumns {
    /// Every TREE-001 column exactly once, in display order.
    ///
    /// Duplicates are collapsed and columns missing from the persisted order
    /// are appended in the default order.
    #[must_use]
    pub fn order(&self) -> Vec<Column> {
        let mut order = Vec::with_capacity(Column::ALL.len());
        for &column in &self.order {
            if !order.contains(&column) {
                order.push(column);
            }
        }
        for column in Column::ALL {
            if !order.contains(&column) {
                order.push(column);
            }
        }
        order
    }

    /// Columns the tree table shows, in display order (TREE-004).
    ///
    /// Never empty: when a hand-edited file hides every column, the name column
    /// remains so rows keep their identity and the table still renders.
    #[must_use]
    pub fn visible(&self) -> Vec<Column> {
        let mut visible: Vec<Column> = self
            .order()
            .into_iter()
            .filter(|column| !self.hidden.contains(column))
            .collect();
        if visible.is_empty() {
            visible.push(Column::Name);
        }
        visible
    }

    /// Whether `column` is shown by the tree table.
    #[must_use]
    pub fn is_visible(&self, column: Column) -> bool {
        self.visible().contains(&column)
    }

    /// Shows or hides `column`; returns whether the layout changed.
    ///
    /// Hiding the last visible column is refused, so the table always has a
    /// header and every row keeps an identity.
    pub fn set_visible(&mut self, column: Column, visible: bool) -> bool {
        let hidden = self.hidden.contains(&column);
        if visible {
            if !hidden {
                return false;
            }
            self.hidden.retain(|&entry| entry != column);
        } else {
            if hidden {
                return false;
            }
            if self.visible().len() <= 1 {
                return false;
            }
            self.hidden.push(column);
        }
        true
    }

    /// Moves `column` one place left (`left`) or right; returns whether the
    /// layout changed.
    pub fn move_column(&mut self, column: Column, left: bool) -> bool {
        let mut order = self.order();
        let Some(index) = order.iter().position(|&entry| entry == column) else {
            return false;
        };
        let target = if left {
            index.checked_sub(1)
        } else {
            index.checked_add(1).filter(|&index| index < order.len())
        };
        let Some(target) = target else {
            return false;
        };
        order.swap(index, target);
        self.order = order;
        true
    }

    /// Drops duplicate and unknown entries and guarantees one visible column.
    ///
    /// Called on load so a corrupt or hand-edited file cannot leave the table
    /// in a state the UI cannot render (TREE-004).
    fn normalize(&mut self) {
        let order = self.order();
        let mut seen = Vec::new();
        self.hidden.retain(|column| {
            if order.contains(column) && !seen.contains(column) {
                seen.push(*column);
                true
            } else {
                false
            }
        });
        if order.iter().all(|column| self.hidden.contains(column)) {
            self.hidden.clear();
        }
        self.order = order;
    }
}

/// Deserializes a tree-column list tolerantly (TREE-004).
///
/// Unknown column names are dropped instead of failing the whole settings
/// file, so a file written by a newer version keeps loading with the columns
/// this version knows.
fn deserialize_column_list<'de, D>(deserializer: D) -> Result<Vec<Column>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let values = Vec::<toml::Value>::deserialize(deserializer)?;
    Ok(values
        .iter()
        .filter_map(|value| value.as_str())
        .filter_map(Column::from_key)
        .collect())
}

/// Persistent application settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Treemap area metric.
    pub metric: Metric,
    /// Treemap colour scheme.
    pub colour: ColourScheme,
    /// Index into the fixed age bucket bounds of the [`Metric::OlderThan`]
    /// threshold (MAP-003); clamped to `0..=MAX_OLDER_THAN` when loaded and
    /// set.
    pub older_than: usize,
    /// Light or dark theme (UX-001).
    pub theme: Theme,
    /// Number of entries of the largest files and directories lists
    /// (STAT-001); clamped to `MIN_TOP_N..=MAX_TOP_N` when loaded and set.
    pub top_n: usize,
    /// Tree table column order and visibility (TREE-004).
    pub tree_columns: TreeColumns,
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
            older_than: DEFAULT_OLDER_THAN,
            theme: Theme::default(),
            top_n: DEFAULT_TOP_N,
            tree_columns: TreeColumns::default(),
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
                    settings.older_than = clamp_older_than(settings.older_than);
                    settings.tree_columns.normalize();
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
            older_than: 7,
            theme: Theme::Dark,
            top_n: 7,
            tree_columns: TreeColumns::default(),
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

    // covers: MAP-003, METR-032, CFG-001
    #[test]
    fn older_than_defaults_and_is_clamped_on_load() {
        assert_eq!(Settings::default().older_than, DEFAULT_OLDER_THAN);

        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        // A partial file without `older_than` keeps the default.
        std::fs::write(&path, "metric = \"apparent\"\n").unwrap();
        assert_eq!(
            Settings::load(&path).unwrap().older_than,
            DEFAULT_OLDER_THAN
        );

        std::fs::write(&path, "older_than = 999\n").unwrap();
        assert_eq!(Settings::load(&path).unwrap().older_than, MAX_OLDER_THAN);

        std::fs::write(&path, "older_than = 3\n").unwrap();
        assert_eq!(Settings::load(&path).unwrap().older_than, 3);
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

    // covers: TREE-004
    #[test]
    fn tree_columns_default_to_all_visible_in_default_order() {
        let columns = TreeColumns::default();
        assert_eq!(columns.order(), Column::ALL.to_vec());
        assert_eq!(columns.visible(), Column::ALL.to_vec());
        for column in Column::ALL {
            assert!(columns.is_visible(column), "{column:?}");
        }
    }

    // covers: TREE-004, CFG-001
    #[test]
    fn old_and_invalid_tree_column_settings_keep_a_complete_table() {
        // A settings file from before TREE-004 has no table and keeps the
        // default: all eight columns in the default order.
        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "metric = \"apparent\"\n").unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.tree_columns.order(), Column::ALL.to_vec());
        assert_eq!(loaded.tree_columns.visible(), Column::ALL.to_vec());

        // Unknown names and duplicates are dropped and missing columns are
        // appended, so the table still covers every TREE-001 identity.
        std::fs::write(
            &path,
            concat!(
                "[tree_columns]\n",
                "order = [\"modified\", \"future\", \"name\", \"modified\"]\n",
                "hidden = [\"type\", \"future\", \"type\"]\n",
            ),
        )
        .unwrap();
        let loaded = Settings::load(&path).unwrap();
        let order = loaded.tree_columns.order();
        assert_eq!(order.len(), Column::ALL.len());
        assert_eq!(order[0], Column::Modified);
        assert_eq!(order[1], Column::Name);
        for column in Column::ALL {
            assert!(order.contains(&column), "{column:?}");
        }
        assert!(!loaded.tree_columns.is_visible(Column::Type));
        assert_eq!(
            loaded.tree_columns.visible().len(),
            Column::ALL.len().saturating_sub(1)
        );

        // A file that hides every column still leaves a renderable table.
        std::fs::write(
            &path,
            concat!(
                "[tree_columns]\n",
                "order = [\"name\", \"type\", \"allocated\", \"apparent\", ",
                "\"percentage\", \"files\", \"directories\", \"modified\"]\n",
                "hidden = [\"name\", \"type\", \"allocated\", \"apparent\", ",
                "\"percentage\", \"files\", \"directories\", \"modified\"]\n",
            ),
        )
        .unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.tree_columns.visible(), Column::ALL.to_vec());
    }

    // covers: TREE-004
    #[test]
    fn the_last_visible_tree_column_cannot_be_hidden() {
        let mut columns = TreeColumns::default();
        for column in Column::ALL {
            if column != Column::Name {
                assert!(columns.set_visible(column, false), "{column:?}");
            }
        }
        assert!(!columns.set_visible(Column::Name, false));
        assert_eq!(columns.visible(), vec![Column::Name]);
        assert!(columns.set_visible(Column::Type, true));
        assert_eq!(columns.visible(), vec![Column::Name, Column::Type]);
    }

    // covers: TREE-004
    #[test]
    fn tree_column_layout_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        let mut columns = TreeColumns::default();
        assert!(columns.move_column(Column::Modified, true));
        assert!(columns.set_visible(Column::Type, false));
        let settings = Settings {
            tree_columns: columns,
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[tree_columns]"), "{text}");
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded, settings);
        assert_eq!(loaded.tree_columns.order(), settings.tree_columns.order());
        assert!(!loaded.tree_columns.is_visible(Column::Type));
    }
}
