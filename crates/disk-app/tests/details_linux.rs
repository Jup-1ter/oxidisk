//! Real-file stale detection on Linux (testing.md §5, T4.5).
//!
//! Covers: INFO-002, REL-003. The test uses a temporary directory only.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::ffi::OsString;
use std::sync::Arc;
use std::time::{Duration, Instant};

use disk_app::{App, AppState, Command, Platform, ScanBackend};
use disk_core::ports::MountTable;
use disk_core::snapshot::NodePath;
use disk_platform_linux::{LinuxDirReader, LinuxMetadata, LinuxMountTable};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

struct LinuxBackend;

impl ScanBackend for LinuxBackend {
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        let mounts = LinuxMountTable.mounts().expect("mount table");
        disk_scan::scan(&LinuxDirReader::new(), &mounts, config, cancel, on_event)
    }
}

fn wait_for(app: &mut App, mut done: impl FnMut(&AppState) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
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

#[test]
fn a_file_modified_after_the_scan_is_stale() {
    // covers: INFO-002, REL-003
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("f");
    std::fs::write(&file, b"hello").unwrap();

    let mut app = App::new(
        Platform::new(Box::new(LinuxBackend)).with_metadata(Box::new(LinuxMetadata)),
        Arc::new(|| {}),
    );
    app.handle(Command::ChooseRoot(dir.path().to_path_buf()));
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| state.snapshot.is_some());

    let id = {
        let path = NodePath::from_components([OsString::from("f")]);
        app.state()
            .snapshot
            .as_ref()
            .unwrap()
            .resolve(&path)
            .unwrap()
    };
    app.handle(Command::RequestDetails(id));
    wait_for(&mut app, |state| {
        state.details.node == Some(id) && !state.details.loading
    });
    assert!(!app.state().details.stale, "the file is unchanged so far");

    std::fs::write(&file, b"hello, changed after the scan").unwrap();
    app.handle(Command::RequestDetails(id));
    wait_for(&mut app, |state| {
        state.details.node == Some(id) && !state.details.loading
    });
    let details = &app.state().details;
    assert!(details.stale, "a changed size and mtime must be stale");
    assert!(details.details.is_some());
    assert_eq!(details.error, None);
}

#[test]
fn a_file_removed_after_the_scan_is_stale() {
    // covers: INFO-002, REL-003
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gone");
    std::fs::write(&file, b"x").unwrap();

    let mut app = App::new(
        Platform::new(Box::new(LinuxBackend)).with_metadata(Box::new(LinuxMetadata)),
        Arc::new(|| {}),
    );
    app.handle(Command::ChooseRoot(dir.path().to_path_buf()));
    app.handle(Command::StartScan);
    wait_for(&mut app, |state| state.snapshot.is_some());

    let id = {
        let path = NodePath::from_components([OsString::from("gone")]);
        app.state()
            .snapshot
            .as_ref()
            .unwrap()
            .resolve(&path)
            .unwrap()
    };
    std::fs::remove_file(&file).unwrap();
    app.handle(Command::RequestDetails(id));
    wait_for(&mut app, |state| {
        state.details.node == Some(id) && !state.details.loading
    });
    assert!(app.state().details.stale);
    assert!(app.state().details.details.is_none());
    assert!(app.state().details.error.is_some());
}
