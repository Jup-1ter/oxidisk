//! App-level hand-off execution (PKG-002, CAT-001, CAT-002, CLEAN-033,
//! ADR-0013 §4, testing.md §5).
//!
//! The scanner is the real scanner over `disk_scan::fake`; the hand-off runner
//! is a fake, so no test starts a real process and no test touches the real
//! filesystem outside its temporary configuration directory.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use disk_app::text::{self, Msg};
use disk_app::{
    App, AppState, Command, HandoffOutcome, HandoffOutput, HandoffRunner, Platform, ScanBackend,
    ScanStatus,
};
use disk_core::ports::ConfigDirs;
use disk_core::snapshot::{NodeKind, NodePath, Snapshot};
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

/// A catalog with a hand-off on `target` next to `Cargo.toml`.
const HANDOFF_CATALOG: &str = concat!(
    "[[rule]]\nid = \"handoff-test\"\ndescription = \"Test hand-off\"\n",
    "risk = \"regenerable\"\nkind = \"dir\"\nname = \"target\"\n",
    "action = { handoff = { owner = \"Test owner\", command = [\"fake\", \"{path}\", \"prefix{path}\"] } }\n",
);

struct FakeBackend {
    fs: FakeFs,
    mounts: Vec<disk_core::ports::MountInfo>,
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

/// A runner that records every argv and returns a configured result.
#[derive(Default)]
struct FakeRunner {
    calls: Mutex<Vec<Vec<OsString>>>,
    result: Mutex<Option<io::Result<HandoffOutput>>>,
}

impl FakeRunner {
    fn with_result(result: io::Result<HandoffOutput>) -> Arc<Self> {
        let runner = Self::default();
        *runner.result.lock().unwrap() = Some(result);
        Arc::new(runner)
    }

    fn calls(&self) -> Vec<Vec<OsString>> {
        self.calls.lock().unwrap().clone()
    }
}

impl HandoffRunner for FakeRunner {
    fn run(&self, argv: &[OsString]) -> io::Result<HandoffOutput> {
        self.calls.lock().unwrap().push(argv.to_vec());
        self.result.lock().unwrap().take().unwrap_or_else(|| {
            Ok(HandoffOutput {
                stdout: Vec::<u8>::new(),
                stderr: Vec::<u8>::new(),
                exit: Some(0),
            })
        })
    }
}

fn fixture() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder
        .dir("/project")
        .file("/project/Cargo.toml", 10, Some(10));
    builder
        .dir("/project/target")
        .file("/project/target/artifact", 100, Some(100));
    builder.dir("/keep").file("/keep/f", 1, Some(1));
    builder.build().unwrap()
}

fn app_with<R: HandoffRunner + 'static>(dir: &Path, runner: Arc<R>) -> App {
    let fs = fixture();
    let mounts = fs.mounts().to_vec();
    App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts }))
            .with_config(Box::new(TestConfig {
                dir: dir.to_path_buf(),
            }))
            .with_handoff(runner),
        Arc::new(|| {}),
    )
}

fn path(parts: &[&str]) -> NodePath {
    NodePath::from_components(parts.iter().map(OsString::from))
}

fn target() -> NodePath {
    path(&["project", "target"])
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
    assert_eq!(app.state().scan, ScanStatus::Idle);
}

fn wait_result(app: &mut App) {
    wait_for(app, |state| {
        state.handoff.result.is_some() && state.handoff.running.is_none()
    });
}

fn has_notice(app: &App, msg: Msg) -> bool {
    app.state().messages.iter().any(|notice| notice.msg == msg)
}

fn write_catalog(dir: &Path) {
    std::fs::write(dir.join("catalog.toml"), HANDOFF_CATALOG).unwrap();
}

/// Requests the test hand-off after a scan.
fn request(app: &mut App) {
    app.handle(Command::RequestHandoff {
        rule: "handoff-test".to_owned(),
        path: target(),
    });
}

