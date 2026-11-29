//! Application shell: toolbar, panes, keyboard handling, bench driver.

use crate::tree_view::{self, ScrollTo, TREE_FOCUS_ID, TreeAction};
use crate::treemap::{self, MapMesh};
use common::{BenchArgs, Direction, FrameStats, NodeId, Rect as CRect, Script, SpikeState};
use eframe::egui::{
    self, Align, Button, CentralPanel, EventFilter, Id, Key, KeyboardShortcut, Layout, MenuBar,
    Modifiers, Panel, Popup, ViewportCommand, vec2,
};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Instant;

const SEED: u64 = 1;
const PAGE_ROWS: usize = 20;
const MIN_CELL_PX: f32 = 1.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Tree,
    Map,
}

struct BenchRun {
    script: Script,
    stats: FrameStats,
    /// `eframe::Frame::info().cpu_usage` (app + rendering CPU time, no vsync wait).
    cpu: FrameStats,
    last_frame_start: Option<Instant>,
    /// The last scripted frame was rendered; the next call records it and exits.
    finishing: bool,
    /// Results are written; ignore any further `ui` calls while the window closes.
    finished: bool,
}

pub struct SpikeApp {
    state: SpikeState,
    args: BenchArgs,
    bench: Option<BenchRun>,
    renderer: String,
    started: Instant,
    first_frame_logged: bool,
    dir_rx: Option<Receiver<Option<PathBuf>>>,
    tree_scroll: Option<ScrollTo>,
    map_mesh: Option<MapMesh>,
    map_size: egui::Vec2,
    map_id: Option<Id>,
    last_pane: Pane,
}

