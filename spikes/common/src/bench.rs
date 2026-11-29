//! Scripted benchmark and CLI parsing shared by all prototypes.

use crate::layout::{Layout, Lod, Rect};
use crate::state::SpikeState;
use crate::tree::{Kind, NodeId};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Fair-comparison protocol v2 (see `spikes/README.md`): fixed treemap pane,
/// 1000x900 logical px at scale factor 1, whatever the window size.
pub const PROTOCOL_PANE: Rect = Rect::new(0.0, 0.0, 1000.0, 900.0);
/// Fixed window size of the protocol (logical px).
pub const PROTOCOL_WINDOW: (f32, f32) = (1600.0, 1000.0);
/// Fixed width of the tree pane (the window minus the treemap pane).
pub const PROTOCOL_TREE_W: f32 = 600.0;
/// Fixed level of detail of the protocol; nothing adapts it at run time.
pub const PROTOCOL_LOD: Lod = Lod {
    max_depth: 16,
    min_cell_px: 1.0,
    padding_px: 1.0,
    header_px: 9.0,
};
/// Seed of the synthetic tree, so every prototype lays out the same cells.
pub const PROTOCOL_SEED: u64 = 42;
/// Frames dropped from the start of a run (both metrics).
pub const PROTOCOL_WARMUP_FRAMES: usize = 10;
/// Upper bound of directory header labels drawn per frame.
pub const PROTOCOL_MAX_LABELS: usize = 250;
/// Narrowest directory cell that gets a header label (logical px).
pub const PROTOCOL_LABEL_MIN_W: f32 = 48.0;
/// Font size of header labels (logical px).
pub const PROTOCOL_LABEL_FONT_PX: f32 = 8.0;
/// Tree-view row height (logical px). 1M rows x 16 px stays below 2^24.
pub const PROTOCOL_ROW_H: f32 = 16.0;
/// Tree-view header height (logical px).
pub const PROTOCOL_TREE_HEADER_H: f32 = 20.0;

/// Creates the state every prototype benchmarks: the seeded tree of
/// `node_count` nodes with [`PROTOCOL_LOD`].
pub fn protocol_state(node_count: usize) -> SpikeState {
    let mut s = SpikeState::new(node_count, PROTOCOL_SEED);
    s.lod = PROTOCOL_LOD;
    s
}

/// Indices into `layout.cells` of the directory cells that get a header
/// label: directories with a header strip at least [`PROTOCOL_LABEL_MIN_W`]
/// wide, in layout order, at most [`PROTOCOL_MAX_LABELS`].
pub fn protocol_labels(layout: &Layout) -> Vec<usize> {
    layout
        .cells
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.is_dir && c.node.is_some() && c.header_h > 0.0 && c.rect.w >= PROTOCOL_LABEL_MIN_W
        })
        .map(|(i, _)| i)
        .take(PROTOCOL_MAX_LABELS)
        .collect()
}

/// Number of characters of a label that fit into a cell `w` px wide at
/// [`PROTOCOL_LABEL_FONT_PX`] (about 4.6 px per character, 4 px margin).
pub fn protocol_label_chars(w: f32) -> usize {
    ((w - 4.0).max(0.0) / 4.6) as usize
}

/// Label text of the directory `node`, truncated to fit `w` px.
pub fn protocol_label_text(state: &SpikeState, node: NodeId, w: f32) -> String {
    state
        .tree
        .name(node)
        .chars()
        .take(protocol_label_chars(w))
        .collect()
}

/// What the frontend must do for the current frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Step {
    /// Row index the tree view should scroll to (top visible row).
    pub scroll_to_row: usize,
    /// True on the last frame: render it, record it, then finish.
    pub done: bool,
}

/// Deterministic per-frame driver.
///
/// Per frame it sweeps the hover point across the treemap, zooms in on the
/// largest child directory every 120 frames and out again 60 frames later,
/// calls `expand_all` once at `frames / 2` and returns a scroll target that
/// sweeps the tree view up and down.
#[derive(Clone, Debug)]
pub struct Script {
    frames: usize,
    frame: usize,
}

