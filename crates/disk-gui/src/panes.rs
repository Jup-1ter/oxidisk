//! The panes of the main area and how they are arranged for a window size.

#![cfg_attr(
    not(test),
    expect(
        clippy::wildcard_imports,
        reason = "a child of the window module: it shares the private helpers of its parent"
    )
)]
#![expect(
    clippy::redundant_pub_crate,
    clippy::suboptimal_flops,
    reason = "private module with layout arithmetic that reads better than fused multiply-add"
)]

use super::*;
use crate::responsive::{
    Arrangement, MIN_MAP_HEIGHT, MIN_MAP_WIDTH, NAME_MIN, bottom_default_height, column_width,
    fitting_columns, tree_default_width,
};

/// Tab of the pane that holds the tree and the details when they share space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaneTab {
    Tree,
    Details,
}

/// Narrowest the details column may become.
const DETAILS_MIN_WIDTH: f32 = 240.0;

/// Width the details column starts with.
const DETAILS_DEFAULT_WIDTH: f32 = 300.0;

/// Narrowest the tree column may become.
const TREE_MIN_WIDTH: f32 = NAME_MIN + 120.0;

/// Sizes the user gave the panes; zero means "not chosen yet".
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PaneSizes {
    pub(crate) tree: f32,
    pub(crate) details: f32,
    pub(crate) bottom: f32,
}

/// Side of the window a panel is attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    Left,
    Right,
    Bottom,
}

/// Width of the grab area on a panel edge.
const GRAB: f32 = 6.0;

/// Cuts a pane of `size` points off `rest` and draws it.
///
/// The shell owns the geometry: `rest` is the free area, the pane takes its
/// `edge` and `rest` shrinks by exactly what was taken, so no pane can paint
/// into another. The size is clamped to `range` on every frame, so a shrinking
/// window can never push the treemap below its minimum, and a drag on the
/// inner edge changes it. `default` is used until the user has dragged.
#[expect(
    clippy::too_many_arguments,
    reason = "one call site per pane, all values differ"
)]
fn place_pane(
    ui: &mut egui::Ui,
    rest: &mut egui::Rect,
    edge: Edge,
    id: &str,
    size: &mut f32,
    range: (f32, f32),
    default: f32,
    frame: egui::Frame,
    contents: impl FnOnce(&mut egui::Ui),
) {
    let (min, max) = (range.0, range.1.max(range.0));
    if *size <= 0.0 {
        *size = default;
    }
    *size = size.clamp(min, max);
    let whole = *rest;
    let (pane, remainder) = match edge {
        Edge::Left => (
            egui::Rect::from_min_max(whole.min, egui::pos2(whole.left() + *size, whole.bottom())),
            egui::Rect::from_min_max(egui::pos2(whole.left() + *size, whole.top()), whole.max),
        ),
        Edge::Right => (
            egui::Rect::from_min_max(egui::pos2(whole.right() - *size, whole.top()), whole.max),
            egui::Rect::from_min_max(whole.min, egui::pos2(whole.right() - *size, whole.bottom())),
        ),
        Edge::Bottom => (
            egui::Rect::from_min_max(egui::pos2(whole.left(), whole.bottom() - *size), whole.max),
            egui::Rect::from_min_max(whole.min, egui::pos2(whole.right(), whole.bottom() - *size)),
        ),
    };
    *rest = remainder;
    paint_pane(ui, pane, frame, contents);
    let horizontal = edge != Edge::Bottom;
    let handle = match edge {
        Edge::Left => {
            egui::Rect::from_x_y_ranges(pane.right() - GRAB..=pane.right() + GRAB, pane.y_range())
        }
        Edge::Right => {
            egui::Rect::from_x_y_ranges(pane.left() - GRAB..=pane.left() + GRAB, pane.y_range())
        }
        Edge::Bottom => {
            egui::Rect::from_x_y_ranges(pane.x_range(), pane.top() - GRAB..=pane.top() + GRAB)
        }
    };
    let response = ui.interact(
        handle,
        ui.scope_id().with(("pane-resize", id)),
        Sense::drag(),
    );
    if response.hovered() || response.dragged() {
        ui.ctx().set_cursor_icon(if horizontal {
            egui::CursorIcon::ResizeHorizontal
        } else {
            egui::CursorIcon::ResizeVertical
        });
        let stroke = Stroke::new(2.0, ui.visuals().selection.bg_fill);
        match edge {
            Edge::Left => ui.painter().vline(pane.right(), pane.y_range(), stroke),
            Edge::Right => ui.painter().vline(pane.left(), pane.y_range(), stroke),
            Edge::Bottom => ui.painter().hline(pane.x_range(), pane.top(), stroke),
        };
    }
    if response.dragged() {
        let delta = response.drag_delta();
        *size = match edge {
            Edge::Left => *size + delta.x,
            Edge::Right => *size - delta.x,
            Edge::Bottom => *size - delta.y,
        }
        .clamp(min, max);
    }
}

