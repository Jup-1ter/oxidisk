//! Largest files and directories and extension statistics of a snapshot
//! (spec STAT-001, STAT-002).
//!
//! [`largest`] makes one pass over the preorder node list and keeps a bounded
//! heap per list. The heap holds at most `limit` entries, so memory and work
//! are O(limit) and O(nodes × log(limit)); the snapshot is never sorted as a
//! whole. The weight is the allocated subtree total ([`NodeRec::alloc_total`]),
//! and ties are ordered by path bytes ascending, so the result is stable.
//!
//! [`extensions`] makes one pass over the regular files and aggregates their
//! own sizes by lowercased extension. Files without an extension (or with an
//! extension longer than [`MAX_EXTENSION`]) are counted only in the overall
//! total, not in an extension entry (STAT-002).
//!
//! [`size_distribution`] collects every regular file's apparent size, sorts it
//! once and derives the summary values and histogram from the sorted slice
//! (STAT-003). Percentiles are exact nearest-rank order statistics.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use crate::snapshot::{NodeId, NodeKind, NodePath, NodeRec, Snapshot};

/// Longest extension accepted by [`extension_bytes`] and the category table,
/// in bytes (MAP-008).
pub const MAX_EXTENSION: usize = 16;

/// Aggregate sizes of a group of regular files (STAT-002).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Number of regular files.
    pub count: u64,
    /// Sum of the files' allocated bytes.
    pub allocated: u64,
    /// Sum of the files' apparent bytes.
    pub apparent: u64,
}

impl Stats {
    /// Adds one regular file's own sizes to the aggregate, saturating on
    /// overflow (STAT-002).
    pub const fn add_file(&mut self, allocated: u64, apparent: u64) {
        self.count = self.count.saturating_add(1);
        self.allocated = self.allocated.saturating_add(allocated);
        self.apparent = self.apparent.saturating_add(apparent);
    }

    /// `part` as a percentage of `whole`, in `0.0..=100.0`; `0.0` when `whole`
    /// is zero (STAT-002).
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "a display-only percentage does not need 64-bit integer precision"
    )]
    pub fn percentage(part: u64, whole: u64) -> f64 {
        if whole == 0 {
            return 0.0;
        }
        part as f64 / whole as f64 * 100.0
    }
}

/// One cause of unaccounted space (FS-002).
///
/// The list is fixed and shown in full: every cause may contribute to the
/// observed difference, and the app cannot tell which one did without
/// privileged data (filesystem snapshots, open deleted files).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Explanation {
    /// Filesystem snapshots keep allocated blocks without live directory
    /// entries.
    Snapshots,
    /// Directories the scan could not read contribute only their own size.
    UnreadableDirectories,
    /// Other filesystems mounted inside the scan were not crossed by default
    /// (SCAN-014).
    OtherMounts,
    /// Deleted files still held open by a process keep their allocated blocks.
    DeletedButOpen,
}

/// Every unaccounted-space explanation, in display order (FS-002).
pub const UNACCOUNTED_EXPLANATIONS: [Explanation; 4] = [
    Explanation::Snapshots,
    Explanation::UnreadableDirectories,
    Explanation::OtherMounts,
    Explanation::DeletedButOpen,
];

/// Unaccounted space of a scan root that covers a whole filesystem (FS-002).
///
/// `used` is the filesystem's used bytes and `scanned` is the allocated
/// subtree total of the scan root (METR-002). `difference` is signed, so a
/// scan that crossed into other mounts or contains accounting inconsistencies
/// is shown as a negative difference instead of being silently clamped to
/// zero. `incomplete` marks a partly unreadable scan (SCAN-031): the scanned
/// size is then a lower bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unaccounted {
    /// Filesystem used bytes.
    pub used: u64,
    /// Allocated bytes of the scanned subtree, a lower bound when incomplete.
    pub scanned: u64,
    /// `used - scanned`; negative when the scan counted more than the
    /// filesystem reports as used.
    pub difference: i128,
    /// Some part of the scanned subtree could not be read (SCAN-031).
    pub incomplete: bool,
}

impl Unaccounted {
    /// The four FS-002 causes, in display order.
    #[must_use]
    pub const fn explanations(self) -> &'static [Explanation] {
        &UNACCOUNTED_EXPLANATIONS
    }

    /// `difference` as a percentage of `used`; `0.0` when `used` is zero.
    ///
    /// The value keeps the sign of the difference.
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "a display-only percentage does not need integer precision beyond f64"
    )]
    pub fn percentage(self) -> f64 {
        if self.used == 0 {
            return 0.0;
        }
        self.difference as f64 / self.used as f64 * 100.0
    }
}

/// Whether the scan root is itself a filesystem mount point (FS-002).
///
/// The comparison is component-wise on the paths, so trailing separators and
/// repeated separators do not matter. It uses only the snapshot's recorded
/// mount table and performs no filesystem I/O.
#[must_use]
pub fn root_is_mount_point(snapshot: &Snapshot) -> bool {
    snapshot.filesystem(snapshot.root()).is_some_and(|info| {
        info.mount_point
            .components()
            .eq(snapshot.root_path().components())
    })
}

/// Unaccounted space of `snapshot`, if its root covers a whole filesystem
/// (FS-002).
///
/// Returns `None` unless the scan root is itself a mount point
/// ([`root_is_mount_point`]); a scan of a subdirectory cannot be compared with
/// the filesystem's used bytes. The rule is component-wise path equality and
/// never reads the filesystem.
#[must_use]
pub fn unaccounted(snapshot: &Snapshot, space: &crate::ports::FsSpace) -> Option<Unaccounted> {
    if !root_is_mount_point(snapshot) {
        return None;
    }
    let scanned = snapshot.node(snapshot.root())?.alloc_total();
    Some(Unaccounted {
        used: space.used,
        scanned,
        difference: i128::from(space.used) - i128::from(scanned),
        incomplete: snapshot.summary().incomplete,
    })
}

/// One extension's aggregate (STAT-002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionEntry {
    /// Lowercased extension bytes without the leading dot.
    pub extension: Box<[u8]>,
    /// Aggregate of the regular files with this extension.
    pub stats: Stats,
    /// Largest file with this extension, used to navigate to a file. Ties are
    /// broken by path bytes ascending.
    pub file: NodeId,
}

/// Extension statistics of one snapshot (STAT-002).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extensions {
    /// Every regular file, including files without a counted extension.
    pub total: Stats,
    /// One entry per extension, allocated bytes descending, ties by extension
    /// bytes ascending.
    pub entries: Vec<ExtensionEntry>,
}

/// The 50th, 90th, 95th and 99th percentiles of the regular files' apparent
/// sizes (STAT-003).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Percentiles {
    /// Median apparent size, identical to the 50th percentile.
    pub p50: Option<u64>,
    /// 90th percentile.
    pub p90: Option<u64>,
    /// 95th percentile.
    pub p95: Option<u64>,
    /// 99th percentile.
    pub p99: Option<u64>,
}

impl Percentiles {
    /// The median, which is the 50th percentile (STAT-003).
    #[must_use]
    pub const fn median(&self) -> Option<u64> {
        self.p50
    }
}

/// One histogram bin of the regular files' apparent sizes (STAT-003).
///
/// The bounds are inclusive: a file belongs to the bin whose `lower..=upper`
/// contains its apparent size. Empty bins between populated ones are kept, so
/// the apparent size axis has no gaps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SizeBin {
    /// Smallest apparent size in the bin, inclusive.
    pub lower: u64,
    /// Largest apparent size in the bin, inclusive.
    pub upper: u64,
    /// Number of regular files in the bin.
    pub count: u64,
    /// Sum of the files' allocated bytes in the bin.
    pub allocated: u64,
    /// Sum of the files' apparent bytes in the bin.
    pub apparent: u64,
}

