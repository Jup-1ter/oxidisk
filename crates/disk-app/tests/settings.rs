//! Settings load, save and category override tests (testing.md §5, T4.5).
//!
//! Covers: CFG-001, MAP-008, UX-001.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use disk_app::settings::{self, Settings};
use disk_app::text::Msg;
use disk_app::{
    App, Category, ColourScheme, Column, Command, MAX_OLDER_THAN, Metric, Platform, ScanBackend,
    SettingsError, Theme,
};
use disk_core::ports::{ConfigDirs, MountInfo};
#[cfg(target_os = "linux")]
use disk_platform_linux::builtin_managed_regions;
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

struct FakeBackend {
    fs: FakeFs,
    mounts: Vec<MountInfo>,
}

impl ScanBackend for FakeBackend {
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        disk_scan::scan(&self.fs, &self.mounts, config, cancel, on_event)
    }
}

struct TestConfig {
    dir: PathBuf,
}

impl ConfigDirs for TestConfig {
    fn config_dir(&self) -> Option<PathBuf> {
        Some(self.dir.clone())
    }

    fn cache_dir(&self) -> Option<PathBuf> {
        None
    }
}

fn fake_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a").file("/a/f", 1, Some(1));
    builder.build().unwrap()
}

fn app_with(dir: &Path) -> App {
    let fs = fake_fs();
    let mounts = fs.mounts().to_vec();
    App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts })).with_config(Box::new(TestConfig {
            dir: dir.to_path_buf(),
        })),
        Arc::new(|| {}),
    )
}

fn has_notice(app: &App, msg: Msg) -> bool {
    app.state().messages.iter().any(|notice| notice.msg == msg)
}

#[test]
fn settings_round_trip_and_restore_the_ui_state() {
    // covers: CFG-001, MAP-008
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with(dir.path());
    assert_eq!(
        app.settings_path(),
        Some(settings::path_in(dir.path()).as_path())
    );
    assert_eq!(app.state().settings, Settings::default());

    app.handle(Command::SetMetric(Metric::Files));
    app.handle(Command::SetColourScheme(ColourScheme::Age));
    app.handle(Command::SetTheme(Theme::Dark));
    app.handle(Command::SetSizeBinWidth(Some(4096)));
    assert!(app.set_category("foo", Category::Cache));
    assert!(!app.set_category("", Category::Cache));
    assert!(!app.set_category("this-extension-is-too-long", Category::Cache));

    app.handle(Command::SaveSettings);
    assert!(has_notice(&app, Msg::SettingsSaved));
    let path = settings::path_in(dir.path());
    assert!(path.exists());

    let loaded = Settings::load(&path).unwrap();
    assert_eq!(loaded.metric, Metric::Files);
    assert_eq!(loaded.colour, ColourScheme::Age);
    assert_eq!(loaded.theme, Theme::Dark);
    assert_eq!(loaded.size_bin_width, Some(4096));
    assert_eq!(loaded.categories.get("foo"), Some(&Category::Cache));
    assert_eq!(loaded.categories.len(), 1, "only overrides are stored");

    let restored = app_with(dir.path());
    assert_eq!(restored.state().map.metric, Metric::Files);
    assert_eq!(restored.state().map.colour, ColourScheme::Age);
    assert_eq!(restored.state().theme, Theme::Dark);
    assert_eq!(restored.state().settings.size_bin_width, Some(4096));
    assert_eq!(restored.categories().category_of(b"x.foo"), Category::Cache);
}

// covers: MAP-003, METR-032, CFG-001
#[test]
fn older_than_threshold_is_clamped_by_the_command_and_persisted() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with(dir.path());

    app.handle(Command::SetOlderThan(3));
    assert_eq!(app.state().map.older_than, 3);
    assert_eq!(app.state().settings.older_than, 3);

    app.handle(Command::SetOlderThan(usize::MAX));
    assert_eq!(app.state().map.older_than, MAX_OLDER_THAN);
    assert_eq!(app.state().settings.older_than, MAX_OLDER_THAN);

    app.handle(Command::SetOlderThan(3));
    app.handle(Command::SaveSettings);
    assert!(has_notice(&app, Msg::SettingsSaved));

    let path = settings::path_in(dir.path());
    assert_eq!(Settings::load(&path).unwrap().older_than, 3);
    let restored = app_with(dir.path());
    assert_eq!(restored.state().map.older_than, 3);
    assert_eq!(restored.state().settings.older_than, 3);
}

#[test]
fn unknown_keys_are_reported_and_not_written_back() {
    // covers: CFG-001
    let dir = tempfile::tempdir().unwrap();
    let path = settings::path_in(dir.path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "metric = \"apparent\"\nfuture = 1\n").unwrap();

    let mut app = app_with(dir.path());
    assert_eq!(app.state().map.metric, Metric::Apparent);
    assert!(has_notice(&app, Msg::SettingsUnknownKeys));

    app.handle(Command::SaveSettings);
    assert_eq!(app.state().settings.unknown_keys(), Vec::<String>::new());
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("future"), "{text}");
}

