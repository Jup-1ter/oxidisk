//! Slint GUI framework spike. All state lives in `common::SpikeState`; this
//! file only renders it and forwards input.

mod raster;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use common::{
    BenchArgs, Direction, FrameStats, Layout, NodeId, Rect, Script, SortKey, SpikeState,
    format_size, parse_args,
};
use slint::platform::Key;
use slint::{
    ComponentHandle, Model, ModelNotify, ModelRc, ModelTracker, RenderingState, SharedString,
    Timer, TimerMode, VecModel, Weak,
};

slint::include_modules!();

const MAX_LABELS: usize = 250;

/// Virtual tree-view model: rows are produced on demand from `RowModel`, so
/// 1M rows cost nothing until Slint asks for a visible one.
struct TreeRows {
    state: Rc<RefCell<SpikeState>>,
    notify: ModelNotify,
}

impl Model for TreeRows {
    type Data = RowData;

    fn row_count(&self) -> usize {
        self.state.borrow().rows.len()
    }

    fn row_data(&self, i: usize) -> Option<RowData> {
        let s = self.state.borrow();
        let row = *s.rows.rows().get(i)?;
        let t = &s.tree;
        Some(RowData {
            name: t.name(row.id).into(),
            size: format_size(t.size(row.id)).into(),
            files: t.files(row.id).to_string().into(),
            depth: i32::from(row.depth),
            expanded: row.expanded,
            has_children: row.has_children,
            selected: s.selected == Some(row.id),
        })
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}

#[derive(Default)]
struct View {
    rendered_runs: u64,
    pointer: Option<(f32, f32)>,
    crumb_root: Option<NodeId>,
    prev_rows_len: usize,
    prev_sort: Option<SortKey>,
    prev_selected: Option<NodeId>,
    sel_key: Option<(Option<NodeId>, u64)>,
    sel_rect: Option<[f32; 4]>,
    raster_ms: f64,
}

struct App {
    ui: Weak<MainWindow>,
    state: Rc<RefCell<SpikeState>>,
    rows: Rc<TreeRows>,
    crumbs: Rc<VecModel<Crumb>>,
    labels: Rc<VecModel<MapLabel>>,
    rect_cells: Rc<VecModel<RectCell>>,
    use_rects: bool,
    view: RefCell<View>,
}

/// Owned results computed under the state borrow and applied to the UI after
/// it is released (UI calls can re-enter the model).
#[derive(Default)]
struct Pending {
    map: Option<(slint::Image, Vec<MapLabel>, Vec<RectCell>)>,
    crumbs: Option<Vec<Crumb>>,
    rows_reset: bool,
    rows_changed: Vec<usize>,
    hover_box: Option<Highlight>,
    sel_box: Option<Highlight>,
    hover_text: String,
    tooltip: String,
    tip: (f32, f32),
    sort_by_name: bool,
}

fn hidden() -> Highlight {
    Highlight {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
        visible: false,
    }
}

fn boxed(r: [f32; 4]) -> Highlight {
    Highlight {
        x: r[0],
        y: r[1],
        w: r[2],
        h: r[3],
        visible: true,
    }
}

fn build_labels(state: &SpikeState, layout: &Layout) -> Vec<MapLabel> {
    layout
        .cells
        .iter()
        .filter(|c| c.is_dir && c.header_h >= 8.0 && c.rect.w >= 50.0 && c.depth <= 3)
        .filter_map(|c| {
            let node = c.node?;
            Some(MapLabel {
                x: c.rect.x + 2.0,
                y: c.rect.y,
                w: c.rect.w - 4.0,
                text: state.tree.name(node).into(),
            })
        })
        .take(MAX_LABELS)
        .collect()
}

fn build_rect_cells(state: &SpikeState, layout: &Layout) -> Vec<RectCell> {
    layout
        .cells
        .iter()
        .map(|c| {
            let [r, g, b, a] = common::cell_color(&state.tree, c, false, false);
            RectCell {
                x: c.rect.x,
                y: c.rect.y,
                w: c.rect.w,
                h: c.rect.h,
                c: slint::Color::from_argb_u8(a, r, g, b),
            }
        })
        .collect()
}

impl App {
    /// Pushes everything that changed in `SpikeState` to the UI.
    fn sync(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (mw, mh) = (ui.get_map_width(), ui.get_map_height());
        let scale = ui.window().scale_factor();
        let mut v = self.view.borrow_mut();
        let mut p = Pending::default();
        {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            if mw >= 8.0 && mh >= 8.0 {
                st.layout(Rect::new(0.0, 0.0, mw, mh));
            }

            // Treemap image (only when the layout was recomputed).
            if st.layout_runs != v.rendered_runs
                && let Some(layout) = st.cached_layout()
            {
                let t = Instant::now();
                let w = (mw.round() * scale).round().max(1.0) as u32;
                let h = (mh.round() * scale).round().max(1.0) as u32;
                let img = if self.use_rects {
                    slint::Image::default()
                } else {
                    slint::Image::from_rgba8(raster::render(&st.tree, layout, scale, w, h))
                };
                let rects = if self.use_rects {
                    build_rect_cells(st, layout)
                } else {
                    Vec::new()
                };
                p.map = Some((img, build_labels(st, layout), rects));
                v.raster_ms = t.elapsed().as_secs_f64() * 1e3;
                v.rendered_runs = st.layout_runs;
            }

            // Hover: from the pointer if there is one (interactive), else from
            // the node the bench script hovered.
            let layout = st.cached_layout();
            let hover_idx = layout.and_then(|l| match v.pointer {
                Some((x, y)) => l.hit_test(x, y),
                None => st.hovered.and_then(|n| l.index_of(n)),
            });
            let hover_cell = layout.zip(hover_idx).map(|(l, i)| l.cells[i]);
            if v.pointer.is_some() {
                st.hovered = hover_cell.and_then(|c| c.node);
            }
            let hovered = st.hovered;
            match hover_cell {
                Some(c) => {
                    let r = [c.rect.x, c.rect.y, c.rect.w, c.rect.h];
                    p.hover_box = Some(boxed(r));
                    p.tooltip = match c.node {
                        Some(n) => st.tooltip(n),
                        None => format!("(smaller items)\n{}", format_size(c.weight)),
                    };
                    p.tip = v
                        .pointer
                        .unwrap_or((c.rect.x + c.rect.w / 2.0, c.rect.y + c.rect.h / 2.0));
                }
                None => p.hover_box = Some(hidden()),
            }
            p.hover_text = match (hovered, st.selected) {
                (Some(n), _) => format!(
                    "{}  |  {}  |  {} files",
                    st.tree.name(n),
                    format_size(st.tree.size(n)),
                    st.tree.files(n)
                ),
                (None, Some(s)) => format!(
                    "selected: {}  |  {}",
                    st.tree.name(s),
                    format_size(st.tree.size(s))
                ),
                (None, None) => String::new(),
            };

            // Selection box (recomputed when selection or layout changes).
            let key = (st.selected, st.layout_runs);
            if v.sel_key != Some(key) {
                v.sel_key = Some(key);
                v.sel_rect = st
                    .selected
                    .and_then(|n| {
                        st.cached_layout()
                            .and_then(|l| l.index_of(n).map(|i| (l, i)))
                    })
                    .map(|(l, i)| {
                        let r = l.cells[i].rect;
                        [r.x, r.y, r.w, r.h]
                    });
            }
            p.sel_box = Some(v.sel_rect.map_or_else(hidden, boxed));

            // Breadcrumb.
            if v.crumb_root != Some(st.map_root) {
                v.crumb_root = Some(st.map_root);
                p.crumbs = Some(
                    st.breadcrumb()
                        .into_iter()
                        .map(|(_, name)| Crumb { name: name.into() })
                        .collect(),
                );
            }

            // Tree rows.
            let len = st.rows.len();
            let sort = st.rows.sort();
            p.sort_by_name = sort == SortKey::NameAsc;
            if len != v.prev_rows_len || v.prev_sort != Some(sort) {
                p.rows_reset = true;
            } else if st.selected != v.prev_selected {
                for id in [v.prev_selected, st.selected].into_iter().flatten() {
                    if let Some(i) = st.rows.index_of(id) {
                        p.rows_changed.push(i);
                    }
                }
            }
            v.prev_rows_len = len;
            v.prev_sort = Some(sort);
            v.prev_selected = st.selected;
        }
        drop(v);

        if let Some((img, labels, rects)) = p.map {
            ui.set_map_image(img);
            self.labels.set_vec(labels);
            if self.use_rects {
                self.rect_cells.set_vec(rects);
            }
        }
        if let Some(c) = p.crumbs {
            self.crumbs.set_vec(c);
        }
        if p.rows_reset {
            self.rows.notify.reset();
        }
        for i in p.rows_changed {
            self.rows.notify.row_changed(i);
        }
        ui.set_hover_box(p.hover_box.unwrap_or_else(hidden));
        ui.set_sel_box(p.sel_box.unwrap_or_else(hidden));
        ui.set_hover_text(p.hover_text.into());
        ui.set_tooltip_text(p.tooltip.into());
        ui.set_tip_x(p.tip.0);
        ui.set_tip_y(p.tip.1);
        ui.set_sort_by_name(p.sort_by_name);
    }

