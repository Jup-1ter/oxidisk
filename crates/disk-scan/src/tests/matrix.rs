//! Scanner matrix of docs/testing.md §3 against the fake filesystem.

use std::ffi::OsStr;
use std::path::PathBuf;

use disk_core::age::AgeHist;
use disk_core::ports::EntryErrorKind;
use disk_core::snapshot::{NodeFlags, NodeId, NodeKind};

use super::{at, config, error_count, exists, node, reference, root, run, run_at};
use crate::fake::{ALL_ERROR_KINDS, DIR_SIZE, FakeFsBuilder, error};
use crate::{CancelToken, Exclusions, ScanOutcome, ScanWarning, scan};

fn build(f: impl FnOnce(&mut FakeFsBuilder)) -> crate::fake::FakeFs {
    let mut b = FakeFsBuilder::new();
    f(&mut b);
    b.build().unwrap()
}

// covers: SCAN-010
#[test]
fn empty_directory() {
    let fs = build(|_| {});
    let r = run(&fs, &config(2));
    assert_eq!(r.len(), 1);
    let root = root(&r);
    assert_eq!((root.files(), root.dirs()), (0, 1));
    assert_eq!(root.apparent_total(), DIR_SIZE);
    assert_eq!(root.alloc_total(), DIR_SIZE);
    assert_eq!(root.subtree_len(), 1);
    assert_eq!(root.flags(), NodeFlags::EMPTY);
}

// covers: SCAN-010, METR-001, METR-002
#[test]
fn nested_directories_sum_up_with_directory_own_sizes() {
    let fs = build(|b| {
        b.file("/a/b/c/f1", 100, Some(4096));
        b.file("/a/b/f2", 5000, Some(8192));
        b.file("/a/f3", 1, Some(4096));
        b.dir("/empty");
    });
    let r = run(&fs, &config(4));
    // dirs: /, a, b, c, empty = 5 own sizes of 4096.
    assert_eq!(root(&r).dirs(), 5);
    assert_eq!(root(&r).files(), 3);
    assert_eq!(root(&r).apparent_total(), 100 + 5000 + 1 + 5 * DIR_SIZE);
    assert_eq!(root(&r).alloc_total(), 4096 + 8192 + 4096 + 5 * DIR_SIZE);
    let b = node(&r, at(&r, "/a/b"));
    assert_eq!((b.files(), b.dirs()), (2, 2));
    assert_eq!(b.apparent_total(), 100 + 5000 + 2 * DIR_SIZE);
    assert_eq!(
        r.path(at(&r, "/a/b/c/f1")),
        Some(PathBuf::from("/a/b/c/f1"))
    );
}

// covers: SCAN-010, METR-001
#[test]
fn huge_and_empty_files() {
    let fs = build(|b| {
        b.file("/huge", 1 << 50, Some(1 << 50));
        b.file("/huge2", 1 << 50, Some(1 << 50));
        b.file("/zero", 0, Some(0));
    });
    let r = run(&fs, &config(2));
    assert_eq!(root(&r).apparent_total(), 2 << 50 | DIR_SIZE);
    assert_eq!(node(&r, at(&r, "/zero")).apparent_total(), 0);
    assert_eq!(r.own_alloc(at(&r, "/zero")), Some(0));
}

// covers: METR-001, METR-002
#[test]
fn sparse_file_keeps_apparent_and_allocated_apart() {
    let fs = build(|b| {
        b.file("/sparse", 10 << 30, Some(4096));
    });
    let r = run(&fs, &config(1));
    let n = node(&r, at(&r, "/sparse"));
    assert_eq!(n.apparent_total(), 10 << 30);
    assert_eq!(n.alloc_total(), 4096);
}