#[test]
fn an_invalid_file_is_reported_and_defaults_are_used() {
    // covers: CFG-001
    let dir = tempfile::tempdir().unwrap();
    let path = settings::path_in(dir.path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "metric = \"parsecs\"\n").unwrap();

    let app = app_with(dir.path());
    assert!(has_notice(&app, Msg::SettingsLoadFailed));
    assert_eq!(app.state().map.metric, Metric::Allocated);
    assert_eq!(app.state().settings, Settings::default());
    assert!(matches!(
        Settings::load(&path),
        Err(SettingsError::Parse(_))
    ));
}

#[test]
fn saving_without_a_config_directory_reports_an_error() {
    // covers: CFG-001
    let fs = fake_fs();
    let mounts = fs.mounts().to_vec();
    let mut app = App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts })),
        Arc::new(|| {}),
    );
    assert_eq!(app.settings_path(), None);
    app.handle(Command::SaveSettings);
    assert!(has_notice(&app, Msg::SettingsSaveFailed));
}

// covers: CLEAN-043, PKG-003
#[cfg(target_os = "linux")]
#[test]
fn builtin_regions_come_first_and_a_user_region_cannot_remove_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = settings::path_in(dir.path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        "[[managed_region]]\nprefix = \"/nix/store\"\nowner = \"User\"\n",
    )
    .unwrap();

    let fs = fake_fs();
    let mounts = fs.mounts().to_vec();
    let app = App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts }))
            .with_config(Box::new(TestConfig {
                dir: dir.path().to_path_buf(),
            }))
            .with_managed_regions(builtin_managed_regions(Path::new("/"))),
        Arc::new(|| {}),
    );

    let regions = app.managed_regions();
    assert_eq!(regions.regions()[0].prefix, PathBuf::from("/nix/store"));
    assert_eq!(regions.regions()[0].owner, "Nix");
    let managed = regions
        .owner_of(Path::new("/nix/store/abc"))
        .expect("the built-in region still matches");
    assert_eq!(managed.owner, "Nix");
    let user = regions
        .regions()
        .last()
        .expect("the user region is appended");
    assert_eq!(user.prefix, PathBuf::from("/nix/store"));
    assert_eq!(user.owner, "User");
    assert!(!has_notice(&app, Msg::ManagedRegionsDropped));
}

// covers: CLEAN-043, PKG-003
#[cfg(target_os = "linux")]
#[test]
fn invalid_user_prefixes_are_dropped_with_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let path = settings::path_in(dir.path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        concat!(
            "[[managed_region]]\n",
            "prefix = \"\"\n",
            "owner = \"Empty\"\n",
            "\n",
            "[[managed_region]]\n",
            "prefix = \"opt/rel\"\n",
            "owner = \"Rel\"\n",
            "\n",
            "[[managed_region]]\n",
            "prefix = \"/opt/ok\"\n",
            "owner = \"Ok\"\n",
        ),
    )
    .unwrap();

    let fs = fake_fs();
    let mounts = fs.mounts().to_vec();
    let app = App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts }))
            .with_config(Box::new(TestConfig {
                dir: dir.path().to_path_buf(),
            }))
            .with_managed_regions(builtin_managed_regions(Path::new("/"))),
        Arc::new(|| {}),
    );

    let regions = app.managed_regions();
    assert!(
        regions.owner_of(Path::new("/home/u")).is_none(),
        "the empty prefix must not manage every path"
    );
    assert!(
        regions
            .regions()
            .iter()
            .all(|region| !region.prefix.as_os_str().is_empty() && region.prefix.is_absolute())
    );
    let ok = regions
        .owner_of(Path::new("/opt/ok/cache"))
        .expect("the valid user region is appended");
    assert_eq!(ok.owner, "Ok");

    let notice = app
        .state()
        .messages
        .iter()
        .find(|notice| notice.msg == Msg::ManagedRegionsDropped)
        .expect("the dropped regions are reported");
    let detail = notice.detail.as_deref().expect("the notice names them");
    assert!(detail.contains("empty prefix"), "{detail}");
    assert!(detail.contains("not absolute: opt/rel"), "{detail}");
}

// covers: TREE-004
#[test]
fn tree_column_layout_is_saved_and_restored() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with(dir.path());
    app.handle(Command::SetColumnVisible {
        column: Column::Type,
        visible: false,
    });
    app.handle(Command::MoveColumn {
        column: Column::Modified,
        left: true,
    });
    app.handle(Command::SaveSettings);
    assert!(has_notice(&app, Msg::SettingsSaved));

    let path = settings::path_in(dir.path());
    let loaded = Settings::load(&path).unwrap();
    let order = loaded.tree_columns.order();
    assert!(!loaded.tree_columns.is_visible(Column::Type));
    assert_eq!(order.len(), Column::ALL.len());
    let modified = order
        .iter()
        .position(|column| *column == Column::Modified)
        .unwrap();
    let directories = order
        .iter()
        .position(|column| *column == Column::Directories)
        .unwrap();
    assert!(modified < directories, "{order:?}");

    let restored = app_with(dir.path());
    assert_eq!(restored.state().settings.tree_columns, loaded.tree_columns);
    assert_eq!(
        restored.state().settings.tree_columns.visible(),
        loaded.tree_columns.visible()
    );
}
