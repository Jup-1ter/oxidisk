//! Benchmark mode: a synthetic snapshot and the frame-interval timer.
//!
//! The protocol follows the former GUI spike (ADR-0008; its final state is in
//! git at `ac59fd9`): a fixed warm-up, deterministic hover and zoom actions,
//! and nearest-rank percentiles of the interval between frame starts. The tree
//! generator is re-implemented here rather than shared with the spike (T4.7). Measurements are labelled software rendering when run
//! under Xvfb; they say nothing about real hardware.

use std::ffi::OsStr;
use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use disk_app::{Platform, ScanBackend};
use disk_core::ports::{Capabilities, FileId};
use disk_core::snapshot::{NodeId, NodeKind, NodeSpec, SideTable, Snapshot, SnapshotBuilder};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome};

/// Frames dropped before timing, as in the spike protocol.
pub const WARMUP_FRAMES: usize = 10;

/// Branching factor of the synthetic directory skeleton.
const BRANCHING: usize = 4;

/// Name suffixes that exercise the type colour scheme.
const EXTENSIONS: [&str; 10] = [
    "rs", "png", "mp4", "mp3", "pdf", "zip", "bin", "so", "txt", "log",
];

/// Options of `--bench`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchOptions {
    /// Number of timed frames.
    pub frames: usize,
    /// Number of nodes in the synthetic snapshot.
    pub nodes: usize,
    /// Where to write the JSON report; standard output when `None`.
    pub out: Option<PathBuf>,
}

impl Default for BenchOptions {
    fn default() -> Self {
        Self {
            frames: 600,
            nodes: 1_000_000,
            out: None,
        }
    }
}

impl BenchOptions {
    /// Parses benchmark arguments without the program name.
    ///
    /// Returns `Ok(None)` when `--bench` is absent; unknown arguments are an
    /// error so a mistyped option cannot silently run the wrong scenario.
    ///
    /// # Errors
    /// Fails on an unknown option or an unparsable number.
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Option<Self>, String> {
        let mut options = Self::default();
        let mut bench = false;
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
                None => (arg, None),
            };
            match name.as_str() {
                "--bench" => bench = true,
                "--frames" => {
                    options.frames = value(&mut args, inline, "--frames")?
                        .parse()
                        .map_err(|_| "--frames needs a non-negative integer".to_owned())?;
                }
                "--nodes" => {
                    options.nodes = value(&mut args, inline, "--nodes")?
                        .parse()
                        .map_err(|_| "--nodes needs a positive integer".to_owned())?;
                }
                "--out" => options.out = Some(PathBuf::from(value(&mut args, inline, "--out")?)),
                _ => return Err(format!("unknown argument: {name}")),
            }
        }
        if !bench {
            return Ok(None);
        }
        if options.frames == 0 || options.nodes == 0 {
            return Err("--frames and --nodes must be at least 1".to_owned());
        }
        Ok(Some(options))
    }
}

fn value(
    args: &mut impl Iterator<Item = String>,
    inline: Option<String>,
    name: &str,
) -> Result<String, String> {
    inline
        .or_else(|| args.next())
        .ok_or_else(|| format!("{name} needs a value"))
}

/// Platform whose scanner returns a synthetic snapshot (bench mode only).
#[derive(Debug, Clone, Copy)]
pub struct SyntheticBackend {
    nodes: usize,
}

impl SyntheticBackend {
    /// Creates a backend producing a `nodes`-node snapshot.
    #[must_use]
    pub const fn new(nodes: usize) -> Self {
        Self { nodes }
    }
}

