//! Thin egui front end (GUI-002, ADR-0008, ADR-0015).
//!
//! The crate contains layout wiring and input only: every decision comes from
//! [`disk_app`], which is driven with [`Command`]s. The shell has the toolbar,
//! the tree table, the treemap, the status bar and the details panel.

pub mod bench;
pub mod format;
#[cfg(target_os = "macos")]
mod macos;
pub mod platform;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use disk_app::text;
use disk_app::tree::percent_of_parent;
use disk_app::{
    App, ColourScheme, Command, Direction, Metric, Order, Pane, Platform, ScanStatus, SelectMode,
    Waker,
};
use disk_app::{Column as TreeColumn, Overlay};
use disk_core::snapshot::{NodeId, NodeKind};
use disk_treemap::{CellKind, Layout, Point, Rect as LayoutRect};
use eframe::egui::{self, Align2, Color32, FontId, Panel, Pos2, Sense, Shape, Stroke, StrokeKind};
use egui_extras::{Column as ExtraColumn, TableBuilder};

pub use platform::platform;

const METRICS: [Metric; 3] = [Metric::Allocated, Metric::Apparent, Metric::Files];
const COLOURS: [ColourScheme; 3] = [ColourScheme::Type, ColourScheme::Age, ColourScheme::Depth];

/// Row height of the tree table in points (TREE-003).
const ROW_HEIGHT: f32 = 16.0;
/// Indentation of one tree level.
const INDENT: f32 = 12.0;
/// Header height of the tree table.
const HEADER_HEIGHT: f32 = 20.0;

/// Columns of the tree view (TREE-001): key, title, initial width.
const COLUMNS: [(TreeColumn, &str, f32); 8] = [
    (TreeColumn::Name, "Name", 220.0),
    (TreeColumn::Type, "Type", 60.0),
    (TreeColumn::Allocated, "Allocated", 80.0),
    (TreeColumn::Apparent, "Apparent", 80.0),
    (TreeColumn::Percentage, "%", 50.0),
    (TreeColumn::Files, "Files", 50.0),
    (TreeColumn::Directories, "Dirs", 50.0),
    (TreeColumn::Modified, "Modified", 140.0),
];

/// The application window.
pub struct Gui {
    app: App,
    search: String,
    show_details: bool,
    /// Set by the search shortcut and consumed by the toolbar.
    focus_search: bool,
    /// Node whose details were last requested.
    last_details: Option<NodeId>,
    /// Primary selection the tree last scrolled to.
    last_tree_scroll: Option<NodeId>,
    /// Cached treemap mesh and header labels for one layout.
    mesh: Option<MeshCache>,
    /// Bounds of the last treemap layout, for the benchmark report.
    last_map_bounds: Option<LayoutRect>,
    /// Synthetic hover position in 0..1 pane coordinates (benchmark only).
    scripted_hover: Option<(f32, f32)>,
    /// Active benchmark run, if started with `--bench`.
    bench: Option<bench::BenchRun>,
    /// Native application menu (macOS only, MAC-007).
    #[cfg(target_os = "macos")]
    menu: Option<macos::MacMenu>,
}

/// Cached drawing of one layout: fills and header labels.
struct MeshCache {
    layout: Arc<Layout<NodeId>>,
    origin: Pos2,
    colour: ColourScheme,
    mesh: Arc<egui::Mesh>,
    labels: Vec<Shape>,
}

impl Gui {
    /// Builds the window around a headless [`App`].
    #[must_use]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        platform: Platform,
        options: Option<bench::BenchOptions>,
    ) -> Self {
        let waker: Waker = {
            let ctx = cc.egui_ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        #[cfg(target_os = "macos")]
        let menu_ctx = cc.egui_ctx.clone();
        let app = App::new(platform, waker);
        let state = app.state();
        let bench_mode = options.is_some();
        let mut gui = Self {
            search: state.search.text.clone(),
            show_details: !bench_mode,
            focus_search: false,
            last_details: None,
            last_tree_scroll: None,
            mesh: None,
            last_map_bounds: None,
            scripted_hover: None,
            bench: options.map(bench::BenchRun::new),
            app,
            #[cfg(target_os = "macos")]
            menu: macos::MacMenu::new(&menu_ctx),
        };
        if bench_mode {
            // The synthetic backend ignores the path and returns the snapshot.
            gui.app.handle(Command::ChooseRoot(PathBuf::from("/bench")));
            gui.app.handle(Command::StartScan);
        }
        gui
    }

    /// The application state, for tests and diagnostics.
    #[must_use]
    pub const fn app(&self) -> &App {
        &self.app
    }
}