impl Script {
    /// Creates a script running for `frames` frames (at least 1).
    pub fn new(frames: usize) -> Self {
        Self {
            frames: frames.max(1),
            frame: 0,
        }
    }

    /// Index of the frame the next `step` call belongs to.
    pub fn frame(&self) -> usize {
        self.frame
    }

    /// Advances the script by one frame. Call once per frame before rendering.
    ///
    /// Ensures the layout for `map_bounds` exists (it is cached, so the
    /// frontend's own `layout` call is free), then applies hover, zoom and
    /// expand actions to `state`.
    pub fn step(&mut self, state: &mut SpikeState, map_bounds: Rect) -> Step {
        let f = self.frame;
        self.frame += 1;

        if f > 0 && f.is_multiple_of(120) {
            if let Some(child) = largest_child_dir(state) {
                state.select(child);
                state.zoom_in();
            }
        } else if f % 120 == 60 && state.map_root != NodeId::ROOT {
            state.zoom_out();
        }
        if f == self.frames / 2 {
            state.rows.expand_all(&state.tree);
        }

        state.layout(map_bounds);
        // Lissajous-like deterministic sweep covering the whole pane.
        let t = f as f32;
        let fx = 0.5 + 0.5 * (t * 0.071).sin();
        let fy = 0.5 + 0.5 * (t * 0.113 + 1.0).sin();
        state.hover_at(
            map_bounds.x + fx * map_bounds.w,
            map_bounds.y + fy * map_bounds.h,
        );

        // Triangle wave over the whole row list, one up-down cycle per run.
        let n = state.rows.len().max(1);
        let phase = (f as f64 / self.frames as f64 * 2.0).min(2.0);
        let tri = if phase <= 1.0 { phase } else { 2.0 - phase };
        let scroll_to_row = ((tri * (n - 1) as f64) as usize).min(n - 1);

        Step {
            scroll_to_row,
            done: f + 1 >= self.frames,
        }
    }
}

fn largest_child_dir(state: &SpikeState) -> Option<NodeId> {
    let t = &state.tree;
    t.children(state.map_root)
        .find(|&c| t.kind(c) == Kind::Dir && t.has_children(c))
}

/// Collected per-frame durations.
#[derive(Clone, Debug, Default)]
pub struct FrameStats {
    frame_ms: Vec<f64>,
    /// Cell count of the last layout (set by [`FrameStats::observe`]).
    pub cell_count: usize,
    /// Visible tree rows at the end of the run.
    pub row_count: usize,
}

impl FrameStats {
    /// Creates an empty collector.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the duration of one frame.
    pub fn record(&mut self, d: Duration) {
        self.frame_ms.push(d.as_secs_f64() * 1e3);
    }

    /// Captures cell and row counts from the state (call once per frame or at the end).
    pub fn observe(&mut self, state: &SpikeState) {
        self.cell_count = state.cached_layout().map_or(0, |l| l.cells.len());
        self.row_count = state.rows.len();
    }

    /// Number of recorded frames.
    pub fn frames(&self) -> usize {
        self.frame_ms.len()
    }

    /// Nearest-rank percentile (`p` in 0..=100) of the recorded frame times in ms.
    pub fn percentile(&self, p: f64) -> f64 {
        if self.frame_ms.is_empty() {
            return 0.0;
        }
        let mut v = self.frame_ms.clone();
        v.sort_by(f64::total_cmp);
        let rank = ((p / 100.0) * v.len() as f64).ceil() as usize;
        v[rank.clamp(1, v.len()) - 1]
    }

    /// Mean frame time in ms.
    pub fn mean(&self) -> f64 {
        if self.frame_ms.is_empty() {
            0.0
        } else {
            self.frame_ms.iter().sum::<f64>() / self.frame_ms.len() as f64
        }
    }