// covers: PKG-002, CLEAN-033
#[test]
fn nothing_runs_before_the_second_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    write_catalog(dir.path());
    let runner = Arc::new(FakeRunner::default());
    let mut app = app_with(dir.path(), Arc::clone(&runner));
    scan(&mut app);

    request(&mut app);
    let confirmation = app
        .handoff()
        .confirmation
        .as_ref()
        .expect("the request shows a confirmation");
    assert_eq!(confirmation.owner, "Test owner");
    let expected = confirmation.argv.clone();
    assert_eq!(
        expected,
        [
            OsString::from("fake"),
            OsString::from("/project/target"),
            OsString::from("prefix{path}"),
        ],
        "the app derives the argv and substitutes only the whole placeholder"
    );
    assert_eq!(
        runner.calls(),
        Vec::<Vec<OsString>>::new(),
        "nothing runs before the second explicit confirm"
    );

    app.handle(Command::ConfirmHandoff);
    wait_result(&mut app);
    assert_eq!(runner.calls(), vec![expected]);
}

// covers: PKG-002, CAT-001
#[test]
fn handoff_argv_keeps_the_whole_argument_substitution() {
    let dir = tempfile::tempdir().unwrap();
    write_catalog(dir.path());
    let runner = Arc::new(FakeRunner::default());
    let mut app = app_with(dir.path(), Arc::clone(&runner));
    scan(&mut app);
    request(&mut app);
    app.handle(Command::ConfirmHandoff);
    wait_result(&mut app);

    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0],
        [
            OsString::from("fake"),
            OsString::from("/project/target"),
            OsString::from("prefix{path}"),
        ],
        "the path replaces only the argument exactly equal to {{path}}"
    );
}

// covers: PKG-002
#[test]
fn cancel_clears_the_confirmation_without_running_anything() {
    let dir = tempfile::tempdir().unwrap();
    write_catalog(dir.path());
    let runner = Arc::new(FakeRunner::default());
    let mut app = app_with(dir.path(), Arc::clone(&runner));
    scan(&mut app);

    request(&mut app);
    assert!(app.handoff().confirmation.is_some());
    app.handle(Command::CancelHandoff);
    assert!(app.handoff().confirmation.is_none());
    assert!(app.handoff().result.is_none());

    app.handle(Command::ConfirmHandoff);
    app.poll();
    assert_eq!(
        runner.calls(),
        Vec::<Vec<OsString>>::new(),
        "a cancelled hand-off never runs"
    );
}

// covers: PKG-002
#[test]
fn stdout_stderr_and_exit_status_are_shown_and_a_non_zero_exit_fails() {
    let dir = tempfile::tempdir().unwrap();
    write_catalog(dir.path());
    let runner = FakeRunner::with_result(Ok(HandoffOutput {
        stdout: b"collected 4 store paths\n".to_vec(),
        stderr: b"warning: something\n".to_vec(),
        exit: Some(3),
    }));
    let mut app = app_with(dir.path(), Arc::clone(&runner));
    scan(&mut app);
    request(&mut app);
    app.handle(Command::ConfirmHandoff);
    wait_result(&mut app);

    let result = app.handoff().result.as_ref().expect("the run has a result");
    assert!(result.outcome.failed(), "a non-zero exit is a failure");
    let HandoffOutcome::Ran(output) = &result.outcome else {
        panic!("the process started: {:?}", result.outcome);
    };
    assert_eq!(output.exit, Some(3));
    assert_eq!(
        text::handoff_output(&output.stdout),
        "collected 4 store paths\n"
    );
    assert_eq!(text::handoff_output(&output.stderr), "warning: something\n");
    assert!(has_notice(&app, Msg::HandoffFailed));
}

// covers: PKG-002
#[test]
fn a_spawn_failure_is_an_error_without_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    write_catalog(dir.path());
    let runner = FakeRunner::with_result(Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "denied",
    )));
    let mut app = app_with(dir.path(), Arc::clone(&runner));
    scan(&mut app);
    request(&mut app);
    app.handle(Command::ConfirmHandoff);
    wait_result(&mut app);

    let result = app.handoff().result.as_ref().expect("the run has a result");
    assert!(matches!(result.outcome, HandoffOutcome::SpawnFailed(_)));
    assert!(result.outcome.failed());
    assert!(has_notice(&app, Msg::HandoffFailed));
}

