//! App-level catalog loading and matching (CAT-001, CAT-002, PKG-002,
//! ADR-0013, testing.md §5).
//!
//! The scanner is the real scanner over `disk_scan::fake`; the configuration
//! directory is a temporary directory, so no test touches the real filesystem
//! outside it.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use disk_app::text::Msg;
use disk_app::{Action, App, AppState, Catalog, Command, Platform, Risk, ScanBackend, ScanStatus};
use disk_core::ports::ConfigDirs;
use disk_scan::fake::{FakeFs, FakeFsBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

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

fn fixture() -> FakeFs {
    let mut builder = FakeFsBuilder::new();
    builder
        .dir("/project")
        .file("/project/Cargo.toml", 10, Some(10));
    builder
        .dir("/project/target")
        .file("/project/target/artifact", 100, Some(100));
    builder
        .dir("/node-app")
        .file("/node-app/package.json", 20, Some(20));
    builder
        .dir("/node-app/node_modules")
        .file("/node-app/node_modules/dep", 200, Some(200));
    builder.dir("/keep").file("/keep/f", 1, Some(1));
    builder.build().unwrap()
}

fn app_with(dir: &Path) -> App {
    let fs = fixture();
    let mounts = fs.mounts().to_vec();
    App::new(
        Platform::new(Box::new(FakeBackend { fs, mounts }))
            .with_config(Box::new(TestConfig {
                dir: dir.to_path_buf(),
            }))
            .with_cleanup_enabled(true),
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
    assert_eq!(app.state().scan, ScanStatus::Idle);
}

fn has_notice(app: &App, msg: Msg) -> bool {
    app.state().messages.iter().any(|notice| notice.msg == msg)
}

// covers: CAT-001, CAT-002
#[test]
fn app_loads_the_builtin_catalog_without_a_user_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with(dir.path());
    assert_eq!(
        app.catalog().rules().len(),
        Catalog::builtin().unwrap().rules().len()
    );
    assert!(!has_notice(&app, Msg::CatalogLoadFailed));

    scan(&mut app);
    let matches = app.catalog_matches();
    let mut paths: Vec<&Path> = matches
        .iter()
        .map(|matched| matched.path.as_path())
        .collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            Path::new("/node-app/node_modules"),
            Path::new("/project/target")
        ],
        "{matches:?}"
    );
    let target = matches
        .iter()
        .find(|matched| matched.rule.id() == "rust-target")
        .unwrap();
    assert_eq!(target.rule.risk(), Risk::Regenerable);
    assert_eq!(target.rule.action(), &Action::Mark);
}

// covers: CAT-002
#[test]
fn app_merges_user_rules_and_user_rule_overrides_by_id() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("catalog.toml"),
        concat!(
            "[[rule]]\nid = \"rust-target\"\ndescription = \"my target\"\n",
            "risk = \"user-data\"\nkind = \"any\"\nname = \"target\"\n",
            "action = \"mark\"\n",
            "\n",
            "[[rule]]\nid = \"scratch\"\ndescription = \"my scratch space\"\n",
            "risk = \"cache\"\nname = \"keep\"\naction = \"mark\"\n",
        ),
    )
    .unwrap();

    let mut app = app_with(dir.path());
    assert!(!has_notice(&app, Msg::CatalogLoadFailed));
    let ids: Vec<&str> = app
        .catalog()
        .rules()
        .iter()
        .map(disk_app::Rule::id)
        .collect();
    assert_eq!(ids.last(), Some(&"scratch"));
    assert_eq!(
        app.catalog()
            .rules()
            .iter()
            .find(|rule| rule.id() == "rust-target")
            .unwrap()
            .description(),
        "my target"
    );

    scan(&mut app);
    let matches = app.catalog_matches();
    let mut ids: Vec<&str> = matches.iter().map(|matched| matched.rule.id()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        ["node-modules", "rust-target", "scratch"],
        "{matches:?}"
    );
    let target = matches
        .iter()
        .find(|matched| matched.rule.id() == "rust-target")
        .unwrap();
    assert_eq!(target.rule.risk(), Risk::UserData);
    assert_eq!(target.path, PathBuf::from("/project/target"));
    let scratch = matches
        .iter()
        .find(|matched| matched.rule.id() == "scratch")
        .unwrap();
    assert_eq!(scratch.path, PathBuf::from("/keep"));
}

// covers: CAT-002
#[test]
fn an_invalid_user_catalog_reports_a_notice_and_keeps_the_builtins() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("catalog.toml"),
        "[[rule]\nid = \"broken\"\n",
    )
    .unwrap();

    let mut app = app_with(dir.path());
    assert!(has_notice(&app, Msg::CatalogLoadFailed));
    assert_eq!(
        app.catalog().rules().len(),
        Catalog::builtin().unwrap().rules().len()
    );

    scan(&mut app);
    let matches = app.catalog_matches();
    let mut ids: Vec<&str> = matches.iter().map(|matched| matched.rule.id()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["node-modules", "rust-target"]);
}

// covers: CAT-001, CAT-002, CLEAN-002, CLEAN-010
#[test]
fn a_catalog_match_is_marked_through_the_normal_review_flow() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with(dir.path());
    scan(&mut app);

    let (node, absolute) = {
        let found = app.catalog_matches();
        let matched = found
            .iter()
            .find(|matched| matched.rule.action() == &Action::Mark)
            .expect("the built-in target rule offers a mark");
        (matched.node, matched.path.clone())
    };
    let snapshot = app.state().snapshot.clone().unwrap();
    let relative = snapshot.node_path(node).expect("matched node has a path");

    app.handle(Command::Mark(relative.clone()));
    assert!(app.is_marked(&relative), "the match is marked by NodePath");
    assert_eq!(app.marks().len(), 1, "no separate deletion path is taken");

    app.handle(Command::OpenReview);
    let review = app.review().expect("Review opens for the mark");
    assert!(
        review
            .permanent
            .items
            .iter()
            .any(|item| item.path == absolute),
        "the Review plan resolves the catalog match: {review:?}"
    );
    assert_eq!(
        review.unmark_paths,
        vec![Some(relative)],
        "Review keeps the original mark for per-item unmark"
    );
}
