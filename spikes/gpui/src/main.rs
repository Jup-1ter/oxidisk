//! GPUI prototype for the GUI framework spike. Rendering and input only: all
//! state lives in `common::SpikeState`.

use common::{
    BenchArgs, FrameTimer, PROTOCOL_LABEL_FONT_PX, PROTOCOL_PANE, PROTOCOL_ROW_H,
    PROTOCOL_TREE_HEADER_H, PROTOCOL_TREE_W, PROTOCOL_WINDOW, Rect, Row, Script, SortKey,
    SpikeState, cell_color, format_size, parse_args, protocol_label_text, protocol_labels,
    protocol_state,
};
use gpui::{
    App, Application, BorderStyle, Bounds, ClickEvent, Context, Div, FocusHandle, Hsla, KeyBinding,
    Menu, MenuItem, MouseButton, MouseDownEvent, MouseMoveEvent, PathPromptOptions, Pixels, Point,
    Rgba, ScrollStrategy, ShapedLine, SharedString, Size, Stateful, TextRun, TitlebarOptions,
    UniformListScrollHandle, Window, WindowBounds, WindowOptions, actions, canvas, div, fill,
    point, prelude::*, px, quad, rgb, size, uniform_list,
};
use std::ops::Range;
use std::time::Instant;

actions!(
    spike,
    [
        Quit,
        FocusNext,
        FocusPrev,
        ZoomIn,
        ZoomOut,
        ExpandAll,
        CollapseAll,
        ChooseDir,
        TreePrev,
        TreeNext,
        TreeCollapse,
        TreeExpand,
        TreeToggle,
        TreePageUp,
        TreePageDown,
        TreeFirst,
        TreeLast,
        MapParent,
        MapChild,
        MapPrev,
        MapNext,
    ]
);

/// Tree row height. 1M rows * 16 px = 16M px, still exactly representable in
/// f32 (2^24 = 16.7M); larger rows lose pixel precision at the end of the list.
const ROW_H: f32 = PROTOCOL_ROW_H;
const TOOLBAR_H: f32 = 52.0;
const LEFT_W: f32 = PROTOCOL_TREE_W;
const HEADER_H: f32 = PROTOCOL_TREE_HEADER_H;
const NAME_COL: f32 = 0.0;
const SIZE_COL_W: f32 = 90.0;
const FILES_COL_W: f32 = 70.0;
const PAGE_ROWS: isize = 30;

const BG: u32 = 0x1b1d23;
const PANEL_BG: u32 = 0x23262e;
const HEADER_BG: u32 = 0x2c303a;
const HEADER_BG_FOCUS: u32 = 0x3a4256;
const SEL_BG: u32 = 0x3b5b92;
const HOVER_BG: u32 = 0x2f3440;
const FG: u32 = 0xdfe3ea;
const FG_DIM: u32 = 0x9aa3b2;
const ACCENT: u32 = 0xffd640;

/// Protocol v2 bench state. Frame start: top of `Spike::render`, before
/// `Script::step`. Frame end: the 1x1 `frame_end` canvas, the last element
/// painted (before `Scene::finish` and the renderer's draw).
struct Bench {
    script: Script,
    timer: FrameTimer,
    args: BenchArgs,
    done: bool,
}

struct Spike {
    s: SpikeState,
    tree_focus: FocusHandle,
    map_focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// Window position of the treemap pane (set while painting).
    map_origin: Point<Pixels>,
    /// Size of the treemap pane in pixels (set while painting).
    map_size: Size<Pixels>,
    /// Pointer position in window coordinates while it is over the treemap.
    mouse: Option<Point<Pixels>>,
    map_focused: bool,
    status: SharedString,
    bench: Option<Bench>,
    /// Header labels shaped once per layout run: (position in pane, line).
    labels: Vec<(Point<Pixels>, ShapedLine)>,
    labels_run: u64,
    process_start: Instant,
    first_frame_logged: bool,
}

fn rgba8(c: [u8; 4]) -> Rgba {
    Rgba {
        r: f32::from(c[0]) / 255.0,
        g: f32::from(c[1]) / 255.0,
        b: f32::from(c[2]) / 255.0,
        a: f32::from(c[3]) / 255.0,
    }
}

