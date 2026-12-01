//! Property tests (docs/testing.md §4): aggregation, completeness, preorder
//! layout, and independence from worker count and scheduling.

use std::cmp::Reverse;
use std::collections::HashSet;

use disk_core::age::AgeHist;
use disk_core::ports::EntryErrorKind;
use disk_core::snapshot::{NodeFlags, NodeId, NodeKind, NodeRec, Snapshot};
use proptest::prelude::*;

use super::{config, reference, run, run_reader};
use crate::fake::{FakeFs, GenSpec, Jittery, generate};

/// Totals computed straight from the fake filesystem, independently of the scanner.
#[derive(Debug, Default, PartialEq, Eq)]
struct Expect {
    apparent: u64,
    allocated: u64,
    alloc_unknown: bool,
    files: u64,
    dirs: u64,
    incomplete: bool,
    names: u64,
    inodes: u64,
}

fn oracle(fs: &FakeFs) -> Expect {
    let mut e = Expect::default();
    let mut seen: HashSet<usize> = HashSet::new();
    let mut stack = vec![0_usize];
    while let Some(i) = stack.pop() {
        let n = &fs.nodes[i];
        let ino = &fs.inodes[n.inode];
        if n.meta_error.is_some() {
            // Failed metadata: counted as a name, no size, incomplete.
            if n.is_dir() {
                e.dirs += 1;
            } else {
                e.files += 1;
            }
            e.incomplete = true;
            e.alloc_unknown = true; // the size of the entry is unknown
            continue;
        }
        if n.is_dir() {
            e.dirs += 1;
            e.apparent += ino.apparent;
            match ino.allocated {
                Some(a) => e.allocated += a,
                None => e.alloc_unknown = true,
            }
            if n.open_error.is_some() || n.list_error.is_some() {
                e.incomplete = true;
            } else {
                stack.extend(n.children.iter().copied());
            }
        } else {
            e.files += 1;
            e.names += 1;
            if seen.insert(n.inode) {
                e.inodes += 1;
                e.apparent += ino.apparent;
                match ino.allocated {
                    Some(a) => e.allocated += a,
                    None => e.alloc_unknown = true,
                }
            }
        }
    }
    e
}

/// Preorder layout: ranges nest, parents precede children, children
/// partition the range after their parent.
fn check_layout(r: &Snapshot) {
    let nodes: Vec<(NodeId, &NodeRec)> = r.nodes().collect();
    let count = nodes.len();
    let root = nodes[0].1;
    assert_eq!(root.subtree_len() as usize, count);
    assert_eq!(root.parent(), None);
    for (i, (id, node)) in nodes.iter().enumerate() {
        let len = node.subtree_len() as usize;
        assert!(len >= 1 && i + len <= count, "range of {i}");
        if let Some(parent) = node.parent() {
            let parent = parent.index();
            assert!(parent < i);
            let pn = nodes[parent].1;
            assert!(
                i + len <= parent + pn.subtree_len() as usize,
                "child range inside parent"
            );
            assert_eq!(pn.kind(), NodeKind::Dir);
        }
        let mut next = i + 1;
        let mut kids = 0_u32;
        for child in r.children(*id) {
            assert_eq!(child.index(), next);
            assert_eq!(nodes[child.index()].1.parent(), Some(*id));
            next += nodes[child.index()].1.subtree_len() as usize;
            kids += 1;
        }
        assert_eq!(next, i + len);
        if kids > 0 {
            assert_eq!(node.kind(), NodeKind::Dir);
        }
    }
}