impl eframe::App for Gui {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.app.poll();
        #[cfg(target_os = "macos")]
        self.menu_events(&ctx);
        self.bench_frame(&ctx);
        self.shortcuts(&ctx);
        self.toolbar(ui);
        self.fda_banner(ui);
        self.status_bar(ui);
        if self.show_details {
            self.details_panel(ui);
            self.request_details();
        }
        self.tree_panel(ui);
        self.map_panel(ui);
        if self.bench.is_some() {
            ctx.request_repaint();
        }
    }
}

impl Gui {
    fn shortcuts(&mut self, ctx: &egui::Context) {
        let open = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::O);
        if ctx.input_mut(|input| input.consume_shortcut(&open)) {
            self.choose_directory();
        }
        let find = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::F);
        if ctx.input_mut(|input| input.consume_shortcut(&find)) {
            self.focus_search = true;
        }
        let quit = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Q);
        if ctx.input_mut(|input| input.consume_shortcut(&quit)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        // Only a text field owns the navigation keys; a focused table row or
        // button must not stop the keyboard from driving the panes.
        if ctx.text_edit_focused() {
            return;
        }
        // Navigation history (MAP-006).
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::ALT, egui::Key::ArrowLeft)) {
            self.app.handle(Command::Back);
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::ALT, egui::Key::ArrowRight)) {
            self.app.handle(Command::Forward);
        }
        // Pane focus (MAP-007).
        if ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                | input.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab)
        }) {
            let next = match self.app.state().focus {
                Pane::Tree => Pane::Map,
                Pane::Map => Pane::Tree,
            };
            self.app.handle(Command::SetFocus(next));
        }
        for (key, direction) in [
            (egui::Key::ArrowUp, Direction::Up),
            (egui::Key::ArrowDown, Direction::Down),
            (egui::Key::ArrowLeft, Direction::Left),
            (egui::Key::ArrowRight, Direction::Right),
        ] {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key)) {
                self.app.handle(Command::MoveSelection(direction));
            }
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
            self.zoom_to_selection();
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)) {
            self.app.handle(Command::ZoomOut);
        }
    }

    fn choose_directory(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.app.handle(Command::ChooseRoot(path));
        }
    }

    /// Dispatches menu items from the native macOS menu (MAC-007).
    #[cfg(target_os = "macos")]
    fn menu_events(&mut self, ctx: &egui::Context) {
        let actions = self.menu.as_ref().map_or_default(macos::MacMenu::poll);
        if actions.is_empty() {
            return;
        }
        for action in actions {
            match action {
                macos::Action::OpenDirectory => self.choose_directory(),
                macos::Action::Search => self.focus_search = true,
                macos::Action::Reveal => self.reveal_selection(),
            }
        }
        ctx.request_repaint();
    }

    /// Shows the primary selection in the file manager (MAC-007).
    fn reveal_selection(&mut self) {
        let Some(id) = self.app.state().selection.primary() else {
            return;
        };
        self.app.handle(Command::RevealInFileManager(id));
    }

    /// Explains a TCC-denied scan (MAC-002).
    fn fda_banner(&self, ui: &mut egui::Ui) {
        let count = self.app.state().privacy_denials;
        if count == 0 {
            return;
        }
        Panel::top("full-disk-access").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    text::en(text::Msg::FullDiskAccessNeeded),
                );
                ui.label(format!("{count} locations were skipped."));
            });
        });
    }

    /// Zooms into the selected directory, if there is one (MAP-006, MAP-007).
    fn zoom_to_selection(&mut self) {
        let Some(id) = self.app.state().selection.primary() else {
            return;
        };
        let is_dir = self
            .app
            .state()
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.node(id))
            .is_some_and(|node| node.kind() == NodeKind::Dir);
        if is_dir {
            self.app.handle(Command::ZoomTo(id));
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the toolbar is one declarative block; splitting it would scatter its ids"
    )]
    fn toolbar(&mut self, ui: &mut egui::Ui) {
        Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button("Choose directory…").clicked() {
                    self.choose_directory();
                }
                let (running, can_scan, back, forward, can_reveal) = {
                    let state = self.app.state();
                    (
                        matches!(state.scan, ScanStatus::Running { .. }),
                        state.root.is_some(),
                        state.history.can_go_back(),
                        state.history.can_go_forward(),
                        !state.selection.is_empty(),
                    )
                };
                if running {
                    if ui.button("Cancel").clicked() {
                        self.app.handle(Command::CancelScan);
                    }
                } else if ui
                    .add_enabled(can_scan, egui::Button::new("Scan"))
                    .clicked()
                {
                    self.app.handle(Command::StartScan);
                }
                ui.separator();
                if ui
                    .add_enabled(back, egui::Button::new("←"))
                    .on_hover_text("Back (Alt+Left)")
                    .clicked()
                {
                    self.app.handle(Command::Back);
                }
                if ui
                    .add_enabled(forward, egui::Button::new("→"))
                    .on_hover_text("Forward (Alt+Right)")
                    .clicked()
                {
                    self.app.handle(Command::Forward);
                }
                if ui
                    .add_enabled(can_reveal, egui::Button::new(reveal_label()))
                    .on_hover_text("Show the selection in the system file manager")
                    .clicked()
                {
                    self.reveal_selection();
                }
                ui.separator();
                self.breadcrumbs(ui);
            });
            ui.horizontal_wrapped(|ui| {
                let state = self.app.state();
                let metric = state.map.metric;
                let colour = state.map.colour;
                let min_size = state.filter.min_size;
                let mut next_metric = metric;
                egui::ComboBox::from_id_salt("metric")
                    .selected_text(metric_label(metric))
                    .show_ui(ui, |ui| {
                        for option in METRICS {
                            ui.selectable_value(&mut next_metric, option, metric_label(option));
                        }
                    });
                if next_metric != metric {
                    self.app.handle(Command::SetMetric(next_metric));
                }
                let mut next_colour = colour;
                egui::ComboBox::from_id_salt("colour")
                    .selected_text(colour_label(colour))
                    .show_ui(ui, |ui| {
                        for option in COLOURS {
                            ui.selectable_value(&mut next_colour, option, colour_label(option));
                        }
                    });
                if next_colour != colour {
                    self.app.handle(Command::SetColourScheme(next_colour));
                }
                ui.separator();
                ui.label("Search");
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("name substring")
                        .desired_width(160.0),
                );
                if response.changed() {
                    self.app.handle(Command::SetSearch(self.search.clone()));
                }
                if std::mem::take(&mut self.focus_search) {
                    response.request_focus();
                }
                ui.separator();
                ui.label("Min size");
                let mut min_size_bytes = min_size.unwrap_or(0);
                let response = ui.add(
                    egui::DragValue::new(&mut min_size_bytes)
                        .speed(1024.0 * 1024.0)
                        .range(0..=u64::MAX)
                        .suffix(" B"),
                );
                if response.changed() {
                    self.app.handle(Command::SetMinSize(
                        (min_size_bytes > 0).then_some(min_size_bytes),
                    ));
                }
                ui.separator();
                if ui.checkbox(&mut self.show_details, "Details").changed() && self.show_details {
                    self.last_details = None;
                }
            });
            ui.add_space(2.0);
        });
    }

    fn breadcrumbs(&mut self, ui: &mut egui::Ui) {
        let crumbs = self.app.breadcrumbs();
        if crumbs.is_empty() {
            ui.label("No snapshot");
            return;
        }
        let last = crumbs.len().saturating_sub(1);
        for (index, (id, label)) in crumbs.iter().enumerate() {
            if index > 0 {
                ui.label("›");
            }
            if index == last {
                ui.strong(label);
            } else if ui.link(label).clicked() {
                self.app.handle(Command::ZoomTo(*id));
            }
        }
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        Panel::bottom("status").show(ui, |ui| {
            let state = self.app.state();
            ui.horizontal(|ui| match &state.scan {
                ScanStatus::Idle => {
                    ui.label("Idle");
                }
                ScanStatus::Running { progress } => {
                    ui.spinner();
                    if let Some(progress) = progress {
                        ui.label(format!(
                            "{} files, {} directories, {} errors",
                            progress.files, progress.dirs, progress.errors
                        ));
                        ui.label(format!(
                            "{} apparent, {} allocated",
                            format::bytes(progress.apparent_bytes),
                            format::bytes(progress.allocated_bytes)
                        ));
                        ui.label(format::duration(progress.elapsed));
                    } else {
                        ui.label("Starting…");
                    }
                }
                ScanStatus::Failed(message) => {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        format!("Scan failed: {message}"),
                    );
                }
            });
            if let Some(snapshot) = &state.snapshot {
                let summary = snapshot.summary();
                ui.separator();
                ui.label(format!(
                    "{} files, {} directories, {} errors",
                    summary.files, summary.dirs, summary.errors
                ));
                if summary.incomplete {
                    ui.label("incomplete");
                }
            }
            if let Some(space) = &state.fs.space {
                ui.separator();
                if let Some(info) = &state.fs.info {
                    ui.label(format!(
                        "{} at {}",
                        info.fs_type.to_string_lossy(),
                        info.mount_point.display()
                    ));
                }
                ui.label(format!(
                    "{} of {} used, {} {}",
                    format::bytes(space.used),
                    format::bytes(space.total),
                    format::bytes(if state.fs.distinguishes_available() {
                        space.available
                    } else {
                        space.free
                    }),
                    if state.fs.distinguishes_available() {
                        "available"
                    } else {
                        "free"
                    }
                ));
            }
            if let Some(error) = &state.fs.error {
                ui.separator();
                ui.label(format!("filesystem statistics: {error}"));
            }
            if let Some(notice) = state.messages.last() {
                ui.separator();
                let text = text::en(notice.msg);
                match &notice.detail {
                    Some(detail) => ui.label(format!("{text} {detail}")),
                    None => ui.label(text),
                };
            }
        });
    }

    fn details_panel(&mut self, ui: &mut egui::Ui) {
        let mut open = self.show_details;
        Panel::right("details")
            .resizable(true)
            .default_size(320.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Details");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").clicked() {
                            open = false;
                        }
                    });
                });
                let state = self.app.state();
                let Some(node) = state.details.node else {
                    ui.label("Select an object to see its details.");
                    return;
                };
                if let Some(snapshot) = &state.snapshot
                    && let Some(path) = snapshot.path(node)
                {
                    ui.label(path.display().to_string());
                }
                if state.details.loading {
                    ui.spinner();
                }
                if state.details.stale {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "Changed since the scan; read the values again.",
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
                            row(ui, "Kind", format!("{:?}", details.kind));
                            if self.app.is_package(node) {
                                row(ui, "Package", "yes".to_owned());
                            }
                            row(ui, "Apparent", format::bytes(details.apparent));
                            if let Some(allocated) = details.allocated {
                                row(ui, "Allocated", format::bytes(allocated));
                            }
                            if let Some(mode) = details.mode {
                                row(ui, "Mode", format!("{mode:o}"));
                            }
                            if let (Some(uid), Some(gid)) = (details.uid, details.gid) {
                                row(ui, "Owner", format!("{uid}:{gid}"));
                            }
                            if let Some(count) = details.link_count {
                                row(ui, "Links", count.to_string());
                            }
                            row_time(ui, "Modified", details.mtime);
                            row_time(ui, "Created", details.birth);
                            row_time(ui, "Changed", details.ctime);
                            if let Some(file_id) = details.file_id {
                                row(ui, "Identity", format!("{file_id:?}"));
                            }
                            if let Some(target) = &details.symlink_target {
                                row(ui, "Target", target.display().to_string());
                            }
                        });
                }
            });
        self.show_details = open;
    }

    fn request_details(&mut self) {
        let selected = self.app.state().selection.primary();
        if selected == self.last_details {
            return;
        }
        self.last_details = selected;
        if let Some(id) = selected {
            self.app.handle(Command::RequestDetails(id));
        }
    }

    fn tree_panel(&mut self, ui: &mut egui::Ui) {
        let mut commands = Vec::new();
        Panel::left("tree")
            .resizable(true)
            .default_size(420.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Tree View");
                    if let Some(root) = self.app.state().view_root
                        && ui
                            .button("Expand all")
                            .on_hover_text("Expands every directory below the view root")
                            .clicked()
                    {
                        commands.push(Command::ExpandAll(root));
                    }
                    ui.label(format!("{} rows", self.app.state().tree.rows().len()));
                });
                if self.app.state().snapshot.is_none() {
                    ui.label("Choose a directory and scan it.");
                    return;
                }
                self.tree_table(ui, &mut commands);
            });
        for command in commands {
            self.app.handle(command);
        }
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
        let scroll_to = primary
            .filter(|id| Some(*id) != self.last_tree_scroll)
            .and_then(|id| state.tree.row_of(id));

        let available_height = ui.available_height();
        let pane_rect = ui.max_rect();
        let modifiers = ui.input(|input| input.modifiers);
        let mut table = TableBuilder::new(ui)
            .id_salt("tree-table")
            .resizable(true)
            .sense(Sense::click())
            .animate_scrolling(false)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
        for (_, _, width) in COLUMNS {
            table = table.column(ExtraColumn::initial(width).at_least(40.0).clip(true));
        }
        let mut table = table.max_scroll_height(available_height);
        if let Some(row) = scroll_to {
            table = table.scroll_to_row(row, None);
        }

        table
            .header(HEADER_HEIGHT, |mut header| {
                for (column, title, _) in COLUMNS {
                    header.col(|ui| {
                        let active = column == sort_column;
                        let arrow = if active {
                            match sort_order {
                                Order::Ascending => " ↑",
                                Order::Descending => " ↓",
                            }
                        } else {
                            ""
                        };
                        if ui
                            .add(egui::Button::new(format!("{title}{arrow}")).frame(false))
                            .clicked()
                        {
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
                    let mut toggled = false;
                    row.col(|ui| {
                        let depth = u16::try_from(row_data.depth).unwrap_or(u16::MAX);
                        ui.add_space(f32::from(depth) * INDENT);
                        if is_dir {
                            let (rect, response) = ui.allocate_exact_size(
                                egui::vec2(INDENT, ROW_HEIGHT),
                                Sense::click(),
                            );
                            let center = rect.center();
                            let color = ui.visuals().text_color();
                            let points = if state.tree.is_expanded(id) {
                                vec![
                                    egui::pos2(center.x - 4.0, center.y - 2.5),
                                    egui::pos2(center.x + 4.0, center.y - 2.5),
                                    egui::pos2(center.x, center.y + 3.5),
                                ]
                            } else {
                                vec![
                                    egui::pos2(center.x - 2.5, center.y - 4.0),
                                    egui::pos2(center.x - 2.5, center.y + 4.0),
                                    egui::pos2(center.x + 3.5, center.y),
                                ]
                            };
                            ui.painter()
                                .add(Shape::convex_polygon(points, color, Stroke::NONE));
                            if response.clicked() {
                                toggled = true;
                                commands.push(if state.tree.is_expanded(id) {
                                    Command::Collapse(id)
                                } else {
                                    Command::Expand(id)
                                });
                            }
                        }
                        let name = snapshot
                            .name(id)
                            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
                        ui.add(egui::Label::new(name).selectable(false).truncate());
                    });
                    row.col(|ui| {
                        ui.label(if is_package {
                            "Package"
                        } else {
                            kind_label(node.kind())
                        });
                    });
                    row.col(|ui| {
                        ui.label(format::bytes(node.alloc_total()));
                    });
                    row.col(|ui| {
                        ui.label(format::bytes(node.apparent_total()));
                    });
                    row.col(|ui| {
                        let percent = percent_of_parent(snapshot, id)
                            .map_or_else(|| "—".to_owned(), |value| format!("{value:.1}%"));
                        ui.label(percent);
                    });
                    row.col(|ui| {
                        ui.label(node.files().to_string());
                    });
                    row.col(|ui| {
                        ui.label(node.dirs().to_string());
                    });
                    row.col(|ui| {
                        let modified = node
                            .mtime()
                            .map_or_else(|| "unknown".to_owned(), format::utc);
                        ui.label(modified);
                    });

                    let response = row.response();
                    reveal_context_menu(&response, Some(id), commands);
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
            focus_ring(ui, pane_rect);
        }
        self.last_tree_scroll = primary;
    }

    fn map_panel(&mut self, ui: &mut egui::Ui) {
        let mut commands = Vec::new();
        egui::CentralPanel::default().show(ui, |ui| self.map_contents(ui, &mut commands));
        for command in commands {
            self.app.handle(command);
        }
    }

    fn map_contents(&mut self, ui: &mut egui::Ui, commands: &mut Vec<Command>) {
        let size = ui.available_size();
        if size.x < 4.0 || size.y < 4.0 {
            return;
        }
        let modifiers = ui.input(|input| input.modifiers);
        let (response, painter) = ui.allocate_painter(size, Sense::click());
        let rect = response.rect;
        let bounds = LayoutRect::from_xywh(0.0, 0.0, rect.width(), rect.height());
        self.last_map_bounds = Some(bounds);
        let Some(layout) = self.app.map_layout(bounds) else {
            painter.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Choose a directory and scan it.",
                FontId::proportional(14.0),
                ui.visuals().weak_text_color(),
            );
            return;
        };

        let hovered_point = self.scripted_hover.map_or_else(
            || {
                response
                    .hover_pos()
                    .map(|p| Point::new(p.x - rect.min.x, p.y - rect.min.y))
            },
            |(x, y)| Some(Point::new(x * rect.width(), y * rect.height())),
        );
        let hovered = hovered_point.and_then(|p| layout.hit_test_index(p));

        let colour = self.app.state().map.colour;
        let stale = self.mesh.as_ref().is_none_or(|cache| {
            cache.colour != colour
                || cache.origin != rect.min
                || !Arc::ptr_eq(&cache.layout, &layout)
        });
        if stale {
            let (mesh, labels) = build_mesh(&self.app, &layout, rect.min, &painter);
            self.mesh = Some(MeshCache {
                layout: Arc::clone(&layout),
                origin: rect.min,
                colour,
                mesh,
                labels,
            });
        }
        if let Some(cache) = &self.mesh {
            painter.add(Shape::mesh(Arc::clone(&cache.mesh)));
            painter.extend(cache.labels.iter().cloned());
        }

        let accent = ui.visuals().selection.bg_fill;
        let primary = self.app.state().selection.primary();
        if let Some(index) = primary.and_then(|id| layout.index_of(id)) {
            draw_parent_highlight(&painter, &layout, rect.min, index, accent);
            if let Some(cell) = layout.cell(index) {
                painter.rect_stroke(
                    to_rect(rect.min, cell.rect).shrink(0.5),
                    0.0,
                    Stroke::new(2.5, accent),
                    StrokeKind::Inside,
                );
            }
        }
        if let Some(index) = hovered
            && Some(index) != primary.and_then(|id| layout.index_of(id))
            && let Some(cell) = layout.cell(index)
        {
            painter.rect_stroke(
                to_rect(rect.min, cell.rect).shrink(0.5),
                0.0,
                Stroke::new(1.5, Color32::from_rgb(240, 240, 240)),
                StrokeKind::Inside,
            );
        }

        // Tooltips are skipped in benchmark mode, as in the spike protocol.
        if self.scripted_hover.is_none()
            && let Some(index) = hovered
            && let Some(cell) = layout.cell(index)
        {
            hover_tooltip(&self.app, cell).show(&response);
        }

        let context_target = hovered
            .and_then(|index| layout.cell(index).and_then(|cell| cell.node))
            .or_else(|| self.app.state().selection.primary());
        reveal_context_menu(&response, context_target, commands);

        if response.clicked() {
            commands.push(Command::SetFocus(Pane::Map));
            if let Some(id) = hovered.and_then(|index| layout.cell(index).and_then(|c| c.node)) {
                commands.push(Command::SelectId(id, select_mode(modifiers)));
            }
        }
        if response.double_clicked()
            && let Some(id) = hovered.and_then(|index| layout.cell(index).and_then(|c| c.node))
        {
            commands.push(Command::ZoomTo(id));
        }

        if self.app.state().focus == Pane::Map {
            focus_ring(ui, rect);
        }
    }

    /// Drives one benchmark frame and ends the run when the script is over.
    fn bench_frame(&mut self, ctx: &egui::Context) {
        let Some(mut run) = self.bench.take() else {
            return;
        };
        let ready = self.app.state().snapshot.is_some();
        let Some(index) = run.begin_frame(Instant::now(), ready) else {
            if run.is_finished() {
                let cells = self
                    .last_map_bounds
                    .and_then(|bounds| self.app.map_layout(bounds))
                    .map_or(0, |layout| layout.cells().len());
                run.observe(cells, self.app.state().tree.rows().len());
                let size = ctx.content_rect().size();
                if let Err(error) = run.write_report([size.x, size.y]) {
                    eprintln!("disk-analyzer: cannot write the benchmark report: {error}");
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                self.bench = Some(run);
            }
            return;
        };
        self.script_frame(index, run.frames());
        let cells = self
            .last_map_bounds
            .and_then(|bounds| self.app.map_layout(bounds))
            .map_or(0, |layout| layout.cells().len());
        run.observe(cells, self.app.state().tree.rows().len());
        self.bench = Some(run);
    }

    /// Deterministic hover, zoom and expand-all actions of the benchmark.
    fn script_frame(&mut self, index: usize, frames: usize) {
        let phase = index % 240;
        let t = f32::from(u16::try_from(phase % 120).unwrap_or(0)) / 119.0;
        let y = if phase < 120 {
            0.9_f32.mul_add(t, 0.05)
        } else {
            0.9_f32.mul_add(-t, 0.95)
        };
        self.scripted_hover = Some((0.9_f32.mul_add(t, 0.05), y));

        match index % 120 {
            0 => self.zoom_into_largest(),
            60 => self.app.handle(Command::ZoomOut),
            _ => {}
        }

        // The view refuses an expand-all above 100k rows until a second
        // command confirms it; the script plays both halves at halfway.
        let expand_at = bench::WARMUP_FRAMES + frames / 2;
        if (index == expand_at || index == expand_at + 2)
            && let Some(root) = self.app.state().view_root
        {
            self.app.handle(Command::ExpandAll(root));
        }
    }

    /// Zooms into the largest child directory of the view root.
    fn zoom_into_largest(&mut self) {
        let Some(snapshot) = self.app.state().snapshot.clone() else {
            return;
        };
        let Some(root) = self.app.state().view_root else {
            return;
        };
        let child = snapshot.children(root).find(|id| {
            snapshot
                .node(*id)
                .is_some_and(|node| node.kind() == NodeKind::Dir)
                && snapshot.children(*id).next().is_some()
        });
        if let Some(child) = child {
            self.app.handle(Command::ZoomTo(child));
        }
    }
}

const fn select_mode(modifiers: egui::Modifiers) -> SelectMode {
    if modifiers.shift {
        SelectMode::Extend
    } else if modifiers.command {
        SelectMode::Toggle
    } else {
        SelectMode::Replace
    }
}

const fn default_order(column: TreeColumn) -> Order {
    match column {
        TreeColumn::Name | TreeColumn::Type => Order::Ascending,
        _ => Order::Descending,
    }
}

const fn kind_label(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::File => "File",
        NodeKind::Dir => "Dir",
        NodeKind::Symlink => "Link",
        NodeKind::Special => "Special",
    }
}

/// Label of the reveal action, following the platform's file manager name.
const fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else {
        "Show in folder"
    }
}

/// Adds the reveal action to a context menu (MAC-007).
fn reveal_context_menu(
    response: &egui::Response,
    target: Option<NodeId>,
    commands: &mut Vec<Command>,
) {
    response.context_menu(|ui| {
        if ui
            .add_enabled(target.is_some(), egui::Button::new(reveal_label()))
            .clicked()
        {
            if let Some(id) = target {
                commands.push(Command::RevealInFileManager(id));
            }
            ui.close();
        }
    });
}

fn to_rect(origin: Pos2, rect: LayoutRect) -> egui::Rect {
    egui::Rect::from_min_size(
        origin + egui::vec2(rect.min.x, rect.min.y),
        egui::vec2(rect.width(), rect.height()),
    )
}

fn focus_ring(ui: &egui::Ui, rect: egui::Rect) {
    ui.painter().rect_stroke(
        rect.shrink(1.0),
        0.0,
        Stroke::new(2.0, ui.visuals().selection.bg_fill),
        StrokeKind::Inside,
    );
}

/// Builds the cell fills and directory header labels of one layout.
///
/// Selection and hover are drawn per frame; incompleteness is baked into the
/// fill because it never changes within a snapshot.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "cell width in points divided by the approximate glyph width"
)]
fn build_mesh(
    app: &App,
    layout: &Layout<NodeId>,
    origin: Pos2,
    painter: &egui::Painter,
) -> (Arc<egui::Mesh>, Vec<Shape>) {
    let mut mesh = egui::Mesh::default();
    mesh.reserve_vertices(layout.cells().len() * 4);
    mesh.reserve_triangles(layout.cells().len() * 2);
    for cell in layout.cells() {
        let style = app.cell_style(cell);
        let mut fill = Color32::from_rgb(style.fill.r, style.fill.g, style.fill.b);
        if style.overlay == Overlay::Incomplete {
            fill = blend(fill, Color32::from_rgb(255, 170, 60));
        }
        let mut rect = to_rect(origin, cell.rect);
        if cell.kind == CellKind::Leaf && rect.width() > 3.0 && rect.height() > 3.0 {
            rect = rect.shrink(0.5);
        }
        mesh.add_colored_rect(rect, fill);
    }

    let mut labels = Vec::new();
    let Some(snapshot) = app.state().snapshot.as_deref() else {
        return (Arc::new(mesh), labels);
    };
    for cell in layout.cells() {
        if labels.len() >= 250 {
            break;
        }
        if cell.kind != CellKind::Branch {
            continue;
        }
        let Some(id) = cell.node else {
            continue;
        };
        let width = cell.rect.width();
        if width < 40.0 {
            continue;
        }
        let Some(name) = snapshot.name(id) else {
            continue;
        };
        let name = name.to_string_lossy();
        let max_chars = ((width - 4.0) / 6.0).max(1.0) as usize;
        let text: String = name.chars().take(max_chars).collect();
        let galley = painter.layout_no_wrap(
            text,
            FontId::proportional(10.0),
            Color32::from_rgb(230, 235, 245),
        );
        labels.push(Shape::galley(
            origin + egui::vec2(cell.rect.min.x + 2.0, cell.rect.min.y + 1.0),
            galley,
            Color32::PLACEHOLDER,
        ));
    }
    (Arc::new(mesh), labels)
}