/// Paints `frame` over exactly `rect` and lays `contents` out inside it,
/// clipped to it.
fn paint_pane(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    frame: egui::Frame,
    contents: impl FnOnce(&mut egui::Ui),
) {
    ui.painter()
        .rect(rect, 0.0, frame.fill, frame.stroke, StrokeKind::Inside);
    let inner = rect - frame.inner_margin;
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        ui.set_clip_rect(ui.clip_rect().intersect(rect));
        contents(ui);
    });
}

/// Width of the legend swatches.
const SWATCH: f32 = 10.0;

impl Gui {
    /// Places the panes for the current window size.
    pub(crate) fn main_area(
        &mut self,
        ui: &mut egui::Ui,
        tokens: theme::Tokens,
        arrangement: Arrangement,
    ) {
        let window = ui.ctx().content_rect().size();
        let scanned = self.app.state().snapshot.is_some();
        let tree = self.show_tree && scanned;
        let details = self.show_details && scanned;
        let frame = theme::pane_frame(tokens);
        let mut rest = ui.available_rect_before_wrap();
        match arrangement {
            Arrangement::Wide => {
                if details {
                    let room =
                        (rest.width() - if tree { TREE_MIN_WIDTH } else { 0.0 } - MIN_MAP_WIDTH)
                            .max(DETAILS_MIN_WIDTH);
                    let mut size = self.sizes.details;
                    place_pane(
                        ui,
                        &mut rest,
                        Edge::Right,
                        "details",
                        &mut size,
                        (DETAILS_MIN_WIDTH, room),
                        DETAILS_DEFAULT_WIDTH,
                        frame,
                        |ui| {
                            Self::pane_title(ui, text::en(text::Msg::Details));
                            self.details_contents(ui);
                        },
                    );
                    self.sizes.details = size;
                }
                if tree {
                    let room = (rest.width() - MIN_MAP_WIDTH).max(TREE_MIN_WIDTH);
                    let mut size = self.sizes.tree;
                    place_pane(
                        ui,
                        &mut rest,
                        Edge::Left,
                        "tree",
                        &mut size,
                        (TREE_MIN_WIDTH, room),
                        tree_default_width(window.x),
                        frame,
                        |ui| {
                            let mut commands = Vec::new();
                            self.tree_contents(ui, &mut commands);
                            self.run_pane_commands(commands);
                        },
                    );
                    self.sizes.tree = size;
                }
            }
            Arrangement::Medium => {
                if tree || details {
                    let room = (rest.width() - MIN_MAP_WIDTH).max(TREE_MIN_WIDTH);
                    let mut size = self.sizes.tree;
                    place_pane(
                        ui,
                        &mut rest,
                        Edge::Left,
                        "tabs",
                        &mut size,
                        (TREE_MIN_WIDTH, room),
                        tree_default_width(window.x),
                        frame,
                        |ui| self.tabbed_contents(ui),
                    );
                    self.sizes.tree = size;
                }
            }
            Arrangement::Compact => {
                if tree || details {
                    let room = (rest.height() - MIN_MAP_HEIGHT).max(120.0);
                    let mut size = self.sizes.bottom;
                    place_pane(
                        ui,
                        &mut rest,
                        Edge::Bottom,
                        "tabs-bottom",
                        &mut size,
                        (100.0, room),
                        bottom_default_height(window.y),
                        frame,
                        |ui| self.tabbed_contents(ui),
                    );
                    self.sizes.bottom = size;
                }
            }
        }
        self.map_pane(ui, tokens, rest);
    }

