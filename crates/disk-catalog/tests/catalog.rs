//! Catalog parsing, merging and snapshot matching (CAT-001, CAT-002, PKG-002).
//!
//! Fixtures are built directly through `disk_core::snapshot::SnapshotBuilder`;
//! no test reads the real filesystem except the user-catalog temp directory.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic on failure by design"
)]

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use disk_catalog::{
    Action, Catalog, Matcher, PATH_PLACEHOLDER, Risk, RuleKind, USER_FILE_NAME, user_path_in,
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

    fn raw_dir(name: &[u8], children: Vec<Self>) -> Self {
        use std::os::unix::ffi::OsStringExt;
        Self {
            name: OsString::from_vec(name.to_vec()),
            kind: Kind::Dir,
            children,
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

fn snapshot(entries: Vec<Entry>) -> Snapshot {
    let mut builder =
        SnapshotBuilder::new(PathBuf::from("/scan"), UNIX_EPOCH, Capabilities::default());
    let root = Entry {
        name: OsString::from("scan"),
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

fn node_path(parts: &[&str]) -> NodePath {
    NodePath::from_components(parts.iter().map(OsString::from))
}

fn resolve(snapshot: &Snapshot, parts: &[&str]) -> NodeId {
    snapshot.resolve(&node_path(parts)).unwrap()
}

fn one<'a>(catalog: &'a Catalog, snapshot: &Snapshot) -> disk_catalog::RuleMatch<'a> {
    let mut matches = catalog.matches(snapshot);
    assert_eq!(matches.len(), 1, "want exactly one match: {matches:?}");
    matches.remove(0)
}

// covers: CAT-001, PKG-002
#[test]
fn parses_the_adr_schema_including_a_handoff() {
    let catalog = Catalog::parse(
        concat!(
            "[[rule]]\n",
            "id = \"cargo-target\"\n",
            "description = \"Cargo build output\"\n",
            "risk = \"regenerable\"\n",
            "name = \"target\"\n",
            "sibling = \"Cargo.toml\"\n",
            "action = \"mark\"\n",
            "\n",
            "[[rule]]\n",
            "id = \"nix-store\"\n",
            "description = \"Nix store\"\n",
            "risk = \"regenerable\"\n",
            "kind = \"any\"\n",
            "path_glob = \"/nix/store\"\n",
            "action = { handoff = { owner = \"Nix\", command = [\"nix-collect-garbage\"] } }\n",
        ),
        "catalog.toml",
    )
    .unwrap();

    assert_eq!(catalog.rules().len(), 2);
    let target = &catalog.rules()[0];
    assert_eq!(target.id(), "cargo-target");
    assert_eq!(target.description(), "Cargo build output");
    assert_eq!(target.risk(), Risk::Regenerable);
    assert_eq!(target.kind(), RuleKind::Dir);
    assert_eq!(target.matcher().name(), Some(OsStr::new("target")));
    assert_eq!(target.sibling(), Some(OsStr::new("Cargo.toml")));
    assert_eq!(target.action(), &Action::Mark);

    let nix = &catalog.rules()[1];
    assert_eq!(nix.kind(), RuleKind::Any);
    let glob = nix.matcher().path_glob().expect("path_glob");
    assert_eq!(glob.pattern(), "/nix/store");
    assert!(glob.is_absolute());
    let Action::Handoff(handoff) = nix.action() else {
        panic!("hand-off action")
    };
    assert_eq!(handoff.owner(), "Nix");
    assert_eq!(handoff.command(), ["nix-collect-garbage".to_owned()]);
}

// covers: CAT-001
#[test]
fn parsing_errors_name_the_file_rule_key_and_position() {
    let unknown_key = Catalog::parse(
        concat!(
            "[[rule]]\n",
            "id = \"broken\"\n",
            "description = \"bad key\"\n",
            "risk = \"cache\"\n",
            "name = \"x\"\n",
            "prefx = \"/tmp\"\n",
            "action = \"mark\"\n",
        ),
        "/config/catalog.toml",
    )
    .expect_err("unknown key");
    let text = unknown_key.to_string();
    assert!(text.contains("/config/catalog.toml"), "{text}");
    assert!(text.contains("rule `broken`"), "{text}");
    assert!(text.contains("prefx"), "{text}");
    assert!(text.contains("line 6"), "{text}");

    let both = Catalog::parse(
        concat!(
            "[[rule]]\n",
            "id = \"both\"\n",
            "description = \"two matchers\"\n",
            "risk = \"cache\"\n",
            "name = \"x\"\n",
            "path_glob = \"**/x\"\n",
            "action = \"mark\"\n",
        ),
        "catalog.toml",
    )
    .expect_err("both matchers");
    let text = both.to_string();
    assert!(text.contains("rule `both`"), "{text}");
    assert!(text.contains("`name`"), "{text}");
    assert!(text.contains("`path_glob`"), "{text}");
    assert!(text.contains("line 1"), "{text}");

    let bad_glob = Catalog::parse(
        concat!(
            "[[rule]]\n",
            "id = \"bad-glob\"\n",
            "description = \"unclosed class\"\n",
            "risk = \"cache\"\n",
            "path_glob = \"[unclosed\"\n",
            "action = \"mark\"\n",
        ),
        "catalog.toml",
    )
    .expect_err("bad glob");
    let text = bad_glob.to_string();
    assert!(text.contains("rule `bad-glob`"), "{text}");
    assert!(text.contains("path_glob"), "{text}");

    let duplicate = Catalog::parse(
        concat!(
            "[[rule]]\n",
            "id = \"same\"\n",
            "description = \"first\"\n",
            "risk = \"cache\"\n",
            "name = \"x\"\n",
            "action = \"mark\"\n",
            "\n",
            "[[rule]]\n",
            "id = \"same\"\n",
            "description = \"second\"\n",
            "risk = \"cache\"\n",
            "name = \"y\"\n",
            "action = \"mark\"\n",
        ),
        "catalog.toml",
    )
    .expect_err("duplicate id");
    let text = duplicate.to_string();
    assert!(text.contains("rule `same`"), "{text}");
    assert!(text.contains("duplicate"), "{text}");

    let syntax = Catalog::parse("[[rule]\nid = \"x\"\n", "broken.toml").expect_err("syntax");
    let text = syntax.to_string();
    assert!(text.contains("broken.toml"), "{text}");
    assert!(text.contains("line 1"), "{text}");
}

// covers: CAT-001
#[test]
fn name_matches_an_entry_and_path_glob_matches_a_path() {
    let snapshot = snapshot(vec![
        Entry::dir("target", vec![Entry::file("artifact")]),
        Entry::dir("keep", vec![Entry::file("target")]),
    ]);

    let by_name = Catalog::parse(
        concat!(
            "[[rule]]\nid = \"target\"\ndescription = \"dirs named target\"\n",
            "risk = \"regenerable\"\nname = \"target\"\naction = \"mark\"\n",
        ),
        "name.toml",
    )
    .unwrap();
    let matches = by_name.matches(&snapshot);
    assert_eq!(matches.len(), 1, "name matches the directory only");
    assert_eq!(matches[0].node, resolve(&snapshot, &["target"]));
    assert_eq!(matches[0].path, PathBuf::from("/scan/target"));

    let by_any_glob = Catalog::parse(
        concat!(
            "[[rule]]\nid = \"target\"\ndescription = \"everything named target\"\n",
            "risk = \"regenerable\"\nkind = \"any\"\npath_glob = \"**/target\"\n",
            "action = \"mark\"\n",
        ),
        "glob.toml",
    )
    .unwrap();
    let matches = by_any_glob.matches(&snapshot);
    assert_eq!(matches.len(), 2, "the dir and the file are matched");
    assert_eq!(matches[0].node, resolve(&snapshot, &["target"]));
    assert_eq!(matches[1].node, resolve(&snapshot, &["keep", "target"]));

    let absolute = Catalog::parse(
        concat!(
            "[[rule]]\nid = \"absolute\"\ndescription = \"absolute\"\n",
            "risk = \"cache\"\nkind = \"dir\"\npath_glob = \"/scan/keep\"\n",
            "action = \"mark\"\n",
        ),
        "absolute.toml",
    )
    .unwrap();
    assert_eq!(
        one(&absolute, &snapshot).node,
        resolve(&snapshot, &["keep"])
    );
}

// covers: CAT-001
#[test]
fn sibling_is_checked_among_the_parent_s_children() {
    let snapshot = snapshot(vec![
        Entry::dir(
            "a",
            vec![Entry::file("Cargo.toml"), Entry::dir("target", vec![])],
        ),
        Entry::dir("b", vec![Entry::dir("target", vec![])]),
    ]);
    let catalog = Catalog::parse(
        concat!(
            "[[rule]]\nid = \"cargo-target\"\ndescription = \"Cargo target\"\n",
            "risk = \"regenerable\"\nname = \"target\"\nsibling = \"Cargo.toml\"\n",
            "action = \"mark\"\n",
        ),
        "catalog.toml",
    )
    .unwrap();

    let matched = one(&catalog, &snapshot);
    assert_eq!(matched.node, resolve(&snapshot, &["a", "target"]));
    assert_eq!(matched.path, PathBuf::from("/scan/a/target"));
}

// covers: CAT-001
#[test]
fn a_matched_directory_s_subtree_is_not_matched_further() {
    let snapshot = snapshot(vec![Entry::dir(
        "a",
        vec![Entry::dir(
            "target",
            vec![Entry::dir("target", vec![Entry::dir("target", vec![])])],
        )],
    )]);
    let catalog = Catalog::parse(
        concat!(
            "[[rule]]\nid = \"target\"\ndescription = \"target\"\n",
            "risk = \"regenerable\"\nname = \"target\"\naction = \"mark\"\n",
        ),
        "catalog.toml",
    )
    .unwrap();

    let matched = one(&catalog, &snapshot);
    assert_eq!(matched.node, resolve(&snapshot, &["a", "target"]));
}

// covers: CAT-002
#[test]
fn a_user_rule_replaces_a_built_in_rule_with_the_same_id() {
    let builtin = Catalog::parse(
        concat!(
            "[[rule]]\nid = \"shared\"\ndescription = \"built-in\"\n",
            "risk = \"cache\"\nname = \"a\"\naction = \"mark\"\n",
            "\n",
            "[[rule]]\nid = \"kept\"\ndescription = \"kept\"\n",
            "risk = \"cache\"\nname = \"b\"\naction = \"mark\"\n",
        ),
        "builtin.toml",
    )
    .unwrap();
    let user = Catalog::parse(
        concat!(
            "[[rule]]\nid = \"shared\"\ndescription = \"user\"\n",
            "risk = \"user-data\"\nname = \"c\"\naction = \"mark\"\n",
            "\n",
            "[[rule]]\nid = \"added\"\ndescription = \"added\"\n",
            "risk = \"cache\"\nname = \"d\"\naction = \"mark\"\n",
        ),
        "catalog.toml",
    )
    .unwrap();

    let mut catalog = builtin;
    catalog.merge(user);
    let ids: Vec<&str> = catalog.rules().iter().map(disk_catalog::Rule::id).collect();
    assert_eq!(ids, ["shared", "kept", "added"]);
    assert_eq!(catalog.rules()[0].description(), "user");
    assert_eq!(catalog.rules()[0].risk(), Risk::UserData);
    assert_eq!(catalog.rules()[1].description(), "kept");
}

// covers: CAT-002
#[test]
fn load_reads_the_user_catalog_below_the_config_directory() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(user_path_in(dir.path()), dir.path().join(USER_FILE_NAME));

    // Missing user file: built-ins only.
    let missing = Catalog::load(dir.path()).unwrap();
    assert_eq!(
        missing.rules().len(),
        Catalog::builtin().unwrap().rules().len()
    );

    std::fs::write(
        user_path_in(dir.path()),
        concat!(
            "[[rule]]\nid = \"mine\"\ndescription = \"mine\"\n",
            "risk = \"cache\"\nname = \"mine\"\naction = \"mark\"\n",
        ),
    )
    .unwrap();
    let loaded = Catalog::load(dir.path()).unwrap();
    assert!(loaded.rules().iter().any(|rule| rule.id() == "mine"));
}

// covers: PKG-002
#[test]
fn handoff_argv_substitutes_only_a_whole_path_argument() {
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
    assert_eq!(
        handoff.argv(Path::new("/nix/store")),
        [
            OsString::from("nix-collect-garbage"),
            OsString::from("/nix/store"),
            OsString::from("prefix{path}"),
        ]
    );
    assert_eq!(PATH_PLACEHOLDER, "{path}");
}

// covers: CAT-001
#[cfg(unix)]
#[test]
fn non_utf8_paths_match_through_lossy_globs_and_keep_their_bytes() {
    use std::os::unix::ffi::OsStrExt;

    let snapshot = snapshot(vec![Entry::raw_dir(b"bad\xff\xfe", vec![Entry::file("x")])]);
    let catalog = Catalog::parse(
        concat!(
            "[[rule]]\nid = \"bad\"\ndescription = \"non-UTF-8\"\n",
            "risk = \"cache\"\npath_glob = \"bad*\"\naction = \"mark\"\n",
        ),
        "catalog.toml",
    )
    .unwrap();

    let matched = one(&catalog, &snapshot);
    assert!(
        matched
            .path
            .as_os_str()
            .as_bytes()
            .ends_with(b"bad\xff\xfe")
    );
    assert!(matches!(matched.rule.matcher(), Matcher::PathGlob(_)));
}