/// Sums, counts, flag propagation, secondaries. Returns the number of secondaries.
fn check_aggregation(r: &Snapshot) -> u64 {
    let mut secondaries = 0_u64;
    for (id, node) in r.nodes() {
        assert!(
            !node.flags().intersects(NodeFlags::NOT_COUNTED),
            "no mounts or exclusions in these trees"
        );
        let secondary = node.flags().contains(NodeFlags::HARDLINK_SECONDARY);
        if secondary {
            secondaries += 1;
            assert_ne!(node.kind(), NodeKind::Dir);
            // Secondaries add zero to every total.
            assert_eq!((node.apparent_total(), node.alloc_total()), (0, 0));
        }
        let mut apparent = if secondary {
            0
        } else {
            r.own_apparent(id).unwrap_or(0)
        };
        let mut allocated = if secondary {
            0
        } else {
            r.own_alloc(id).unwrap_or(0)
        };
        let (mut files, mut dirs, mut inodes) = (0_u64, 0_u64, 0_u64);
        let mut incomplete_child = false;
        let mut unknown_child = false;
        for child in r.children(id) {
            let cn = r
                .node(child)
                .unwrap_or_else(|| panic!("child {child} of {id}"));
            apparent += cn.apparent_total();
            allocated += cn.alloc_total();
            files += u64::from(cn.files());
            dirs += u64::from(cn.dirs());
            inodes += u64::from(cn.inodes());
            incomplete_child |= cn.flags().contains(NodeFlags::INCOMPLETE);
            unknown_child |= cn.flags().contains(NodeFlags::ALLOC_UNKNOWN);
        }
        if node.kind() == NodeKind::Dir {
            dirs += 1;
        } else {
            files += 1;
        }
        assert_eq!(node.apparent_total(), apparent, "apparent of {id}");
        assert_eq!(node.alloc_total(), allocated, "allocated of {id}");
        assert_eq!(
            (u64::from(node.files()), u64::from(node.dirs())),
            (files, dirs),
            "counts of {id}"
        );

        // METR-012: at most one unique inode per counted name; directories
        // and secondaries add none of their own.
        let own_inodes = u64::from(node.inodes()).saturating_sub(inodes);
        if node.kind() == NodeKind::Dir || secondary {
            assert_eq!(own_inodes, 0, "inode count of {id}");
        } else {
            assert!(own_inodes <= 1, "at most one inode per name at {id}");
        }
        assert!(
            u64::from(node.inodes()) <= u64::from(node.files()),
            "inodes are a subset of names at {id}"
        );

        // Completeness propagates to all ancestors, and only from real causes.
        if incomplete_child {
            assert!(
                node.flags().contains(NodeFlags::INCOMPLETE),
                "ancestor {id} incomplete"
            );
        }
        if unknown_child {
            assert!(node.flags().contains(NodeFlags::ALLOC_UNKNOWN));
        }
        if node
            .error()
            .is_some_and(|k| k != EntryErrorKind::BrokenSymlink)
        {
            assert!(
                node.flags().contains(NodeFlags::INCOMPLETE),
                "error node {id} incomplete"
            );
        }
        if node.flags().contains(NodeFlags::INCOMPLETE) && node.error().is_none() {
            assert!(incomplete_child, "incomplete without cause at {id}");
        }
    }
    secondaries
}

/// Children are sorted by allocated desc, then name bytes (ADR-0005 §5).
fn check_order(r: &Snapshot) {
    for (id, _) in r.nodes() {
        let ids: Vec<NodeId> = r.children(id).collect();
        for pair in ids.windows(2) {
            let key = |id: NodeId| {
                let n = r.node(id).unwrap();
                (Reverse(n.alloc_total()), r.name_bytes(id))
            };
            assert!(key(pair[0]) <= key(pair[1]));
        }
    }
}

/// Age histograms: additivity, the ADR-0007 §4 identity and the absence of
/// rows on non-directories.
fn check_age(r: &Snapshot) {
    fn own_bytes(r: &Snapshot, id: NodeId) -> u64 {
        let mut sum = r.own_alloc(id).unwrap_or(0);
        for child in r.children(id) {
            if r.node(child).is_some_and(|n| n.kind() == NodeKind::Dir) {
                sum = sum.saturating_add(own_bytes(r, child));
            }
        }
        sum
    }

    fn own_hist(r: &Snapshot, id: NodeId) -> AgeHist {
        let mut hist = AgeHist::new();
        let Some(node) = r.node(id) else {
            return hist;
        };
        if node.kind() != NodeKind::Dir && node.inodes() == 1 {
            hist.add_entry(r.own_alloc(id), node.mtime(), r.reference_time());
        }
        hist
    }

    for (id, node) in r.nodes() {
        let hist = r.dir_age(id);
        if node.kind() != NodeKind::Dir {
            assert!(hist.is_none(), "age row on non-directory {id}");
            continue;
        }
        let Some(hist) = hist else {
            panic!("directory {id} has no age histogram");
        };
        let mut expected = AgeHist::new();
        for child in r.children(id) {
            if r.node(child).is_some_and(|n| n.kind() == NodeKind::Dir) {
                expected.merge(r.dir_age(child).unwrap_or_else(|| panic!("child {child}")));
            } else {
                expected.merge(&own_hist(r, child));
            }
        }
        assert_eq!(hist, &expected, "age histogram of {id}");
        // ADR-0007 §4: buckets + unknown = subtree bytes minus directory own
        // sizes. Unknown allocated sizes contribute 0 to both sides.
        assert_eq!(
            hist.known_alloc().saturating_add(hist.unknown_alloc),
            node.alloc_total().saturating_sub(own_bytes(r, id)),
            "age identity at {id}"
        );
        assert!(
            hist.files.iter().map(|&n| u64::from(n)).sum::<u64>() + u64::from(hist.unknown_files)
                == u64::from(node.inodes()),
            "every unique inode has an age at {id}"
        );
    }
}