    /// Tree and details behind tabs, for arrangements without a details column.
    fn tabbed_contents(&mut self, ui: &mut egui::Ui) {
        let (tree, details) = (self.show_tree, self.show_details);
        if !tree {
            self.tab = PaneTab::Details;
        } else if !details {
            self.tab = PaneTab::Tree;
        }
        if tree && details {
            ui.horizontal(|ui| {
                for (tab, label) in [
                    (PaneTab::Tree, text::en(text::Msg::TabTree)),
                    (PaneTab::Details, text::en(text::Msg::TabDetails)),
                ] {
                    if theme::chip(ui, self.tab == tab, label).clicked() {
                        self.tab = tab;
                        if tab == PaneTab::Details {
                            self.last_details = None;
                        }
                    }
                }
            });
            ui.add_space(2.0);
        }
        match self.tab {
            PaneTab::Tree => {
                let mut commands = Vec::new();
                self.tree_contents(ui, &mut commands);
                self.run_pane_commands(commands);
            }
            PaneTab::Details => self.details_contents(ui),
        }
    }

    /// Applies the commands a pane collected while it drew.
    pub(crate) fn run_pane_commands(&mut self, commands: Vec<Command>) {
        for command in commands {
            // The primary selection may not have changed, so the tree table
            // would skip its scroll; a reveal must always bring the row into
            // view (TREE-002, MAP-006).
            if matches!(command, Command::RevealInTree(_)) {
                self.last_tree_scroll = None;
            }
            self.app.handle(command);
        }
    }

    /// A pane heading in the same style as the treemap header.
    fn pane_title(ui: &mut egui::Ui, title: &str) {
        ui.label(egui::RichText::new(title).strong().size(14.0));
        ui.add_space(2.0);
    }

    // ---- tree ----------------------------------------------------------