impl SpikeApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        args: BenchArgs,
        started: Instant,
        renderer: String,
    ) -> Self {
        let mut state = SpikeState::new(args.nodes, SEED);
        // Default LOD gives ~34k cells on the 1040x925 pane; 1.0 px gives >50k (scenario item 3).
        state.lod.min_cell_px = MIN_CELL_PX;
        let bench = args.bench.then(|| BenchRun {
            script: Script::new(args.frames),
            stats: FrameStats::new(),
            cpu: FrameStats::new(),
            last_frame_start: None,
            finishing: false,
            finished: false,
        });
        cc.egui_ctx
            .memory_mut(|m| m.request_focus(Id::unique(TREE_FOCUS_ID)));
        Self {
            state,
            args,
            bench,
            renderer,
            started,
            first_frame_logged: false,
            dir_rx: None,
            tree_scroll: None,
            map_mesh: None,
            map_size: vec2(1000.0, 880.0),
            map_id: None,
            last_pane: Pane::Tree,
        }
    }

    fn focused_pane(&self, ctx: &egui::Context) -> Option<Pane> {
        ctx.memory(|m| {
            if m.has_focus(Id::unique(TREE_FOCUS_ID)) {
                Some(Pane::Tree)
            } else if self.map_id.is_some_and(|id| m.has_focus(id)) {
                Some(Pane::Map)
            } else {
                None
            }
        })
    }

    fn focus_pane(&mut self, ctx: &egui::Context, pane: Pane) {
        self.last_pane = pane;
        let id = match pane {
            Pane::Tree => Some(Id::unique(TREE_FOCUS_ID)),
            Pane::Map => self.map_id,
        };
        if let Some(id) = id {
            ctx.memory_mut(|m| m.request_focus(id));
        }
    }

    fn choose_directory(&mut self, ctx: &egui::Context) {
        if self.dir_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title("Choose directory")
                .pick_folder();
            let _ = tx.send(picked);
            ctx.request_repaint();
        });
        self.dir_rx = Some(rx);
    }

    fn poll_directory(&mut self) {
        let Some(rx) = &self.dir_rx else { return };
        match rx.try_recv() {
            Ok(picked) => {
                eprintln!("directory chooser returned {picked:?}");
                if let Some(p) = picked {
                    self.state.chosen_dir = Some(p.display().to_string());
                }
                self.dir_rx = None;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.dir_rx = None,
        }
    }

    fn select_in_tree(&mut self, row: usize, align: Option<Align>) {
        self.tree_scroll = Some((row, align));
    }

    fn apply_tree_actions(&mut self, ctx: &egui::Context, actions: Vec<TreeAction>) {
        for action in actions {
            match action {
                TreeAction::Select(row) => {
                    self.state.select_row(row);
                    self.focus_pane(ctx, Pane::Tree);
                }
                TreeAction::Toggle(row) => {
                    self.state.rows.toggle(&self.state.tree, row);
                    self.focus_pane(ctx, Pane::Tree);
                }
                TreeAction::SetSort(key) => {
                    self.state.rows.set_sort(&self.state.tree, key);
                    if let Some(sel) = self.state.selected {
                        let row = self.state.select(sel);
                        self.select_in_tree(row, Some(Align::Center));
                    }
                }
            }
        }
    }

    /// Tree-view keyboard navigation.
    fn tree_keys(&mut self, ctx: &egui::Context) {
        let key = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        let len = self.state.rows.len();
        let cur = self
            .state
            .selected
            .and_then(|s| self.state.rows.index_of(s));
        let mut goto: Option<usize> = None;
        if key(Key::ArrowDown) {
            goto = Some(cur.map_or(0, |c| (c + 1).min(len - 1)));
        }
        if key(Key::ArrowUp) {
            goto = Some(cur.map_or(0, |c| c.saturating_sub(1)));
        }
        if key(Key::PageDown) {
            goto = Some(cur.map_or(0, |c| (c + PAGE_ROWS).min(len - 1)));
        }
        if key(Key::PageUp) {
            goto = Some(cur.map_or(0, |c| c.saturating_sub(PAGE_ROWS)));
        }
        if key(Key::Home) {
            goto = Some(0);
        }
        if key(Key::End) {
            goto = Some(len - 1);
        }
        if key(Key::ArrowRight)
            && let Some(c) = cur
        {
            let row = self.state.rows.rows()[c];
            if row.has_children && !row.expanded {
                self.state.rows.toggle(&self.state.tree, c);
                self.select_in_tree(c, None);
            } else if row.expanded && c + 1 < len {
                goto = Some(c + 1);
            }
        }
        if key(Key::ArrowLeft)
            && let Some(c) = cur
        {
            let row = self.state.rows.rows()[c];
            if row.expanded {
                self.state.rows.toggle(&self.state.tree, c);
                self.select_in_tree(c, None);
            } else if let Some(p) = self.state.tree.parent(row.id) {
                goto = self.state.rows.index_of(p);
            }
        }
        if key(Key::Space)
            && let Some(c) = cur
        {
            self.state.rows.toggle(&self.state.tree, c);
            self.select_in_tree(c, None);
        }
        if let Some(i) = goto {
            self.state.select_row(i);
            self.select_in_tree(i, None);
        }
    }

    /// Treemap keyboard navigation.
    fn map_keys(&mut self, ctx: &egui::Context) {
        let key = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        for (k, dir) in [
            (Key::ArrowUp, Direction::Up),
            (Key::ArrowDown, Direction::Down),
            (Key::ArrowLeft, Direction::Left),
            (Key::ArrowRight, Direction::Right),
        ] {
            if key(k)
                && let Some(row) = self.state.move_selection(dir)
            {
                self.select_in_tree(row, Some(Align::Center));
            }
        }
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        let cmd = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, k));
        if cmd(Key::Q) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if cmd(Key::O) {
            self.choose_directory(ctx);
        }
        if cmd(Key::E) {
            self.state.rows.expand_all(&self.state.tree);
        }

        // Pane focus: Tab / Shift+Tab toggle between the two panes.
        let tab = ctx.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::Tab) | i.consume_key(Modifiers::SHIFT, Key::Tab)
        });
        let pane = self.focused_pane(ctx);
        // Keep arrows/Tab inside the focused pane (no egui focus navigation).
        ctx.memory_mut(|m| {
            let filter = EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            };
            m.set_focus_lock_filter(Id::unique(TREE_FOCUS_ID), filter);
            if let Some(id) = self.map_id {
                m.set_focus_lock_filter(id, filter);
            }
        });
        let Some(pane) = pane else {
            // A toolbar button took focus (or nothing has it): give it back.
            if !Popup::is_any_open(ctx) {
                self.focus_pane(ctx, self.last_pane);
            }
            return;
        };
        self.last_pane = pane;
        if tab {
            let other = match pane {
                Pane::Tree => Pane::Map,
                Pane::Map => Pane::Tree,
            };
            self.focus_pane(ctx, other);
            return;
        }
        match pane {
            Pane::Tree => self.tree_keys(ctx),
            Pane::Map => self.map_keys(ctx),
        }
        // Shared by both panes.
        let key = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        if key(Key::Enter) {
            self.state.zoom_in();
        }
        if key(Key::Backspace) {
            self.state.zoom_out();
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let fmt = |k: Key| ctx.format_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, k));

        Panel::top("menu").show(ui, |ui| {
            MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui
                        .add(Button::new("Choose directory…").shortcut_text(fmt(Key::O)))
                        .clicked()
                    {
                        self.choose_directory(&ctx);
                    }
                    if ui
                        .add(Button::new("Quit").shortcut_text(fmt(Key::Q)))
                        .clicked()
                    {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                });
                ui.menu_button("View", |ui| {
                    if ui
                        .add(Button::new("Expand all").shortcut_text(fmt(Key::E)))
                        .clicked()
                    {
                        self.state.rows.expand_all(&self.state.tree);
                    }
                    if ui.button("Collapse all").clicked() {
                        self.state.rows.collapse_all(&self.state.tree);
                    }
                });
            });
        });

        Panel::top("toolbar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Choose directory…").clicked() {
                    self.choose_directory(&ctx);
                }
                if ui.button("Expand all").clicked() {
                    self.state.rows.expand_all(&self.state.tree);
                }
                if ui.button("Collapse all").clicked() {
                    self.state.rows.collapse_all(&self.state.tree);
                }
                let chosen = self
                    .state
                    .chosen_dir
                    .as_deref()
                    .unwrap_or("(no directory chosen)");
                ui.label(format!("Chosen: {chosen}"));
            });
            ui.horizontal(|ui| {
                let mut goto: Option<NodeId> = None;
                let crumbs = self.state.breadcrumb();
                let last = crumbs.len() - 1;
                for (i, (id, name)) in crumbs.iter().enumerate() {
                    if i == last {
                        ui.strong(*name);
                    } else {
                        if ui.add(Button::new(*name).frame(false)).clicked() {
                            goto = Some(*id);
                        }
                        ui.label("›");
                    }
                }
                if let Some(id) = goto {
                    self.state.map_root = id;
                    self.state.history.clear();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let text = match self.state.hovered {
                        Some(h) => format!(
                            "{}  {}",
                            self.state.tree.name(h),
                            common::format_size(self.state.tree.size(h))
                        ),
                        None => "(hover a cell)".to_owned(),
                    };
                    ui.label(text);
                });
            });
        });
    }

    /// Advances the benchmark; returns false when the run is over.
    fn bench_begin(&mut self, ctx: &egui::Context, frame: &eframe::Frame) -> bool {
        let Some(b) = &mut self.bench else {
            return true;
        };
        if b.finished {
            return false;
        }
        let now = Instant::now();
        if let Some(prev) = b.last_frame_start.replace(now) {
            b.stats.record(now - prev);
        }
        if let Some(cpu) = frame.info().cpu_usage {
            b.cpu.record(std::time::Duration::from_secs_f32(cpu));
        }
        if b.finishing {
            b.finished = true;
            b.stats.observe(&self.state);
            b.cpu.observe(&self.state);
            let json = b.stats.to_json(&format!("egui {}", self.renderer));
            match &self.args.out {
                Some(path) => {
                    if let Err(e) = std::fs::write(path, &json) {
                        eprintln!("cannot write {}: {e}", path.display());
                    }
                    let cpu_path = path.with_extension("cpu.json");
                    let cpu_json = b.cpu.to_json(&format!("egui {} (cpu_usage)", self.renderer));
                    if let Err(e) = std::fs::write(&cpu_path, cpu_json) {
                        eprintln!("cannot write {}: {e}", cpu_path.display());
                    }
                }
                None => print!("{json}"),
            }
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return false;
        }
        let bounds = CRect::new(0.0, 0.0, self.map_size.x, self.map_size.y);
        let step = b.script.step(&mut self.state, bounds);
        b.finishing = step.done;
        self.tree_scroll = Some((step.scroll_to_row, Some(Align::TOP)));
        ctx.request_repaint();
        true
    }
}

