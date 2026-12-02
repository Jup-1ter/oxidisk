//! Thin egui front end (GUI-002, ADR-0008, ADR-0015).
//!
//! The crate contains layout wiring and input only: every decision comes from
//! [`disk_app`], which is driven with [`Command`]s. The shell has the toolbar,
//! the tree and treemap panes, the status bar and the details panel; the
//! panes themselves are rendered in T4.7.

pub mod format;
pub mod platform;

use std::sync::Arc;
use std::time::SystemTime;

use disk_app::text;
use disk_app::{App, AppState, ColourScheme, Command, Metric, Pane, Platform, ScanStatus, Waker};
use disk_core::snapshot::NodeId;
use eframe::egui::{self, Panel};

pub use platform::platform;

const METRICS: [Metric; 3] = [Metric::Allocated, Metric::Apparent, Metric::Files];
const COLOURS: [ColourScheme; 3] = [ColourScheme::Type, ColourScheme::Age, ColourScheme::Depth];

/// The application window.
pub struct Gui {
    app: App,
    search: String,
    show_details: bool,
    /// Set by the search shortcut and consumed by the toolbar.
    focus_search: bool,
    /// Node whose details were last requested.
    last_details: Option<NodeId>,
}

impl Gui {
    /// Builds the window around a headless [`App`].
    #[must_use]
    pub fn new(cc: &eframe::CreationContext<'_>, platform: Platform) -> Self {
        let ctx = cc.egui_ctx.clone();
        let waker: Waker = Arc::new(move || ctx.request_repaint());
        let app = App::new(platform, waker);
        let state = app.state();
        Self {
            search: state.search.text.clone(),
            show_details: true,
            focus_search: false,
            last_details: None,
            app,
        }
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
        self.shortcuts(&ctx);
        self.toolbar(ui);
        self.status_bar(ui);
        if self.show_details {
            self.details_panel(ui);
            self.request_details();
        }
        self.tree_panel(ui);
        self.map_panel(ui);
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
    }

    fn choose_directory(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.app.handle(Command::ChooseRoot(path));
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button("Choose directory…").clicked() {
                    self.choose_directory();
                }
                let state = self.app.state();
                let running = matches!(state.scan, ScanStatus::Running { .. });
                let can_scan = state.root.is_some();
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
        Panel::left("tree")
            .resizable(true)
            .default_size(380.0)
            .show(ui, |ui| {
                ui.heading("Tree View");
                let state: &AppState = self.app.state();
                if state.snapshot.is_none() {
                    ui.label("Choose a directory and scan it.");
                    return;
                }
                ui.label(format!("{} visible rows", state.tree.rows().len()));
                ui.label(format!("Focus: {:?}", state.focus));
                if ui
                    .button("Focus the treemap")
                    .on_hover_text("Tab also switches panes")
                    .clicked()
                {
                    self.app.handle(Command::SetFocus(Pane::Map));
                }
            });
    }

    fn map_panel(&self, ui: &mut egui::Ui) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("Treemap");
            let state = self.app.state();
            if let Some(snapshot) = &state.snapshot {
                ui.label(snapshot.root_path().display().to_string());
                ui.label(format!(
                    "{} metric, {} colour",
                    metric_label(state.map.metric),
                    colour_label(state.map.colour)
                ));
            } else {
                ui.label("Choose a directory and scan it.");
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
pub fn run(platform: Platform) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Disk Analyzer")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 500.0]),
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        "Disk Analyzer",
        options,
        Box::new(move |cc| Ok(Box::new(Gui::new(cc, platform)))),
    )
}
