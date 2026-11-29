//! Property tests (docs/testing.md §4): aggregation, completeness, preorder
//! layout, and independence from worker count and scheduling.

use std::collections::HashSet;

use disk_core::ports::{EntryErrorKind, EntryKind};
use proptest::prelude::*;

use super::{config, run};
use crate::fake::{FakeFs, GenSpec, Jittery, generate};
use crate::model::to_u32;
use crate::{NodeFlags, NodeId, ScanResult};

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

fn id_of(i: usize) -> NodeId {
    NodeId(to_u32(i))
}

/// Preorder layout: ranges nest, parents precede children, children
/// partition the range after their parent.
fn check_layout(r: &ScanResult) {
    let nodes = r.nodes();
    let count = nodes.len();
    assert_eq!(nodes[0].subtree_len as usize, count);
    assert_eq!(nodes[0].parent, None);
    for (i, node) in nodes.iter().enumerate() {
        let len = node.subtree_len as usize;
        assert!(len >= 1 && i + len <= count, "range of {i}");
        if let Some(parent) = node.parent {
            let parent = parent.index();
            assert!(parent < i);
            let pn = &nodes[parent];
            assert!(
                i + len <= parent + pn.subtree_len as usize,
                "child range inside parent"
            );
            assert_eq!(pn.kind, EntryKind::Dir);
        }
        let mut next = i + 1;
        let mut kids = 0_u32;
        for child in r.children(id_of(i)) {
            assert_eq!(child.index(), next);
            assert_eq!(nodes[child.index()].parent, Some(id_of(i)));
            next += nodes[child.index()].subtree_len as usize;
            kids += 1;
        }
        assert_eq!(next, i + len);
        if kids > 0 {
            assert_eq!(node.kind, EntryKind::Dir);
        }
    }
}

/// Sums, counts, flag propagation, secondaries. Returns the number of secondaries.
fn check_aggregation(r: &ScanResult) -> u64 {
    let nodes = r.nodes();
    let mut secondaries = 0_u64;
    for (i, node) in nodes.iter().enumerate() {
        assert!(
            !node.flags.intersects(NodeFlags::NOT_COUNTED),
            "no mounts or exclusions in these trees"
        );
        let secondary = node.flags.contains(NodeFlags::HARDLINK_SECONDARY);
        if secondary {
            secondaries += 1;
            assert_ne!(node.kind, EntryKind::Dir);
            // Secondaries add zero to every total.
            assert_eq!((node.total_apparent, node.total_allocated), (0, 0));
        }
        let mut apparent = if secondary { 0 } else { node.own_apparent };
        let mut allocated = if secondary {
            0
        } else {
            node.own_allocated.unwrap_or(0)
        };
        let (mut files, mut dirs) = (0_u64, 0_u64);
        let mut incomplete_child = false;
        let mut unknown_child = false;
        for child in r.children(id_of(i)) {
            let cn = &nodes[child.index()];
            apparent += cn.total_apparent;
            allocated += cn.total_allocated;
            files += u64::from(cn.files);
            dirs += u64::from(cn.dirs);
            incomplete_child |= cn.flags.contains(NodeFlags::INCOMPLETE);
            unknown_child |= cn.flags.contains(NodeFlags::ALLOC_UNKNOWN);
        }
        if node.kind == EntryKind::Dir {
            dirs += 1;
        } else {
            files += 1;
        }
        assert_eq!(node.total_apparent, apparent, "apparent of {i}");
        assert_eq!(node.total_allocated, allocated, "allocated of {i}");
        assert_eq!(
            (u64::from(node.files), u64::from(node.dirs)),
            (files, dirs),
            "counts of {i}"
        );

        // Completeness propagates to all ancestors, and only from real causes.
        if incomplete_child {
            assert!(
                node.flags.contains(NodeFlags::INCOMPLETE),
                "ancestor {i} incomplete"
            );
        }
        if unknown_child {
            assert!(node.flags.contains(NodeFlags::ALLOC_UNKNOWN));
        }
        if node
            .error
            .is_some_and(|k| k != EntryErrorKind::BrokenSymlink)
        {
            assert!(
                node.flags.contains(NodeFlags::INCOMPLETE),
                "error node {i} incomplete"
            );
        }
        if node.flags.contains(NodeFlags::INCOMPLETE) && node.error.is_none() {
            assert!(incomplete_child, "incomplete without cause at {i}");
        }
    }
    secondaries
}