    /// Tree toolbar and table.
    fn tree_contents(&mut self, ui: &mut egui::Ui, commands: &mut Vec<Command>) {
        if self.app.state().snapshot.is_none() {
            Self::pane_title(ui, text::en(text::Msg::TreeView));
            ui.label(
                egui::RichText::new(text::en(text::Msg::NoSnapshotHint))
                    .color(ui.visuals().weak_text_color()),
            );
            return;
        }
        ui.horizontal(|ui| {
            if let Some(root) = self.app.state().view_root
                && ui
                    .button(text::en(text::Msg::ExpandAll))
                    .on_hover_text(text::en(text::Msg::ExpandAllHint))
                    .clicked()
            {
                commands.push(Command::ExpandAll(root));
            }
            let columns = self.app.state().settings.tree_columns.clone();
            let order = columns.order();
            ui.menu_button(text::en(text::Msg::Columns), |ui| {
                for (index, &column) in order.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let mut visible = columns.is_visible(column);
                        if ui.checkbox(&mut visible, column_meta(column).0).changed() {
                            commands.push(Command::SetColumnVisible { column, visible });
                        }
                        if ui
                            .add_enabled(
                                index > 0,
                                egui::Button::new(text::en(text::Msg::MoveColumnLeft)),
                            )
                            .clicked()
                        {
                            commands.push(Command::MoveColumn { column, left: true });
                        }
                        if ui
                            .add_enabled(
                                index + 1 < order.len(),
                                egui::Button::new(text::en(text::Msg::MoveColumnRight)),
                            )
                            .clicked()
                        {
                            commands.push(Command::MoveColumn {
                                column,
                                left: false,
                            });
                        }
                    });
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(text::rows(self.app.state().tree.rows().len()))
                        .color(ui.visuals().weak_text_color()),
                );
            });
        });
        ui.add_space(2.0);
        self.tree_table(ui, commands);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one row closure per visible row; a split would repeat the column setup"
    )]
    fn tree_table(&mut self, ui: &mut egui::Ui, commands: &mut Vec<Command>) {
        let state = self.app.state();
        let (sort_column, sort_order) = state.tree.sort();
        let row_count = state.tree.rows().len();
        let primary = state.selection.primary();
        let accent = ui.visuals().selection.bg_fill;
        let cleanup = self.app.cleanup_available();
        let scroll_to = primary
            .filter(|id| Some(*id) != self.last_tree_scroll)
            .and_then(|id| state.tree.row_of(id));
        let available = ui.available_width() - ui.spacing().scroll.allocated_width();
        let columns: Vec<(TreeColumn, &'static str)> =
            fitting_columns(&state.settings.tree_columns.visible(), available)
                .into_iter()
                .map(|column| (column, column_meta(column).0))
                .collect();
        let available_height = ui.available_height();
        let pane_rect = ui.max_rect();
        let header_bottom = ui.cursor().top() + HEADER_HEIGHT;
        let modifiers = ui.input(|input| input.modifiers);
        let mut table = TableBuilder::new(ui)
            .id_salt("tree-table")
            .sense(Sense::click())
            .animate_scrolling(false)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
        for &(column, _) in &columns {
            table = table.column(if column == TreeColumn::Name {
                ExtraColumn::remainder().at_least(NAME_MIN).clip(true)
            } else {
                ExtraColumn::exact(column_width(column)).clip(true)
            });
        }
        let mut table = table.max_scroll_height(available_height);
        if let Some(row) = scroll_to {
            table = table.scroll_to_row(row, None);
        }
        table
            .header(HEADER_HEIGHT, |mut header| {
                for &(column, title) in &columns {
                    header.col(|ui| {
                        let active = column == sort_column;
                        let response = ui.add(egui::Button::new(title).frame(false).truncate());
                        if active {
                            let (rect, _) =
                                ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
                            paint_triangle(
                                ui.painter(),
                                rect.center(),
                                sort_order == Order::Ascending,
                                ui.visuals().text_color(),
                            );
                        }
                        if response.clicked() {
                            let order = if active {
                                match sort_order {
                                    Order::Ascending => Order::Descending,
                                    Order::Descending => Order::Ascending,
                                }
                            } else {
                                default_order(column)
                            };
                            commands.push(Command::SortBy(column, order));
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(ROW_HEIGHT, row_count, |mut row| {
                    let index = row.index();
                    let Some(row_data) = self
                        .app
                        .state()
                        .tree
                        .rows_in(index..index + 1)
                        .first()
                        .copied()
                    else {
                        return;
                    };
                    let state = self.app.state();
                    let Some(snapshot) = state.snapshot.as_deref() else {
                        return;
                    };
                    let id = row_data.id;
                    let Some(node) = snapshot.node(id) else {
                        return;
                    };
                    let is_dir = node.kind() == NodeKind::Dir;
                    let is_package = is_dir && self.app.is_package(id);
                    row.set_selected(state.selection.contains(id));
                    let highlight = if state.search.is_match(id) {
                        Some(with_alpha(accent, 60))
                    } else if state.search.is_ancestor_of_match(id) {
                        Some(with_alpha(accent, 22))
                    } else {
                        None
                    };
                    let mut toggled = false;
                    for &(column, _) in &columns {
                        row.col(|ui| {
                            toggled |= tree_cell(
                                ui,
                                &state.tree,
                                snapshot,
                                row_data,
                                is_package,
                                column,
                                highlight,
                                commands,
                            );
                        });
                    }
                    let response = row.response();
                    let path = snapshot.node_path(id);
                    let marked = path.as_ref().is_some_and(|path| self.app.is_marked(path));
                    entry_context_menu(&response, Some(id), path, marked, cleanup, false, commands);
                    if response.clicked() && !toggled {
                        commands.push(Command::SetFocus(Pane::Tree));
                        commands.push(Command::SelectId(id, select_mode(modifiers)));
                    }
                    if response.double_clicked() && is_dir {
                        commands.push(Command::ZoomTo(id));
                    }
                });
            });
        if self.app.state().focus == Pane::Tree {
            let strip = egui::Rect::from_min_max(
                egui::pos2(pane_rect.left(), header_bottom),
                pane_rect.max,
            );
            theme::focus_strip(ui, strip, 0.0);
        }
        self.last_tree_scroll = primary;
    }

    // ---- details -------------------------------------------------------

    /// The details of the primary selection (DET-001).
    pub(crate) fn details_contents(&self, ui: &mut egui::Ui) {
        let state = self.app.state();
        let Some(node) = state.details.node else {
            ui.label(
                egui::RichText::new(text::en(text::Msg::NoSelectionDetails))
                    .color(ui.visuals().weak_text_color()),
            );
            return;
        };
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(snapshot) = &state.snapshot {
                    if let Some(name) = snapshot.name(node) {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(name.to_string_lossy())
                                    .strong()
                                    .size(15.0),
                            )
                            .wrap(),
                        );
                    }
                    if let Some(path) = snapshot.path(node) {
                        let path = path.display().to_string();
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(path.as_str())
                                    .color(ui.visuals().weak_text_color()),
                            )
                            .wrap(),
                        );
                    }
                }
                ui.add_space(4.0);
                if state.details.loading {
                    ui.spinner();
                }
                if state.details.stale {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        text::en(text::Msg::StaleDetails),
                    );
                }
                if let Some(error) = &state.details.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                if let Some(details) = &state.details.details {
                    egui::Grid::new("details-grid")
                        .num_columns(2)
                        .striped(true)
                        .show(ui, |ui| {
                            row(
                                ui,
                                text::en(text::Msg::Kind),
                                text::entry_kind(details.kind).to_owned(),
                            );
                            if self.app.is_package(node) {
                                row(
                                    ui,
                                    text::en(text::Msg::Package),
                                    text::en(text::Msg::Yes).to_owned(),
                                );
                            }
                            row(
                                ui,
                                text::en(text::Msg::Apparent),
                                format::bytes(details.apparent),
                            );
                            if let Some(allocated) = details.allocated {
                                row(ui, text::en(text::Msg::Allocated), format::bytes(allocated));
                            }
                            if let Some(mode) = details.mode {
                                row(ui, text::en(text::Msg::Mode), format!("{mode:o}"));
                            }
                            if let (Some(uid), Some(gid)) = (details.uid, details.gid) {
                                row(ui, text::en(text::Msg::Owner), format!("{uid}:{gid}"));
                            }
                            if let Some(count) = details.link_count {
                                row(ui, text::en(text::Msg::Links), count.to_string());
                            }
                            row_time(ui, text::Msg::Modified, details.mtime);
                            row_time(ui, text::Msg::Created, details.birth);
                            row_time(ui, text::Msg::Changed, details.ctime);
                            if let Some(file_id) = details.file_id {
                                row(ui, text::en(text::Msg::Identity), format!("{file_id:?}"));
                            }
                            if let Some(target) = &details.symlink_target {
                                row(
                                    ui,
                                    text::en(text::Msg::Target),
                                    target.display().to_string(),
                                );
                            }
                        });
                }
            });
    }

    // ---- treemap -------------------------------------------------------

    /// The central pane: treemap with its header and legend, or the start view.
    fn map_pane(&mut self, ui: &mut egui::Ui, tokens: theme::Tokens, rect: egui::Rect) {
        let mut commands = Vec::new();
        paint_pane(ui, rect, theme::pane_frame(tokens), |ui| {
            if self.app.state().snapshot.is_none() {
                self.start_view(ui, tokens);
                return;
            }
            self.map_header(ui);
            if self.show_legend && ui.available_height() > 330.0 {
                self.map_legend(ui);
            }
            ui.add_space(2.0);
            self.map_contents(ui, &mut commands);
        });
        self.run_pane_commands(commands);
    }

    /// Area metric and colour scheme: properties of this pane only.
    fn map_header(&mut self, ui: &mut egui::Ui) {
        let state = self.app.state();
        let (metric, colour, older_than) =
            (state.map.metric, state.map.colour, state.map.older_than);
        let mut commands = Vec::new();
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(text::en(text::Msg::MapSizeBy))
                    .color(ui.visuals().weak_text_color()),
            );
            let mut next = metric;
            egui::ComboBox::from_id_salt("metric")
                .selected_text(text::metric_label(metric, older_than))
                .show_ui(ui, |ui| {
                    for option in METRICS {
                        ui.selectable_value(
                            &mut next,
                            option,
                            text::metric_label(option, older_than),
                        );
                    }
                });
            if next != metric {
                commands.push(Command::SetMetric(next));
            }
            if metric == Metric::OlderThan {
                let mut bound = older_than;
                egui::ComboBox::from_id_salt("older-than")
                    .selected_text(text::age_bound(older_than))
                    .show_ui(ui, |ui| {
                        for index in 0..=MAX_OLDER_THAN {
                            ui.selectable_value(&mut bound, index, text::age_bound(index));
                        }
                    });
                if bound != older_than {
                    commands.push(Command::SetOlderThan(bound));
                }
            }
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(text::en(text::Msg::MapColourBy))
                    .color(ui.visuals().weak_text_color()),
            );
            let mut next = colour;
            egui::ComboBox::from_id_salt("colour")
                .selected_text(text::colour(colour))
                .show_ui(ui, |ui| {
                    for option in COLOURS {
                        ui.selectable_value(&mut next, option, text::colour(option));
                    }
                });
            if next != colour {
                commands.push(Command::SetColourScheme(next));
            }
        });
        for command in commands {
            self.app.handle(command);
        }
    }

    /// What the treemap colours mean for the chosen scheme (MAP-008).
    fn map_legend(&self, ui: &mut egui::Ui) {
        let tokens = theme::Tokens::of(ui.visuals());
        let palette = tokens.map_palette();
        let state = self.app.state();
        let incomplete = state
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.summary().incomplete);
        let marked = !self.app.marks().is_empty();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(10.0, 2.0);
            match state.map.colour {
                ColourScheme::Type => {
                    legend_entry(ui, palette.directory, text::en(text::Msg::MapDirectory));
                    for (category, colour) in disk_app::Category::ALL.iter().zip(palette.categories)
                    {
                        legend_entry(ui, colour, category.label());
                    }
                }
                ColourScheme::Age => {
                    for (index, colour) in palette.age.iter().enumerate() {
                        legend_entry(ui, *colour, disk_app::BUCKET_LABELS[index]);
                    }
                    legend_entry(ui, palette.unknown_age, text::en(text::Msg::MapUnknownAge));
                }
                ColourScheme::Depth => {
                    for colour in palette.depth.iter().take(4) {
                        legend_swatch(ui, *colour);
                    }
                    ui.label(
                        egui::RichText::new(text::en(text::Msg::MapDepthLegend))
                            .small()
                            .color(tokens.muted),
                    );
                }
            }
            if marked {
                legend_entry(ui, palette.marked, text::en(text::Msg::MapMarked));
            }
            if incomplete {
                legend_entry(ui, palette.incomplete, text::en(text::Msg::MapIncomplete));
            }
        });
    }

    // ---- start view ----------------------------------------------------

    /// Welcome, ready and progress views of a window without a snapshot.
    ///
    /// The view scrolls, so a long list of mounts never gets cut off.
    fn start_view(&mut self, ui: &mut egui::Ui, tokens: theme::Tokens) {
        if self.places.is_none() {
            self.places = Some(self.app.places());
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let width = ui.available_width().min(START_MAX_WIDTH);
                let margin = ((ui.available_width() - width) * 0.5).max(0.0);
                ui.add_space((ui.available_height() * 0.08).min(48.0));
                ui.horizontal_top(|ui| {
                    ui.add_space(margin);
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        self.start_card(ui, tokens, width);
                    });
                });
                ui.add_space(12.0);
            });
    }

    #[expect(
        clippy::too_many_lines,
        reason = "three states of one card: scanning, ready and welcome"
    )]
    fn start_card(&mut self, ui: &mut egui::Ui, tokens: theme::Tokens, width: f32) {
        let state = self.app.state();
        let running = matches!(state.scan, ScanStatus::Running { .. });
        if running {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    egui::RichText::new(text::en(text::Msg::ScanningHeading))
                        .strong()
                        .size(18.0),
                );
            });
            if let ScanStatus::Running {
                progress: Some(progress),
            } = &state.scan
            {
                ui.add_space(6.0);
                ui.label(text::counts(progress.files, progress.dirs, progress.errors));
                ui.label(text::sizes(
                    &format::bytes(progress.apparent_bytes),
                    &format::bytes(progress.allocated_bytes),
                ));
                ui.label(format::duration(progress.elapsed));
            }
            ui.add_space(6.0);
            ui.label(egui::RichText::new(text::en(text::Msg::ScanningHint)).color(tokens.muted));
            ui.add_space(10.0);
            if theme::primary_button(ui, true, text::en(text::Msg::Cancel)).clicked() {
                self.app.handle(Command::CancelScan);
            }
            return;
        }
        let root = state.root.clone();
        if let Some(root) = root {
            ui.label(
                egui::RichText::new(text::en(text::Msg::ReadyToScan))
                    .strong()
                    .size(18.0),
            );
            ui.add(
                egui::Label::new(
                    egui::RichText::new(root.display().to_string()).color(tokens.muted),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if theme::primary_button(ui, true, text::en(text::Msg::ScanNow)).clicked() {
                    self.app.handle(Command::StartScan);
                }
                ui.label(
                    egui::RichText::new(text::en(text::Msg::ReadyToScanHint)).color(tokens.muted),
                );
            });
        } else {
            ui.label(
                egui::RichText::new(text::en(text::Msg::WelcomeTitle))
                    .strong()
                    .size(20.0),
            );
            ui.add_space(2.0);
            ui.label(egui::RichText::new(text::en(text::Msg::WelcomeHint)).color(tokens.muted));
        }
        if let ScanStatus::Failed(message) = &self.app.state().scan {
            ui.add_space(6.0);
            ui.colored_label(ui.visuals().error_fg_color, text::scan_failed(message));
        }
        ui.add_space(14.0);
        ui.label(
            egui::RichText::new(text::en(text::Msg::WelcomePlaces))
                .small()
                .color(tokens.muted),
        );
        let places = self.places.clone().unwrap_or_default();
        if places.is_empty() {
            ui.label(egui::RichText::new(text::en(text::Msg::WelcomeNoPlaces)).color(tokens.muted));
        }
        let columns = place_columns(width);
        let gap = ui.spacing().item_spacing.x;
        let count = f32::from(u8::try_from(columns).unwrap_or(1));
        let tile = (width - gap * (count - 1.0)) / count;
        let mut clicked = None;
        for chunk in places.chunks(columns) {
            ui.horizontal(|ui| {
                for place in chunk {
                    if place_tile(ui, place, tokens, tile).clicked() {
                        clicked = Some(place.path.clone());
                    }
                }
            });
        }
        if let Some(path) = clicked {
            self.start_root(path);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let idle = !self.dialog_pending();
            if ui
                .add_enabled(idle, egui::Button::new(text::en(text::Msg::WelcomeOther)))
                .clicked()
            {
                self.choose_directory();
            }
            if ui
                .add_enabled(
                    idle && !self.app.persist_pending(),
                    egui::Button::new(text::en(text::Msg::WelcomeLoad)),
                )
                .clicked()
            {
                self.load_snapshot();
            }
        });
    }
}