// covers: METR-010, METR-011, SCAN-013
#[test]
fn hard_links_counted_once_canonical_is_smallest_path() {
    let fs = build(|b| {
        b.file("/b/second", 1000, Some(4096));
        b.hard_link("/a/first", "/b/second");
        b.hard_link("/c/third", "/b/second");
    });
    for workers in [1, 8] {
        let r = run(&fs, &config(workers));
        let first = node(&r, at(&r, "/a/first"));
        let second = node(&r, at(&r, "/b/second"));
        let third = node(&r, at(&r, "/c/third"));
        assert!(!first.flags().contains(NodeFlags::HARDLINK_SECONDARY));
        assert!(second.flags().contains(NodeFlags::HARDLINK_SECONDARY));
        assert!(third.flags().contains(NodeFlags::HARDLINK_SECONDARY));
        assert_eq!(first.alloc_total(), 4096);
        assert_eq!((second.apparent_total(), second.alloc_total()), (0, 0));
        // Secondaries still count as names.
        assert_eq!(root(&r).files(), 3);
        // ... but only the canonical name contributes an inode (METR-012).
        assert_eq!(root(&r).inodes(), 1);
        assert_eq!(root(&r).apparent_total(), 1000 + 4 * DIR_SIZE);
        assert!(!first.flags().contains(NodeFlags::EXTERNAL_LINKS));
        assert_eq!(r.warnings(), []);
    }
}

// covers: METR-011
#[test]
fn canonical_name_compares_components_not_path_strings() {
    // As strings "/a-b/f" < "/a/f" ('-' < '/'), as component sequences "a" < "a-b".
    let fs = build(|b| {
        b.file("/a-b/f", 10, Some(4096));
        b.hard_link("/a/f", "/a-b/f");
    });
    let r = run(&fs, &config(3));
    assert!(
        !node(&r, at(&r, "/a/f"))
            .flags()
            .contains(NodeFlags::HARDLINK_SECONDARY)
    );
    assert!(
        node(&r, at(&r, "/a-b/f"))
            .flags()
            .contains(NodeFlags::HARDLINK_SECONDARY)
    );
}

// covers: METR-012, METR-010
#[test]
fn hard_links_partly_outside_the_tree_are_flagged_external() {
    let fs = build(|b| {
        b.file("/x/one", 100, Some(4096));
        b.hard_link("/x/two", "/x/one");
        b.external_links("/x/one", 2); // link count 4, two names found
        b.file("/solo", 7, Some(4096));
        b.external_links("/solo", 1); // link count 2, one name found
    });
    let r = run(&fs, &config(2));
    for p in ["/x/one", "/x/two", "/solo"] {
        assert!(
            node(&r, at(&r, p))
                .flags()
                .contains(NodeFlags::EXTERNAL_LINKS),
            "{p}"
        );
    }
    // The bytes are still counted once.
    assert_eq!(node(&r, at(&r, "/x")).apparent_total(), 100 + DIR_SIZE);
    // METR-012: two names inside share one inode; one name with links outside
    // the tree is one name and one inode.
    let x = node(&r, at(&r, "/x"));
    assert_eq!((x.files(), x.inodes()), (2, 1));
    let solo = node(&r, at(&r, "/solo"));
    assert_eq!((solo.files(), solo.inodes()), (1, 1));
}

// covers: METR-010, SCAN-013
#[test]
fn unknown_file_id_with_links_warns_and_counts_normally() {
    let fs = build(|b| {
        b.file("/a", 500, Some(4096));
        b.hard_link("/b", "/a");
        b.unknown_file_id("/a");
    });
    let r = run(&fs, &config(2));
    assert_eq!(root(&r).apparent_total(), 1000 + DIR_SIZE);
    assert_eq!(r.warnings().len(), 2);
    assert!(
        r.warnings()
            .iter()
            .all(|w| matches!(w, ScanWarning::MissingFileId { link_count: 2, .. }))
    );
    assert!(
        !node(&r, at(&r, "/a"))
            .flags()
            .contains(NodeFlags::HARDLINK_SECONDARY)
    );
}

// covers: SCAN-010, CLEAN-041
#[test]
fn every_entry_keeps_its_file_id_when_the_reader_reports_one() {
    let fs = build(|b| {
        b.file("/d/plain", 10, Some(4096));
        b.file("/d/other", 20, Some(4096));
        b.file("/d/unknown", 30, Some(4096));
        b.unknown_file_id("/d/unknown");
    });
    let r = run(&fs, &config(2));
    let plain = r.file_id(at(&r, "/d/plain")).expect("single-link file");
    let other = r.file_id(at(&r, "/d/other")).expect("single-link file");
    assert_ne!(plain, other);
    assert!(r.file_id(at(&r, "/d")).is_some());
    assert!(
        r.file_id(at(&r, "/d/unknown")).is_none(),
        "a reader without identity leaves the entry without one"
    );
}

