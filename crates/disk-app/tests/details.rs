//! Details panel and stale detection tests (testing.md §5, T4.5).
//!
//! Covers: INFO-001, INFO-002, REL-003.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use disk_app::{App, AppState, Command, Platform, ScanBackend};
use disk_core::ports::{Details, EntryKind, FileId, MetadataReader, MountInfo};
use disk_core::snapshot::NodeId;
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

fn fs() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder.dir("/a").file("/a/f", 1000, Some(1000));
    builder.build().unwrap()
}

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

#[derive(Clone)]
enum Reply {
    Details(Details),
    Error(io::ErrorKind),
}

struct FakeMetadata {
    reply: Reply,
}

impl MetadataReader for FakeMetadata {
    fn details(&self, _path: &Path) -> io::Result<Details> {
        match &self.reply {
            Reply::Details(details) => Ok(details.clone()),
            Reply::Error(kind) => Err(io::Error::from(*kind)),
        }
    }
}

fn app_with(reply: Reply) -> App {
    let fs = fs();
    let mounts = fs.mounts().to_vec();
    App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts }))
            .with_metadata(Box::new(FakeMetadata { reply })),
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

fn scan(app: &mut App) {
    app.handle(Command::ChooseRoot(PathBuf::from("/")));
    app.handle(Command::StartScan);
    wait_for(app, |state| state.snapshot.is_some());
}

fn id(app: &App, parts: &[&str]) -> NodeId {
    let path =
        disk_core::snapshot::NodePath::from_components(parts.iter().map(std::ffi::OsString::from));
    app.state()
        .snapshot
        .as_ref()
        .unwrap()
        .resolve(&path)
        .unwrap()
}

/// Details that agree with the snapshot record of `id`.
fn matching(app: &App, id: NodeId) -> Details {
    let snapshot = app.state().snapshot.as_ref().unwrap();
    let node = snapshot.node(id).unwrap();
    Details {
        kind: match node.kind() {
            disk_core::snapshot::NodeKind::File => EntryKind::File,
            disk_core::snapshot::NodeKind::Dir => EntryKind::Dir,
            disk_core::snapshot::NodeKind::Symlink => EntryKind::Symlink,
            disk_core::snapshot::NodeKind::Special => EntryKind::Special,
        },
        apparent: node.apparent_total(),
        allocated: None,
        mtime: node.mtime(),
        birth: None,
        ctime: None,
        mode: Some(0o644),
        uid: None,
        gid: None,
        link_count: Some(1),
        file_id: snapshot.file_id(id),
        symlink_target: None,
    }
}

fn request(app: &mut App, id: NodeId) -> disk_app::DetailsState {
    app.handle(Command::RequestDetails(id));
    wait_for(app, |state| {
        state.details.node == Some(id) && !state.details.loading
    });
    app.state().details.clone()
}

#[test]
fn matching_details_are_not_stale() {
    // covers: INFO-001, INFO-002
    let mut app = app_with(Reply::Error(io::ErrorKind::NotFound));
    scan(&mut app);
    let file = id(&app, &["a", "f"]);
    let details = matching(&app, file);

    // The reply must be built after the scan, so rebuild the app around it.
    let fs = fs();
    let mounts = fs.mounts().to_vec();
    let mut app = App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts })).with_metadata(Box::new(FakeMetadata {
            reply: Reply::Details(details.clone()),
        })),
        Arc::new(|| {}),
    );
    scan(&mut app);
    let file = id(&app, &["a", "f"]);
    let state = request(&mut app, file);
    assert!(!state.stale);
    assert_eq!(state.details, Some(details));
    assert_eq!(state.error, None);
}

#[test]
fn changed_size_mtime_kind_or_identity_is_stale() {
    // covers: INFO-002, REL-003
    let mut app = app_with(Reply::Error(io::ErrorKind::NotFound));
    scan(&mut app);
    let file = id(&app, &["a", "f"]);
    let root = id(&app, &[]);

    let mut size = matching(&app, file);
    size.apparent = 999;
    let mut mtime = matching(&app, file);
    mtime.mtime = mtime.mtime.map(|time| time + Duration::from_secs(1));
    let mut kind = matching(&app, file);
    kind.kind = EntryKind::Dir;
    let mut identity = matching(&app, root);
    identity.file_id = Some(FileId::new(9, 9));

    for (reply, node) in [
        (Reply::Details(size), file),
        (Reply::Details(mtime), file),
        (Reply::Details(kind), file),
        (Reply::Details(identity), root),
    ] {
        let fs = fs();
        let mounts = fs.mounts().to_vec();
        let mut app = App::new(
            Platform::new(Box::new(FakeBackend { fs, mounts }))
                .with_metadata(Box::new(FakeMetadata { reply })),
            Arc::new(|| {}),
        );
        scan(&mut app);
        let state = request(&mut app, node);
        assert!(state.stale, "expected stale for {node}");
    }
}

#[test]
fn a_missing_entry_is_stale() {
    // covers: INFO-002, REL-003
    let mut app = app_with(Reply::Error(io::ErrorKind::NotFound));
    scan(&mut app);
    let file = id(&app, &["a", "f"]);
    let state = request(&mut app, file);
    assert!(state.stale);
    assert!(state.details.is_none());
    assert!(state.error.is_some());
}

#[test]
fn selecting_a_new_snapshot_drops_old_details() {
    // covers: INFO-002
    let mut app = app_with(Reply::Error(io::ErrorKind::NotFound));
    scan(&mut app);
    let file = id(&app, &["a", "f"]);
    let _ = request(&mut app, file);
    assert!(app.state().details.node.is_some());

    app.handle(Command::StartScan);
    wait_for(&mut app, |state| state.details.node.is_none());
    assert_eq!(app.state().details, disk_app::DetailsState::default());
}