/// Children are sorted by allocated desc, apparent desc, name.
fn check_order(r: &ScanResult) {
    let nodes = r.nodes();
    for i in 0..nodes.len() {
        let ids: Vec<NodeId> = r.children(id_of(i)).collect();
        for pair in ids.windows(2) {
            let key = |id: NodeId| {
                let n = &nodes[id.index()];
                (
                    std::cmp::Reverse(n.total_allocated),
                    std::cmp::Reverse(n.total_apparent),
                    r.name_bytes(id),
                )
            };
            assert!(key(pair[0]) <= key(pair[1]));
        }
    }
}

fn check_invariants(r: &ScanResult, fs: &FakeFs) {
    check_layout(r);
    let secondaries = check_aggregation(r);
    check_order(r);

    // Totals equal the sum over unique inodes plus directory own sizes.
    let nodes = r.nodes();
    let e = oracle(fs);
    let root = &nodes[0];
    assert_eq!(root.total_apparent, e.apparent);
    assert_eq!(root.total_allocated, e.allocated);
    assert_eq!(
        root.flags.contains(NodeFlags::ALLOC_UNKNOWN),
        e.alloc_unknown
    );
    assert_eq!(root.flags.contains(NodeFlags::INCOMPLETE), e.incomplete);
    assert_eq!(
        (u64::from(root.files), u64::from(root.dirs)),
        (e.files, e.dirs)
    );
    // Exactly one name per inode carries the bytes.
    assert_eq!(secondaries, e.names - e.inodes);
    // The error list agrees with the per-node errors, sorted by node.
    let with_error: Vec<NodeId> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.error.is_some())
        .map(|(i, _)| id_of(i))
        .collect();
    let listed: Vec<NodeId> = r.errors().iter().map(|x| x.node).collect();
    assert_eq!(listed, with_error);
    assert_eq!(
        r.error_counts().values().sum::<u64>(),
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

    // covers: METR-010, METR-011, SCAN-031, SCAN-030, SCAN-020
    #[test]
    fn aggregation_invariants_and_scheduling_independence(spec in spec_strategy()) {
        let fs = generate(&spec);
        let one = run(&fs, &config(1));
        check_invariants(&one, &fs);

        let eight = run(&fs, &config(8));
        prop_assert!(one.same_content_as(&eight));

        // A reader that randomly delays directories gives the same result.
        let jittery = Jittery::new(generate(&spec), spec.seed, 300);
        let out = crate::scan(
            &jittery,
            jittery.inner().mounts(),
            &config(5),
            &crate::CancelToken::new(),
            &|_| {},
        );
        let crate::ScanOutcome::Completed(jit) = out else {
            return Err(TestCaseError::fail("jittery scan did not complete"));
        };
        prop_assert!(one.same_content_as(&jit));
    }
}

// covers: METR-011
#[test]
fn hard_link_heavy_trees_are_deterministic_across_many_schedules() {
    let spec = GenSpec {
        hardlink_percent: 60,
        ..GenSpec::wide(11, 3000)
    };
    let fs = generate(&spec);
    let reference = run(&fs, &config(1));
    check_invariants(&reference, &fs);
    for seed in 0..12 {
        let jittery = Jittery::new(generate(&spec), seed, 200);
        let out = crate::scan(
            &jittery,
            jittery.inner().mounts(),
            &config(2 + usize::try_from(seed % 7).unwrap_or(0)),
            &crate::CancelToken::new(),
            &|_| {},
        );
        let crate::ScanOutcome::Completed(r) = out else {
            panic!("not completed");
        };
        assert!(reference.same_content_as(&r), "seed {seed}");
    }
}