// covers: SCAN-011, SCAN-010
#[test]
fn symlinks_are_recorded_not_followed() {
    let fs = build(|b| {
        b.file("/dir/big", 1_000_000, Some(1_003_520));
        b.symlink("/link_to_dir", "/dir", true);
        b.symlink("/dangling", "/nowhere", false);
    });
    let r = run(&fs, &config(2));
    // The link's target directory was listed once only (as /dir itself).
    assert_eq!(fs.list_calls(), 2); // "/" and "/dir"
    let link = node(&r, at(&r, "/link_to_dir"));
    assert_eq!(link.kind(), NodeKind::Symlink);
    assert_eq!(link.apparent_total(), "/dir".len() as u64);
    assert_eq!(r.children(at(&r, "/link_to_dir")).count(), 0);
    assert_eq!(
        r.symlink_target(at(&r, "/link_to_dir")),
        Some(&Ok(PathBuf::from("/dir")))
    );
    assert!(!link.flags().contains(NodeFlags::BROKEN_SYMLINK));
    assert_eq!(root(&r).apparent_total(), 1_000_000 + 2 * DIR_SIZE + 4 + 8);
}

// covers: SCAN-030, SCAN-011
#[test]
fn broken_symlink_is_flagged_and_counted_as_error_but_not_incomplete() {
    let fs = build(|b| {
        b.symlink("/d/dangling", "/missing", false);
    });
    let r = run(&fs, &config(2));
    let n = node(&r, at(&r, "/d/dangling"));
    assert!(n.flags().contains(NodeFlags::BROKEN_SYMLINK));
    assert_eq!(n.error(), Some(EntryErrorKind::BrokenSymlink));
    assert!(!n.flags().contains(NodeFlags::INCOMPLETE));
    assert!(!root(&r).flags().contains(NodeFlags::INCOMPLETE));
    assert_eq!(error_count(&r, EntryErrorKind::BrokenSymlink), 1);
}

// covers: SCAN-030
#[test]
fn symlink_target_read_failure_is_recorded() {
    let fs = build(|b| {
        b.symlink_with("/l", Err(error(EntryErrorKind::Io)), None);
    });
    let r = run(&fs, &config(1));
    let l = at(&r, "/l");
    assert_eq!(r.symlink_target(l), Some(&Err(error(EntryErrorKind::Io))));
    assert_eq!(node(&r, l).error(), Some(EntryErrorKind::Io));
    assert!(!node(&r, l).flags().contains(NodeFlags::INCOMPLETE));
}

// covers: SCAN-010
#[test]
fn special_files_are_recorded_and_counted_as_files() {
    let fs = build(|b| {
        b.special("/dev/null", 0);
        b.special("/dev/fifo", 0);
    });
    let r = run(&fs, &config(2));
    assert_eq!(node(&r, at(&r, "/dev/null")).kind(), NodeKind::Special);
    assert_eq!(root(&r).files(), 2);
    assert_eq!(root(&r).dirs(), 2);
}

// covers: SCAN-031, SCAN-030
#[test]
fn unreadable_directory_makes_it_and_all_ancestors_incomplete() {
    let fs = build(|b| {
        b.file("/a/b/c/secret/f", 10, Some(4096));
        b.list_error("/a/b/c/secret", EntryErrorKind::PermissionDenied(None));
        b.file("/a/ok/f", 10, Some(4096));
        b.file("/z/f", 10, Some(4096));
    });
    let r = run(&fs, &config(4));
    for p in ["/", "/a", "/a/b", "/a/b/c", "/a/b/c/secret"] {
        assert!(
            node(&r, at(&r, p)).flags().contains(NodeFlags::INCOMPLETE),
            "{p}"
        );
    }
    for p in ["/a/ok", "/z", "/a/ok/f"] {
        assert!(
            !node(&r, at(&r, p)).flags().contains(NodeFlags::INCOMPLETE),
            "{p}"
        );
    }
    // The unreadable directory itself still contributes its own size, never an invented 0.
    let secret = node(&r, at(&r, "/a/b/c/secret"));
    assert_eq!(secret.apparent_total(), DIR_SIZE);
    assert!(!exists(&r, "/a/b/c/secret/f"));
    assert_eq!(error_count(&r, EntryErrorKind::PermissionDenied(None)), 1);
    assert_eq!(r.errors().len(), 1);
    assert_eq!(r.errors().rows()[0].0, at(&r, "/a/b/c/secret"));
}