fn button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px_2()
        .py_0p5()
        .rounded_sm()
        .border_1()
        .border_color(rgb(0x4a5163))
        .bg(rgb(HEADER_BG))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(HEADER_BG_FOCUS)))
        .child(label)
}

impl Spike {
    fn new(
        state: SpikeState,
        bench: Option<BenchArgs>,
        process_start: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tree_focus = cx.focus_handle();
        let map_focus = cx.focus_handle();
        window.focus(&tree_focus);
        Self {
            s: state,
            tree_focus,
            map_focus,
            scroll: UniformListScrollHandle::new(),
            map_origin: point(px(LEFT_W), px(TOOLBAR_H)),
            map_size: Size::default(),
            mouse: None,
            map_focused: false,
            status: SharedString::default(),
            bench: bench.map(|args| Bench {
                script: Script::new(args.frames),
                timer: FrameTimer::new(),
                args,
                done: false,
            }),
            labels: Vec::new(),
            labels_run: 0,
            process_start,
            first_frame_logged: false,
        }
    }

    // ---- state helpers -------------------------------------------------

    fn scroll_to_row(&self, row: usize, strategy: ScrollStrategy) {
        self.scroll.scroll_to_item(row, strategy);
    }

    fn current_row(&self) -> Option<usize> {
        self.s.selected.and_then(|id| self.s.rows.index_of(id))
    }

    fn select_row_at(&mut self, ix: usize, strategy: ScrollStrategy, cx: &mut Context<Self>) {
        if let Some(id) = self.s.select_row(ix) {
            let row = self.s.rows.index_of(id).unwrap_or(ix);
            self.scroll_to_row(row, strategy);
        }
        cx.notify();
    }

    fn tree_move(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.s.rows.len() as isize;
        let target = match self.current_row() {
            None => 0,
            Some(c) => (c as isize + delta).clamp(0, n - 1),
        };
        let strategy = if delta < 0 {
            ScrollStrategy::Top
        } else {
            ScrollStrategy::Bottom
        };
        self.select_row_at(target as usize, strategy, cx);
    }

    fn sort_by(&mut self, key: SortKey, cx: &mut Context<Self>) {
        self.s.rows.set_sort(&self.s.tree, key);
        if let Some(row) = self.current_row() {
            self.scroll_to_row(row, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn after_map_select(&mut self, row: Option<usize>, cx: &mut Context<Self>) {
        if let Some(row) = row {
            self.scroll_to_row(row, ScrollStrategy::Center);
        }
        cx.notify();
    }

    // ---- actions -------------------------------------------------------

    fn on_tree_expand(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.current_row() else {
            self.tree_move(1, cx);
            return;
        };
        let row = self.s.rows.rows()[ix];
        if row.has_children && !row.expanded {
            self.s.rows.expand(&self.s.tree, row.id);
        } else if row.expanded {
            self.select_row_at(ix + 1, ScrollStrategy::Bottom, cx);
            return;
        }
        cx.notify();
    }

    fn on_tree_collapse(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.current_row() else { return };
        let row = self.s.rows.rows()[ix];
        if row.expanded {
            self.s.rows.collapse(&self.s.tree, row.id);
            cx.notify();
        } else if let Some(p) = self.s.tree.parent(row.id) {
            let row = self.s.select(p);
            self.scroll_to_row(row, ScrollStrategy::Top);
            cx.notify();
        }
    }

    fn on_tree_toggle(&mut self, cx: &mut Context<Self>) {
        if let Some(ix) = self.current_row() {
            self.s.rows.toggle(&self.s.tree, ix);
            cx.notify();
        }
    }

    fn toggle_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tree_focus.is_focused(window) {
            window.focus(&self.map_focus);
        } else {
            window.focus(&self.tree_focus);
        }
        cx.notify();
    }

    fn choose_dir(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(Ok(Some(paths))) => {
                        this.s.chosen_dir = paths.first().map(|p| p.display().to_string());
                        this.status = SharedString::default();
                    }
                    Ok(Ok(None)) => this.status = "chooser cancelled".into(),
                    Ok(Err(e)) => this.status = format!("chooser error: {e:#}").into(),
                    Err(_) => this.status = "chooser channel closed".into(),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ---- treemap input -------------------------------------------------

    fn local(&self, p: Point<Pixels>) -> (f32, f32) {
        (
            f32::from(p.x - self.map_origin.x),
            f32::from(p.y - self.map_origin.y),
        )
    }

    fn map_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let (x, y) = self.local(ev.position);
        self.s.hover_at(x, y);
        self.mouse = Some(ev.position);
        cx.notify();
    }

    fn map_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.map_focus);
        let (x, y) = self.local(ev.position);
        if let Some(id) = self.s.hover_at(x, y) {
            let row = self.s.select(id);
            self.scroll_to_row(row, ScrollStrategy::Center);
            if ev.click_count >= 2 {
                self.s.zoom_in();
            }
        }
        cx.notify();
    }