fn blend(from: Color32, to: Color32) -> Color32 {
    let mix = |a: u8, b: u8| u8::try_from((u16::from(a) * 7 + u16::from(b) * 3) / 10).unwrap_or(a);
    Color32::from_rgb(
        mix(from.r(), to.r()),
        mix(from.g(), to.g()),
        mix(from.b(), to.b()),
    )
}

fn draw_parent_highlight(
    painter: &egui::Painter,
    layout: &Layout<NodeId>,
    origin: Pos2,
    index: usize,
    accent: Color32,
) {
    let faint = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 110);
    for ancestor in layout.ancestors(index) {
        if let Some(cell) = layout.cell(ancestor) {
            painter.rect_stroke(
                to_rect(origin, cell.rect).shrink(0.5),
                0.0,
                Stroke::new(1.0, faint),
                StrokeKind::Inside,
            );
        }
    }
}

fn hover_tooltip(app: &App, cell: &disk_treemap::Cell<NodeId>) -> HoverText {
    let name = cell.node.and_then(|id| {
        app.state()
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.name(id))
            .map(|name| name.to_string_lossy().into_owned())
    });
    let detail = match app.state().map.metric {
        Metric::Files => format!("{} files", cell.weight),
        Metric::Allocated | Metric::Apparent => format::bytes(cell.weight),
    };
    HoverText { name, detail }
}