// covers: SCAN-031
#[test]
fn failed_metadata_marks_incomplete_and_is_not_zero_size() {
    let fs = build(|b| {
        b.file("/d/bad", 999, Some(4096));
        b.meta_error("/d/bad", EntryErrorKind::MetadataUnavailable);
        b.file("/e/good", 1, Some(4096));
    });
    let r = run(&fs, &config(2));
    let bad = node(&r, at(&r, "/d/bad"));
    assert!(bad.flags().contains(NodeFlags::INCOMPLETE));
    assert_eq!(r.own_alloc(at(&r, "/d/bad")), None);
    assert!(
        node(&r, at(&r, "/d"))
            .flags()
            .contains(NodeFlags::INCOMPLETE)
    );
    assert!(root(&r).flags().contains(NodeFlags::INCOMPLETE));
    assert!(
        !node(&r, at(&r, "/e"))
            .flags()
            .contains(NodeFlags::INCOMPLETE)
    );
    assert!(r.summary().incomplete);
}

// covers: SCAN-031, METR-002
#[test]
fn unknown_allocated_size_is_never_zero_and_propagates() {
    let fs = build(|b| {
        b.file("/a/known", 10, Some(4096));
        b.file("/a/unknown", 20, None);
        b.file("/b/known", 10, Some(4096));
    });
    let r = run(&fs, &config(2));
    let u = node(&r, at(&r, "/a/unknown"));
    assert_eq!(r.own_alloc(at(&r, "/a/unknown")), None);
    assert!(u.flags().contains(NodeFlags::ALLOC_UNKNOWN));
    assert_eq!(u.apparent_total(), 20);
    assert!(
        node(&r, at(&r, "/a"))
            .flags()
            .contains(NodeFlags::ALLOC_UNKNOWN)
    );
    assert!(root(&r).flags().contains(NodeFlags::ALLOC_UNKNOWN));
    assert!(
        !node(&r, at(&r, "/b"))
            .flags()
            .contains(NodeFlags::ALLOC_UNKNOWN)
    );
    assert!(r.summary().allocated_unknown);
    // A lower bound, not an invented value.
    assert_eq!(root(&r).alloc_total(), 4096 * 2 + 3 * DIR_SIZE);
    assert!(!root(&r).flags().contains(NodeFlags::INCOMPLETE));
}

// covers: SCAN-016
#[test]
fn entries_vanishing_during_the_scan_are_warnings_not_aborts() {
    let fs = build(|b| {
        b.file("/gone_stat", 10, Some(4096));
        b.meta_error("/gone_stat", EntryErrorKind::NotFound);
        b.file("/changed", 10, Some(4096));
        b.meta_error("/changed", EntryErrorKind::ChangedDuringScan);
        b.file("/vanished_dir/f", 10, Some(4096));
        b.open_error("/vanished_dir", EntryErrorKind::NotFound);
        b.file("/unlisted/f", 10, Some(4096));
        b.list_error("/unlisted", EntryErrorKind::ChangedDuringScan);
        b.file("/kept", 10, Some(4096));
    });
    let r = run(&fs, &config(3));
    assert!(exists(&r, "/kept"));
    let warned: Vec<(PathBuf, EntryErrorKind)> = r
        .warnings()
        .iter()
        .filter_map(|w| match w {
            ScanWarning::EntryVanished { path, kind } => Some((path.clone(), *kind)),
            _ => None,
        })
        .collect();
    assert_eq!(warned.len(), 4);
    assert!(warned.contains(&("/changed".into(), EntryErrorKind::ChangedDuringScan)));
    assert!(warned.contains(&("/vanished_dir".into(), EntryErrorKind::NotFound)));
    assert!(root(&r).flags().contains(NodeFlags::INCOMPLETE));
    assert!(
        node(&r, at(&r, "/vanished_dir"))
            .flags()
            .contains(NodeFlags::INCOMPLETE)
    );
    // Warnings are sorted by path (deterministic).
    let paths: Vec<_> = r
        .warnings()
        .iter()
        .map(|w| w.sort_key().0.to_path_buf())
        .collect();
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(paths, sorted);
}