impl SizeBin {
    /// Adds one regular file's own sizes to the bin, saturating on overflow.
    const fn add_file(&mut self, allocated: u64, apparent: u64) {
        self.count = self.count.saturating_add(1);
        self.allocated = self.allocated.saturating_add(allocated);
        self.apparent = self.apparent.saturating_add(apparent);
    }
}

/// Size distribution of the regular files in one snapshot (STAT-003).
///
/// The size basis is each regular file's own apparent size
/// ([`NodeRec::apparent_total`], METR-001). Directories, symlinks and special
/// files are not included, and neither are the directory own sizes that the
/// snapshot's subtree totals contain. All summary values and bins are unknown
/// (`None` or empty) when the snapshot has no regular files.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SizeDistribution {
    /// Number of regular files.
    pub count: u64,
    /// Sum of the files' apparent bytes, saturating on overflow.
    pub apparent: u64,
    /// Sum of the files' allocated bytes, saturating on overflow.
    pub allocated: u64,
    /// Smallest apparent size; `None` without files.
    pub min: Option<u64>,
    /// Largest apparent size; `None` without files.
    pub max: Option<u64>,
    /// Arithmetic mean of the apparent sizes; `None` without files.
    pub mean: Option<f64>,
    /// Exact nearest-rank percentiles of the apparent sizes.
    pub percentiles: Percentiles,
    /// Histogram bins from zero through the largest populated bin, inclusive.
    /// Empty bins between populated ones are kept; without files the list is
    /// empty.
    pub bins: Vec<SizeBin>,
    /// Effective bin width: `None` for log2 bins, `Some(width)` for fixed-width
    /// linear bins from zero.
    pub bin_width: Option<u64>,
}

impl SizeDistribution {
    /// The median apparent size, which is the 50th percentile (STAT-003).
    #[must_use]
    pub const fn median(&self) -> Option<u64> {
        self.percentiles.median()
    }
}

/// Maximum number of histogram bins [`size_distribution`] returns.
///
/// Log2 bins never come close: a `u64` size needs at most 65 bins. A very
/// small fixed width over a large tree could otherwise ask for billions of
/// bins; the width is widened in that case and the effective width is reported
/// in [`SizeDistribution::bin_width`].
pub const MAX_BINS: usize = 4096;

/// Exact nearest-rank `percent` of `sorted`, an ascending slice of apparent
/// sizes (STAT-003).
///
/// Rank is `ceil(percent / 100 × n)`, clamped to `1..=n`, so the result is the
/// element at that one-based rank. `percent = 0` therefore returns the minimum
/// rather than an unknown value; values above 100 are treated as 100. The
/// empty slice yields `None`.
#[must_use]
pub fn percentile(sorted: &[u64], percent: u8) -> Option<u64> {
    let n = u128::try_from(sorted.len()).ok()?;
    if n == 0 {
        return None;
    }
    let percent = u128::from(percent.min(100));
    let rank = (percent * n).div_ceil(100).max(1);
    let index = usize::try_from(rank.saturating_sub(1))
        .unwrap_or(usize::MAX)
        .min(sorted.len().saturating_sub(1));
    sorted.get(index).copied()
}

/// Returns the size distribution of the regular files in `snapshot`
/// (STAT-003).
///
/// `bin_width` selects the histogram: `None` uses log2 bins (size zero alone,
/// then `[1]`, `[2..=3]`, `[4..=7]`, and so on), while `Some(width)` uses
/// fixed-width linear bins from zero (`[0..=width-1]`, `[width..=2×width-1]`,
/// …). A width of zero is treated as one. At most [`MAX_BINS`] bins are
/// returned; a fixed width is widened when the largest size would need more,
/// and the effective width is stored in the result.
///
/// The pass collects the apparent sizes into one `Vec<u64>`, sorts it, derives
/// the exact percentiles from it and then makes a second pass over the
/// snapshot to fill the histogram. It never sorts the snapshot as a whole.
#[must_use]
pub fn size_distribution(snapshot: &Snapshot, bin_width: Option<u64>) -> SizeDistribution {
    let mut sizes = Vec::new();
    let mut apparent = 0_u128;
    let mut allocated = 0_u128;
    for (_, node) in snapshot.nodes() {
        if node.kind() != NodeKind::File {
            continue;
        }
        let size = node.apparent_total();
        sizes.push(size);
        apparent = apparent.saturating_add(u128::from(size));
        allocated = allocated.saturating_add(u128::from(node.alloc_total()));
    }
    if sizes.is_empty() {
        return SizeDistribution {
            bin_width: bin_width.map(|width| width.max(1)),
            ..SizeDistribution::default()
        };
    }
    sizes.sort_unstable();
    let count = u64::try_from(sizes.len()).unwrap_or(u64::MAX);
    let min = sizes.first().copied();
    let max = sizes.last().copied();
    let mean = Some(mean(apparent, count));
    let percentiles = Percentiles {
        p50: percentile(&sizes, 50),
        p90: percentile(&sizes, 90),
        p95: percentile(&sizes, 95),
        p99: percentile(&sizes, 99),
    };
    let (bins, bin_width) = histogram(snapshot, max.unwrap_or(0), bin_width);
    SizeDistribution {
        count,
        apparent: saturate(apparent),
        allocated: saturate(allocated),
        min,
        max,
        mean,
        percentiles,
        bins,
        bin_width,
    }
}

/// Arithmetic mean of `sum` over `count`; `count` is never zero here
/// (STAT-003).
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "a display-only mean does not need integer precision beyond f64"
)]
fn mean(sum: u128, count: u64) -> f64 {
    sum as f64 / count as f64
}

/// Saturates an exact total to the public `u64` range (STAT-002, STAT-003).
fn saturate(sum: u128) -> u64 {
    u64::try_from(sum).unwrap_or(u64::MAX)
}

/// Builds the histogram and returns it with the effective bin width
/// (STAT-003).
fn histogram(snapshot: &Snapshot, max: u64, bin_width: Option<u64>) -> (Vec<SizeBin>, Option<u64>) {
    let mut bin_width = bin_width.map(|width| width.max(1));
    if let Some(width) = bin_width {
        let cap = u64::try_from(MAX_BINS).unwrap_or(u64::MAX);
        if max / width >= cap {
            // `max / cap + 1` is the smallest width that keeps
            // `max / width < cap`; `div_ceil` would leave it equal to `cap`
            // when `max` is an exact multiple of `cap`.
            bin_width = Some((max / cap).saturating_add(1).max(1));
        }
    }
    let max_index = bin_index(max, bin_width);
    let len = usize::try_from(max_index.saturating_add(1))
        .unwrap_or(MAX_BINS)
        .min(MAX_BINS);
    let mut bins: Vec<SizeBin> = (0..len)
        .map(|index| {
            let index = u64::try_from(index).unwrap_or(u64::MAX);
            let (lower, upper) = bin_range(index, bin_width);
            SizeBin {
                lower,
                upper,
                ..SizeBin::default()
            }
        })
        .collect();
    for (_, node) in snapshot.nodes() {
        if node.kind() != NodeKind::File {
            continue;
        }
        let apparent = node.apparent_total();
        let index = usize::try_from(bin_index(apparent, bin_width))
            .unwrap_or(usize::MAX)
            .min(len.saturating_sub(1));
        if let Some(bin) = bins.get_mut(index) {
            bin.add_file(node.alloc_total(), apparent);
        }
    }
    (bins, bin_width)
}