    /// Statistics as a one-line JSON object (mean, p50, p95, p99, max in ms).
    pub fn summary_json(&self) -> String {
        let max = self.frame_ms.iter().copied().fold(0.0, f64::max);
        format!(
            "{{\"mean\": {:.3}, \"p50\": {:.3}, \"p95\": {:.3}, \"p99\": {:.3}, \"max\": {:.3}}}",
            self.mean(),
            self.percentile(50.0),
            self.percentile(95.0),
            self.percentile(99.0),
            max,
        )
    }

    /// Serialises the statistics as a JSON object.
    pub fn to_json(&self, framework: &str) -> String {
        let max = self.frame_ms.iter().copied().fold(0.0, f64::max);
        format!(
            "{{\n  \"framework\": \"{}\",\n  \"os\": \"{}\",\n  \"arch\": \"{}\",\n  \"frames\": {},\n  \"mean_ms\": {:.3},\n  \"p50_ms\": {:.3},\n  \"p95_ms\": {:.3},\n  \"p99_ms\": {:.3},\n  \"max_ms\": {:.3},\n  \"cell_count\": {},\n  \"row_count\": {}\n}}\n",
            escape_json(framework),
            std::env::consts::OS,
            std::env::consts::ARCH,
            self.frames(),
            self.mean(),
            self.percentile(50.0),
            self.percentile(95.0),
            self.percentile(99.0),
            max,
            self.cell_count,
            self.row_count,
        )
    }
}

/// Per-frame timing of protocol v2: `work_ms` and `interval_ms` for the same
/// frames, both collected in a [`FrameStats`], first
/// [`PROTOCOL_WARMUP_FRAMES`] frames dropped.
///
/// Call [`FrameTimer::begin`] at the start of the frame callback (before
/// [`Script::step`]) and [`FrameTimer::end`] at the point where the frame is
/// handed to the renderer. `interval_ms` of frame `n` is the wall time between
/// the starts of frames `n - 1` and `n`; `work_ms` is `end - begin` of the
/// same frame. The recorded frame indices therefore match.
#[derive(Clone, Debug, Default)]
pub struct FrameTimer {
    work: FrameStats,
    interval: FrameStats,
    begun: usize,
    open: Option<(usize, Instant)>,
    prev_start: Option<Instant>,
}

impl FrameTimer {
    /// Creates an empty timer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks the start of a frame now. Returns the instant.
    pub fn begin(&mut self) -> Instant {
        let now = Instant::now();
        self.begin_at(now);
        now
    }

    /// Marks the start of a frame at `now`.
    pub fn begin_at(&mut self, now: Instant) {
        let index = self.begun;
        self.begun += 1;
        if index >= PROTOCOL_WARMUP_FRAMES
            && let Some(prev) = self.prev_start
        {
            self.interval.record(now.saturating_duration_since(prev));
        }
        self.prev_start = Some(now);
        self.open = Some((index, now));
    }

    /// Marks the hand-over to the renderer of the open frame now.
    pub fn end(&mut self) {
        self.end_at(Instant::now());
    }

    /// Marks the hand-over to the renderer of the open frame at `t` and
    /// closes the frame. Ignored if no frame is open.
    pub fn end_at(&mut self, t: Instant) {
        if let Some((index, start)) = self.open.take()
            && index >= PROTOCOL_WARMUP_FRAMES
        {
            self.work.record(t.saturating_duration_since(start));
        }
    }

    /// True while a frame has begun and not ended.
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Frames begun so far, including the dropped warm-up frames.
    pub fn begun(&self) -> usize {
        self.begun
    }

    /// Recorded `work_ms` samples.
    pub fn work(&self) -> &FrameStats {
        &self.work
    }

    /// Recorded `interval_ms` samples.
    pub fn interval(&self) -> &FrameStats {
        &self.interval
    }

    /// Captures cell and row counts from the state.
    pub fn observe(&mut self, state: &SpikeState) {
        self.work.observe(state);
        self.interval.observe(state);
    }

