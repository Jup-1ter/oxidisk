//! Export format tests (T8.2).
//!
//! Covers SAVE-002: JSON is one array of preorder node objects, CSV has a
//! header row and the same columns, both stream the absolute snapshot path,
//! and non-UTF-8 paths carry a lowercase hex dump only when needed.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use disk_core::names::os_string_from_encoded;
use disk_core::ports::{Capabilities, FileId};
use disk_core::snapshot::{
    NodeFlags, NodeId, NodeKind, NodeSpec, SideTable, Snapshot, SnapshotBuilder,
};
use tempfile::TempDir;

use super::{csv, json};

/// One hand-built node of a fixture snapshot.
struct FixtureNode {
    name: &'static [u8],
    parent: Option<u32>,
    subtree_len: u32,
    kind: NodeKind,
    flags: NodeFlags,
    mtime: Option<u64>,
    alloc_total: u64,
    apparent_total: u64,
    files: u32,
    dirs: u32,
}

impl FixtureNode {
    #[expect(
        clippy::too_many_arguments,
        reason = "the test fixture spells out every exported metric"
    )]
    const fn dir(
        name: &'static [u8],
        parent: Option<u32>,
        subtree_len: u32,
        mtime: Option<u64>,
        alloc_total: u64,
        apparent_total: u64,
        files: u32,
        dirs: u32,
    ) -> Self {
        Self {
            name,
            parent,
            subtree_len,
            kind: NodeKind::Dir,
            flags: NodeFlags::EMPTY,
            mtime,
            alloc_total,
            apparent_total,
            files,
            dirs,
        }
    }

    const fn file(
        name: &'static [u8],
        parent: Option<u32>,
        mtime: Option<u64>,
        alloc_total: u64,
        apparent_total: u64,
    ) -> Self {
        Self {
            name,
            parent,
            subtree_len: 1,
            kind: NodeKind::File,
            flags: NodeFlags::EMPTY,
            mtime,
            alloc_total,
            apparent_total,
            files: 1,
            dirs: 0,
        }
    }
}

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

fn build(root_path: &[u8], nodes: &[FixtureNode]) -> Snapshot {
    let mut builder = SnapshotBuilder::new(
        PathBuf::from(os_string_from_encoded(root_path)),
        at(9_000),
        Capabilities::default(),
    );
    builder.reserve(nodes.len(), 0);
    let mut dir_ids = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        let id = builder
            .push_node_encoded(
                node.name,
                NodeSpec {
                    parent: node.parent.map(NodeId::from_index),
                    subtree_len: node.subtree_len,
                    kind: node.kind,
                    flags: node.flags,
                    error: None,
                    mtime: node.mtime.map(at),
                    alloc_total: node.alloc_total,
                    apparent_total: node.apparent_total,
                    files: node.files,
                    dirs: node.dirs,
                    inodes: node.files,
                },
            )
            .unwrap();
        if node.kind == NodeKind::Dir {
            dir_ids.push((id, FileId::new(1, u64::try_from(index).unwrap())));
        }
    }
    builder.set_file_ids(SideTable::from_rows(dir_ids));
    builder.build().unwrap()
}

/// A UTF-8 snapshot with files, a broken symlink and a special entry.
fn known() -> Snapshot {
    build(
        b"/scan",
        &[
            FixtureNode::dir(b"scan", None, 5, None, 1500, 1510, 3, 2),
            FixtureNode::dir(b"alpha", Some(0), 2, Some(3600), 1500, 1500, 1, 1),
            FixtureNode::file(b"one.txt", Some(1), Some(7200), 1500, 1500),
            FixtureNode {
                name: b"link",
                parent: Some(0),
                subtree_len: 1,
                kind: NodeKind::Symlink,
                flags: NodeFlags::BROKEN_SYMLINK,
                mtime: None,
                alloc_total: 0,
                apparent_total: 10,
                files: 1,
                dirs: 0,
            },
            FixtureNode {
                name: b"special",
                parent: Some(0),
                subtree_len: 1,
                kind: NodeKind::Special,
                flags: NodeFlags::EMPTY,
                mtime: None,
                alloc_total: 0,
                apparent_total: 0,
                files: 1,
                dirs: 0,
            },
        ],
    )
}

