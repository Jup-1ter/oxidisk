//! Built-in catalog rules (CAT-001, CAT-002, PKG-002, ADR-0013).
//!
//! Every built-in rule gets a positive and a negative fixture. Fixtures are
//! built through `disk_core::snapshot::SnapshotBuilder`, so matching never
//! touches the filesystem (CAT-001).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use disk_catalog::{
    Action, Catalog, PATH_PLACEHOLDER, Risk, Rule, RuleKind, RuleMatch, USER_FILE_NAME,
    user_path_in,
};
use disk_core::ports::{Capabilities, FileId};
use disk_core::snapshot::{NodeId, NodePath, NodeSpec, SideTable, Snapshot, SnapshotBuilder};

enum Kind {
    Dir,
    File,
}

struct Entry {
    name: OsString,
    kind: Kind,
    children: Vec<Self>,
}

impl Entry {
    fn dir(name: &str, children: Vec<Self>) -> Self {
        Self {
            name: OsString::from(name),
            kind: Kind::Dir,
            children,
        }
    }

    fn file(name: &str) -> Self {
        Self {
            name: OsString::from(name),
            kind: Kind::File,
            children: Vec::new(),
        }
    }
}

fn subtree_len(entry: &Entry) -> u32 {
    entry
        .children
        .iter()
        .fold(1_u32, |sum, child| sum.saturating_add(subtree_len(child)))
}

fn counts(entry: &Entry) -> (u32, u32, u32) {
    match entry.kind {
        Kind::File => (1, 0, 1),
        Kind::Dir => entry.children.iter().fold((0, 1, 0), |sums, child| {
            let (files, dirs, inodes) = counts(child);
            (
                sums.0.saturating_add(files),
                sums.1.saturating_add(dirs),
                sums.2.saturating_add(inodes),
            )
        }),
    }
}

fn push(
    builder: &mut SnapshotBuilder,
    parent: Option<NodeId>,
    entry: &Entry,
    ids: &mut Vec<NodeId>,
) -> NodeId {
    let (files, dirs, inodes) = counts(entry);
    let spec = match entry.kind {
        Kind::Dir => NodeSpec {
            parent,
            subtree_len: subtree_len(entry),
            files,
            dirs,
            inodes,
            ..NodeSpec::dir()
        },
        Kind::File => NodeSpec {
            parent,
            subtree_len: 1,
            ..NodeSpec::file()
        },
    };
    let id = builder.push_node(&entry.name, spec).unwrap();
    ids.push(id);
    for child in &entry.children {
        let _ = push(builder, Some(id), child, ids);
    }
    id
}

fn snapshot_at(root: &str, entries: Vec<Entry>) -> Snapshot {
    let root_path = PathBuf::from(root);
    let root_name = root_path
        .file_name()
        .map_or_else(|| OsString::from("/"), OsString::from);
    let mut builder = SnapshotBuilder::new(root_path, UNIX_EPOCH, Capabilities::default());
    let root = Entry {
        name: root_name,
        kind: Kind::Dir,
        children: entries,
    };
    let mut ids = Vec::new();
    let _ = push(&mut builder, None, &root, &mut ids);
    let rows = ids
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, FileId::new(1, index as u64)))
        .collect();
    builder.set_file_ids(SideTable::from_rows(rows));
    builder.build().unwrap()
}

fn resolve(snapshot: &Snapshot, parts: &[&str]) -> NodeId {
    let path = NodePath::from_components(parts.iter().map(OsString::from));
    snapshot.resolve(&path).unwrap()
}

fn matches<'a>(catalog: &'a Catalog, snapshot: &Snapshot) -> Vec<RuleMatch<'a>> {
    catalog.matches(snapshot)
}

fn one<'a>(catalog: &'a Catalog, snapshot: &Snapshot) -> RuleMatch<'a> {
    let mut matches = matches(catalog, snapshot);
    assert_eq!(matches.len(), 1, "want exactly one match: {matches:?}");
    matches.remove(0)
}

fn rule<'a>(catalog: &'a Catalog, id: &str) -> &'a Rule {
    catalog
        .rules()
        .iter()
        .find(|rule| rule.id() == id)
        .unwrap_or_else(|| panic!("missing rule `{id}`"))
}

// covers: CAT-001
#[test]
fn builtin_catalog_defines_the_named_rules_in_matching_order() {
    let catalog = Catalog::builtin().unwrap();
    let ids: Vec<&str> = catalog.rules().iter().map(Rule::id).collect();
    assert_eq!(
        ids,
        [
            "rust-target",
            "node-modules",
            "gradle-caches",
            "gradle-build",
            "gradle-build-kts",
            "python-pycache",
            "python-venv",
            "user-cache",
            "nix-store",
        ]
    );
    for rule in catalog.rules() {
        assert!(!rule.description().is_empty(), "rule `{}`", rule.id());
    }
}