    fn show_row(&self, row: usize) {
        if let Some(ui) = self.ui.upgrade() {
            ui.invoke_show_row(row as i32);
        }
    }

    /// Row of the selected node in the tree view, if visible.
    fn selected_row(&self) -> Option<usize> {
        let st = self.state.borrow();
        st.selected.and_then(|id| st.rows.index_of(id))
    }

    fn row_activated(&self, i: usize) {
        self.state.borrow_mut().select_row(i);
        self.sync();
    }

    fn row_toggled(&self, i: usize) {
        {
            let mut g = self.state.borrow_mut();
            let st = &mut *g;
            st.rows.toggle(&st.tree, i);
        }
        self.sync();
    }

    fn sort_by(&self, by: &str) {
        {
            let mut g = self.state.borrow_mut();
            let st = &mut *g;
            let key = if by == "name" {
                SortKey::NameAsc
            } else {
                SortKey::SizeDesc
            };
            st.rows.set_sort(&st.tree, key);
        }
        self.sync();
        if let Some(r) = self.selected_row() {
            self.show_row(r);
        }
    }

    fn expand_all(&self) {
        {
            let mut g = self.state.borrow_mut();
            let st = &mut *g;
            st.rows.expand_all(&st.tree);
        }
        self.sync();
        if let Some(r) = self.selected_row() {
            self.show_row(r);
        }
    }