// covers: SCAN-030
#[test]
fn every_error_kind_is_classified_and_counted() {
    let fs = build(|b| {
        for (i, kind) in ALL_ERROR_KINDS.iter().enumerate() {
            b.file(format!("/files/f{i}"), 1, Some(4096));
            b.meta_error(format!("/files/f{i}"), *kind);
            b.file(format!("/dirs/d{i}/x"), 1, Some(4096));
            b.list_error(format!("/dirs/d{i}"), *kind);
        }
    });
    let r = run(&fs, &config(4));
    // All three permission variants share one error bucket (`error_code`), so
    // each permission entry is counted three times per file and per directory.
    let permission_variants = ALL_ERROR_KINDS
        .iter()
        .filter(|kind| matches!(kind, EntryErrorKind::PermissionDenied(_)))
        .count() as u64;
    for kind in ALL_ERROR_KINDS {
        let expected = if matches!(kind, EntryErrorKind::PermissionDenied(_)) {
            2 * permission_variants
        } else {
            2
        };
        assert_eq!(error_count(&r, kind), expected, "{kind:?}");
    }
    assert_eq!(r.errors().len(), 2 * ALL_ERROR_KINDS.len());
    assert_eq!(r.summary().errors, r.errors().len() as u64);
    // Sorted by node id.
    assert!(r.errors().rows().windows(2).all(|w| w[0].0 < w[1].0));
}

// covers: PLAT-003
#[test]
fn names_with_spaces_control_characters_and_unicode() {
    let nfc = "caf\u{e9}";
    let nfd = "cafe\u{301}";
    let fs = build(|b| {
        b.file("/with space/ file ", 1, Some(4096));
        b.file("/tab\tname/new\nline", 2, Some(4096));
        b.file(format!("/{nfc}"), 3, Some(4096));
        b.file(format!("/{nfd}"), 4, Some(4096));
        b.file("/日本語/ファイル", 5, Some(4096));
        b.file("/.hidden/.f", 6, Some(4096));
    });
    let r = run(&fs, &config(2));
    assert_eq!(root(&r).files(), 6);
    // NFC and NFD names are different byte strings: both exist.
    assert!(exists(&r, format!("/{nfc}")));
    assert!(exists(&r, format!("/{nfd}")));
    assert!(exists(&r, "/.hidden/.f")); // SCAN-012: hidden entries are included
    assert_eq!(
        r.name(at(&r, "/tab\tname")).unwrap().as_encoded_bytes(),
        b"tab\tname"
    );
}

// covers: PLAT-003
#[cfg(unix)]
#[test]
fn non_utf8_names_round_trip() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let bad = OsStr::from_bytes(&[b'b', 0xff, 0xfe, b'd']);
    let dir = OsStr::from_bytes(&[0x80, b'/']); // not a valid name by itself; keep one component
    let _ = dir;
    let dir = OsStr::from_bytes(&[0xc3]);
    let mut b = FakeFsBuilder::new();
    let p = PathBuf::from("/").join(dir).join(bad);
    b.file(&p, 42, Some(4096));
    let fs = b.build().unwrap();
    let r = run(&fs, &config(2));
    let id = at(&r, &p);
    assert_eq!(r.name(id).unwrap().as_bytes(), &[b'b', 0xff, 0xfe, b'd']);
    assert_eq!(r.path(id), Some(p));
    assert_eq!(node(&r, id).apparent_total(), 42);
}