// covers: CAT-001
#[test]
fn rust_target_requires_a_cargo_toml_sibling() {
    let catalog = Catalog::builtin().unwrap();
    let snapshot = snapshot_at(
        "/scan",
        vec![
            Entry::dir(
                "project",
                vec![Entry::file("Cargo.toml"), Entry::dir("target", vec![])],
            ),
            Entry::dir("no-marker", vec![Entry::dir("target", vec![])]),
        ],
    );

    let matched = one(&catalog, &snapshot);
    assert_eq!(matched.rule.id(), "rust-target");
    assert_eq!(matched.node, resolve(&snapshot, &["project", "target"]));
    assert_eq!(matched.path, PathBuf::from("/scan/project/target"));
    assert_eq!(matched.rule.risk(), Risk::Regenerable);
    assert_eq!(matched.rule.kind(), RuleKind::Dir);
    assert_eq!(matched.rule.action(), &Action::Mark);
}

// covers: CAT-001
#[test]
fn node_modules_requires_a_package_json_sibling() {
    let catalog = Catalog::builtin().unwrap();
    let snapshot = snapshot_at(
        "/scan",
        vec![
            Entry::dir(
                "app",
                vec![
                    Entry::file("package.json"),
                    Entry::dir("node_modules", vec![Entry::file("dep")]),
                ],
            ),
            Entry::dir("no-marker", vec![Entry::dir("node_modules", vec![])]),
            Entry::dir(
                "directory-marker",
                vec![
                    Entry::dir("package.json", vec![]),
                    Entry::dir("node_modules", vec![]),
                ],
            ),
        ],
    );

    let matched = one(&catalog, &snapshot);
    assert_eq!(matched.rule.id(), "node-modules");
    assert_eq!(matched.node, resolve(&snapshot, &["app", "node_modules"]));
    assert_eq!(matched.rule.risk(), Risk::Regenerable);
}

// covers: CAT-001
#[test]
fn gradle_caches_matches_only_the_home_directory_one() {
    let catalog = Catalog::builtin().unwrap();
    let snapshot = snapshot_at(
        "/home/u",
        vec![
            Entry::dir(".gradle", vec![Entry::dir("caches", vec![])]),
            Entry::dir(
                "project",
                vec![Entry::dir(".gradle", vec![Entry::dir("caches", vec![])])],
            ),
        ],
    );

    let matched = one(&catalog, &snapshot);
    assert_eq!(matched.rule.id(), "gradle-caches");
    assert_eq!(matched.node, resolve(&snapshot, &[".gradle", "caches"]));
    assert_eq!(matched.path, PathBuf::from("/home/u/.gradle/caches"));
    assert_eq!(matched.rule.risk(), Risk::Cache);
}

// covers: CAT-001
#[test]
fn gradle_build_accepts_a_groovy_or_a_kotlin_build_script() {
    let catalog = Catalog::builtin().unwrap();
    let snapshot = snapshot_at(
        "/scan",
        vec![
            Entry::dir(
                "groovy",
                vec![Entry::file("build.gradle"), Entry::dir("build", vec![])],
            ),
            Entry::dir(
                "kotlin",
                vec![Entry::file("build.gradle.kts"), Entry::dir("build", vec![])],
            ),
            Entry::dir("plain", vec![Entry::dir("build", vec![])]),
        ],
    );

    let matches = matches(&catalog, &snapshot);
    let ids: Vec<&str> = matches.iter().map(|matched| matched.rule.id()).collect();
    assert_eq!(ids, ["gradle-build", "gradle-build-kts"]);
    assert_eq!(matches[0].node, resolve(&snapshot, &["groovy", "build"]));
    assert_eq!(matches[1].node, resolve(&snapshot, &["kotlin", "build"]));
    for matched in &matches {
        assert_eq!(matched.rule.risk(), Risk::Regenerable);
    }
}

// covers: CAT-001
#[test]
fn python_pycache_matches_only_directories() {
    let catalog = Catalog::builtin().unwrap();
    let snapshot = snapshot_at(
        "/scan",
        vec![
            Entry::dir("__pycache__", vec![Entry::file("module.pyc")]),
            Entry::dir("pycache", vec![]),
            Entry::dir("pkg", vec![Entry::file("__pycache__")]),
        ],
    );

    let matched = one(&catalog, &snapshot);
    assert_eq!(matched.rule.id(), "python-pycache");
    assert_eq!(matched.node, resolve(&snapshot, &["__pycache__"]));
    assert_eq!(matched.rule.risk(), Risk::Cache);
    assert_eq!(matched.rule.kind(), RuleKind::Dir);
}

// covers: CAT-001
#[test]
fn python_venv_requires_a_pyproject_toml_and_is_regenerable() {
    let catalog = Catalog::builtin().unwrap();
    let snapshot = snapshot_at(
        "/scan",
        vec![
            Entry::dir(
                "app",
                vec![
                    Entry::file("pyproject.toml"),
                    Entry::dir(".venv", vec![Entry::file("installed-package")]),
                ],
            ),
            Entry::dir("bare", vec![Entry::dir(".venv", vec![])]),
        ],
    );

    let matched = one(&catalog, &snapshot);
    assert_eq!(matched.rule.id(), "python-venv");
    assert_eq!(matched.node, resolve(&snapshot, &["app", ".venv"]));
    assert_eq!(matched.rule.risk(), Risk::Regenerable);
    assert!(
        matched.rule.description().contains("installed packages"),
        "{}",
        matched.rule.description()
    );
}