    fn map_move_sel(&mut self, dir: common::Direction, cx: &mut Context<Self>) {
        let row = self.s.move_selection(dir);
        self.after_map_select(row, cx);
    }

    /// Called from the treemap canvas prepaint: records the pane geometry and
    /// makes sure the layout for it exists.
    fn prepare_map(&mut self, bounds: Bounds<Pixels>, window: &Window) {
        self.map_origin = bounds.origin;
        self.map_size = bounds.size;
        self.map_focused = self.map_focus.is_focused(window);
        self.s.layout(PROTOCOL_PANE);
        if self.labels_run != self.s.layout_runs || self.labels.is_empty() {
            self.labels_run = self.s.layout_runs;
            self.labels = self.shape_labels(window);
        }
    }

    /// Shapes the header labels (shared selection rule) once per layout.
    fn shape_labels(&self, window: &Window) -> Vec<(Point<Pixels>, ShapedLine)> {
        let Some(layout) = self.s.cached_layout() else {
            return Vec::new();
        };
        let style = window.text_style();
        let font = style.font();
        let color: Hsla = rgb(0xe1e6f0).into();
        protocol_labels(layout)
            .into_iter()
            .filter_map(|i| {
                let cell = &layout.cells[i];
                let text = protocol_label_text(&self.s, cell.node?, cell.rect.w);
                if text.is_empty() {
                    return None;
                }
                let run = TextRun {
                    len: text.len(),
                    font: font.clone(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window.text_system().shape_line(
                    SharedString::from(text),
                    px(PROTOCOL_LABEL_FONT_PX),
                    &[run],
                    None,
                );
                Some((point(px(cell.rect.x + 2.0), px(cell.rect.y)), line))
            })
            .collect()
    }

    /// Called after the last element of a frame was painted: the hook where
    /// the frame is handed to the renderer.
    fn frame_end(&mut self, cx: &mut Context<Self>) {
        self.log_first_frame();
        let Some(b) = self.bench.as_mut() else { return };
        b.timer.end();
        if !b.done {
            return;
        }
        b.timer.observe(&self.s);
        let json = b.timer.to_json("gpui 0.2.2");
        print!("{json}");
        if let Some(out) = &b.args.out
            && let Err(e) = std::fs::write(out, &json)
        {
            eprintln!("cannot write {}: {e}", out.display());
        }
        eprintln!(
            "layout runs: {}, last layout {:.2} ms",
            self.s.layout_runs,
            self.s.last_layout_time.as_secs_f64() * 1e3
        );
        cx.quit();
    }

    /// Logged once, from the first frame: pane size, cell and row counts.
    fn log_first_frame(&mut self) {
        if self.first_frame_logged {
            return;
        }
        self.first_frame_logged = true;
        eprintln!(
            "protocol check: treemap pane {}x{} (expected {}x{}), root cells {}, rows {}; first frame {:.0} ms after process start",
            f32::from(self.map_size.width),
            f32::from(self.map_size.height),
            PROTOCOL_PANE.w,
            PROTOCOL_PANE.h,
            self.s.cached_layout().map_or(0, |l| l.cells.len()),
            self.s.rows.len(),
            self.process_start.elapsed().as_secs_f64() * 1e3,
        );
    }

    // ---- rendering -----------------------------------------------------

    fn row_el(&self, ix: usize, row: Row, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = &self.s.tree;
        let id = row.id;
        let selected = self.s.selected == Some(id);
        let name = SharedString::from(t.name(id).to_owned());
        let size_text = SharedString::from(format_size(t.size(id)));
        let files_text = SharedString::from(t.files(id).to_string());
        let marker = match (row.has_children, row.expanded) {
            (false, _) => "",
            (true, false) => ">",
            (true, true) => "v",
        };
        div()
            .id(ix)
            .h(px(ROW_H))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .text_size(px(12.0))
            .when(selected, |d| d.bg(rgb(SEL_BG)))
            .when(!selected, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    window.focus(&this.tree_focus);
                    this.select_row_at(ix, ScrollStrategy::Center, cx);
                    if ev.click_count >= 2 {
                        this.s.zoom_in();
                    }
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_row()
                    .items_center()
                    .pl(px(4.0 + 12.0 * f32::from(row.depth)))
                    .child(
                        div()
                            .id(("disclosure", ix))
                            .w(px(14.0))
                            .flex_none()
                            .text_color(rgb(FG_DIM))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                    window.focus(&this.tree_focus);
                                    this.s.rows.toggle(&this.s.tree, ix);
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            )
                            .child(marker),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(rgb(if row.has_children { FG } else { FG_DIM }))
                            .child(name),
                    ),
            )
            .child(
                div()
                    .w(px(SIZE_COL_W))
                    .flex_none()
                    .text_right()
                    .pr_2()
                    .child(size_text),
            )
            .child(
                div()
                    .w(px(FILES_COL_W))
                    .flex_none()
                    .text_right()
                    .pr_2()
                    .child(files_text),
            )
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let rows = self.s.rows.rows();
        let end = range.end.min(rows.len());
        let visible: Vec<(usize, Row)> =
            (range.start.min(end)..end).map(|i| (i, rows[i])).collect();
        visible
            .into_iter()
            .map(|(ix, row)| self.row_el(ix, row, cx))
            .collect()
    }

    fn header_cell(&self, id: &'static str, label: &'static str, active: bool) -> Stateful<Div> {
        let arrow = if active { " *" } else { "" };
        div()
            .id(id)
            .cursor_pointer()
            .child(SharedString::from(format!("{label}{arrow}")))
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let hover_text: SharedString = match self.s.hovered {
            Some(id) => format!(
                "{}  {}",
                self.s.tree.name(id),
                format_size(self.s.tree.size(id))
            )
            .into(),
            None => "".into(),
        };
        let chosen: SharedString = match (&self.s.chosen_dir, self.status.is_empty()) {
            (_, false) => self.status.clone(),
            (Some(d), true) => format!("chosen: {d}").into(),
            (None, true) => "no directory chosen".into(),
        };
        let crumbs = self.s.breadcrumb();
        let last = crumbs.len().saturating_sub(1);
        let mut crumb_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_color(rgb(FG_DIM));
        for (i, (id, name)) in crumbs.into_iter().enumerate() {
            let label = SharedString::from(name.to_owned());
            crumb_row = crumb_row.child(
                div()
                    .id(("crumb", i))
                    .cursor_pointer()
                    .when(i == last, |d| d.text_color(rgb(FG)))
                    .hover(|s| s.text_color(rgb(ACCENT)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.s.map_root = id;
                        this.s.history.clear();
                        cx.notify();
                    }))
                    .child(label),
            );
            if i != last {
                crumb_row = crumb_row.child(">");
            }
        }
        div()
            .h(px(TOOLBAR_H))
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .justify_center()
            .gap_1()
            .px_2()
            .bg(rgb(HEADER_BG))
            .text_size(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        button("choose", "Choose directory...").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.choose_dir(cx)),
                        ),
                    )
                    .child(button("expand-all", "Expand all").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.s.rows.expand_all(&this.s.tree);
                            cx.notify();
                        },
                    )))
                    .child(button("collapse-all", "Collapse all").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.s.rows.collapse_all(&this.s.tree);
                            cx.notify();
                        },
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(rgb(FG_DIM))
                            .child(chosen),
                    )
                    .child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_color(rgb(ACCENT))
                            .child(hover_text),
                    ),
            )
            .child(crumb_row)
    }

    fn tree_pane(&self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let focused = self.tree_focus.is_focused(window);
        let sort = self.s.rows.sort();
        let header = div()
            .h(px(HEADER_H))
            .w_full()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .bg(rgb(if focused { HEADER_BG_FOCUS } else { HEADER_BG }))
            .text_size(px(12.0))
            .text_color(rgb(FG))
            .child(
                self.header_cell("h-name", "Name", sort == SortKey::NameAsc)
                    .flex_1()
                    .pl(px(4.0 + NAME_COL))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.sort_by(SortKey::NameAsc, cx)
                    })),
            )
            .child(
                self.header_cell("h-size", "Size", sort == SortKey::SizeDesc)
                    .w(px(SIZE_COL_W))
                    .text_right()
                    .pr_2()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.sort_by(SortKey::SizeDesc, cx)
                    })),
            )
            .child(div().w(px(FILES_COL_W)).text_right().pr_2().child("Files"));
        let list = uniform_list(
            "rows",
            self.s.rows.len(),
            cx.processor(|this, range, _window, cx| this.render_rows(range, cx)),
        )
        .track_scroll(self.scroll.clone())
        .flex_1()
        .w_full();
        div()
            .id("tree-pane")
            .key_context("Tree")
            .track_focus(&self.tree_focus)
            .w(px(LEFT_W))
            .h(px(PROTOCOL_PANE.h))
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(PANEL_BG))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, _| window.focus(&this.tree_focus)),
            )
            .on_action(cx.listener(|this, _: &TreePrev, _, cx| this.tree_move(-1, cx)))
            .on_action(cx.listener(|this, _: &TreeNext, _, cx| this.tree_move(1, cx)))
            .on_action(cx.listener(|this, _: &TreePageUp, _, cx| this.tree_move(-PAGE_ROWS, cx)))
            .on_action(cx.listener(|this, _: &TreePageDown, _, cx| this.tree_move(PAGE_ROWS, cx)))
            .on_action(cx.listener(|this, _: &TreeFirst, _, cx| this.tree_move(isize::MIN / 2, cx)))
            .on_action(cx.listener(|this, _: &TreeLast, _, cx| this.tree_move(isize::MAX / 2, cx)))
            .on_action(cx.listener(|this, _: &TreeExpand, _, cx| this.on_tree_expand(cx)))
            .on_action(cx.listener(|this, _: &TreeCollapse, _, cx| this.on_tree_collapse(cx)))
            .on_action(cx.listener(|this, _: &TreeToggle, _, cx| this.on_tree_toggle(cx)))
            .child(header)
            .child(list)
    }

    fn map_pane(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let this_prepaint = cx.entity();
        let this_paint = cx.entity();
        let map = canvas(
            move |bounds, window, cx| {
                this_prepaint.update(cx, |t, _| t.prepare_map(bounds, window));
            },
            move |bounds, (), window, cx| {
                this_paint.update(cx, |t, cx| paint_map(t, bounds, window, cx));
            },
        )
        .size_full();
        div()
            .id("map-pane")
            .key_context("Treemap")
            .track_focus(&self.map_focus)
            .w(px(PROTOCOL_PANE.w))
            .h(px(PROTOCOL_PANE.h))
            .flex_none()
            .bg(rgb(BG))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| this.map_down(ev, window, cx)),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.map_move(ev, cx)))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered && this.bench.is_none() {
                    this.s.hovered = None;
                    this.mouse = None;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &MapParent, _, cx| {
                this.map_move_sel(common::Direction::Up, cx)
            }))
            .on_action(cx.listener(|this, _: &MapChild, _, cx| {
                this.map_move_sel(common::Direction::Down, cx)
            }))
            .on_action(cx.listener(|this, _: &MapPrev, _, cx| {
                this.map_move_sel(common::Direction::Left, cx)
            }))
            .on_action(cx.listener(|this, _: &MapNext, _, cx| {
                this.map_move_sel(common::Direction::Right, cx)
            }))
            .child(map)
    }

    fn tooltip(&self, window: &Window) -> Option<Div> {
        let id = self.s.hovered?;
        let mp = self.mouse?;
        let vp = window.viewport_size();
        let (w, h) = (190.0, 62.0);
        let mut x = f32::from(mp.x) + 14.0;
        let mut y = f32::from(mp.y) + 14.0;
        if x + w > f32::from(vp.width) {
            x = f32::from(mp.x) - 14.0 - w;
        }
        if y + h > f32::from(vp.height) {
            y = f32::from(mp.y) - 14.0 - h;
        }
        let mut d = div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .px_2()
            .py_1()
            .bg(rgb(0x0f1115))
            .border_1()
            .border_color(rgb(0x5a6378))
            .rounded_sm()
            .text_size(px(12.0))
            .text_color(rgb(FG));
        for line in self.s.tooltip(id).lines() {
            d = d.child(SharedString::from(line.to_owned()));
        }
        Some(d)
    }
}

