//! App-level snapshot save and load (SAVE-001, ADR-0012).
//!
//! The fake backend lets a test produce a real snapshot, save it through
//! [`Command::SaveSnapshot`], and load it into a fresh app.

#![expect(clippy::unwrap_used, reason = "test fixtures unwrap known-good values")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use disk_app::text::Msg;
use disk_app::{App, AppState, Command, Platform, ScanBackend, ScanStatus};
use disk_core::ports::MountInfo;
use disk_core::snapshot::NodeId;
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};
use tempfile::TempDir;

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

fn small_fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a").file("/a/f", 1000, Some(1000));
    builder.dir("/b").file("/b/f", 2000, Some(2000));
    builder.build().unwrap()
}

fn test_app() -> App {
    let fs = small_fs();
    let mounts = fs.mounts().to_vec();
    App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts })),
        Arc::new(|| {}),
    )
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

fn has_notice(app: &App, msg: Msg) -> bool {
    app.state().messages.iter().any(|notice| notice.msg == msg)
}

fn scan_snapshot(app: &mut App) {
    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::StartScan);
    wait_for(app, |state| state.snapshot.is_some());
}

#[test]
fn save_then_load_installs_the_snapshot_like_a_scan() {
    // covers: SAVE-001
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("saved.dascan");

    let mut source = test_app();
    scan_snapshot(&mut source);
    let original = source.state().snapshot.clone().unwrap();
    source.handle(Command::SaveSnapshot(file.clone()));
    wait_for(&mut source, |state| {
        state
            .messages
            .iter()
            .any(|notice| notice.msg == Msg::SnapshotSaved)
    });
    assert!(has_notice(&source, Msg::SnapshotSaved));

    let saved = std::fs::read(&file).unwrap();
    assert_eq!(&saved[..8], b"DASCAN\0\0");

    let mut target = test_app();
    target.handle(Command::LoadSnapshot(file.clone()));
    wait_for(&mut target, |state| state.snapshot.is_some());

    let state = target.state();
    let loaded = state.snapshot.as_ref().unwrap();
    assert!(loaded.same_content_as(&original));
    assert_eq!(state.root.as_deref(), Some(original.root_path()));
    assert_eq!(state.view_root, Some(NodeId::ROOT));
    assert_eq!(state.scan, ScanStatus::Idle);
    assert!(has_notice(&target, Msg::SnapshotLoaded));
    assert_eq!(loaded.len(), original.len());
    assert_eq!(
        std::fs::read(&file).unwrap(),
        saved,
        "loading must not rewrite the file",
    );
}

#[test]
fn failed_load_keeps_the_previous_snapshot() {
    // covers: SAVE-001
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("newer.dascan");
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"DASCAN\0\0");
    bytes.extend_from_slice(&99_u32.to_le_bytes());
    bytes.extend_from_slice(&0_u32.to_le_bytes());
    bytes.push(0);
    std::fs::write(&file, bytes).unwrap();

    let mut app = test_app();
    scan_snapshot(&mut app);
    let before = app.state().snapshot.clone().unwrap();
    let before_root = app.state().root.clone();

    app.handle(Command::LoadSnapshot(file));
    wait_for(&mut app, |state| {
        state
            .messages
            .iter()
            .any(|notice| notice.msg == Msg::SnapshotLoadFailed)
    });

    let state = app.state();
    assert!(Arc::ptr_eq(state.snapshot.as_ref().unwrap(), &before));
    assert_eq!(state.root, before_root);
    assert!(has_notice(&app, Msg::SnapshotLoadFailed));
}

#[test]
fn failed_save_keeps_the_snapshot() {
    // covers: SAVE-001
    let dir = TempDir::new().unwrap();
    let missing = dir.path().join("missing").join("saved.dascan");

    let mut app = test_app();
    scan_snapshot(&mut app);
    let before = app.state().snapshot.clone().unwrap();

    app.handle(Command::SaveSnapshot(missing.clone()));
    wait_for(&mut app, |state| {
        state
            .messages
            .iter()
            .any(|notice| notice.msg == Msg::SnapshotSaveFailed)
    });

    assert!(Arc::ptr_eq(app.state().snapshot.as_ref().unwrap(), &before));
    assert!(!Path::new(&missing).exists());
    assert!(has_notice(&app, Msg::SnapshotSaveFailed));
}

#[test]
fn save_without_a_snapshot_is_refused() {
    // covers: SAVE-001
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("none.dascan");
    let mut app = test_app();
    app.handle(Command::SaveSnapshot(file.clone()));
    assert!(has_notice(&app, Msg::NoSnapshot));
    assert!(!file.exists());
}