fn check_invariants(r: &Snapshot, fs: &FakeFs) {
    check_layout(r);
    let secondaries = check_aggregation(r);
    check_order(r);
    check_age(r);

    // Totals equal the sum over unique inodes plus directory own sizes.
    let (_, root) = r
        .nodes()
        .next()
        .unwrap_or_else(|| panic!("snapshot is empty"));
    let e = oracle(fs);
    assert_eq!(root.apparent_total(), e.apparent);
    assert_eq!(root.alloc_total(), e.allocated);
    assert_eq!(
        root.flags().contains(NodeFlags::ALLOC_UNKNOWN),
        e.alloc_unknown
    );
    assert_eq!(root.flags().contains(NodeFlags::INCOMPLETE), e.incomplete);
    assert_eq!(
        (u64::from(root.files()), u64::from(root.dirs())),
        (e.files, e.dirs)
    );
    // METR-012: unique inodes attributed to the whole tree, and exactly one
    // name per inode carries the bytes.
    assert_eq!(u64::from(root.inodes()), e.inodes);
    assert_eq!(secondaries, e.names - e.inodes);
    assert_eq!(
        u64::from(root.files()) - u64::from(root.inodes()),
        (e.files - e.names) + secondaries
    );
    // The error list agrees with the per-node errors, sorted by node.
    let with_error: Vec<NodeId> = r
        .nodes()
        .filter(|(_, n)| n.error().is_some())
        .map(|(id, _)| id)
        .collect();
    let listed: Vec<NodeId> = r.errors().rows().iter().map(|(id, _)| *id).collect();
    assert_eq!(listed, with_error);
    assert_eq!(
        r.error_counts().iter().sum::<u64>(),
        r.errors().len() as u64
    );
}

fn spec_strategy() -> impl Strategy<Value = GenSpec> {
    (
        any::<u64>(),
        1_usize..600,
        1_u32..9,
        (0_u32..4, 0_u32..4),
        (0_u32..10, 0_u32..10),
        (0_u8..40, 0_u8..30, 0_u8..10, 0_u8..15, 0_u8..20),
    )
        .prop_map(|(seed, entries, depth, dirs, files, pct)| GenSpec {
            seed,
            max_entries: entries,
            max_depth: depth,
            dirs_per_dir: (dirs.0.min(dirs.1), dirs.0.max(dirs.1)),
            files_per_dir: (files.0.min(files.1), files.0.max(files.1)),
            hardlink_percent: pct.0,
            symlink_percent: pct.1,
            special_percent: pct.2,
            error_percent: pct.3,
            unknown_alloc_percent: pct.4,
        })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    // covers: METR-010, METR-011, METR-012, SCAN-031, SCAN-030, SCAN-020
    #[test]
    fn aggregation_invariants_and_scheduling_independence(spec in spec_strategy()) {
        let fs = generate(&spec);
        let one = run(&fs, &config(1));
        check_invariants(&one, &fs);

        let eight = run(&fs, &config(8));
        prop_assert!(one.same_content_as(&eight));

        // A reader that randomly delays directories gives the same result.
        let jittery = Jittery::new(generate(&spec), spec.seed, 300);
        let jit = run_reader(
            &jittery,
            jittery.inner().mounts(),
            &config(5),
            reference(),
        );
        prop_assert!(one.same_content_as(&jit));
    }
}

// covers: METR-011, METR-012
#[test]
fn hard_link_heavy_trees_are_deterministic_across_many_schedules() {
    let spec = GenSpec {
        hardlink_percent: 60,
        ..GenSpec::wide(11, 3000)
    };
    let fs = generate(&spec);
    let first = run(&fs, &config(1));
    check_invariants(&first, &fs);
    for seed in 0..12 {
        let jittery = Jittery::new(generate(&spec), seed, 200);
        let r = run_reader(
            &jittery,
            jittery.inner().mounts(),
            &config(2 + usize::try_from(seed % 7).unwrap_or(0)),
            reference(),
        );
        assert!(first.same_content_as(&r), "seed {seed}");
    }
}