    fn collapse_all(&self) {
        {
            let mut g = self.state.borrow_mut();
            let st = &mut *g;
            st.rows.collapse_all(&st.tree);
        }
        self.sync();
    }

    fn zoom_in(&self) {
        self.state.borrow_mut().zoom_in();
        self.sync();
    }

    fn zoom_out(&self) {
        self.state.borrow_mut().zoom_out();
        self.sync();
    }

    /// Keyboard handling of the tree pane. Returns true if the key was used.
    fn tree_key(&self, text: &str) -> bool {
        let Some(c) = text.chars().next() else {
            return false;
        };
        let is = |k: Key| char::from(k) == c;
        let mut target: Option<usize> = None;
        let mut handled = true;
        {
            let mut g = self.state.borrow_mut();
            let st = &mut *g;
            let n = st.rows.len();
            let cur = st.selected.and_then(|id| st.rows.index_of(id));
            let row = cur.map(|i| st.rows.rows()[i]);
            if is(Key::UpArrow) {
                target = Some(cur.map_or(0, |i| i.saturating_sub(1)));
            } else if is(Key::DownArrow) {
                target = Some(cur.map_or(0, |i| (i + 1).min(n - 1)));
            } else if is(Key::PageUp) {
                target = Some(cur.map_or(0, |i| i.saturating_sub(20)));
            } else if is(Key::PageDown) {
                target = Some(cur.map_or(0, |i| (i + 20).min(n - 1)));
            } else if is(Key::Home) {
                target = Some(0);
            } else if is(Key::End) {
                target = Some(n - 1);
            } else if is(Key::RightArrow) {
                match (cur, row) {
                    (Some(_), Some(r)) if r.has_children && !r.expanded => {
                        st.rows.expand(&st.tree, r.id);
                    }
                    (Some(i), Some(r)) if r.expanded => target = Some(i + 1),
                    (None, _) => target = Some(0),
                    _ => {}
                }
            } else if is(Key::LeftArrow) {
                match row {
                    Some(r) if r.expanded => st.rows.collapse(&st.tree, r.id),
                    Some(r) => target = st.tree.parent(r.id).and_then(|p| st.rows.index_of(p)),
                    None => target = Some(0),
                }
            } else if is(Key::Return) || c == ' ' {
                if let Some(i) = cur {
                    st.rows.toggle(&st.tree, i);
                }
            } else {
                handled = false;
            }
            if let Some(t) = target {
                st.select_row(t);
            }
        }
        if handled {
            self.sync();
            if let Some(r) = self.selected_row() {
                self.show_row(r);
            }
        }
        handled
    }