/// Paints the treemap: all cells in one layer (one z-order for the whole
/// batch instead of a bounds-tree insert per quad), header labels, then
/// hover and selection overlays.
fn paint_map(t: &Spike, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let Some(layout) = t.s.cached_layout() else {
        return;
    };
    let o = bounds.origin;
    let cell_bounds =
        |r: &Rect| Bounds::new(point(o.x + px(r.x), o.y + px(r.y)), size(px(r.w), px(r.h)));
    window.paint_layer(bounds, |window| {
        for cell in &layout.cells {
            let c = cell_color(&t.s.tree, cell, false, false);
            let mut r = cell.rect;
            // Same border rule as the other prototypes: leaves are inset by
            // 0.5 px per side so the darker parent shows as a 1 px line.
            if !cell.is_dir && r.w > 3.0 && r.h > 3.0 {
                r = Rect::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0);
            }
            window.paint_quad(fill(cell_bounds(&r), rgba8(c)));
        }
    });
    let line_height = px(PROTOCOL_LABEL_FONT_PX + 2.0);
    for (pos, line) in &t.labels {
        if let Err(e) = line.paint(o + *pos, line_height, window, cx) {
            log::warn!("label paint failed: {e}");
        }
    }
    if let Some(i) = t.s.hovered.and_then(|h| layout.index_of(h)) {
        let white = Rgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.35,
        };
        window.paint_quad(fill(cell_bounds(&layout.cells[i].rect), white));
    }
    if let Some(i) = t.s.selected.and_then(|s| layout.index_of(s)) {
        let border: Hsla = rgb(ACCENT).into();
        window.paint_quad(quad(
            cell_bounds(&layout.cells[i].rect),
            px(0.0),
            Rgba::default(),
            px(2.0),
            border,
            BorderStyle::Solid,
        ));
    }
    if t.map_focused {
        let border: Hsla = rgb(0x6f8fd8).into();
        window.paint_quad(quad(
            bounds,
            px(0.0),
            Rgba::default(),
            px(2.0),
            border,
            BorderStyle::Solid,
        ));
    }
}