impl ScanBackend for SyntheticBackend {
    fn scan(
        &self,
        _config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome {
        on_event(ScanEvent::Started);
        if cancel.is_cancelled() {
            return ScanOutcome::Cancelled;
        }
        match synthetic_snapshot(self.nodes) {
            Ok(snapshot) => ScanOutcome::Completed(snapshot),
            Err(error) => {
                // A synthetic tree must be valid; report it as an unusable root.
                tracing::error!(%error, "cannot build the benchmark snapshot");
                ScanOutcome::Failed(disk_core::ports::EntryError {
                    kind: disk_core::ports::EntryErrorKind::Io,
                    os_code: None,
                })
            }
        }
    }
}

/// Builds the synthetic snapshot of the benchmark.
///
/// The tree is a complete four-way directory skeleton with files attached to
/// every directory; names, sizes and mtimes are deterministic, so runs are
/// comparable. Nodes are emitted in preorder, and aggregates are accumulated
/// bottom-up exactly like a scan result.
///
/// # Errors
/// Propagates validation errors from [`SnapshotBuilder::build`].
pub fn synthetic_snapshot(
    node_count: usize,
) -> Result<Snapshot, disk_core::snapshot::SnapshotError> {
    let node_count = node_count.max(1);
    // Grow the skeleton while at least half of the budget remains for files.
    let mut depth = 0_u32;
    let mut level = 1_usize;
    let mut dirs = 1_usize;
    while dirs + level.saturating_mul(BRANCHING) <= node_count / 2 {
        level *= BRANCHING;
        dirs += level;
        depth += 1;
    }

    // Directory skeleton in preorder: parent index of every directory.
    let mut parents = Vec::with_capacity(dirs);
    flatten_skeleton(0, depth, None, &mut parents);
    let files_total = node_count.saturating_sub(parents.len());
    let per_dir = files_total / parents.len();
    let extra = files_total % parents.len();

    let mut nodes: Vec<GenNode> = Vec::with_capacity(node_count);
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); parents.len()];
    for (index, parent) in parents.iter().enumerate().skip(1) {
        if let Some(parent) = parent {
            children[*parent].push(index);
        }
    }
    let mut file_counter = 0_usize;
    emit_dirs(
        0,
        None,
        &children,
        per_dir,
        extra,
        &mut file_counter,
        &mut nodes,
    );

    finish_aggregates(&mut nodes);

    let mut builder = SnapshotBuilder::new(
        PathBuf::from("/bench"),
        UNIX_EPOCH + Duration::from_secs(1_700_000_000),
        Capabilities::default(),
    );
    builder.reserve(nodes.len(), nodes.len() * 12);
    let mut ids: Vec<NodeId> = Vec::with_capacity(nodes.len());
    let mut dir_ids: Vec<NodeId> = Vec::new();
    for node in &nodes {
        let parent = node.parent.map(|parent| ids[parent]);
        let name = OsStr::new(&node.name);
        let spec = NodeSpec {
            parent,
            subtree_len: u32::try_from(node.descendants).unwrap_or(u32::MAX),
            kind: node.kind,
            alloc_total: node.alloc,
            apparent_total: node.apparent,
            files: u32::try_from(node.files).unwrap_or(u32::MAX),
            dirs: u32::try_from(node.dirs).unwrap_or(u32::MAX),
            inodes: u32::try_from(node.inodes).unwrap_or(u32::MAX),
            mtime: Some(node.mtime),
            ..NodeSpec::default()
        };
        let id = builder.push_node(name, spec)?;
        if node.kind == NodeKind::Dir {
            dir_ids.push(id);
        }
        ids.push(id);
    }
    let rows = dir_ids
        .into_iter()
        .map(|id| (id, FileId::new(1, id.index() as u64)))
        .collect();
    builder.set_file_ids(SideTable::from_rows(rows));
    builder.build()
}

struct GenNode {
    parent: Option<usize>,
    kind: NodeKind,
    name: String,
    descendants: usize,
    alloc: u64,
    apparent: u64,
    files: usize,
    dirs: usize,
    inodes: usize,
    mtime: SystemTime,
}

fn flatten_skeleton(
    level: u32,
    max_depth: u32,
    parent: Option<usize>,
    out: &mut Vec<Option<usize>>,
) -> usize {
    let index = out.len();
    out.push(parent);
    if level < max_depth {
        for _ in 0..BRANCHING {
            flatten_skeleton(level + 1, max_depth, Some(index), out);
        }
    }
    index
}

fn emit_dirs(
    index: usize,
    parent: Option<usize>,
    children: &[Vec<usize>],
    files_per_dir: usize,
    extra_files: usize,
    file_counter: &mut usize,
    out: &mut Vec<GenNode>,
) {
    let id = out.len();
    out.push(GenNode {
        parent,
        kind: NodeKind::Dir,
        name: format!("d{index}"),
        descendants: 1,
        alloc: 0,
        apparent: 0,
        files: 0,
        dirs: 1,
        inodes: 0,
        mtime: mtime(index),
    });
    for child in &children[index] {
        emit_dirs(
            *child,
            Some(id),
            children,
            files_per_dir,
            extra_files,
            file_counter,
            out,
        );
    }
    let files = files_per_dir + usize::from(index < extra_files);
    for _ in 0..files {
        let file = *file_counter;
        *file_counter += 1;
        let extension = EXTENSIONS[file % EXTENSIONS.len()];
        let size = 4096 + (file as u64 * 7919) % 1_048_576;
        out.push(GenNode {
            parent: Some(id),
            kind: NodeKind::File,
            name: format!("f{file}.{extension}"),
            descendants: 1,
            alloc: size,
            apparent: size + 4096,
            files: 1,
            dirs: 0,
            inodes: 1,
            mtime: mtime(file),
        });
    }
}