    /// Keyboard handling of the treemap pane. Returns true if the key was used.
    fn map_key(&self, text: &str) -> bool {
        let Some(c) = text.chars().next() else {
            return false;
        };
        let is = |k: Key| char::from(k) == c;
        let dir = if is(Key::UpArrow) {
            Some(Direction::Up)
        } else if is(Key::DownArrow) {
            Some(Direction::Down)
        } else if is(Key::LeftArrow) {
            Some(Direction::Left)
        } else if is(Key::RightArrow) {
            Some(Direction::Right)
        } else {
            None
        };
        if let Some(d) = dir {
            let row = self.state.borrow_mut().move_selection(d);
            self.sync();
            if let Some(r) = row {
                self.show_row(r);
            }
            return true;
        }
        if is(Key::Return) {
            self.zoom_in();
        } else if is(Key::Backspace) {
            self.zoom_out();
        } else {
            return false;
        }
        true
    }

    fn map_moved(&self, x: f32, y: f32) {
        self.view.borrow_mut().pointer = Some((x, y));
        self.sync();
    }

    fn map_left(&self) {
        self.view.borrow_mut().pointer = None;
        self.state.borrow_mut().hovered = None;
        self.sync();
    }

    fn map_clicked(&self, x: f32, y: f32) {
        let row = {
            let mut g = self.state.borrow_mut();
            let st = &mut *g;
            let node = st
                .cached_layout()
                .and_then(|l| l.hit_test(x, y).map(|i| l.cells[i].node))
                .flatten();
            node.map(|n| st.select(n))
        };
        self.sync();
        if let Some(r) = row {
            self.show_row(r);
        }
    }