impl Render for Spike {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(b) = self.bench.as_mut() {
            // Frame start: before `Script::step`.
            b.timer.begin();
            let step = b.script.step(&mut self.s, PROTOCOL_PANE);
            b.done = step.done;
            self.scroll
                .scroll_to_item_strict(step.scroll_to_row, ScrollStrategy::Top);
            // The script moves the hover point in pane coordinates; show the
            // tooltip next to the hovered cell so it is part of the frame cost.
            self.mouse = self
                .s
                .hovered
                .zip(self.s.cached_layout())
                .and_then(|(id, l)| l.index_of(id).map(|i| l.cells[i].rect))
                .map(|r| {
                    point(
                        self.map_origin.x + px(r.x + r.w / 2.0),
                        self.map_origin.y + px(r.y + r.h / 2.0),
                    )
                });
            window.request_animation_frame();
        }

        let end_view = cx.entity();
        let frame_end = canvas(
            |_, _, _| (),
            move |_, (), _, cx| {
                end_view.update(cx, |t, cx| t.frame_end(cx));
            },
        )
        .absolute()
        .w(px(1.0))
        .h(px(1.0));

        div()
            .id("root")
            .key_context("Spike")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(FG))
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.toggle_focus(window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrev, window, cx| this.toggle_focus(window, cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                this.s.zoom_in();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                this.s.zoom_out();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ExpandAll, _, cx| {
                this.s.rows.expand_all(&this.s.tree);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CollapseAll, _, cx| {
                this.s.rows.collapse_all(&this.s.tree);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ChooseDir, _, cx| this.choose_dir(cx)))
            .child(self.toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .child(self.tree_pane(window, cx))
                    .child(self.map_pane(cx)),
            )
            .children(self.tooltip(window))
            .child(frame_end)
    }
}