/// A coloured square.
fn legend_swatch(ui: &mut egui::Ui, colour: disk_app::map::Rgb) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(SWATCH, SWATCH), Sense::hover());
    ui.painter().rect_filled(rect, 2.0, color32(colour));
}

/// A swatch followed by its meaning, as one unit so a wrapping row can break
/// between entries but never inside one.
fn legend_entry(ui: &mut egui::Ui, colour: disk_app::map::Rgb, label: &str) {
    let ink = ui.visuals().text_color();
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(11.5), ink);
    let size = egui::vec2(SWATCH + 4.0 + galley.size().x, galley.size().y.max(SWATCH));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let swatch = egui::Rect::from_min_size(
        egui::pos2(rect.left(), rect.center().y - SWATCH * 0.5),
        egui::vec2(SWATCH, SWATCH),
    );
    ui.painter().rect_filled(swatch, 2.0, color32(colour));
    ui.painter().galley(
        egui::pos2(
            rect.left() + SWATCH + 4.0,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        ink,
    );
}

/// Widest the start view's content grows.
const START_MAX_WIDTH: f32 = 960.0;

/// Narrowest a place tile is allowed to be.
const TILE_MIN_WIDTH: f32 = 220.0;

/// Number of place tiles per row for content `width` points wide.
pub(crate) fn place_columns(width: f32) -> usize {
    let gap = 8.0;
    let fit = ((width + gap) / (TILE_MIN_WIDTH + gap)).floor();
    match fit {
        ..2.0 => 1,
        ..3.0 => 2,
        ..4.0 => 3,
        _ => 4,
    }
}