    fn crumb_clicked(&self, i: usize) {
        {
            let mut st = self.state.borrow_mut();
            let target = st.breadcrumb().get(i).map(|(id, _)| *id);
            if let Some(id) = target {
                st.history.clear();
                st.map_root = id;
            }
        }
        self.sync();
    }
}

fn choose_dir(ui: Weak<MainWindow>) {
    let fut = async move {
        let picked = rfd::AsyncFileDialog::new()
            .set_title("Choose directory")
            .pick_folder()
            .await;
        if let (Some(handle), Some(ui)) = (picked, ui.upgrade()) {
            ui.set_chosen_dir(handle.path().display().to_string().into());
        }
    };
    if let Err(e) = slint::spawn_local(fut) {
        eprintln!("cannot start directory chooser: {e}");
    }
}

fn wire(ui: &MainWindow, app: &Rc<App>) {
    ui.set_rows(ModelRc::from(app.rows.clone()));
    ui.set_crumbs(ModelRc::from(app.crumbs.clone()));
    ui.set_map_labels(ModelRc::from(app.labels.clone()));
    ui.set_rect_cells(ModelRc::from(app.rect_cells.clone()));
    ui.set_use_rects(app.use_rects);

    let a = app.clone();
    ui.on_row_activated(move |i| a.row_activated(i as usize));
    let a = app.clone();
    ui.on_row_toggled(move |i| a.row_toggled(i as usize));
    let a = app.clone();
    ui.on_sort_by(move |by: SharedString| a.sort_by(&by));
    let a = app.clone();
    ui.on_expand_all(move || a.expand_all());
    let a = app.clone();
    ui.on_collapse_all(move || a.collapse_all());
    let a = app.clone();
    ui.on_zoom_in(move || a.zoom_in());
    let a = app.clone();
    ui.on_zoom_out(move || a.zoom_out());
    let a = app.clone();
    ui.on_tree_key(move |t: SharedString| a.tree_key(&t));
    let a = app.clone();
    ui.on_map_key(move |t: SharedString| a.map_key(&t));
    let a = app.clone();
    ui.on_map_moved(move |x, y| a.map_moved(x, y));
    let a = app.clone();
    ui.on_map_left(move || a.map_left());
    let a = app.clone();
    ui.on_map_clicked(move |x, y| a.map_clicked(x, y));
    let a = app.clone();
    ui.on_map_double_clicked(move |_, _| a.zoom_in());
    let a = app.clone();
    ui.on_crumb_clicked(move |i| a.crumb_clicked(i as usize));
    let a = app.clone();
    ui.on_map_size_changed(move || a.sync());
    let weak = ui.as_weak();
    ui.on_choose_dir(move || choose_dir(weak.clone()));
    ui.on_quit_app(|| {
        let _ = slint::quit_event_loop();
    });
}

struct Bench {
    script: Script,
    stats: FrameStats,
    in_flight: bool,
    done: bool,
    frame_start: Instant,
    last_tick: Instant,
    first_render: Option<Duration>,
    renderer: &'static str,
    work_ms: Vec<f64>,
}

fn finish_bench(app: &App, bench: &Bench, args: &BenchArgs, version: &str) {
    let mut stats = bench.stats.clone();
    stats.observe(&app.state.borrow());
    let json = stats.to_json(&format!("{version} [{}]", bench.renderer));
    match &args.out {
        Some(path) => {
            if let Err(e) = std::fs::write(path, &json) {
                eprintln!("cannot write {}: {e}", path.display());
            }
        }
        None => print!("{json}"),
    }
    let mut w = bench.work_ms.clone();
    w.sort_by(f64::total_cmp);
    if !w.is_empty() {
        let q = |p: f64| w[((p / 100.0 * w.len() as f64).ceil() as usize).clamp(1, w.len()) - 1];
        eprintln!(
            "bench: CPU work before render (step+sync+scroll): p50 {:.2} ms, p95 {:.2} ms, max {:.2} ms; cells {}, rows {}",
            q(50.0),
            q(95.0),
            w[w.len() - 1],
            stats.cell_count,
            stats.row_count
        );
    }
    eprintln!(
        "bench: {} frames, mean {:.2} ms, last raster {:.2} ms, first frame {:?} after window creation, renderer {}",
        stats.frames(),
        stats.mean(),
        app.view.borrow().raster_ms,
        bench.first_render,
        bench.renderer
    );
    let _ = slint::quit_event_loop();
}

/// Drives the scripted benchmark. Returns the timer, which must stay alive.
fn start_bench(ui: &MainWindow, app: &Rc<App>, args: BenchArgs) -> Timer {
    let version = "slint 1.19.1";
    let bench = Rc::new(RefCell::new(Bench {
        script: Script::new(args.frames),
        stats: FrameStats::new(),
        in_flight: false,
        done: false,
        frame_start: Instant::now(),
        last_tick: Instant::now(),
        first_render: None,
        work_ms: Vec::new(),
        renderer: "software-or-unknown",
    }));
    let created = Instant::now();

    let b = bench.clone();
    let a = app.clone();
    let args2 = args.clone();
    let notifier = ui
        .window()
        .set_rendering_notifier(move |state, api| match state {
            RenderingState::RenderingSetup => {
                if matches!(api, slint::GraphicsAPI::NativeOpenGL { .. }) {
                    b.borrow_mut().renderer = "femtovg/OpenGL";
                }
            }
            RenderingState::AfterRendering => {
                let mut bb = b.borrow_mut();
                if bb.first_render.is_none() {
                    bb.first_render = Some(created.elapsed());
                }
                if bb.in_flight {
                    let d = bb.frame_start.elapsed();
                    bb.stats.record(d);
                    bb.in_flight = false;
                    if bb.done {
                        finish_bench(&a, &bb, &args2, version);
                    }
                }
            }
            _ => {}
        });
    let have_notifier = notifier.is_ok();
    if let Err(e) = notifier {
        eprintln!("rendering notifier unavailable ({e}); recording tick-to-tick intervals");
        bench.borrow_mut().renderer = "software";
    }

    let timer = Timer::default();
    let weak = ui.as_weak();
    let a = app.clone();
    let b = bench;
    timer.start(TimerMode::Repeated, Duration::from_millis(1), move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut bb = b.borrow_mut();
        if bb.in_flight || bb.done {
            return;
        }
        let (mw, mh) = (ui.get_map_width(), ui.get_map_height());
        if mw < 8.0 || mh < 8.0 {
            ui.window().request_redraw();
            return;
        }
        let now = Instant::now();
        if !have_notifier && bb.script.frame() > 0 {
            // No per-frame hook (software renderer): tick-to-tick interval.
            let d = now - bb.last_tick;
            bb.stats.record(d);
        }
        bb.last_tick = now;
        bb.frame_start = now;
        let step = {
            let mut st = a.state.borrow_mut();
            bb.script.step(&mut st, Rect::new(0.0, 0.0, mw, mh))
        };
        a.sync();
        ui.invoke_scroll_to_row(step.scroll_to_row as i32);
        bb.work_ms.push(now.elapsed().as_secs_f64() * 1e3);
        bb.done = step.done;
        bb.in_flight = have_notifier;
        if !have_notifier && step.done {
            drop(bb);
            let (a2, b2, args2) = (a.clone(), b.clone(), args.clone());
            Timer::single_shot(Duration::from_millis(200), move || {
                finish_bench(&a2, &b2.borrow(), &args2, version);
            });
        }
        ui.window().request_redraw();
    });
    timer
}