fn mtime(index: usize) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_600_000_000 + (index as u64 * 7_919) % 34_560_000)
}

/// Fills in subtree length and aggregates, children before parents.
fn finish_aggregates(nodes: &mut [GenNode]) {
    for index in (1..nodes.len()).rev() {
        let Some(parent) = nodes[index].parent else {
            continue;
        };
        let (descendants, alloc, apparent, files, dirs, inodes) = {
            let node = &nodes[index];
            (
                node.descendants,
                node.alloc,
                node.apparent,
                node.files,
                node.dirs,
                node.inodes,
            )
        };
        let parent = &mut nodes[parent];
        parent.descendants += descendants;
        parent.alloc += alloc;
        parent.apparent += apparent;
        parent.files += files;
        parent.dirs += dirs;
        parent.inodes += inodes;
    }
}

/// Nearest-rank frame-time statistics in milliseconds.
#[derive(Debug, Clone, Default)]
pub struct FrameStats {
    samples: Vec<f64>,
}

impl FrameStats {
    /// Records one interval.
    pub fn record(&mut self, interval: Duration) {
        self.samples.push(interval.as_secs_f64() * 1e3);
    }

    /// Number of recorded frames.
    #[must_use]
    pub const fn frames(&self) -> usize {
        self.samples.len()
    }

    /// Nearest-rank percentile (`p` in `0..=100`); zero without samples.
    #[must_use]
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "nearest-rank index over at most a few thousand samples"
    )]
    pub fn percentile(&self, p: f64) -> f64 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let mut sorted = self.samples.clone();
        sorted.sort_by(f64::total_cmp);
        let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
        sorted[rank.clamp(1, sorted.len()) - 1]
    }

    /// Arithmetic mean.
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "a frame sample count is far below the f64 mantissa"
    )]
    pub fn mean(&self) -> f64 {
        if self.samples.is_empty() {
            0.0
        } else {
            self.samples.iter().sum::<f64>() / self.samples.len() as f64
        }
    }

    /// Largest sample.
    #[must_use]
    pub fn max(&self) -> f64 {
        self.samples.iter().copied().fold(0.0, f64::max)
    }

    /// Statistics as a JSON object.
    #[must_use]
    pub fn summary_json(&self) -> String {
        format!(
            "{{\"mean\": {:.3}, \"p50\": {:.3}, \"p95\": {:.3}, \"p99\": {:.3}, \"max\": {:.3}}}",
            self.mean(),
            self.percentile(50.0),
            self.percentile(95.0),
            self.percentile(99.0),
            self.max(),
        )
    }
}

/// One benchmark run: warm-up, scripted frames, report.
#[derive(Debug)]
pub struct BenchRun {
    options: BenchOptions,
    began: usize,
    previous: Option<Instant>,
    stats: FrameStats,
    rows: usize,
    cells: usize,
    finished: bool,
}

impl BenchRun {
    /// Creates a run for `options`.
    #[must_use]
    pub const fn new(options: BenchOptions) -> Self {
        Self {
            options,
            began: 0,
            previous: None,
            stats: FrameStats {
                samples: Vec::new(),
            },
            rows: 0,
            cells: 0,
            finished: false,
        }
    }

    /// Marks a frame started at `now`.
    ///
    /// Returns the script index of the frame to render, or `None` before the
    /// snapshot is ready and once the run is over. The first
    /// [`WARMUP_FRAMES`] frames are rendered but their intervals are dropped.
    pub fn begin_frame(&mut self, now: Instant, ready: bool) -> Option<usize> {
        if !ready || self.finished {
            return None;
        }
        let index = self.began;
        self.began += 1;
        if index >= WARMUP_FRAMES && index - WARMUP_FRAMES >= self.options.frames {
            self.finished = true;
            return None;
        }
        let previous = self.previous.replace(now);
        if index >= WARMUP_FRAMES
            && let Some(previous) = previous
        {
            self.stats.record(now.saturating_duration_since(previous));
        }
        Some(index)
    }