// covers: SCAN-015
#[test]
fn exclusions_by_name_and_path_are_not_descended_or_counted() {
    let fs = build(|b| {
        b.file("/keep/a.txt", 100, Some(4096));
        b.file("/keep/skip.tmp", 100, Some(4096));
        b.file("/target/debug/big", 1 << 30, Some(1 << 30));
        b.file("/nested/target/debug/big", 7, Some(4096));
        b.file("/node_modules/pkg/x", 9, Some(4096));
        b.file("/other/node_modules/y", 9, Some(4096));
    });
    let mut cfg = config(3);
    cfg.exclusions = Exclusions::new();
    cfg.exclusions
        .add_name_pattern("*.tmp")
        .add_path_pattern("target")
        .add_path_pattern("*/node_modules")
        .add_name_pattern("pk?");
    let r = run(&fs, &cfg);
    for p in [
        "/keep/skip.tmp",
        "/target",
        "/other/node_modules",
        "/node_modules/pkg",
    ] {
        let n = node(&r, at(&r, p));
        assert!(n.flags().contains(NodeFlags::EXCLUDED), "{p}");
        assert_eq!((n.apparent_total(), n.files(), n.dirs()), (0, 0, 0), "{p}");
    }
    assert!(!fs.was_listed("/target"));
    assert!(!fs.was_listed("/other/node_modules"));
    assert!(!fs.was_listed("/node_modules/pkg"));
    // `*/node_modules` is anchored at the root: "/node_modules" itself is not excluded.
    assert!(
        !node(&r, at(&r, "/node_modules"))
            .flags()
            .contains(NodeFlags::EXCLUDED)
    );
    // `target` is anchored too: nested target dirs are kept.
    assert!(fs.was_listed("/nested/target"));
    assert!(exists(&r, "/nested/target/debug/big"));
    assert!(!exists(&r, "/target/debug"));
    // Excluded entries do not make anything incomplete.
    assert!(!root(&r).flags().contains(NodeFlags::INCOMPLETE));
    let expect = 100 + 7; // a.txt and the nested big file
    let dirs = [
        "/",
        "/keep",
        "/nested",
        "/nested/target",
        "/nested/target/debug",
        "/node_modules",
        "/other",
    ];
    assert_eq!(
        root(&r).apparent_total(),
        expect + dirs.len() as u64 * DIR_SIZE
    );
}

// covers: SCAN-001
#[test]
fn scan_root_can_be_a_subdirectory_a_file_or_a_symlink() {
    let fs = build(|b| {
        b.file("/a/b/f", 10, Some(4096));
        b.file("/a/g", 5, Some(4096));
        b.symlink("/ln", "/a", true);
    });
    let mut cfg = config(2);
    cfg.root = "/a/b".into();
    let r = run(&fs, &cfg);
    assert_eq!(r.root_path(), std::path::Path::new("/a/b"));
    assert_eq!(root(&r).files(), 1);
    assert_eq!(r.path(at(&r, "f")), Some(PathBuf::from("/a/b/f")));
    assert_eq!(r.name(NodeId::ROOT), Some(OsStr::new("b")));

    cfg.root = "/a/g".into();
    let r = run(&fs, &cfg);
    assert_eq!(
        (r.len(), root(&r).files(), root(&r).kind()),
        (1, 1, NodeKind::File)
    );

    cfg.root = "/ln".into();
    let r = run(&fs, &cfg);
    assert_eq!(root(&r).kind(), NodeKind::Symlink);
    assert_eq!(fs.list_calls(), 1);
}

// covers: SCAN-030
#[test]
fn unusable_root_fails() {
    let fs = build(|b| {
        b.dir("/locked");
        b.meta_error("/locked", EntryErrorKind::PermissionDenied(None));
    });
    let mut cfg = config(1);
    cfg.root = "/missing".into();
    let out = scan(&fs, fs.mounts(), &cfg, &CancelToken::new(), &|_| {});
    assert!(matches!(
        out,
        ScanOutcome::Failed(e) if e.kind == EntryErrorKind::NotFound
    ));
    cfg.root = "/locked".into();
    let out = scan(&fs, fs.mounts(), &cfg, &CancelToken::new(), &|_| {});
    assert!(matches!(
        out,
        ScanOutcome::Failed(e) if e.kind == EntryErrorKind::PermissionDenied(None)
    ));
}