// covers: PKG-002, CAT-001, CAT-002
#[test]
fn unknown_and_non_handoff_rules_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let runner = Arc::new(FakeRunner::default());
    let mut app = app_with(dir.path(), Arc::clone(&runner));
    scan(&mut app);

    app.handle(Command::RequestHandoff {
        rule: "missing-rule".to_owned(),
        path: target(),
    });
    assert!(app.handoff().confirmation.is_none());
    assert!(has_notice(&app, Msg::HandoffUnknownRule));

    app.handle(Command::RequestHandoff {
        rule: "rust-target".to_owned(),
        path: target(),
    });
    assert!(app.handoff().confirmation.is_none());
    assert!(has_notice(&app, Msg::HandoffNotOffered));

    app.handle(Command::ConfirmHandoff);
    app.poll();
    assert_eq!(runner.calls(), Vec::<Vec<OsString>>::new());
}

// covers: PKG-002
#[test]
fn a_handoff_leaves_the_snapshot_untouched() {
    let dir = tempfile::tempdir().unwrap();
    write_catalog(dir.path());
    let runner = Arc::new(FakeRunner::default());
    let mut app = app_with(dir.path(), Arc::clone(&runner));
    scan(&mut app);
    let before: Arc<Snapshot> = app.state().snapshot.clone().expect("scanned");
    let node = before
        .resolve(&target())
        .expect("the hand-off target is in the snapshot");
    assert_eq!(
        before.node(node).map(|node| node.kind()),
        Some(NodeKind::Dir)
    );

    request(&mut app);
    app.handle(Command::ConfirmHandoff);
    wait_result(&mut app);

    let after = app.state().snapshot.clone().expect("still scanned");
    assert!(
        Arc::ptr_eq(&before, &after),
        "hand-off execution never replaces the snapshot"
    );
    assert_eq!(
        after.node(node).map(|node| node.kind()),
        Some(NodeKind::Dir)
    );
    assert!(
        app.marks().is_empty(),
        "a hand-off is not built-in deletion"
    );
}

#[derive(Default)]
struct Gate {
    started: AtomicBool,
    release: AtomicBool,
    calls: AtomicUsize,
}

/// A runner that keeps its first call in flight until the test releases it.
struct GatedRunner {
    gate: Arc<Gate>,
}

impl HandoffRunner for GatedRunner {
    fn run(&self, _argv: &[OsString]) -> io::Result<HandoffOutput> {
        self.gate.calls.fetch_add(1, Ordering::SeqCst);
        self.gate.started.store(true, Ordering::SeqCst);
        while !self.gate.release.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(HandoffOutput {
            stdout: Vec::<u8>::new(),
            stderr: Vec::<u8>::new(),
            exit: Some(0),
        })
    }
}

// covers: PKG-002
#[test]
fn only_one_handoff_runs_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    write_catalog(dir.path());
    let gate = Arc::new(Gate::default());
    let runner = Arc::new(GatedRunner {
        gate: Arc::clone(&gate),
    });
    let mut app = app_with(dir.path(), Arc::clone(&runner));
    scan(&mut app);
    request(&mut app);
    app.handle(Command::ConfirmHandoff);
    wait_for(&mut app, |_| gate.started.load(Ordering::SeqCst));

    request(&mut app);
    assert!(
        app.handoff().confirmation.is_none(),
        "a second confirmation is refused while a hand-off runs"
    );
    assert!(has_notice(&app, Msg::HandoffRunning));
    app.handle(Command::ConfirmHandoff);
    assert_eq!(gate.calls.load(Ordering::SeqCst), 1);

    gate.release.store(true, Ordering::SeqCst);
    wait_result(&mut app);
    assert_eq!(gate.calls.load(Ordering::SeqCst), 1);
    assert!(app.handoff().result.is_some());
}
