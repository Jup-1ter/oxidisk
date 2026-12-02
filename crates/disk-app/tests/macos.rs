//! App-level macOS specifics: packages, privacy denials and reveal (T4.8).
//!
//! The behaviour is platform-neutral in `disk-app`; the TCC hint and the
//! `Opener` implementations are exercised through the fake backend.
//!
//! Covers: MAC-002, MAC-004, MAC-007, CFG-001.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use disk_app::text::Msg;
use disk_app::{App, AppState, Command, Platform, ScanBackend, ScanStatus};
use disk_core::ports::{AccessHint, ConfigDirs, EntryErrorKind, MountInfo, Opener};
use disk_core::snapshot::{NodeId, NodePath};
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

fn app_with(fs: FakeFs, opener: Option<Box<dyn Opener + Send + Sync>>) -> App {
    app_with_config(fs, opener, None)
}

fn app_with_config(
    fs: FakeFs,
    opener: Option<Box<dyn Opener + Send + Sync>>,
    config: Option<PathBuf>,
) -> App {
    let mounts = fs.mounts().to_vec();
    let mut platform = Platform::new(Box::new(FakeBackend { fs, mounts }));
    if let Some(opener) = opener {
        platform = platform.with_opener(opener);
    }
    if let Some(dir) = config {
        platform = platform.with_config(Box::new(TestConfig { dir }));
    }
    App::new(platform, Arc::new(|| {}))
}

fn wait_for(app: &mut App, mut done: impl FnMut(&AppState) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.poll();
        if done(app.state()) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out; state: {:?}",
            app.state()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn scan(app: &mut App) {
    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::StartScan);
    wait_for(app, |state| {
        state.snapshot.is_some() && state.scan == ScanStatus::Idle
    });
}

fn id(app: &App, parts: &[&str]) -> NodeId {
    let path = NodePath::from_components(parts.iter().map(|part| std::ffi::OsString::from(*part)));
    app.state()
        .snapshot
        .as_ref()
        .unwrap()
        .resolve(&path)
        .unwrap()
}

fn bundle_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder
        .dir("/Applications/Safari.app")
        .file("/Applications/Safari.app/Contents", 10, Some(10));
    builder.dir("/Applications/Plain");
    builder.file("/not-a-bundle.app", 10, Some(10));
    builder.dir("/Data.mybundle");
    builder.build().unwrap()
}

#[test]
fn packages_are_directories_with_a_listed_extension() {
    // covers: MAC-004
    let mut app = app_with(bundle_fs(), None);
    scan(&mut app);
    assert_eq!(app.state().privacy_denials, 0);
    assert!(app.is_package(id(&app, &["Applications", "Safari.app"])));
    assert!(!app.is_package(id(&app, &["Applications", "Plain"])));
    assert!(!app.is_package(id(&app, &["not-a-bundle.app"])));
    assert!(!app.is_package(id(&app, &["Data.mybundle"])));
}

#[test]
fn package_extension_overrides_persist_in_the_settings() {
    // covers: MAC-004, CFG-001
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_config(bundle_fs(), None, Some(dir.path().to_path_buf()));
    scan(&mut app);
    let mybundle = id(&app, &["Data.mybundle"]);
    let safari = id(&app, &["Applications", "Safari.app"]);
    assert!(!app.is_package(mybundle));
    assert!(app.set_package_extension(".MyBundle", true));
    assert!(app.is_package(mybundle));
    assert!(app.set_package_extension("app", false));
    assert!(!app.is_package(safari));
    assert!(!app.set_package_extension("two.dots", true));
    app.handle(Command::SaveSettings);
    drop(app);

    let mut reloaded = app_with_config(bundle_fs(), None, Some(dir.path().to_path_buf()));
    scan(&mut reloaded);
    assert!(reloaded.is_package(id(&reloaded, &["Data.mybundle"])));
    assert!(!reloaded.is_package(id(&reloaded, &["Applications", "Safari.app"])));
}

#[test]
fn only_privacy_hinted_denials_are_counted() {
    // covers: MAC-002
    let mut builder = FakeFsBuilder::new();
    builder.dir("/tcc");
    builder.dir("/ordinary");
    builder.list_error(
        "/tcc",
        EntryErrorKind::PermissionDenied(Some(AccessHint::PrivacyProtection)),
    );
    builder.list_error(
        "/ordinary",
        EntryErrorKind::PermissionDenied(Some(AccessHint::Permissions)),
    );
    let mut app = app_with(builder.build().unwrap(), None);
    scan(&mut app);
    assert_eq!(app.state().privacy_denials, 1);
}

struct RecordingOpener {
    error: Option<io::ErrorKind>,
    paths: Arc<Mutex<Vec<PathBuf>>>,
}

impl Opener for RecordingOpener {
    fn reveal(&self, path: &Path) -> io::Result<()> {
        self.paths.lock().unwrap().push(path.to_path_buf());
        self.error
            .map_or(Ok(()), |kind| Err(io::Error::new(kind, "no file manager")))
    }
}

fn reveal_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a").file("/a/f", 10, Some(10));
    builder.build().unwrap()
}

#[test]
fn reveal_passes_the_absolute_path_to_the_opener() {
    // covers: MAC-007
    let paths = Arc::new(Mutex::new(Vec::new()));
    let opener = RecordingOpener {
        error: None,
        paths: Arc::clone(&paths),
    };
    let mut app = app_with(reveal_fs(), Some(Box::new(opener)));
    scan(&mut app);
    app.handle(Command::RevealInFileManager(id(&app, &["a", "f"])));
    assert_eq!(&*paths.lock().unwrap(), &[PathBuf::from("/a/f")]);
    assert!(
        !app.state()
            .messages
            .iter()
            .any(|notice| matches!(notice.msg, Msg::RevealFailed | Msg::RevealUnavailable))
    );
}

#[test]
fn reveal_reports_a_missing_opener_and_failures() {
    // covers: MAC-007
    let mut app = app_with(reveal_fs(), None);
    scan(&mut app);
    app.handle(Command::RevealInFileManager(id(&app, &["a", "f"])));
    assert_eq!(
        app.state().messages.last().map(|notice| notice.msg),
        Some(Msg::RevealUnavailable)
    );

    let paths = Arc::new(Mutex::new(Vec::new()));
    let opener = RecordingOpener {
        error: Some(io::ErrorKind::NotFound),
        paths,
    };
    let mut app = app_with(reveal_fs(), Some(Box::new(opener)));
    scan(&mut app);
    app.handle(Command::RevealInFileManager(id(&app, &["a", "f"])));
    let last = app.state().messages.last().unwrap();
    assert_eq!(last.msg, Msg::RevealFailed);
    assert!(last.detail.is_some());
}
