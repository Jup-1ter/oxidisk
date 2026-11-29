//! Layout benchmarks (PERF-004: relayout after a resize <= 50 ms for <= 10 000 visible cells).
//!
//! The synthetic tree has 1 111 111 nodes: a complete 10-ary tree with 7 levels, heavy-tailed
//! leaf weights and 10 % zero-weight leaves. It is built once and shared by all benchmarks.

use std::hint::black_box;
use std::ops::Range;

use criterion::{Criterion, criterion_main};
use disk_treemap::{LayoutCache, Lod, Point, Rect, WeightTree, layout};

const FANOUT: usize = 10;
const FANOUT_ID: u32 = 10;
const LEVELS: u32 = 7;

/// Implicit complete tree numbered breadth-first: the children of node `i` are
/// `i * FANOUT + 1 ..= i * FANOUT + FANOUT`.
struct Synthetic {
    weights: Vec<u64>,
    first_leaf: usize,
}

impl Synthetic {
    fn new() -> Self {
        let count: usize = (0..LEVELS).map(|l| FANOUT.pow(l)).sum();
        let first_leaf = count - FANOUT.pow(LEVELS - 1);
        let mut weights = vec![0_u64; count];
        for (i, w) in weights.iter_mut().enumerate().skip(first_leaf) {
            // SplitMix64-style hash: deterministic, no dependencies.
            let mut z = (i as u64).wrapping_add(0x9E37_79B9_7F4A_7C15);
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            *w = if z.is_multiple_of(10) {
                0
            } else {
                // Heavy tail: 1 .. ~2^20 with most mass in few files.
                (1 + ((z >> 8) % 1024)) << ((z >> 4) % 11)
            };
        }
        for i in (1..count).rev() {
            let parent = (i - 1) / FANOUT;
            weights[parent] += weights[i];
        }
        Self {
            weights,
            first_leaf,
        }
    }

    const fn nodes(&self) -> usize {
        self.weights.len()
    }
}

impl WeightTree for Synthetic {
    type Id = u32;

    fn weight(&self, id: u32) -> u64 {
        self.weights[id as usize]
    }

    fn children(&self, id: u32) -> impl Iterator<Item = u32> {
        let i = id as usize;
        let range: Range<u32> = if i < self.first_leaf {
            let first = u32::try_from(i * FANOUT + 1).unwrap_or(u32::MAX);
            first..first + FANOUT_ID
        } else {
            0..0
        };
        range
    }
}

/// Level of detail tuned so the 1920x1080 layout yields roughly 10 000 visible cells
/// (9 557 with the default padding and header; 4 px gives 11 111, 10 px gives 4 176).
fn lod() -> Lod {
    Lod {
        min_cell_px: MIN_CELL_PX,
        ..Lod::default()
    }
}

const MIN_CELL_PX: f32 = 8.0;

const fn full_hd() -> Rect {
    Rect::from_xywh(0.0, 0.0, 1920.0, 1080.0)
}

/// A window being dragged smaller and larger again.
fn resize_sequence() -> Vec<Rect> {
    let mut sizes = Vec::new();
    for step in 0..24_u16 {
        let t = f32::from(step);
        sizes.push(Rect::from_xywh(
            0.0,
            0.0,
            24.0_f32.mul_add(-t, 1920.0),
            13.0_f32.mul_add(-t, 1080.0),
        ));
    }
    sizes
}

fn benches(c: &mut Criterion) {
    let tree = Synthetic::new();
    let lod = lod();
    let probe = layout(&tree, 0, full_hd(), &lod);
    eprintln!(
        "synthetic tree: {} nodes; layout at 1920x1080 has {} cells",
        tree.nodes(),
        probe.cells().len()
    );

    let mut group = c.benchmark_group("treemap");
    group.sample_size(50);
    group.bench_function("layout_1920x1080", |b| {
        b.iter(|| layout(black_box(&tree), 0, black_box(full_hd()), black_box(&lod)));
    });
    let sizes = resize_sequence();
    group.bench_function("resize_sequence_24_steps", |b| {
        b.iter(|| {
            for bounds in &sizes {
                black_box(layout(black_box(&tree), 0, *bounds, &lod));
            }
        });
    });
    group.bench_function("hit_test_1000_points", |b| {
        let points: Vec<Point> = (0..1000_u16)
            .map(|i| {
                let t = f32::from(i);
                Point::new((t * 1.92) % 1920.0, (t * 7.31) % 1080.0)
            })
            .collect();
        b.iter(|| {
            let mut hits = 0_usize;
            for &p in &points {
                hits += usize::from(probe.hit_test(black_box(p)).is_some());
            }
            hits
        });
    });
    group.bench_function("cache_hit", |b| {
        let mut cache = LayoutCache::new(4);
        let _warm = cache.get_or_layout(&tree, 0, full_hd(), 0_u8, &lod);
        b.iter(|| cache.get_or_layout(black_box(&tree), 0, black_box(full_hd()), 0_u8, &lod));
    });
    group.finish();
}

// `criterion_group!` generates an undocumented public function; a private module keeps it
// out of the `missing_docs` lint.
mod generated {
    use super::benches;
    use criterion::criterion_group;

    criterion_group!(layout_benches, benches);
}

criterion_main!(generated::layout_benches);