/// Tooltip text of one treemap cell.
struct HoverText {
    name: Option<String>,
    detail: String,
}

impl HoverText {
    fn show(self, response: &egui::Response) {
        response.clone().on_hover_ui_at_pointer(|ui| {
            if let Some(name) = &self.name {
                ui.label(name.as_str());
                ui.label(self.detail.as_str());
            } else {
                ui.label("Smaller items");
                ui.label(format!("{} in total", self.detail));
            }
        });
    }
}

fn row(ui: &mut egui::Ui, label: &str, value: String) {
    ui.label(label);
    ui.label(value);
    ui.end_row();
}

fn row_time(ui: &mut egui::Ui, label: &str, value: Option<SystemTime>) {
    match value {
        Some(time) => row(ui, label, format::utc(time)),
        None => row(ui, label, "unknown".to_owned()),
    }
}

const fn metric_label(metric: Metric) -> &'static str {
    match metric {
        Metric::Allocated => "Allocated",
        Metric::Apparent => "Apparent",
        Metric::Files => "File count",
    }
}

const fn colour_label(colour: ColourScheme) -> &'static str {
    match colour {
        ColourScheme::Type => "Type",
        ColourScheme::Age => "Age",
        ColourScheme::Depth => "Depth",
    }
}

/// Runs the window; returns when it closes.
///
/// # Errors
/// Returns a startup or event-loop error from `eframe`.
pub fn run(platform: Platform, bench: Option<bench::BenchOptions>) -> eframe::Result {
    let size = if bench.is_some() {
        [1600.0, 1000.0]
    } else {
        [1280.0, 800.0]
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Disk Analyzer")
            .with_inner_size(size)
            .with_min_inner_size([800.0, 500.0]),
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        "Disk Analyzer",
        options,
        Box::new(move |cc| Ok(Box::new(Gui::new(cc, platform, bench)))),
    )
}