fn main() {
    let process_start = Instant::now();
    if std::env::var_os("SPIKE_TRACE").is_some() {
        log::set_max_level(log::LevelFilter::Debug);
        if log::set_logger(&StderrLogger).is_err() {
            eprintln!("logger already set");
        }
    }
    let args = parse_args(std::env::args().skip(1));
    let state = protocol_state(args.nodes);
    eprintln!(
        "state generated: {} nodes in {:.0} ms",
        state.tree.len(),
        process_start.elapsed().as_secs_f64() * 1e3
    );
    let bench = args.bench.then(|| args.clone());

    Application::new().run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("secondary-q", Quit, None),
            KeyBinding::new("secondary-o", ChooseDir, None),
            KeyBinding::new("secondary-e", ExpandAll, None),
            KeyBinding::new("secondary-shift-e", CollapseAll, None),
            KeyBinding::new("tab", FocusNext, Some("Spike")),
            KeyBinding::new("shift-tab", FocusPrev, Some("Spike")),
            KeyBinding::new("enter", ZoomIn, Some("Spike")),
            KeyBinding::new("backspace", ZoomOut, Some("Spike")),
            KeyBinding::new("up", TreePrev, Some("Tree")),
            KeyBinding::new("down", TreeNext, Some("Tree")),
            KeyBinding::new("left", TreeCollapse, Some("Tree")),
            KeyBinding::new("right", TreeExpand, Some("Tree")),
            KeyBinding::new("space", TreeToggle, Some("Tree")),
            KeyBinding::new("pageup", TreePageUp, Some("Tree")),
            KeyBinding::new("pagedown", TreePageDown, Some("Tree")),
            KeyBinding::new("home", TreeFirst, Some("Tree")),
            KeyBinding::new("end", TreeLast, Some("Tree")),
            KeyBinding::new("up", MapParent, Some("Treemap")),
            KeyBinding::new("down", MapChild, Some("Treemap")),
            KeyBinding::new("left", MapPrev, Some("Treemap")),
            KeyBinding::new("right", MapNext, Some("Treemap")),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.set_menus(vec![Menu {
            name: "Disk Analyzer".into(),
            items: vec![MenuItem::action("Quit", Quit)],
        }]);
        // Fixed protocol window (1600x1000 logical px).
        let (win_w, win_h) = PROTOCOL_WINDOW;
        let bounds = Bounds::centered(None, size(px(win_w), px(win_h)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Disk Analyzer spike (GPUI)".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| Spike::new(state, bench, process_start, window, cx)),
        )
        .expect("failed to open the window");
        cx.activate(true);
    });
}

/// Minimal stderr logger so that GPUI's `log` output is visible (SPIKE_TRACE=1).
struct StderrLogger;

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
            || (metadata.target().starts_with("gpui") && metadata.level() <= log::Level::Debug)
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!(
                "[{}] {}: {}",
                record.level(),
                record.target(),
                record.args()
            );
        }
    }

    fn flush(&self) {}
}