// covers: SCAN-030
#[test]
fn unlistable_root_is_a_result_with_an_incomplete_root() {
    let fs = build(|b| {
        b.file("/f", 1, Some(4096));
        b.list_error("/", EntryErrorKind::PermissionDenied(None));
    });
    let r = run(&fs, &config(2));
    assert_eq!(r.len(), 1);
    assert!(root(&r).flags().contains(NodeFlags::INCOMPLETE));
    assert_eq!(r.errors().len(), 1);
}

// covers: SCAN-010, METR-003
#[test]
fn children_are_ordered_by_allocated_then_name() {
    let fs = build(|b| {
        b.file("/d/small", 10, Some(4096));
        b.file("/d/big", 10, Some(8192));
        b.file("/d/b_tie", 50, Some(4096));
        b.file("/d/a_tie", 50, Some(4096));
        b.file("/d/c_tie", 60, Some(4096));
        b.file("/d/same_b", 10, Some(4096));
        b.file("/d/same_a", 10, Some(4096));
    });
    let r = run(&fs, &config(2));
    let names: Vec<String> = r
        .children(at(&r, "/d"))
        .map(|c| r.name(c).unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        [
            "big", "a_tie", "b_tie", "c_tie", "same_a", "same_b", "small"
        ]
    );
}

// covers: MAC-003
#[test]
fn dataless_file_is_recorded_with_its_own_size() {
    let fs = build(|b| {
        b.file("/cloud/doc", 1 << 20, Some(0));
        b.dataless("/cloud/doc");
    });
    let r = run(&fs, &config(1));
    let n = node(&r, at(&r, "/cloud/doc"));
    assert!(n.flags().contains(NodeFlags::DATALESS));
    assert!(!n.flags().contains(NodeFlags::INCOMPLETE));
    assert_eq!(n.apparent_total(), 1 << 20);
    assert_eq!(n.alloc_total(), 0);
}

// covers: MAC-003
#[test]
fn dataless_directory_is_counted_but_not_entered() {
    let fs = build(|b| {
        b.file("/cloud/doc", 1 << 20, Some(4096));
        b.dataless("/cloud");
        b.file("/local/f", 10, Some(4096));
    });
    let r = run(&fs, &config(2));
    let cloud = node(&r, at(&r, "/cloud"));
    assert!(cloud.flags().contains(NodeFlags::DATALESS));
    // Not entered is not an error: the contents are simply not on this device.
    assert!(!cloud.flags().contains(NodeFlags::INCOMPLETE));
    assert_eq!(cloud.error(), None);
    // Recorded as a directory with its own size; its contents are absent.
    assert_eq!((cloud.files(), cloud.dirs()), (0, 1));
    assert_eq!(cloud.alloc_total(), DIR_SIZE);
    assert_eq!(root(&r).files(), 1);
    assert!(!exists(&r, "/cloud/doc"));
    assert!(!fs.was_listed("/cloud"));
    // The same holds when the dataless directory is the scan root.
    let mut root_cfg = config(2);
    root_cfg.root = "/cloud".into();
    let r = run(&fs, &root_cfg);
    assert!(root(&r).flags().contains(NodeFlags::DATALESS));
    assert_eq!(root(&r).subtree_len(), 1);
    assert!(!fs.was_listed("/cloud"));
}

// covers: SCAN-010
#[test]
fn very_deep_tree_does_not_overflow_the_stack() {
    let fs = crate::fake::generate(&crate::fake::GenSpec::deep(7, 2500));
    let r = run(&fs, &config(4));
    assert!(r.len() > 2500);
    assert_eq!(root(&r).subtree_len() as usize, r.len());
    let deepest = r
        .nodes()
        .filter(|(_, n)| n.kind() == NodeKind::Dir)
        .map(|(id, _)| id)
        .last()
        .unwrap_or(NodeId::ROOT);
    assert!(r.path(deepest).unwrap().components().count() > 2000);
}