// covers: CAT-001
#[test]
fn user_cache_matches_the_home_directory_cache() {
    let catalog = Catalog::builtin().unwrap();
    let snapshot = snapshot_at(
        "/home/u",
        vec![
            Entry::dir(".cache", vec![Entry::file("entry")]),
            Entry::dir("project", vec![Entry::dir(".cache", vec![])]),
        ],
    );

    let matched = one(&catalog, &snapshot);
    assert_eq!(matched.rule.id(), "user-cache");
    assert_eq!(matched.node, resolve(&snapshot, &[".cache"]));
    assert_eq!(matched.path, PathBuf::from("/home/u/.cache"));
    assert_eq!(matched.rule.risk(), Risk::Cache);
}

// covers: CAT-001, PKG-002
#[test]
fn nix_store_is_an_absolute_handoff_outside_the_marker_rules() {
    let catalog = Catalog::builtin().unwrap();

    let at_root = snapshot_at(
        "/",
        vec![Entry::dir("nix", vec![Entry::dir("store", vec![])])],
    );
    let matched = one(&catalog, &at_root);
    assert_eq!(matched.rule.id(), "nix-store");
    assert_eq!(matched.path, PathBuf::from("/nix/store"));
    assert_eq!(matched.rule.risk(), Risk::Regenerable);
    let Action::Handoff(handoff) = matched.rule.action() else {
        panic!("nix-store must be a hand-off, not built-in deletion")
    };
    assert_eq!(handoff.owner(), "Nix");
    assert_eq!(handoff.command(), ["nix-collect-garbage".to_owned()]);
    assert_eq!(
        handoff.argv(Path::new("/nix/store")),
        [OsString::from("nix-collect-garbage")]
    );

    let elsewhere = snapshot_at(
        "/scan",
        vec![Entry::dir("nix", vec![Entry::dir("store", vec![])])],
    );
    assert!(matches(&catalog, &elsewhere).is_empty());
}

// covers: PKG-002
#[test]
fn handoff_substitutes_the_path_only_as_a_whole_argument() {
    let catalog = Catalog::parse(
        concat!(
            "[[rule]]\nid = \"nix-store\"\ndescription = \"Nix store\"\n",
            "risk = \"regenerable\"\npath_glob = \"/nix/store\"\n",
            "action = { handoff = { owner = \"Nix\", command = [\n",
            "  \"nix-collect-garbage\",\n",
            "  \"{path}\",\n",
            "  \"prefix{path}\",\n",
            "] } }\n",
        ),
        "catalog.toml",
    )
    .unwrap();
    let Action::Handoff(handoff) = catalog.rules()[0].action() else {
        panic!("hand-off")
    };
    assert_eq!(PATH_PLACEHOLDER, "{path}");
    assert_eq!(
        handoff.argv(Path::new("/nix/store")),
        [
            OsString::from("nix-collect-garbage"),
            OsString::from("/nix/store"),
            OsString::from("prefix{path}"),
        ]
    );
}

// covers: CAT-001
#[test]
fn a_matched_builtin_directory_s_subtree_is_not_matched_further() {
    let catalog = Catalog::builtin().unwrap();
    let snapshot = snapshot_at(
        "/scan",
        vec![
            Entry::file("Cargo.toml"),
            Entry::dir(
                "target",
                vec![
                    Entry::file("Cargo.toml"),
                    Entry::dir("target", vec![Entry::dir("__pycache__", vec![])]),
                ],
            ),
        ],
    );

    let matched = one(&catalog, &snapshot);
    assert_eq!(matched.rule.id(), "rust-target");
    assert_eq!(matched.node, resolve(&snapshot, &["target"]));
}

// covers: CAT-002
#[test]
fn a_user_rule_replaces_a_builtin_rule_by_id() {
    let mut catalog = Catalog::builtin().unwrap();
    let user = Catalog::parse(
        concat!(
            "[[rule]]\nid = \"rust-target\"\ndescription = \"my target\"\n",
            "risk = \"user-data\"\nname = \"target\"\naction = \"mark\"\n",
        ),
        "catalog.toml",
    )
    .unwrap();
    catalog.merge(user);

    let replaced = rule(&catalog, "rust-target");
    assert_eq!(replaced.description(), "my target");
    assert_eq!(replaced.risk(), Risk::UserData);
    assert_eq!(replaced.sibling(), None);

    // The override no longer requires the sibling marker.
    let snapshot = snapshot_at("/scan", vec![Entry::dir("target", vec![])]);
    let matched = one(&catalog, &snapshot);
    assert_eq!(matched.rule.id(), "rust-target");
}

// covers: CAT-002
#[test]
fn user_catalog_path_is_below_the_configuration_directory() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(user_path_in(dir.path()), dir.path().join(USER_FILE_NAME));
    assert_eq!(USER_FILE_NAME, "catalog.toml");

    let builtins = Catalog::builtin().unwrap();
    let loaded = Catalog::load(dir.path()).unwrap();
    assert_eq!(loaded.rules().len(), builtins.rules().len());
}