    /// One JSON object with both metrics. Call [`FrameTimer::observe`] first.
    pub fn to_json(&self, framework: &str) -> String {
        format!(
            "{{\n  \"framework\": \"{}\",\n  \"protocol\": \"v2\",\n  \"os\": \"{}\",\n  \"arch\": \"{}\",\n  \"frames_run\": {},\n  \"warmup_dropped\": {},\n  \"frames_recorded\": {},\n  \"pane\": [{}, {}],\n  \"cell_count\": {},\n  \"row_count\": {},\n  \"work_ms\": {},\n  \"interval_ms\": {}\n}}\n",
            escape_json(framework),
            std::env::consts::OS,
            std::env::consts::ARCH,
            self.begun,
            PROTOCOL_WARMUP_FRAMES.min(self.begun),
            self.work.frames(),
            PROTOCOL_PANE.w,
            PROTOCOL_PANE.h,
            self.work.cell_count,
            self.work.row_count,
            self.work.summary_json(),
            self.interval.summary_json(),
        )
    }
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Command-line options shared by the prototypes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BenchArgs {
    /// Run the scripted benchmark (`--bench`).
    pub bench: bool,
    /// Number of frames (`--frames N`, default 600).
    pub frames: usize,
    /// Output file for the JSON (`--out FILE`); stdout when `None`.
    pub out: Option<PathBuf>,
    /// Tree size (`--nodes N`, default 1 000 000).
    pub nodes: usize,
}

impl Default for BenchArgs {
    fn default() -> Self {
        Self {
            bench: false,
            frames: 600,
            out: None,
            nodes: 1_000_000,
        }
    }
}

/// Parses `--bench`, `--frames N`, `--out FILE`, `--nodes N` (also `--opt=value`).
///
/// Pass the arguments without the program name, e.g. `std::env::args().skip(1)`.
/// Unknown arguments and unparsable numbers are ignored.
pub fn parse_args(args: impl Iterator<Item = String>) -> BenchArgs {
    let mut out = BenchArgs::default();
    let mut args = args;
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) => (n.to_owned(), Some(v.to_owned())),
            None => (arg, None),
        };
        match name.as_str() {
            "--bench" => out.bench = true,
            "--frames" | "--out" | "--nodes" => {
                let Some(value) = inline.or_else(|| args.next()) else {
                    break;
                };
                match name.as_str() {
                    "--frames" => out.frames = value.parse().unwrap_or(out.frames),
                    "--nodes" => out.nodes = value.parse().unwrap_or(out.nodes),
                    _ => out.out = Some(PathBuf::from(value)),
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> impl Iterator<Item = String> {
        s.split_whitespace()
            .map(String::from)
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn parses_args() {
        let d = parse_args(args(""));
        assert_eq!(d, BenchArgs::default());
        let a = parse_args(args(
            "--bench --frames 50 --out /tmp/x.json --nodes=1000 --junk",
        ));
        assert!(a.bench);
        assert_eq!(a.frames, 50);
        assert_eq!(a.nodes, 1000);
        assert_eq!(a.out, Some(PathBuf::from("/tmp/x.json")));
        assert_eq!(parse_args(args("--frames abc")).frames, 600);
    }

    #[test]
    fn stats_and_json() {
        let mut s = FrameStats::new();
        for ms in 1..=100u64 {
            s.record(Duration::from_millis(ms));
        }
        assert_eq!(s.frames(), 100);
        assert!((s.percentile(50.0) - 50.0).abs() < 1e-6);
        assert!((s.percentile(99.0) - 99.0).abs() < 1e-6);
        assert!((s.mean() - 50.5).abs() < 1e-6);
        let j = s.to_json("we\"ird");
        for key in [
            "framework",
            "os",
            "arch",
            "frames",
            "mean_ms",
            "p50_ms",
            "p95_ms",
            "p99_ms",
            "max_ms",
            "cell_count",
            "row_count",
        ] {
            assert!(j.contains(&format!("\"{key}\"")), "missing {key}");
        }
        assert!(j.contains("we\\\"ird"));
        assert!(j.contains("\"max_ms\": 100.000"));
        assert_eq!(FrameStats::new().percentile(50.0), 0.0);
    }

    #[test]
    fn protocol_constants_and_labels() {
        assert_eq!((PROTOCOL_PANE.w, PROTOCOL_PANE.h), (1000.0, 900.0));
        assert_eq!(PROTOCOL_LOD.max_depth, 16);
        assert_eq!(PROTOCOL_LOD.min_cell_px, 1.0);
        assert_eq!(PROTOCOL_LOD.padding_px, 1.0);
        assert_eq!(PROTOCOL_LOD.header_px, 9.0);
        let mut s = protocol_state(60_000);
        assert_eq!(s.lod, PROTOCOL_LOD);
        let l = s.layout(PROTOCOL_PANE).clone();
        let labels = protocol_labels(&l);
        assert!(labels.len() <= PROTOCOL_MAX_LABELS);
        assert!(!labels.is_empty());
        assert!(labels.windows(2).all(|w| w[0] < w[1]));
        for &i in &labels {
            let c = &l.cells[i];
            assert!(c.is_dir && c.rect.w >= PROTOCOL_LABEL_MIN_W && c.header_h > 0.0);
            let text = protocol_label_text(&s, c.node.unwrap(), c.rect.w);
            assert!(text.chars().count() <= protocol_label_chars(c.rect.w));
        }
        assert_eq!(protocol_label_chars(2.0), 0);
        assert_eq!(protocol_label_chars(50.0), 10);
    }

    #[test]
    fn frame_timer_drops_warmup_and_pairs_metrics() {
        let t0 = Instant::now();
        let mut t = FrameTimer::new();
        let total = PROTOCOL_WARMUP_FRAMES + 20;
        for i in 0..total {
            // Frame i starts at i * 10 ms and hands over 3 ms later.
            let start = t0 + Duration::from_millis(10 * i as u64);
            t.begin_at(start);
            assert!(t.is_open());
            t.end_at(start + Duration::from_millis(3));
            assert!(!t.is_open());
        }
        assert_eq!(t.begun(), total);
        assert_eq!(t.work().frames(), 20);
        assert_eq!(t.interval().frames(), 20);
        assert!((t.work().percentile(50.0) - 3.0).abs() < 1e-6);
        assert!((t.interval().percentile(50.0) - 10.0).abs() < 1e-6);
        // end without begin is ignored
        t.end_at(t0);
        assert_eq!(t.work().frames(), 20);
        let mut s = protocol_state(2_000);
        s.layout(PROTOCOL_PANE);
        t.observe(&s);
        let j = t.to_json("test");
        for key in [
            "\"protocol\": \"v2\"",
            "\"warmup_dropped\": 10",
            "\"frames_recorded\": 20",
            "\"pane\": [1000, 900]",
            "\"work_ms\": {\"mean\"",
            "\"interval_ms\": {\"mean\"",
            "\"cell_count\"",
            "\"row_count\"",
        ] {
            assert!(j.contains(key), "missing {key} in {j}");
        }
    }

    #[test]
    fn script_runs_deterministically() {
        let run = || {
            let mut state = SpikeState::new(30_000, 3);
            let mut script = Script::new(400);
            let b = Rect::new(0.0, 0.0, 800.0, 600.0);
            let mut log = Vec::new();
            let mut zoomed = false;
            let mut expanded_at = None;
            loop {
                let before = state.rows.len();
                let step = script.step(&mut state, b);
                zoomed |= state.map_root != NodeId::ROOT;
                if state.rows.len() == state.tree.len() && before != state.rows.len() {
                    expanded_at = Some(script.frame() - 1);
                }
                assert!(step.scroll_to_row < state.rows.len());
                log.push((step.scroll_to_row, state.hovered, state.map_root));
                if step.done {
                    break;
                }
            }
            assert!(zoomed);
            assert_eq!(expanded_at, Some(200));
            assert_eq!(log.len(), 400);
            log
        };
        assert_eq!(run(), run());
    }
}