/// Index of the bin containing `size`; zero is its own log2 bin (STAT-003).
fn bin_index(size: u64, bin_width: Option<u64>) -> u64 {
    bin_width.map_or_else(
        || {
            if size == 0 {
                0
            } else {
                u64::from(64 - size.leading_zeros())
            }
        },
        |width| size / width.max(1),
    )
}

/// Inclusive bounds of the bin at `index` (STAT-003).
fn bin_range(index: u64, bin_width: Option<u64>) -> (u64, u64) {
    bin_width.map_or_else(
        || {
            if index == 0 {
                (0, 0)
            } else if index >= 64 {
                (1_u64 << 63, u64::MAX)
            } else {
                let lower = 1_u64 << (index - 1);
                (lower, (lower << 1) - 1)
            }
        },
        |width| {
            let width = width.max(1);
            let lower = index.saturating_mul(width);
            (lower, lower.saturating_add(width - 1))
        },
    )
}

/// One entry of a largest list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LargestEntry {
    /// Node in the snapshot the list was built from.
    pub id: NodeId,
    /// Full path below the scan root; empty for the root.
    pub path: NodePath,
    /// Allocated bytes of the subtree.
    pub allocated: u64,
}

/// The largest files and the largest directories of one snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Largest {
    /// Regular files, allocated bytes descending, ties by path.
    pub files: Vec<LargestEntry>,
    /// Directories (the scan root included), allocated bytes descending, ties
    /// by path.
    pub dirs: Vec<LargestEntry>,
}

/// Returns the `limit` largest regular files and directories of `snapshot`.
///
/// `limit == 0` yields two empty lists; a limit larger than the population
/// yields every entry. Files and directories are kept apart: symbolic links
/// and special files are not included. The result is ordered by allocated
/// bytes descending and then by path bytes ascending (STAT-001).
#[must_use]
pub fn largest(snapshot: &Snapshot, limit: usize) -> Largest {
    if limit == 0 {
        return Largest::default();
    }
    let mut files = TopN::new(limit);
    let mut dirs = TopN::new(limit);
    for (id, node) in snapshot.nodes() {
        match node.kind() {
            NodeKind::File => files.offer(snapshot, id, node),
            NodeKind::Dir => dirs.offer(snapshot, id, node),
            NodeKind::Symlink | NodeKind::Special => {}
        }
    }
    Largest {
        files: files.finish(),
        dirs: dirs.finish(),
    }
}

/// Returns the regular files of `snapshot` aggregated by lowercased extension
/// (STAT-002).
///
/// The pass visits every node once. Files without an extension, names that
/// start with a dot, a trailing dot and extensions longer than
/// [`MAX_EXTENSION`] are counted only in [`Extensions::total`], not in an
/// entry. Extensions are ASCII case-folded, which keeps the entry key stable
/// for names such as `Photo.JPG` and `photo.jpg`.
///
/// Entries are ordered by allocated bytes descending and then by extension
/// bytes ascending. Each entry names the largest file with that extension
/// (allocated bytes, then path bytes ascending) so the UI can navigate to a
/// representative file.
#[must_use]
pub fn extensions(snapshot: &Snapshot) -> Extensions {
    let mut total = Stats::default();
    let mut groups: HashMap<Box<[u8]>, (Stats, NodeId)> = HashMap::new();
    for (id, node) in snapshot.nodes() {
        if node.kind() != NodeKind::File {
            continue;
        }
        let allocated = node.alloc_total();
        let apparent = node.apparent_total();
        total.add_file(allocated, apparent);
        let Some(extension) = snapshot.name_bytes(id).and_then(extension_bytes) else {
            continue;
        };
        if extension.len() > MAX_EXTENSION {
            continue;
        }
        let key = extension.to_ascii_lowercase().into_boxed_slice();
        let entry = groups.entry(key).or_insert_with(|| (Stats::default(), id));
        entry.0.add_file(allocated, apparent);
        if prefers(snapshot, id, entry.1) {
            entry.1 = id;
        }
    }
    let mut entries: Vec<ExtensionEntry> = groups
        .into_iter()
        .map(|(extension, (stats, file))| ExtensionEntry {
            extension,
            stats,
            file,
        })
        .collect();
    entries.sort_by(|a, b| {
        b.stats
            .allocated
            .cmp(&a.stats.allocated)
            .then_with(|| a.extension.cmp(&b.extension))
    });
    Extensions { total, entries }
}

/// Whether `candidate` should represent its group instead of `current`:
/// larger allocated bytes, then path bytes ascending (STAT-002).
fn prefers(snapshot: &Snapshot, candidate: NodeId, current: NodeId) -> bool {
    let Some(candidate_node) = snapshot.node(candidate) else {
        return false;
    };
    let Some(current_node) = snapshot.node(current) else {
        return true;
    };
    match candidate_node
        .alloc_total()
        .cmp(&current_node.alloc_total())
    {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => match (snapshot.node_path(candidate), snapshot.node_path(current)) {
            (Some(candidate), Some(current)) => candidate < current,
            (Some(_), None) => true,
            (None, Some(_) | None) => false,
        },
    }
}

/// The bytes after the last dot, if the name has an extension.
///
/// The name must not start with the dot and must not end with it, so dotfiles
/// and `name.` have no extension. The result is not yet length-checked or
/// case-folded; callers apply [`MAX_EXTENSION`] and ASCII case folding.
#[must_use]
pub fn extension_bytes(name: &[u8]) -> Option<&[u8]> {
    let dot = name.iter().rposition(|&byte| byte == b'.')?;
    if dot == 0 || dot + 1 == name.len() {
        return None;
    }
    name.get(dot + 1..)
}

/// A candidate ordered so that the worst entry is at the top of the heap.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    id: NodeId,
    path: NodePath,
    allocated: u64,
}

impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> Ordering {
        // `BinaryHeap` is a max-heap. The worst entry is the one this heap
        // should evict: lower allocated bytes first, then the lexicographically
        // larger path.
        other
            .allocated
            .cmp(&self.allocated)
            .then_with(|| self.path.cmp(&other.path))
            .then_with(|| self.id.cmp(&other.id))
    }
}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Bounded heap of the best candidates seen so far.
struct TopN {
    limit: usize,
    heap: BinaryHeap<Candidate>,
}

impl TopN {
    const fn new(limit: usize) -> Self {
        Self {
            limit,
            heap: BinaryHeap::new(),
        }
    }

    fn offer(&mut self, snapshot: &Snapshot, id: NodeId, node: &NodeRec) {
        let allocated = node.alloc_total();
        if self.heap.len() >= self.limit
            && self
                .heap
                .peek()
                .is_some_and(|worst| allocated < worst.allocated)
        {
            return;
        }
        let Some(path) = snapshot.node_path(id) else {
            return;
        };
        let candidate = Candidate {
            id,
            path,
            allocated,
        };
        if self.heap.len() < self.limit {
            self.heap.push(candidate);
        } else if self.heap.peek().is_some_and(|worst| candidate < *worst) {
            self.heap.pop();
            self.heap.push(candidate);
        }
    }

