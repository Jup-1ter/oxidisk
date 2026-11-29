//! iced prototype for the GUI framework spike (throwaway code).
//!
//! All state lives in `common::SpikeState`; this file only renders it and
//! translates input.

mod focus;
mod map;
mod tree_view;

use common::{
    Direction, FrameTimer, NodeId, PROTOCOL_PANE, PROTOCOL_TREE_HEADER_H, PROTOCOL_TREE_W,
    PROTOCOL_WINDOW, Rect, Script, SortKey, SpikeState, format_size, parse_args, protocol_state,
};
use focus::FocusScope;
use iced::keyboard::{self, Key, Modifiers, key::Named};
use iced::widget::operation::{self, AbsoluteOffset};
use iced::widget::{self, button, canvas, column, container, row, stack, text};
use iced::{
    Background, Color, Element, Event, Length, Point, Settings, Size, Subscription, Task, Theme,
    alignment, event, window,
};
use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tree_view::{ROW_H, SCROLL_ID};

const WIN_W: f32 = PROTOCOL_WINDOW.0;
const WIN_H: f32 = PROTOCOL_WINDOW.1;
const TOOLBAR_H: f32 = 40.0;
const LEFT_W: f32 = PROTOCOL_TREE_W;
const TREE_PANE: widget::Id = widget::Id::new("tree-pane");
const MAP_PANE: widget::Id = widget::Id::new("map-pane");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Tree,
    Map,
}

/// Navigation keys, decoded identically for both panes.
#[derive(Clone, Copy, Debug)]
pub enum Nav {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Enter,
    Back,
    Space,
}

#[derive(Clone, Debug)]
pub enum Msg {
    Frame(Instant),
    MapBounds(Size),
    MapHover(Option<Point>),
    MapClick(Point),
    MapActivate(Point),
    RowPress(usize),
    RowToggle(usize),
    RowActivate(usize),
    TreeScrolled { offset: f32, height: f32 },
    SortBy(SortKey),
    ExpandAll,
    CollapseAll,
    Crumb(NodeId),
    ChooseDir,
    DirChosen(Option<String>),
    PaneKey(Pane, Nav),
    Global(Key, Modifiers),
    Focused(Pane),
}

pub struct Bench {
    script: Script,
    /// Protocol v2 timer. Start: top of the `Msg::Frame` handler. End: `draw`
    /// of the overlay canvas (`App::draw_end`), consumed by the next start.
    timer: FrameTimer,
    frame_start: Option<Instant>,
    finishing: bool,
    out: Option<PathBuf>,
}

pub struct App {
    pub s: SpikeState,
    pub map_size: Size,
    pub tree_offset: f32,
    pub tree_view_h: f32,
    pub cells_cache: canvas::Cache,
    cache_runs: u64,
    pub sel_cell: Option<usize>,
    pub hover_cell: Option<usize>,
    pub hover_pt: Option<Point>,
    /// Set by the overlay canvas `draw`: the frame-end hook.
    pub draw_end: Cell<Option<Instant>>,
    /// Start of the current UI-thread segment (handler/`view`/first draw), see `bench_frame`.
    pub seg_open: Cell<Option<Instant>>,
    /// UI-thread time of the open frame so far, summed over segments (excludes presents).
    pub work_acc: Cell<Duration>,
    pub bench: Option<Bench>,
    started: Instant,
    first_frame_logged: bool,
    focus: Pane,
}