#[test]
fn json_is_the_exact_preorder_document() {
    // covers: SAVE-002
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("known.json");
    json(&file, &known()).unwrap();

    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        text,
        concat!(
            "[",
            r#"{"path":"/scan","kind":"dir","alloc_total":1500,"apparent_total":1510,"#,
            r#""files":3,"dirs":2,"mtime":null,"flags":[]},"#,
            r#"{"path":"/scan/alpha","kind":"dir","alloc_total":1500,"apparent_total":1500,"#,
            r#""files":1,"dirs":1,"mtime":3600,"flags":[]},"#,
            r#"{"path":"/scan/alpha/one.txt","kind":"file","alloc_total":1500,"#,
            r#""apparent_total":1500,"files":1,"dirs":0,"mtime":7200,"flags":[]},"#,
            r#"{"path":"/scan/link","kind":"symlink","alloc_total":0,"apparent_total":10,"#,
            r#""files":1,"dirs":0,"mtime":null,"flags":["broken_symlink"]},"#,
            r#"{"path":"/scan/special","kind":"special","alloc_total":0,"apparent_total":0,"#,
            r#""files":1,"dirs":0,"mtime":null,"flags":[]}"#,
            "]",
        ),
    );

    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let nodes = value.as_array().unwrap();
    assert_eq!(nodes.len(), known().len());
    assert_eq!(nodes[0]["path"], "/scan");
    assert_eq!(nodes[1]["path"], "/scan/alpha");
    assert_eq!(nodes[2]["path"], "/scan/alpha/one.txt");
    assert_eq!(nodes[3]["path"], "/scan/link");
    assert_eq!(nodes[4]["path"], "/scan/special");
    assert!(nodes[2]["alloc_total"].is_u64());
    assert!(nodes[2]["files"].is_u64());
    assert!(nodes[1]["mtime"].is_u64());
    assert!(nodes[0]["mtime"].is_null());
    for node in nodes {
        assert!(
            node.get("path_bytes_hex").is_none(),
            "a valid UTF-8 path carries no hex column",
        );
    }
}

#[test]
fn csv_has_a_header_and_one_quoted_row_per_node() {
    // covers: SAVE-002
    let snapshot = build(
        b"/scan",
        &[
            FixtureNode::dir(b"scan", None, 2, None, 20, 20, 1, 1),
            FixtureNode::file(b"a,b\"c", Some(0), None, 20, 20),
        ],
    );
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("known.csv");
    csv(&file, &snapshot).unwrap();

    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        text,
        concat!(
            "path,kind,alloc_total,apparent_total,files,dirs,mtime,flags\n",
            "/scan,dir,20,20,1,1,,\n",
            "\"/scan/a,b\"\"c\",file,20,20,1,0,,\n",
        ),
    );

    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .from_reader(text.as_bytes());
    let records: Vec<_> = reader.records().map(Result::unwrap).collect();
    assert_eq!(records.len(), 3, "header plus two node rows");
    assert_eq!(records[0].get(0), Some("path"));
    assert_eq!(records[1].get(0), Some("/scan"));
    assert_eq!(records[1].get(6), Some(""), "unknown mtime is empty");
    assert_eq!(records[2].get(0), Some("/scan/a,b\"c"));
    assert_eq!(records[2].get(7), Some(""), "no flags is an empty field");
}

#[test]
fn non_utf8_paths_add_the_lossy_string_and_lowercase_hex() {
    // covers: SAVE-002
    let snapshot = build(
        b"/scan/\xFF",
        &[
            FixtureNode::dir(b"scan", None, 2, None, 0, 10, 1, 1),
            FixtureNode::file(b"\xFEbad\xFF", Some(0), None, 0, 10),
        ],
    );
    let dir = TempDir::new().unwrap();
    let json_file = dir.path().join("lossy.json");
    let csv_file = dir.path().join("lossy.csv");
    json(&json_file, &snapshot).unwrap();
    csv(&csv_file, &snapshot).unwrap();

    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&json_file).unwrap()).unwrap();
    let nodes = value.as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    assert_eq!(nodes[1]["path"], "/scan/\u{FFFD}/\u{FFFD}bad\u{FFFD}");
    assert_eq!(nodes[1]["path_bytes_hex"], "2f7363616e2fff2ffe626164ff");
    assert_eq!(nodes[0]["path_bytes_hex"], "2f7363616e2fff");

    let text = std::fs::read_to_string(&csv_file).unwrap();
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .from_reader(text.as_bytes());
    let records: Vec<_> = reader.records().map(Result::unwrap).collect();
    assert_eq!(records[0].get(8), Some("path_bytes_hex"));
    assert_eq!(records[1].get(8), Some("2f7363616e2fff"));
    assert_eq!(records[2].get(8), Some("2f7363616e2fff2ffe626164ff"));
}