    fn finish(self) -> Vec<LargestEntry> {
        let mut entries: Vec<LargestEntry> = self
            .heap
            .into_iter()
            .map(|candidate| LargestEntry {
                id: candidate.id,
                path: candidate.path,
                allocated: candidate.allocated,
            })
            .collect();
        entries.sort_by(|a, b| {
            b.allocated
                .cmp(&a.allocated)
                .then_with(|| a.path.cmp(&b.path))
        });
        entries
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        reason = "test helpers panic on failure by design"
    )]

    use std::ffi::{OsStr, OsString};
    use std::path::PathBuf;
    use std::time::UNIX_EPOCH;

    use crate::ports::{Capabilities, FileId, FsSpace, FsToken};
    use crate::snapshot::{FsInfo, NodeFlags, NodeSpec, SideTable, Snapshot, SnapshotBuilder};

    use super::*;

    /// Small deterministic generator for fake preorder trees.
    struct Random(u64);

    impl Random {
        const fn new(seed: u64) -> Self {
            Self(seed | 1)
        }

        fn next(&mut self) -> u64 {
            let mut value = self.0;
            value ^= value << 13;
            value ^= value >> 7;
            value ^= value << 17;
            self.0 = value;
            value
        }

        fn below(&mut self, upper: u64) -> u64 {
            self.next() % upper
        }
    }

    struct GenNode {
        name: OsString,
        kind: NodeKind,
        allocated: u64,
        children: Vec<usize>,
    }

    fn grow(nodes: &mut Vec<GenNode>, rng: &mut Random, depth: u32, counter: &mut usize) -> usize {
        let index = nodes.len();
        let number = *counter;
        *counter = counter.saturating_add(1);
        let kind = if depth == 0 || rng.below(10) < 6 {
            NodeKind::Dir
        } else {
            NodeKind::File
        };
        // A small set of sizes makes ties common.
        let sizes = [0_u64, 0, 7, 64, 64, 1000];
        let allocated = sizes[usize::try_from(rng.below(sizes.len() as u64)).unwrap()];
        // Files use a small set of extensions (some absent, one too long) so
        // the extension statistics see a realistic mix; directories get a
        // plain name.
        let suffixes = ["", ".rs", ".JPG", ".tar.gz", ".verylongextension", ".a"];
        let suffix = if kind == NodeKind::File {
            suffixes[usize::try_from(rng.below(suffixes.len() as u64)).unwrap()]
        } else {
            ""
        };
        nodes.push(GenNode {
            name: OsString::from(format!("n{number}{suffix}")),
            kind,
            allocated,
            children: Vec::new(),
        });
        if kind == NodeKind::Dir && depth < 3 {
            let children = rng.below(4);
            for _ in 0..children {
                let child = grow(nodes, rng, depth.saturating_add(1), counter);
                nodes[index].children.push(child);
            }
        }
        index
    }

    struct Counts {
        files: Vec<u32>,
        dirs: Vec<u32>,
        inodes: Vec<u32>,
    }

    fn compute_totals(
        nodes: &[GenNode],
        index: usize,
        lengths: &mut [u32],
        totals: &mut [u64],
        counts: &mut Counts,
    ) -> (u64, u32) {
        let mut total = nodes[index].allocated;
        let mut length = 1_u32;
        let (mut files, mut dirs, mut inodes) = match nodes[index].kind {
            NodeKind::File => (1_u32, 0_u32, 1_u32),
            NodeKind::Dir => (0, 1, 0),
            NodeKind::Symlink | NodeKind::Special => (0, 0, 0),
        };
        for &child in &nodes[index].children {
            let (child_total, child_length) = compute_totals(nodes, child, lengths, totals, counts);
            total = total.saturating_add(child_total);
            length = length.saturating_add(child_length);
            files = files.saturating_add(counts.files[child]);
            dirs = dirs.saturating_add(counts.dirs[child]);
            inodes = inodes.saturating_add(counts.inodes[child]);
        }
        lengths[index] = length;
        totals[index] = total;
        counts.files[index] = files;
        counts.dirs[index] = dirs;
        counts.inodes[index] = inodes;
        (total, length)
    }

    fn flatten(
        nodes: &[GenNode],
        index: usize,
        parent: Option<usize>,
        out: &mut Vec<(usize, Option<usize>)>,
    ) {
        let out_index = out.len();
        out.push((index, parent));
        for &child in &nodes[index].children {
            flatten(nodes, child, Some(out_index), out);
        }
    }

    fn random_snapshot(seed: u64) -> Snapshot {
        let mut rng = Random::new(seed);
        let mut nodes = Vec::new();
        let mut counter = 0_usize;
        let root = grow(&mut nodes, &mut rng, 0, &mut counter);
        let mut lengths = vec![1_u32; nodes.len()];
        let mut totals = vec![0_u64; nodes.len()];
        let mut counts = Counts {
            files: vec![0; nodes.len()],
            dirs: vec![0; nodes.len()],
            inodes: vec![0; nodes.len()],
        };
        compute_totals(&nodes, root, &mut lengths, &mut totals, &mut counts);
        let mut flat = Vec::new();
        flatten(&nodes, root, None, &mut flat);

        let mut builder = SnapshotBuilder::new(
            PathBuf::from("/random"),
            UNIX_EPOCH,
            Capabilities::default(),
        );
        let mut file_ids = Vec::new();
        for (out_index, &(index, parent)) in flat.iter().enumerate() {
            let node = &nodes[index];
            let id = builder
                .push_node(
                    &node.name,
                    NodeSpec {
                        parent: parent
                            .map(|parent| NodeId::from_index(u32::try_from(parent).unwrap())),
                        subtree_len: lengths[index],
                        kind: node.kind,
                        alloc_total: totals[index],
                        apparent_total: totals[index],
                        files: counts.files[index],
                        dirs: counts.dirs[index],
                        inodes: counts.inodes[index],
                        ..NodeSpec::default()
                    },
                )
                .unwrap();
            if node.kind == NodeKind::Dir {
                file_ids.push((id, FileId::new(1, out_index as u64 + 1)));
            }
        }
        builder.set_file_ids(SideTable::from_rows(file_ids));
        builder.build().unwrap()
    }

    fn brute(snapshot: &Snapshot, limit: usize, kind: NodeKind) -> Vec<LargestEntry> {
        let mut all: Vec<LargestEntry> = snapshot
            .nodes()
            .filter(|(_, node)| node.kind() == kind)
            .map(|(id, node)| LargestEntry {
                id,
                path: snapshot.node_path(id).unwrap(),
                allocated: node.alloc_total(),
            })
            .collect();
        all.sort_by(|a, b| {
            b.allocated
                .cmp(&a.allocated)
                .then_with(|| a.path.cmp(&b.path))
        });
        all.truncate(limit);
        all
    }

    /// Extension statistics from a plain map, independent of `extensions`.
    fn brute_extensions(snapshot: &Snapshot) -> Extensions {
        use std::collections::BTreeMap;

        let mut total = Stats::default();
        let mut groups: BTreeMap<Vec<u8>, (Stats, NodeId)> = BTreeMap::new();
        for (id, node) in snapshot.nodes() {
            if node.kind() != NodeKind::File {
                continue;
            }
            let allocated = node.alloc_total();
            let apparent = node.apparent_total();
            total.add_file(allocated, apparent);
            let Some(name) = snapshot.name_bytes(id) else {
                continue;
            };
            let Some(dot) = name.iter().rposition(|&byte| byte == b'.') else {
                continue;
            };
            if dot == 0 || dot + 1 == name.len() {
                continue;
            }
            let extension = &name[dot + 1..];
            if extension.len() > MAX_EXTENSION {
                continue;
            }
            let key = extension.to_ascii_lowercase();
            let entry = groups.entry(key).or_insert_with(|| (Stats::default(), id));
            entry.0.add_file(allocated, apparent);
            let current_allocated = snapshot.node(entry.1).unwrap().alloc_total();
            let replace = allocated > current_allocated
                || (allocated == current_allocated
                    && snapshot.node_path(id).unwrap() < snapshot.node_path(entry.1).unwrap());
            if replace {
                entry.1 = id;
            }
        }
        let mut entries: Vec<ExtensionEntry> = groups
            .into_iter()
            .map(|(extension, (stats, file))| ExtensionEntry {
                extension: extension.into_boxed_slice(),
                stats,
                file,
            })
            .collect();
        entries.sort_by(|a, b| {
            b.stats
                .allocated
                .cmp(&a.stats.allocated)
                .then_with(|| a.extension.cmp(&b.extension))
        });
        Extensions { total, entries }
    }

    // covers: STAT-002
    #[test]
    fn extension_stats_match_brute_force_on_random_trees() {
        for seed in 0..64_u64 {
            let snapshot = random_snapshot(seed);
            assert_eq!(extensions(&snapshot), brute_extensions(&snapshot));
        }
    }

    // covers: STAT-002
    #[test]
    fn extension_entries_exclude_unusable_names_but_keep_the_total() {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/ext"), UNIX_EPOCH, Capabilities::default());
        let root = builder
            .push_node(
                OsStr::new("ext"),
                NodeSpec {
                    parent: None,
                    subtree_len: 8,
                    kind: NodeKind::Dir,
                    alloc_total: 285,
                    apparent_total: 436,
                    files: 7,
                    dirs: 1,
                    inodes: 7,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let files = [
            ("noext", 100, 200),
            (".hidden", 10, 20),
            ("trailing.", 20, 30),
            ("long.verylongextension", 30, 40),
            ("one.rs", 50, 60),
            ("two.RS", 70, 80),
            ("a.txt", 5, 6),
        ];
        let mut file_ids = vec![(root, FileId::new(1, 1))];
        for (index, (name, allocated, apparent)) in files.iter().enumerate() {
            let id = builder
                .push_node(
                    OsStr::new(name),
                    NodeSpec {
                        parent: Some(root),
                        alloc_total: *allocated,
                        apparent_total: *apparent,
                        ..NodeSpec::file()
                    },
                )
                .unwrap();
            file_ids.push((id, FileId::new(1, index as u64 + 2)));
        }
        builder.set_file_ids(SideTable::from_rows(file_ids));
        let snapshot = builder.build().unwrap();

        let got = extensions(&snapshot);
        assert_eq!(
            got.total,
            Stats {
                count: 7,
                allocated: 285,
                apparent: 436
            },
            "every regular file counts, with or without an extension"
        );
        assert_eq!(got.entries.len(), 2);
        assert_eq!(got.entries[0].extension.as_ref(), b"rs");
        assert_eq!(
            got.entries[0].stats,
            Stats {
                count: 2,
                allocated: 120,
                apparent: 140
            }
        );
        assert_eq!(
            snapshot.node_path(got.entries[0].file).unwrap(),
            NodePath::from_components([OsString::from("two.RS")])
        );
        assert_eq!(got.entries[1].extension.as_ref(), b"txt");
        assert_eq!(
            got.entries[1].stats,
            Stats {
                count: 1,
                allocated: 5,
                apparent: 6
            }
        );
        assert_eq!(
            Stats::percentage(got.entries[0].stats.allocated, got.total.allocated),
            120.0 / 285.0 * 100.0
        );
        assert_eq!(
            Stats::percentage(got.entries[1].stats.allocated, got.total.allocated),
            5.0 / 285.0 * 100.0
        );
    }

    // covers: STAT-002
    #[test]
    fn extension_ties_are_sorted_by_bytes_and_use_the_stable_representative() {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/ties"), UNIX_EPOCH, Capabilities::default());
        let root = builder
            .push_node(
                OsStr::new("ties"),
                NodeSpec {
                    parent: None,
                    subtree_len: 4,
                    kind: NodeKind::Dir,
                    alloc_total: 30,
                    apparent_total: 30,
                    files: 3,
                    dirs: 1,
                    inodes: 3,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let mut file_ids = vec![(root, FileId::new(1, 1))];
        for (index, name) in ["b.zzz", "a.aaa", "c.aaa"].iter().enumerate() {
            let id = builder
                .push_node(
                    OsStr::new(name),
                    NodeSpec {
                        parent: Some(root),
                        alloc_total: 10,
                        apparent_total: 10,
                        ..NodeSpec::file()
                    },
                )
                .unwrap();
            file_ids.push((id, FileId::new(1, index as u64 + 2)));
        }
        builder.set_file_ids(SideTable::from_rows(file_ids));
        let snapshot = builder.build().unwrap();

        let got = extensions(&snapshot);
        assert_eq!(
            got.entries
                .iter()
                .map(|entry| entry.extension.as_ref())
                .collect::<Vec<_>>(),
            [b"aaa".as_slice(), b"zzz".as_slice()]
        );
        assert_eq!(
            snapshot.node_path(got.entries[0].file).unwrap(),
            NodePath::from_components([OsString::from("a.aaa")]),
            "the earlier path represents the tied extension"
        );
        assert_eq!(Stats::percentage(1, 0), 0.0);
    }

    // covers: STAT-002, MAP-008
    #[test]
    fn extension_bytes_follow_the_category_table_rule() {
        assert_eq!(extension_bytes(b"main.rs"), Some(b"rs".as_slice()));
        assert_eq!(
            extension_bytes(b"archive.tar.gz"),
            Some(b"gz".as_slice()),
            "only the last dot counts"
        );
        assert_eq!(extension_bytes(b"README"), None);
        assert_eq!(extension_bytes(b".bashrc"), None);
        assert_eq!(extension_bytes(b"trailing."), None);
        assert!(
            extension_bytes(b"x.verylongextension").is_some_and(|ext| ext.len() > MAX_EXTENSION)
        );
    }

    // covers: STAT-001
    #[test]
    fn largest_matches_brute_force_on_random_trees() {
        for seed in 0..64_u64 {
            let snapshot = random_snapshot(seed);
            let file_population = snapshot
                .nodes()
                .filter(|(_, node)| node.kind() == NodeKind::File)
                .count();
            let dir_population = snapshot
                .nodes()
                .filter(|(_, node)| node.kind() == NodeKind::Dir)
                .count();
            for limit in [0_usize, 1, 2, 7, file_population + 3, dir_population + 3] {
                let got = largest(&snapshot, limit);
                assert_eq!(got.files, brute(&snapshot, limit, NodeKind::File));
                assert_eq!(got.dirs, brute(&snapshot, limit, NodeKind::Dir));
                for entry in &got.files {
                    assert_eq!(
                        snapshot.node(entry.id).unwrap().kind(),
                        NodeKind::File,
                        "a file list contains only files"
                    );
                }
                for entry in &got.dirs {
                    assert_eq!(
                        snapshot.node(entry.id).unwrap().kind(),
                        NodeKind::Dir,
                        "a directory list contains only directories"
                    );
                }
            }
        }
    }

    // covers: STAT-001
    #[test]
    fn empty_tree_and_zero_limit_yield_empty_lists() {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/empty"), UNIX_EPOCH, Capabilities::default());
        let root = builder
            .push_node(
                OsStr::new("empty"),
                NodeSpec {
                    parent: None,
                    subtree_len: 1,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        builder.set_file_ids(SideTable::from_rows(vec![(root, FileId::new(1, 1))]));
        let snapshot = builder.build().unwrap();

        assert_eq!(largest(&snapshot, 0), Largest::default());
        assert_eq!(largest(&snapshot, 5).files, Vec::new());
        assert_eq!(largest(&snapshot, 5).dirs.len(), 1, "the root is a dir");
    }

    // covers: STAT-001
    #[test]
    fn ties_are_ordered_by_path_bytes() {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/ties"), UNIX_EPOCH, Capabilities::default());
        let root = builder
            .push_node(
                OsStr::new("ties"),
                NodeSpec {
                    parent: None,
                    subtree_len: 7,
                    kind: NodeKind::Dir,
                    alloc_total: 100,
                    apparent_total: 100,
                    files: 5,
                    dirs: 2,
                    inodes: 5,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let mut file_ids = vec![(root, FileId::new(1, 1))];
        let files = ["c", "a", "b"];
        for (index, name) in files.iter().enumerate() {
            let id = builder
                .push_node(
                    OsStr::new(name),
                    NodeSpec {
                        parent: Some(root),
                        alloc_total: 10,
                        apparent_total: 10,
                        ..NodeSpec::file()
                    },
                )
                .unwrap();
            file_ids.push((id, FileId::new(1, index as u64 + 2)));
        }
        let dir = builder
            .push_node(
                OsStr::new("d"),
                NodeSpec {
                    parent: Some(root),
                    subtree_len: 3,
                    kind: NodeKind::Dir,
                    alloc_total: 70,
                    apparent_total: 70,
                    files: 2,
                    dirs: 2,
                    inodes: 2,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        file_ids.push((dir, FileId::new(1, 10)));
        for name in ["z", "y"] {
            let id = builder
                .push_node(
                    OsStr::new(name),
                    NodeSpec {
                        parent: Some(dir),
                        alloc_total: 5,
                        apparent_total: 5,
                        ..NodeSpec::file()
                    },
                )
                .unwrap();
            file_ids.push((id, FileId::new(1, 11)));
        }
        builder.set_file_ids(SideTable::from_rows(file_ids));
        let snapshot = builder.build().unwrap();

        let got = largest(&snapshot, 3);
        assert_eq!(
            got.files
                .iter()
                .map(|entry| entry.path.as_os_strings()[0].clone())
                .collect::<Vec<_>>(),
            [
                OsString::from("a"),
                OsString::from("b"),
                OsString::from("c")
            ]
        );
        assert_eq!(got.dirs[0].path, NodePath::new(), "the root leads");
        assert_eq!(
            got.dirs
                .iter()
                .skip(1)
                .map(|entry| entry.path.as_os_strings()[0].clone())
                .collect::<Vec<_>>(),
            [OsString::from("d")]
        );
    }

    /// A snapshot with one regular file per `(allocated, apparent)` pair.
    fn snapshot_with_files(files: &[(u64, u64)]) -> Snapshot {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/sizes"), UNIX_EPOCH, Capabilities::default());
        let count = u32::try_from(files.len()).unwrap();
        let allocated = files
            .iter()
            .map(|(allocated, _)| *allocated)
            .fold(0_u64, u64::saturating_add);
        let apparent = files
            .iter()
            .map(|(_, apparent)| *apparent)
            .fold(0_u64, u64::saturating_add);
        let root = builder
            .push_node(
                OsStr::new("sizes"),
                NodeSpec {
                    parent: None,
                    subtree_len: u32::try_from(files.len()).unwrap().saturating_add(1),
                    kind: NodeKind::Dir,
                    alloc_total: allocated,
                    apparent_total: apparent,
                    files: count,
                    dirs: 1,
                    inodes: count,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        let mut file_ids = vec![(root, FileId::new(1, 1))];
        for (index, (allocated, apparent)) in files.iter().enumerate() {
            let name = format!("f{index}");
            let id = builder
                .push_node(
                    OsStr::new(&name),
                    NodeSpec {
                        parent: Some(root),
                        alloc_total: *allocated,
                        apparent_total: *apparent,
                        ..NodeSpec::file()
                    },
                )
                .unwrap();
            let inode = u64::try_from(index).unwrap().saturating_add(2);
            file_ids.push((id, FileId::new(1, inode)));
        }
        builder.set_file_ids(SideTable::from_rows(file_ids));
        builder.build().unwrap()
    }

    fn brute_percentile(sorted: &[u64], percent: u8) -> Option<u64> {
        if sorted.is_empty() {
            return None;
        }
        let n = u128::try_from(sorted.len()).unwrap();
        let numerator = u128::from(percent.min(100)) * n;
        let rank = numerator.div_ceil(100).max(1);
        let index = usize::try_from(rank.saturating_sub(1))
            .unwrap()
            .min(sorted.len().saturating_sub(1));
        Some(sorted[index])
    }

    fn brute_distribution(files: &[(u64, u64)], bin_width: Option<u64>) -> SizeDistribution {
        let mut sizes: Vec<u64> = files.iter().map(|(_, apparent)| *apparent).collect();
        sizes.sort_unstable();
        if sizes.is_empty() {
            return SizeDistribution {
                bin_width: bin_width.map(|width| width.max(1)),
                ..SizeDistribution::default()
            };
        }
        let count = u64::try_from(sizes.len()).unwrap();
        let apparent = sizes.iter().copied().map(u128::from).sum::<u128>();
        let allocated = files
            .iter()
            .map(|(allocated, _)| u128::from(*allocated))
            .sum::<u128>();
        let max = *sizes.last().unwrap();
        let (ranges, effective_width) = bin_width.map_or_else(
            || {
                let mut ranges = vec![(0_u64, 0_u64)];
                let mut lower = 1_u64;
                while lower <= max {
                    let upper = lower.saturating_mul(2).saturating_sub(1);
                    ranges.push((lower, upper));
                    if upper == u64::MAX {
                        break;
                    }
                    lower = upper.saturating_add(1);
                }
                (ranges, None)
            },
            |width| {
                let width = width.max(1);
                let mut ranges = Vec::new();
                let mut lower = 0_u64;
                loop {
                    let upper = lower.saturating_add(width - 1);
                    ranges.push((lower, upper));
                    if upper >= max {
                        break;
                    }
                    lower = upper.saturating_add(1);
                }
                (ranges, Some(width))
            },
        );
        let mut bins: Vec<SizeBin> = ranges
            .iter()
            .map(|(lower, upper)| SizeBin {
                lower: *lower,
                upper: *upper,
                ..SizeBin::default()
            })
            .collect();
        for (allocated, apparent) in files {
            let index = ranges
                .iter()
                .position(|(lower, upper)| (*lower..=*upper).contains(apparent))
                .unwrap();
            bins[index].add_file(*allocated, *apparent);
        }
        SizeDistribution {
            count,
            apparent: u64::try_from(apparent).unwrap_or(u64::MAX),
            allocated: u64::try_from(allocated).unwrap_or(u64::MAX),
            min: sizes.first().copied(),
            max: sizes.last().copied(),
            mean: Some(mean(apparent, count)),
            percentiles: Percentiles {
                p50: brute_percentile(&sizes, 50),
                p90: brute_percentile(&sizes, 90),
                p95: brute_percentile(&sizes, 95),
                p99: brute_percentile(&sizes, 99),
            },
            bins,
            bin_width: effective_width,
        }
    }

    // covers: STAT-003
    #[test]
    fn empty_snapshot_has_unknown_summary_and_no_bins() {
        let snapshot = snapshot_with_files(&[]);
        let got = size_distribution(&snapshot, None);
        assert_eq!(got.count, 0);
        assert_eq!(got.apparent, 0);
        assert_eq!(got.allocated, 0);
        assert_eq!(got.min, None, "an unknown minimum is not zero");
        assert_eq!(got.max, None, "an unknown maximum is not zero");
        assert_eq!(got.mean, None, "an unknown mean is not zero");
        assert_eq!(got.median(), None);
        assert_eq!(
            got.percentiles,
            Percentiles {
                p50: None,
                p90: None,
                p95: None,
                p99: None,
            }
        );
        assert!(got.bins.is_empty(), "there is no size axis without files");
        assert_eq!(got.bin_width, None);

        let fixed = size_distribution(&snapshot, Some(100));
        assert_eq!(fixed.bin_width, Some(100), "the bin mode is still known");
        assert_eq!(fixed.bins, Vec::<SizeBin>::new());
    }

    // covers: STAT-003
    #[test]
    fn zero_sizes_are_their_own_log2_bin_and_large_sizes_saturate() {
        let snapshot = snapshot_with_files(&[(0, 0), (1, 1), (u64::MAX, u64::MAX)]);
        let got = size_distribution(&snapshot, None);
        assert_eq!(got.count, 3);
        assert_eq!(got.min, Some(0));
        assert_eq!(got.max, Some(u64::MAX));
        assert_eq!(got.median(), Some(1));
        assert_eq!(
            got.bins[0],
            SizeBin {
                lower: 0,
                upper: 0,
                count: 1,
                allocated: 0,
                apparent: 0,
            }
        );
        assert_eq!(
            got.bins[1],
            SizeBin {
                lower: 1,
                upper: 1,
                count: 1,
                allocated: 1,
                apparent: 1,
            }
        );
        assert_eq!(
            got.bins.last().copied(),
            Some(SizeBin {
                lower: 1_u64 << 63,
                upper: u64::MAX,
                count: 1,
                allocated: u64::MAX,
                apparent: u64::MAX,
            })
        );
    }

    // covers: STAT-003
    #[test]
    fn log2_bins_use_inclusive_power_of_two_bounds() {
        let files = [0_u64, 1, 2, 3, 4, 7, 8, 9]
            .map(|size| (size, size))
            .to_vec();
        let got = size_distribution(&snapshot_with_files(&files), None);
        assert_eq!(
            got.bins,
            [
                SizeBin {
                    lower: 0,
                    upper: 0,
                    count: 1,
                    allocated: 0,
                    apparent: 0,
                },
                SizeBin {
                    lower: 1,
                    upper: 1,
                    count: 1,
                    allocated: 1,
                    apparent: 1,
                },
                SizeBin {
                    lower: 2,
                    upper: 3,
                    count: 2,
                    allocated: 5,
                    apparent: 5,
                },
                SizeBin {
                    lower: 4,
                    upper: 7,
                    count: 2,
                    allocated: 11,
                    apparent: 11,
                },
                SizeBin {
                    lower: 8,
                    upper: 15,
                    count: 2,
                    allocated: 17,
                    apparent: 17,
                },
            ]
        );
    }

    // covers: STAT-003
    #[test]
    fn fixed_width_bins_keep_empty_bins_and_width_one_separates_sizes() {
        let files = [(2_u64, 2_u64), (9, 9)].to_vec();
        let got = size_distribution(&snapshot_with_files(&files), Some(4));
        assert_eq!(got.bin_width, Some(4));
        assert_eq!(
            got.bins,
            [
                SizeBin {
                    lower: 0,
                    upper: 3,
                    count: 1,
                    allocated: 2,
                    apparent: 2,
                },
                SizeBin {
                    lower: 4,
                    upper: 7,
                    count: 0,
                    allocated: 0,
                    apparent: 0,
                },
                SizeBin {
                    lower: 8,
                    upper: 11,
                    count: 1,
                    allocated: 9,
                    apparent: 9,
                },
            ],
            "the empty bin between the populated ones is kept"
        );

        let files = [(3_u64, 3_u64), (5, 5)].to_vec();
        let got = size_distribution(&snapshot_with_files(&files), Some(1));
        assert_eq!(got.bin_width, Some(1));
        assert_eq!(
            got.bins
                .iter()
                .map(|bin| (bin.lower, bin.upper, bin.count))
                .collect::<Vec<_>>(),
            [
                (0, 0, 0),
                (1, 1, 0),
                (2, 2, 0),
                (3, 3, 1),
                (4, 4, 0),
                (5, 5, 1),
            ],
            "width one gives one bin per apparent size"
        );
    }

    // covers: STAT-003
    #[test]
    fn exact_multiple_of_the_cap_still_widens_and_keeps_the_maximum() {
        let cap = u64::try_from(MAX_BINS).unwrap();
        // `max == MAX_BINS * width` is the boundary where the previous
        // `div_ceil` widening left `max / width == MAX_BINS`.
        for (width, max) in [(1_u64, cap), (3, cap * 3), (4096, cap * 4096)] {
            let files = [(7_u64, 0_u64), (11, width), (13, max)];
            let got = size_distribution(&snapshot_with_files(&files), Some(width));
            assert_eq!(
                got.bin_width,
                Some(width + 1),
                "width {width} with max {max} widens beyond the cap"
            );
            assert!(
                got.bins.len() <= MAX_BINS,
                "width {width}: {} bins exceed the cap",
                got.bins.len()
            );
            let last = got.bins.last().unwrap();
            assert!(
                last.lower <= max && max <= last.upper,
                "width {width}: the last bin {:?} must contain the maximum {max}",
                (last.lower, last.upper)
            );
            assert_eq!(
                got.bins.iter().map(|bin| bin.count).sum::<u64>(),
                3,
                "width {width}: every file is counted exactly once"
            );
            assert_eq!(
                got.bins.iter().map(|bin| bin.apparent).sum::<u64>(),
                max + width,
                "width {width}: every file's apparent size is counted exactly once"
            );
            assert_eq!(
                got.bins.iter().map(|bin| bin.allocated).sum::<u64>(),
                31,
                "width {width}: every file's allocated size is counted exactly once"
            );
        }
    }

    // covers: STAT-003
    #[test]
    fn percentiles_are_exact_nearest_rank_and_p0_is_the_minimum() {
        let sorted = [1_u64, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        assert_eq!(percentile(&sorted, 0), Some(1));
        assert_eq!(percentile(&sorted, 50), Some(5));
        assert_eq!(percentile(&sorted, 90), Some(9));
        assert_eq!(percentile(&sorted, 95), Some(10));
        assert_eq!(percentile(&sorted, 99), Some(10));
        assert_eq!(percentile(&sorted, 100), Some(10));
        assert_eq!(percentile(&sorted, 200), Some(10), "above 100 clamps");
        assert_eq!(percentile(&[], 50), None);

        let got = size_distribution(
            &snapshot_with_files(&[(1, 1), (2, 2), (3, 3), (4, 4)]),
            None,
        );
        assert_eq!(got.median(), Some(2), "rank 2 of 4 is the lower middle");
        assert_eq!(got.percentiles.p90, Some(4));
    }

    // covers: STAT-003
    #[test]
    fn summary_values_use_the_apparent_size_of_each_file() {
        // Allocated differs from apparent, so the size basis is observable.
        let files = [(100_u64, 1_u64), (200, 2), (300, 6)];
        let got = size_distribution(&snapshot_with_files(&files), None);
        assert_eq!(got.count, 3);
        assert_eq!(got.apparent, 9);
        assert_eq!(got.allocated, 600);
        assert_eq!(got.min, Some(1));
        assert_eq!(got.max, Some(6));
        assert_eq!(got.mean, Some(3.0));
        assert_eq!(got.median(), Some(2));
        assert_eq!(
            got.bins
                .iter()
                .map(|bin| (bin.lower, bin.upper, bin.apparent, bin.allocated))
                .collect::<Vec<_>>(),
            [(0, 0, 0, 0), (1, 1, 1, 100), (2, 3, 2, 200), (4, 7, 6, 300),]
        );
    }

    // covers: STAT-003
    #[test]
    fn distribution_matches_brute_force_on_random_trees() {
        for seed in 0..64_u64 {
            let snapshot = random_snapshot(seed);
            let files: Vec<(u64, u64)> = snapshot
                .nodes()
                .filter(|(_, node)| node.kind() == NodeKind::File)
                .map(|(_, node)| (node.alloc_total(), node.apparent_total()))
                .collect();
            for width in [None, Some(1_u64), Some(3), Some(64), Some(4096)] {
                assert_eq!(
                    size_distribution(&snapshot, width),
                    brute_distribution(&files, width),
                    "seed {seed}, width {width:?}"
                );
            }
        }
    }

    /// A one-node snapshot with an optional filesystem row for its root.
    fn snapshot_with_fs(
        root_path: &str,
        mount_point: Option<&str>,
        allocated: u64,
        incomplete: bool,
    ) -> Snapshot {
        let mut builder = SnapshotBuilder::new(
            PathBuf::from(root_path),
            UNIX_EPOCH,
            Capabilities {
                allocated_size: true,
                ..Capabilities::default()
            },
        );
        let root = builder
            .push_node(
                OsStr::new("root"),
                NodeSpec {
                    parent: None,
                    subtree_len: 1,
                    kind: NodeKind::Dir,
                    flags: if incomplete {
                        NodeFlags::INCOMPLETE
                    } else {
                        NodeFlags::EMPTY
                    },
                    alloc_total: allocated,
                    apparent_total: allocated,
                    files: 0,
                    dirs: 1,
                    inodes: 0,
                    ..NodeSpec::dir()
                },
            )
            .unwrap();
        builder.set_file_ids(SideTable::from_rows(vec![(root, FileId::new(1, 1))]));
        if let Some(mount_point) = mount_point {
            builder.set_filesystems(SideTable::from_rows(vec![(root, 0)]));
            builder.set_fs(vec![FsInfo {
                token: FsToken::new(1),
                mount_point: PathBuf::from(mount_point),
                fs_type: OsString::from("ext4"),
            }]);
        }
        builder.build().unwrap()
    }

    const fn space(used: u64) -> FsSpace {
        FsSpace {
            total: 1_000_000,
            used,
            free: 1_000_000_u64.saturating_sub(used),
            available: 900_000,
            reserved: None,
        }
    }

    // covers: FS-002
    #[test]
    fn unaccounted_requires_the_scan_root_to_be_a_mount_point() {
        let root = snapshot_with_fs("/", Some("/"), 400, false);
        assert!(root_is_mount_point(&root));
        assert_eq!(
            unaccounted(&root, &space(1000)),
            Some(Unaccounted {
                used: 1000,
                scanned: 400,
                difference: 600,
                incomplete: false,
            })
        );

        let subdirectory = snapshot_with_fs("/srv/data", Some("/"), 400, false);
        assert!(!root_is_mount_point(&subdirectory));
        assert_eq!(
            unaccounted(&subdirectory, &space(1000)),
            None,
            "a subdirectory scan does not cover the filesystem"
        );

        let no_filesystem = snapshot_with_fs("/", None, 400, false);
        assert!(!root_is_mount_point(&no_filesystem));
        assert_eq!(unaccounted(&no_filesystem, &space(1000)), None);
    }

    // covers: FS-002
    #[test]
    fn mount_point_comparison_uses_path_components() {
        for (root_path, mount_point) in [
            ("/mnt/", "/mnt"),
            ("/mnt//", "/mnt"),
            ("/mnt/./data", "/mnt/data"),
            ("/", "///"),
        ] {
            let snapshot = snapshot_with_fs(root_path, Some(mount_point), 10, false);
            assert!(
                root_is_mount_point(&snapshot),
                "{root_path:?} and {mount_point:?} name the same mount point"
            );
            assert!(unaccounted(&snapshot, &space(20)).is_some());
        }

        let other = snapshot_with_fs("/mnt/data", Some("/mnt"), 10, false);
        assert!(
            !root_is_mount_point(&other),
            "different components are a different mount point"
        );
    }

    // covers: FS-002
    #[test]
    fn difference_is_signed_and_never_clamped() {
        for (used, scanned, difference) in [
            (1000_u64, 400_u64, 600_i128),
            (400, 400, 0),
            (100, 300, -200),
        ] {
            let snapshot = snapshot_with_fs("/", Some("/"), scanned, false);
            let got = unaccounted(&snapshot, &space(used)).unwrap();
            assert_eq!(got.used, used);
            assert_eq!(got.scanned, scanned);
            assert_eq!(got.difference, difference);
        }
    }

    // covers: FS-002, SCAN-031
    #[test]
    fn incomplete_scan_marks_the_value_as_a_lower_bound() {
        let complete = snapshot_with_fs("/", Some("/"), 400, false);
        assert!(!unaccounted(&complete, &space(1000)).unwrap().incomplete);

        let incomplete = snapshot_with_fs("/", Some("/"), 400, true);
        let got = unaccounted(&incomplete, &space(1000)).unwrap();
        assert!(got.incomplete, "a partly unreadable scan is incomplete");
        assert_eq!(got.scanned, 400, "the partial total is still shown");
    }

    // covers: FS-002
    #[test]
    fn every_explanation_kind_is_listed() {
        let expected = [
            Explanation::Snapshots,
            Explanation::UnreadableDirectories,
            Explanation::OtherMounts,
            Explanation::DeletedButOpen,
        ];
        assert_eq!(UNACCOUNTED_EXPLANATIONS, expected);
        let snapshot = snapshot_with_fs("/", Some("/"), 400, false);
        let got = unaccounted(&snapshot, &space(1000)).unwrap();
        assert_eq!(got.explanations(), expected);
    }

    // covers: FS-002
    #[test]
    #[expect(
        clippy::cast_precision_loss,
        reason = "the test mirrors the display-only percentage computation"
    )]
    fn unaccounted_arithmetic_matches_brute_force_on_random_values() {
        let mut rng = Random::new(0x5eed);
        for _ in 0..512 {
            let used = rng.below(1_000_000_000);
            let scanned = rng.below(1_000_000_000);
            let snapshot = snapshot_with_fs("/", Some("/"), scanned, false);
            let got = unaccounted(&snapshot, &space(used)).unwrap();

            let difference = i128::from(used) - i128::from(scanned);
            assert_eq!(got.difference, difference, "used {used}, scanned {scanned}");
            let expected_percentage = if used == 0 {
                0.0
            } else {
                difference as f64 / used as f64 * 100.0
            };
            assert_eq!(
                got.percentage(),
                expected_percentage,
                "used {used}, scanned {scanned}"
            );
        }

        let snapshot = snapshot_with_fs("/", Some("/"), 0, false);
        assert_eq!(
            unaccounted(&snapshot, &space(0)).unwrap().percentage(),
            0.0,
            "zero used space yields zero, never NaN"
        );
    }
}