impl eframe::App for SpikeApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.first_frame_logged {
            self.first_frame_logged = true;
            eprintln!(
                "startup (process start to first frame, incl. {} nodes generation): {:.0} ms, renderer {}",
                self.args.nodes,
                self.started.elapsed().as_secs_f64() * 1e3,
                self.renderer
            );
        }
        self.poll_directory();
        if !self.bench_begin(&ctx, frame) {
            return;
        }
        let scripted = self.bench.is_some();
        if !scripted {
            self.handle_keys(&ctx);
        }

        self.toolbar(ui);

        let scroll = self.tree_scroll.take();
        let hovered_before = self.state.hovered;
        let mut tree_actions = Vec::new();
        Panel::left("tree-pane")
            .resizable(true)
            .default_size(560.0)
            .min_size(260.0)
            .show(ui, |ui| {
                tree_actions = tree_view::show(ui, &self.state, scroll);
            });
        let mut map_out = None;
        CentralPanel::no_frame().show(ui, |ui| {
            map_out = Some(treemap::show(
                ui,
                &mut self.state,
                &mut self.map_mesh,
                scripted,
            ));
        });

        self.apply_tree_actions(&ctx, tree_actions);
        if let Some(out) = map_out {
            self.map_size = out.size;
            self.map_id = out.id;
            if out.clicked {
                self.focus_pane(&ctx, Pane::Map);
            }
            if let Some(node) = out.select {
                let row = self.state.select(node);
                self.select_in_tree(row, Some(Align::Center));
            }
            if out.zoom_in {
                self.state.zoom_in();
            }
            if out.zoom_out {
                self.state.zoom_out();
            }
        }
        if self.state.hovered != hovered_before || self.tree_scroll.is_some() {
            ctx.request_repaint();
        }
    }
}