/// One place of the start view as a tile with its name and details.
fn place_tile(
    ui: &mut egui::Ui,
    place: &disk_app::Place,
    tokens: theme::Tokens,
    width: f32,
) -> egui::Response {
    let detail = match &place.kind {
        disk_app::PlaceKind::Home => place.path.display().to_string(),
        disk_app::PlaceKind::Filesystem { fs_type, network } => {
            if *network {
                format!("{fs_type} · {}", text::en(text::Msg::NetworkFilesystem))
            } else {
                fs_type.clone()
            }
        }
    };
    let label = match &place.kind {
        disk_app::PlaceKind::Home => {
            format!("{} ({})", text::en(text::Msg::HomeLabel), place.label)
        }
        disk_app::PlaceKind::Filesystem { .. } => place.label.clone(),
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 52.0), Sense::click());
    let fill = if response.hovered() {
        tokens.raised
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect(
        rect,
        4.0,
        fill,
        Stroke::new(1.0, tokens.border),
        StrokeKind::Inside,
    );
    let inner = rect.shrink2(egui::vec2(10.0, 6.0));
    let clipped = ui.painter().with_clip_rect(inner);
    clipped.text(
        inner.left_top(),
        Align2::LEFT_TOP,
        label,
        FontId::proportional(14.0),
        tokens.text,
    );
    clipped.text(
        inner.left_bottom(),
        Align2::LEFT_BOTTOM,
        detail,
        FontId::proportional(12.0),
        tokens.muted,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: UX-001
    #[test]
    fn tiles_follow_the_width() {
        assert_eq!(place_columns(150.0), 1);
        assert_eq!(place_columns(460.0), 2);
        assert_eq!(place_columns(700.0), 3);
        assert_eq!(place_columns(START_MAX_WIDTH), 4);
        assert_eq!(place_columns(5000.0), 4);
    }
}