// covers: METR-031, METR-032
#[test]
fn age_buckets_use_upper_exclusive_bounds() {
    let reference_secs = 1_800_000_000_u64;
    let fs = build(|b| {
        // Ages chosen exactly around the fixed bucket bounds (ADR-0007 §3).
        for (name, age) in [
            ("a_last_of_day", 86_399_u64),
            ("b_first_of_week", 86_400),
            ("c_last_of_years", 157_766_399),
            ("d_first_of_eternity", 157_766_400),
        ] {
            b.file(format!("/{name}"), 1, Some(4096));
            b.mtime(format!("/{name}"), Some(reference_secs - age));
        }
    });
    let r = run_at(&fs, &config(2), reference());
    let hist = r.dir_age(NodeId::ROOT).expect("root has a histogram");
    let mut expected = AgeHist::new();
    expected.alloc[0] = 4096;
    expected.alloc[1] = 4096;
    expected.alloc[7] = 4096;
    expected.alloc[8] = 4096;
    expected.files = [1, 1, 0, 0, 0, 0, 0, 1, 1];
    expected.age_weighted = 315_705_598 * 4096;
    assert_eq!(hist, &expected);
    assert_eq!(hist.known_alloc(), 4 * 4096);
    assert_eq!(hist.unknown_alloc, 0);
    assert_eq!(hist.future_files, 0);
    let weighted: u128 = 315_705_598_u128 * 4096;
    assert_eq!(hist.age_weighted, weighted);
    assert_eq!(hist.mean(), Some(315_705_598_u64 / 4));
    assert_eq!(hist.older_than(0), 3 * 4096);
}

// covers: METR-031, METR-032
#[test]
fn future_mtime_is_in_the_first_bucket_and_flagged() {
    let fs = build(|b| {
        b.file("/now", 1, Some(4096));
        b.mtime("/now", Some(1_800_000_000));
        b.file("/future", 1, Some(2048));
        b.mtime("/future", Some(1_800_000_000 + 3_600));
    });
    let r = run_at(&fs, &config(1), reference());
    let hist = r.dir_age(NodeId::ROOT).expect("root has a histogram");
    // Both entries are in bucket 0, but only one has an mtime in the future.
    assert_eq!(hist.files[0], 2);
    assert_eq!(hist.alloc[0], 4096 + 2048);
    assert_eq!(hist.future_files, 1);
    // The future entry adds no age weight; the present one adds none either.
    assert_eq!(hist.age_weighted, 0);
    assert_eq!(hist.unknown_files, 0);
}

// covers: METR-031, METR-032
#[test]
fn unknown_mtime_goes_to_the_unknown_counters() {
    let fs = build(|b| {
        b.file("/known", 1, Some(4096));
        b.mtime("/known", Some(1_800_000_000 - 1_000));
        b.file("/unknown", 1, Some(2048));
        b.mtime("/unknown", None);
    });
    let r = run_at(&fs, &config(1), reference());
    let hist = r.dir_age(NodeId::ROOT).expect("root has a histogram");
    assert_eq!((hist.unknown_files, hist.unknown_alloc), (1, 2048));
    assert_eq!(hist.files[0], 1);
    assert_eq!(hist.alloc[0], 4096);
    assert_eq!(hist.known_alloc(), 4096);
    assert_eq!(hist.future_files, 0);
    // Every unique inode is either bucketed or unknown (METR-032).
    assert_eq!(
        u64::from(hist.files.iter().sum::<u32>() + hist.unknown_files),
        u64::from(root(&r).inodes())
    );
}

// covers: METR-032
#[test]
fn directories_and_secondaries_stay_out_of_the_histogram() {
    let fs = build(|b| {
        b.file("/d/one", 1, Some(4096));
        b.mtime("/d/one", Some(1_800_000_000 - 2_000_000));
        b.hard_link("/d/two", "/d/one");
        b.file("/d/three", 1, Some(4096));
        b.mtime("/d/three", Some(1_800_000_000 - 2_000_000));
    });
    let r = run_at(&fs, &config(2), reference());
    let hist = r.dir_age(at(&r, "/d")).expect("directory has a histogram");
    // Three names, one inode shared by two of them: the secondary adds neither
    // bytes nor a count.
    assert_eq!(hist.files.iter().sum::<u32>(), 2);
    assert_eq!(hist.known_alloc(), 2 * 4096);
    assert_eq!(hist.alloc[2], 2 * 4096);
    // The directory's own size is not part of the histogram (ADR-0007 §4).
    assert_eq!(
        r.dir_age(NodeId::ROOT).map(AgeHist::known_alloc),
        Some(2 * 4096)
    );
}
