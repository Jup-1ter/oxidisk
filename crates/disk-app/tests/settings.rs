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
    App, Category, ColourScheme, Command, Metric, Platform, ScanBackend, SettingsError, Theme,
};
use disk_core::ports::{ConfigDirs, MountInfo};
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
    assert_eq!(loaded.categories.get("foo"), Some(&Category::Cache));
    assert_eq!(loaded.categories.len(), 1, "only overrides are stored");

    let restored = app_with(dir.path());
    assert_eq!(restored.state().map.metric, Metric::Files);
    assert_eq!(restored.state().map.colour, ColourScheme::Age);
    assert_eq!(restored.state().theme, Theme::Dark);
    assert_eq!(restored.categories().category_of(b"x.foo"), Category::Cache);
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