fn nav_of(key: Key, mods: Modifiers) -> Option<Nav> {
    if mods.command() || mods.alt() {
        return None;
    }
    let Key::Named(n) = key else { return None };
    Some(match n {
        Named::ArrowUp => Nav::Up,
        Named::ArrowDown => Nav::Down,
        Named::ArrowLeft => Nav::Left,
        Named::ArrowRight => Nav::Right,
        Named::Home => Nav::Home,
        Named::End => Nav::End,
        Named::PageUp => Nav::PageUp,
        Named::PageDown => Nav::PageDown,
        Named::Enter => Nav::Enter,
        Named::Backspace => Nav::Back,
        Named::Space => Nav::Space,
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reveal {
    /// Scroll just enough to make the row visible.
    Minimal,
    /// Center the row if it is not visible.
    Center,
}

impl App {
    fn boot(args: common::BenchArgs, started: Instant) -> (Self, Task<Msg>) {
        let s = protocol_state(args.nodes);
        let mut app = App {
            s,
            map_size: Size::new(PROTOCOL_PANE.w, PROTOCOL_PANE.h),
            tree_offset: 0.0,
            tree_view_h: PROTOCOL_PANE.h - PROTOCOL_TREE_HEADER_H,
            cells_cache: canvas::Cache::new(),
            cache_runs: 0,
            sel_cell: None,
            hover_cell: None,
            hover_pt: None,
            draw_end: Cell::new(None),
            seg_open: Cell::new(None),
            work_acc: Cell::new(Duration::ZERO),
            bench: args.bench.then(|| Bench {
                script: Script::new(args.frames),
                timer: FrameTimer::new(),
                frame_start: None,
                finishing: false,
                out: args.out.clone(),
            }),
            started,
            first_frame_logged: false,
            focus: Pane::Tree,
        };
        app.relayout();
        eprintln!(
            "protocol check: treemap pane {}x{} (expected {}x{}), root cells {}, rows {}, layout {:.1} ms, tree gen+rows {:.0} ms",
            app.map_size.width,
            app.map_size.height,
            PROTOCOL_PANE.w,
            PROTOCOL_PANE.h,
            app.s.cached_layout().map_or(0, |l| l.cells.len()),
            app.s.rows.len(),
            app.s.last_layout_time.as_secs_f64() * 1e3,
            started.elapsed().as_secs_f64() * 1e3,
        );
        (app, operation::focus(TREE_PANE))
    }

    fn map_bounds(&self) -> Rect {
        Rect::new(0.0, 0.0, self.map_size.width, self.map_size.height)
    }

    /// Recomputes the (cached) layout and invalidates the cell geometry when
    /// the layout actually changed.
    fn relayout(&mut self) {
        let b = self.map_bounds();
        self.s.layout(b);
        if self.s.layout_runs != self.cache_runs {
            self.cache_runs = self.s.layout_runs;
            self.cells_cache.clear();
        }
        let Some(layout) = self.s.cached_layout() else {
            return;
        };
        self.sel_cell = self.s.selected.and_then(|n| layout.index_of(n));
        self.hover_cell = self.hover_pt.and_then(|p| layout.hit_test(p.x, p.y));
        self.s.hovered = self.hover_cell.and_then(|i| layout.cells[i].node);
    }

    fn max_offset(&self) -> f32 {
        (self.s.rows.len() as f32 * ROW_H - self.tree_view_h).max(0.0)
    }

    /// Scrolls the tree so that `row` is visible.
    fn scroll_to_row(&mut self, row: usize, mode: Reveal) -> Task<Msg> {
        let top = row as f32 * ROW_H;
        let bottom = top + ROW_H;
        let (off, h) = (self.tree_offset, self.tree_view_h);
        let target = if top < off {
            match mode {
                Reveal::Minimal => top,
                Reveal::Center => top - (h - ROW_H) / 2.0,
            }
        } else if bottom > off + h {
            match mode {
                Reveal::Minimal => bottom - h,
                Reveal::Center => top - (h - ROW_H) / 2.0,
            }
        } else {
            return Task::none();
        };
        self.set_offset(target)
    }

    fn set_offset(&mut self, target: f32) -> Task<Msg> {
        self.tree_offset = target.clamp(0.0, self.max_offset());
        operation::scroll_to(
            SCROLL_ID,
            AbsoluteOffset {
                x: None,
                y: Some(self.tree_offset),
            },
        )
    }

    fn reveal_selected(&mut self, mode: Reveal) -> Task<Msg> {
        match self.s.selected.and_then(|id| self.s.rows.index_of(id)) {
            Some(row) => self.scroll_to_row(row, mode),
            None => {
                let off = self.tree_offset;
                self.set_offset(off)
            }
        }
    }

    fn update(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::Frame(now) => return self.bench_frame(now),
            Msg::MapBounds(size) => {
                self.map_size = size;
                self.relayout();
            }
            Msg::MapHover(p) => {
                self.hover_pt = p;
                match p.zip(self.s.cached_layout()) {
                    Some((p, layout)) => {
                        self.hover_cell = layout.hit_test(p.x, p.y);
                        self.s.hovered = self.hover_cell.and_then(|i| layout.cells[i].node);
                    }
                    None => {
                        self.hover_cell = None;
                        self.s.hovered = None;
                    }
                }
            }
            Msg::MapClick(p) | Msg::MapActivate(p) => {
                let activate = matches!(msg, Msg::MapActivate(_));
                let node = self
                    .s
                    .cached_layout()
                    .and_then(|l| l.hit_test(p.x, p.y).and_then(|i| l.cells[i].node));
                if let Some(id) = node {
                    self.s.select(id);
                    if activate {
                        self.s.zoom_in();
                    }
                    self.relayout();
                    return self.reveal_selected(Reveal::Center);
                }
            }
            Msg::RowPress(i) | Msg::RowActivate(i) => {
                let activate = matches!(msg, Msg::RowActivate(_));
                if self.s.select_row(i).is_some() && activate {
                    self.s.zoom_in();
                }
                self.relayout();
            }
            Msg::RowToggle(i) => {
                self.s.rows.toggle(&self.s.tree, i);
                self.s.select_row(i);
                self.relayout();
            }
            Msg::TreeScrolled { offset, height } => {
                self.tree_offset = offset;
                self.tree_view_h = height;
            }
            Msg::SortBy(key) => {
                self.s.rows.set_sort(&self.s.tree, key);
                return self.reveal_selected(Reveal::Center);
            }
            Msg::ExpandAll => {
                self.s.rows.expand_all(&self.s.tree);
                return self.reveal_selected(Reveal::Center);
            }
            Msg::CollapseAll => {
                self.s.rows.collapse_all(&self.s.tree);
                return self.reveal_selected(Reveal::Center);
            }
            Msg::Crumb(id) => {
                self.s.map_root = id;
                let tree = &self.s.tree;
                self.s.history.retain(|&h| h != id && tree.contains(h, id));
                self.relayout();
            }
            Msg::ChooseDir => {
                return Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .set_title("Choose directory")
                            .pick_folder()
                            .await
                            .map(|h| h.path().display().to_string())
                    },
                    Msg::DirChosen,
                );
            }
            Msg::DirChosen(path) => {
                if path.is_some() {
                    self.s.chosen_dir = path;
                }
            }
            Msg::PaneKey(Pane::Tree, nav) => return self.tree_key(nav),
            Msg::PaneKey(Pane::Map, nav) => return self.map_key(nav),
            Msg::Global(key, mods) => return self.global_key(key, mods),
            Msg::Focused(pane) => self.focus = pane,
        }
        Task::none()
    }

    fn global_key(&mut self, key: Key, mods: Modifiers) -> Task<Msg> {
        match key.as_ref() {
            // iced's focus_next/focus_previous do not wrap around (focus is lost
            // after the last widget), so Tab toggles between the two panes by hand.
            Key::Named(Named::Tab) => {
                self.focus = if self.focus == Pane::Tree {
                    Pane::Map
                } else {
                    Pane::Tree
                };
                operation::focus(if self.focus == Pane::Tree {
                    TREE_PANE
                } else {
                    MAP_PANE
                })
            }
            Key::Character("q") if mods.command() => iced::exit(),
            Key::Character("o") if mods.command() => self.update(Msg::ChooseDir),
            Key::Character("e") if mods.command() && mods.shift() => self.update(Msg::CollapseAll),
            Key::Character("e") if mods.command() => self.update(Msg::ExpandAll),
            _ => Task::none(),
        }
    }

    fn tree_key(&mut self, nav: Nav) -> Task<Msg> {
        let n = self.s.rows.len();
        let cur = self.s.selected.and_then(|id| self.s.rows.index_of(id));
        let page = ((self.tree_view_h / ROW_H) as usize)
            .saturating_sub(1)
            .max(1);
        let target = match (nav, cur) {
            (_, None) => 0,
            (Nav::Up, Some(c)) => c.saturating_sub(1),
            (Nav::Down, Some(c)) => (c + 1).min(n - 1),
            (Nav::PageUp, Some(c)) => c.saturating_sub(page),
            (Nav::PageDown, Some(c)) => (c + page).min(n - 1),
            (Nav::Home, _) => 0,
            (Nav::End, _) => n - 1,
            (Nav::Right, Some(c)) => {
                let r = self.s.rows.rows()[c];
                if r.has_children && !r.expanded {
                    self.s.rows.expand(&self.s.tree, r.id);
                    c
                } else if r.expanded {
                    (c + 1).min(n - 1)
                } else {
                    c
                }
            }
            (Nav::Left, Some(c)) => {
                let r = self.s.rows.rows()[c];
                if r.expanded {
                    self.s.rows.collapse(&self.s.tree, r.id);
                    c
                } else {
                    self.s
                        .tree
                        .parent(r.id)
                        .and_then(|p| self.s.rows.index_of(p))
                        .unwrap_or(c)
                }
            }
            (Nav::Space, Some(c)) => {
                self.s.rows.toggle(&self.s.tree, c);
                c
            }
            (Nav::Enter, Some(c)) => {
                self.s.zoom_in();
                c
            }
            (Nav::Back, Some(c)) => {
                self.s.zoom_out();
                c
            }
        };
        self.s.select_row(target);
        self.relayout();
        self.scroll_to_row(target, Reveal::Minimal)
    }

    fn map_key(&mut self, nav: Nav) -> Task<Msg> {
        let dir = match nav {
            Nav::Up => Some(Direction::Up),
            Nav::Down => Some(Direction::Down),
            Nav::Left => Some(Direction::Left),
            Nav::Right => Some(Direction::Right),
            _ => None,
        };
        let mut row = None;
        if let Some(dir) = dir {
            row = self.s.move_selection(dir);
        } else {
            match nav {
                Nav::Enter => {
                    self.s.zoom_in();
                }
                Nav::Back => {
                    self.s.zoom_out();
                }
                Nav::Home => row = Some(self.s.select(self.s.map_root)),
                _ => {}
            }
        }
        self.relayout();
        match row {
            Some(r) => self.scroll_to_row(r, Reveal::Center),
            None => Task::none(),
        }
    }

    /// One bench frame: record the time since the previous frame, advance the
    /// script, apply its scroll target.
    fn bench_frame(&mut self, _now: Instant) -> Task<Msg> {
        // The previous frame ended when the overlay canvas was drawn.
        let draw_end = self.draw_end.take();
        let Some(bench) = self.bench.as_mut() else {
            return Task::none();
        };
        // iced can deliver two `Msg::Frame` in one update batch (the broadcast of
        // a redraw is queued while the previous message is still pending). Only
        // one script step and one timed frame per drawn frame: skip the repeat.
        if draw_end.is_none() && bench.timer.begun() > 0 {
            return Task::none();
        }
        if let (Some(_), Some(start)) = (draw_end, bench.frame_start) {
            // Work = UI-thread time (handler, view, layout, draw) of all segments
            // of this frame; the presents in between are not counted.
            bench.timer.end_at(start + self.work_acc.get());
        }
        if bench.finishing {
            bench.timer.observe(&self.s);
            let json = bench.timer.to_json("iced 0.14.0");
            match bench.out.clone() {
                Some(path) => {
                    if let Err(e) = std::fs::write(&path, &json) {
                        eprintln!("cannot write {}: {e}", path.display());
                    }
                }
                None => print!("{json}"),
            }
            return iced::exit();
        }
        // Frame start: before `Script::step`.
        let started = bench.timer.begin();
        bench.frame_start = Some(started);
        self.seg_open.set(Some(started));
        self.work_acc.set(Duration::ZERO);
        if !self.first_frame_logged {
            self.first_frame_logged = true;
            eprintln!(
                "startup to first frame: {:.0} ms",
                self.started.elapsed().as_secs_f64() * 1e3
            );
        }
        let step = bench.script.step(&mut self.s, PROTOCOL_PANE);
        bench.finishing = step.done;
        // The script moves the selection and hover without our knowledge.
        if self.s.layout_runs != self.cache_runs {
            self.cache_runs = self.s.layout_runs;
            self.cells_cache.clear();
        }
        if let Some(layout) = self.s.cached_layout() {
            self.sel_cell = self.s.selected.and_then(|n| layout.index_of(n));
            self.hover_cell = self.s.hovered.and_then(|n| layout.index_of(n));
            self.hover_pt = self.hover_cell.map(|i| {
                let r = layout.cells[i].rect;
                Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0)
            });
        }
        self.set_offset(step.scroll_to_row as f32 * ROW_H)
    }

    fn view(&self) -> Element<'_, Msg> {
        if self.seg_open.get().is_none() {
            self.seg_open.set(Some(Instant::now()));
        }
        let s = &self.s;
        let chosen = text(s.chosen_dir.as_deref().unwrap_or("(no directory chosen)")).size(13);
        let mut crumbs = row![].spacing(2).align_y(alignment::Vertical::Center);
        for (i, (id, name)) in s.breadcrumb().into_iter().enumerate() {
            if i > 0 {
                crumbs = crumbs.push(text("›").size(13));
            }
            crumbs = crumbs.push(
                button(text(name.to_owned()).size(13))
                    .padding([1, 5])
                    .style(button::text)
                    .on_press(Msg::Crumb(id)),
            );
        }
        let info = match s.hovered.or(s.selected) {
            Some(id) => format!("{}  {}", s.tree.name(id), format_size(s.tree.size(id))),
            None => String::new(),
        };
        let stats = format!(
            "{} cells · {} rows",
            s.cached_layout().map_or(0, |l| l.cells.len()),
            s.rows.len()
        );
        let toolbar = container(
            row![
                button(text("Choose directory…").size(13))
                    .padding([3, 8])
                    .on_press(Msg::ChooseDir),
                container(chosen).width(220).clip(true),
                button(text("Expand all").size(13))
                    .padding([3, 8])
                    .on_press(Msg::ExpandAll),
                button(text("Collapse all").size(13))
                    .padding([3, 8])
                    .on_press(Msg::CollapseAll),
                container(crumbs).width(Length::Fill).clip(true),
                container(text(info).size(13)).width(330).clip(true),
                text(stats).size(12),
            ]
            .spacing(10)
            .align_y(alignment::Vertical::Center),
        )
        .height(TOOLBAR_H)
        .padding([0, 8])
        .align_y(alignment::Vertical::Center)
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgb8(30, 33, 40))),
            ..container::Style::default()
        });

        let tree = FocusScope::new(
            TREE_PANE,
            container(tree_view::view(self))
                .width(LEFT_W)
                .height(PROTOCOL_PANE.h),
            |k, m| nav_of(k, m).map(|n| Msg::PaneKey(Pane::Tree, n)),
        )
        .on_focus(Msg::Focused(Pane::Tree));
        // Two canvases in a stack: the stack puts each child in its own render
        // layer, which is the only way to draw the tooltip above the text
        // labels of the cached layer (text is always drawn after meshes
        // within one layer).
        let map = FocusScope::new(
            MAP_PANE,
            stack![
                canvas(map::MapView {
                    app: self,
                    overlay: false
                })
                .width(PROTOCOL_PANE.w)
                .height(PROTOCOL_PANE.h),
                canvas(map::MapView {
                    app: self,
                    overlay: true
                })
                .width(PROTOCOL_PANE.w)
                .height(PROTOCOL_PANE.h),
            ],
            |k, m| nav_of(k, m).map(|n| Msg::PaneKey(Pane::Map, n)),
        )
        .on_focus(Msg::Focused(Pane::Map));
        column![toolbar, row![tree, map]].into()
    }

    fn subscription(&self) -> Subscription<Msg> {
        let keys = event::listen_with(|event, status, _window| match event {
            Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. })
                if status == event::Status::Ignored =>
            {
                Some(Msg::Global(key, modifiers))
            }
            _ => None,
        });
        if self.bench.is_some() {
            Subscription::batch([keys, window::frames().map(Msg::Frame)])
        } else {
            keys
        }
    }
}

fn main() -> iced::Result {
    let started = Instant::now();
    let args = parse_args(std::env::args().skip(1));
    iced::application(
        {
            let args = args.clone();
            move || App::boot(args.clone(), started)
        },
        App::update,
        App::view,
    )
    .title("Disk Analyzer spike (iced)")
    .subscription(App::subscription)
    .theme(|_: &App| Theme::Dark)
    .settings(Settings {
        vsync: !args.bench,
        antialiasing: false,
        ..Settings::default()
    })
    .window_size((WIN_W, WIN_H))
    .centered()
    .run()
}