    /// True once `begin_frame` has ended the run.
    #[must_use]
    pub const fn is_finished(&self) -> bool {
        self.finished
    }

    /// Number of timed frames the run was configured for.
    #[must_use]
    pub const fn frames(&self) -> usize {
        self.options.frames
    }

    /// Stores the cell and row counts of the end of the run.
    pub const fn observe(&mut self, cells: usize, rows: usize) {
        self.cells = cells;
        self.rows = rows;
    }

    /// Writes the JSON report to the configured destination.
    ///
    /// # Errors
    /// Fails when the output file cannot be created or written.
    pub fn write_report(&self, window: [f32; 2]) -> std::io::Result<()> {
        let report = format!(
            "{{\n  \"app\": \"disk-analyzer\",\n  \"protocol\": \"v2\",\n  \"renderer\": \"wgpu (software under Xvfb)\",\n  \"os\": \"{}\",\n  \"arch\": \"{}\",\n  \"window\": [{}, {}],\n  \"node_count\": {},\n  \"cell_count\": {},\n  \"row_count\": {},\n  \"frames_recorded\": {},\n  \"warmup_dropped\": {},\n  \"interval_ms\": {}\n}}\n",
            std::env::consts::OS,
            std::env::consts::ARCH,
            window[0],
            window[1],
            self.options.nodes,
            self.cells,
            self.rows,
            self.stats.frames(),
            WARMUP_FRAMES,
            self.stats.summary_json(),
        );
        if let Some(path) = &self.options.out {
            std::fs::write(path, report)
        } else {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(report.as_bytes())?;
            stdout.flush()
        }
    }
}

/// Platform for `--bench`: the synthetic scanner and no host services.
#[must_use]
pub fn platform(nodes: usize) -> Platform {
    Platform::new(Box::new(SyntheticBackend::new(nodes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: CLEAN-043
    #[test]
    fn the_bench_platform_has_no_managed_regions() {
        assert_eq!(platform(10).managed_regions.regions(), []);
    }

    // covers: PERF-002
    #[test]
    fn percentile_is_nearest_rank() {
        let mut stats = FrameStats::default();
        for millis in 1..=100 {
            stats.record(Duration::from_millis(millis));
        }
        assert_eq!(stats.frames(), 100);
        assert!((stats.percentile(50.0) - 50.0).abs() < 1e-9);
        assert!((stats.percentile(95.0) - 95.0).abs() < 1e-9);
        assert!((stats.max() - 100.0).abs() < 1e-9);
        assert!((stats.mean() - 50.5).abs() < 1e-9);
    }

    // covers: TREE-003, PERF-002
    #[test]
    fn synthetic_tree_is_a_valid_snapshot() {
        let snapshot = synthetic_snapshot(10_000).expect("synthetic snapshot");
        let root = snapshot.node(snapshot.root()).expect("root");
        assert_eq!(root.subtree_len() as usize, snapshot.nodes().count());
        assert!(snapshot.nodes().count() <= 10_000);
        assert!(root.dirs() >= 1);
        for (id, node) in snapshot.nodes() {
            if let Some(parent) = node.parent() {
                let parent = snapshot.node(parent).expect("parent");
                assert!(node.alloc_total() <= parent.alloc_total());
                assert!(node.apparent_total() <= parent.apparent_total());
            }
            if node.kind() == NodeKind::Dir {
                assert!(snapshot.node_path(id).is_some());
            }
        }
    }

    // covers: PERF-002
    #[test]
    fn args_require_bench_and_validate_numbers() {
        assert_eq!(BenchOptions::parse(Vec::new()), Ok(None));
        let parsed = BenchOptions::parse([
            "--bench".to_owned(),
            "--frames=20".to_owned(),
            "--nodes".to_owned(),
            "500".to_owned(),
        ])
        .expect("valid arguments")
        .expect("bench mode");
        assert_eq!(parsed.frames, 20);
        assert_eq!(parsed.nodes, 500);
        assert!(BenchOptions::parse(["--frames".to_owned()]).is_err());
        assert!(BenchOptions::parse(["--bench".to_owned(), "--nodes=0".to_owned()]).is_err());
    }
}