fn main() {
    let t0 = Instant::now();
    let args = parse_args(std::env::args().skip(1));
    let use_rects = std::env::args().any(|a| a == "--rects");

    let mut spike = SpikeState::new(args.nodes, 42);
    spike.lod.min_cell_px = arg_f32("--min-cell").unwrap_or(1.0);
    let state = Rc::new(RefCell::new(spike));
    let gen_ms = t0.elapsed().as_secs_f64() * 1e3;
    let rows = Rc::new(TreeRows {
        state: state.clone(),
        notify: ModelNotify::default(),
    });
    let ui = match MainWindow::new() {
        Ok(ui) => ui,
        Err(e) => {
            eprintln!("cannot create window: {e}");
            std::process::exit(1);
        }
    };
    let app = Rc::new(App {
        ui: ui.as_weak(),
        state,
        rows,
        crumbs: Rc::new(VecModel::default()),
        labels: Rc::new(VecModel::default()),
        rect_cells: Rc::new(VecModel::default()),
        use_rects,
        view: RefCell::new(View::default()),
    });
    wire(&ui, &app);
    eprintln!(
        "generated {} nodes in {gen_ms:.0} ms; window created at {:.0} ms",
        args.nodes,
        t0.elapsed().as_secs_f64() * 1e3
    );

    let _timer = args.bench.then(|| start_bench(&ui, &app, args.clone()));
    if let Err(e) = ui.run() {
        eprintln!("event loop failed: {e}");
        std::process::exit(1);
    }
}

/// Value of `--name X` or `--name=X` if present and numeric.
fn arg_f32(name: &str) -> Option<f32> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().enumerate().find_map(|(i, a)| {
        if a == name {
            args.get(i + 1)?.parse().ok()
        } else {
            a.strip_prefix(name)?.strip_prefix('=')?.parse().ok()
        }
    })
}