#[test]
fn export_json_uses_the_current_snapshot() {
    // covers: SAVE-002
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("current.json");

    let mut app = test_app();
    scan_snapshot(&mut app);
    let root = app.state().root.clone().unwrap();

    app.handle(Command::ExportSnapshotJson(file.clone()));
    wait_for(&mut app, |state| {
        state
            .messages
            .iter()
            .any(|notice| notice.msg == Msg::SnapshotExported)
    });

    let text = std::fs::read_to_string(&file).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let nodes = value.as_array().unwrap();
    assert_eq!(nodes.len(), app.state().snapshot.as_ref().unwrap().len());
    assert_eq!(nodes[0]["path"], root.display().to_string());
    assert_eq!(nodes[0]["kind"], "dir");
    assert!(has_notice(&app, Msg::SnapshotExported));
}

#[test]
fn export_csv_uses_the_current_snapshot() {
    // covers: SAVE-002
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("current.csv");

    let mut app = test_app();
    scan_snapshot(&mut app);
    let len = app.state().snapshot.as_ref().unwrap().len();

    app.handle(Command::ExportSnapshotCsv(file.clone()));
    wait_for(&mut app, |state| {
        state
            .messages
            .iter()
            .any(|notice| notice.msg == Msg::SnapshotExported)
    });

    let text = std::fs::read_to_string(&file).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), len + 1, "header plus one row per node");
    assert_eq!(
        lines[0],
        "path,kind,alloc_total,apparent_total,files,dirs,mtime,flags"
    );
    assert!(lines[1].starts_with('/'));
    assert!(has_notice(&app, Msg::SnapshotExported));
}

#[test]
fn export_after_a_load_uses_the_loaded_snapshot() {
    // covers: SAVE-002
    let dir = TempDir::new().unwrap();
    let saved_file = dir.path().join("saved.dascan");
    let json_file = dir.path().join("loaded.json");

    let mut source = test_app();
    scan_snapshot(&mut source);
    let original_len = source.state().snapshot.as_ref().unwrap().len();
    source.handle(Command::SaveSnapshot(saved_file.clone()));
    wait_for(&mut source, |state| {
        state
            .messages
            .iter()
            .any(|notice| notice.msg == Msg::SnapshotSaved)
    });

    let mut target = test_app();
    target.handle(Command::LoadSnapshot(saved_file));
    wait_for(&mut target, |state| state.snapshot.is_some());
    target.handle(Command::ExportSnapshotJson(json_file.clone()));
    wait_for(&mut target, |state| {
        state
            .messages
            .iter()
            .any(|notice| notice.msg == Msg::SnapshotExported)
    });

    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&json_file).unwrap()).unwrap();
    assert_eq!(value.as_array().unwrap().len(), original_len);
}

#[test]
fn failed_export_keeps_the_snapshot_and_the_state() {
    // covers: SAVE-002
    let dir = TempDir::new().unwrap();
    let missing = dir.path().join("missing").join("export.json");

    let mut app = test_app();
    scan_snapshot(&mut app);
    let before = app.state().snapshot.clone().unwrap();
    let before_root = app.state().root.clone();

    app.handle(Command::ExportSnapshotJson(missing.clone()));
    wait_for(&mut app, |state| {
        state
            .messages
            .iter()
            .any(|notice| notice.msg == Msg::SnapshotExportFailed)
    });

    assert!(Arc::ptr_eq(app.state().snapshot.as_ref().unwrap(), &before));
    assert_eq!(app.state().root, before_root);
    assert!(!missing.exists());
    assert!(has_notice(&app, Msg::SnapshotExportFailed));
}

#[test]
fn export_without_a_snapshot_is_refused() {
    // covers: SAVE-002
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("none.csv");
    let mut app = test_app();
    app.handle(Command::ExportSnapshotCsv(file.clone()));
    assert!(has_notice(&app, Msg::NoSnapshot));
    assert!(!file.exists());
}

#[test]
fn export_is_refused_while_another_persist_runs() {
    // covers: SAVE-002
    let dir = TempDir::new().unwrap();
    let first = dir.path().join("first.json");
    let second = dir.path().join("second.csv");

    let mut app = test_app();
    scan_snapshot(&mut app);
    app.handle(Command::ExportSnapshotJson(first.clone()));
    app.handle(Command::ExportSnapshotCsv(second.clone()));

    assert!(has_notice(&app, Msg::SnapshotBusy));
    assert!(!second.exists(), "the refused export writes nothing");
    wait_for(&mut app, |state| {
        state
            .messages
            .iter()
            .any(|notice| notice.msg == Msg::SnapshotExported)
    });
    assert!(first.exists());
}
