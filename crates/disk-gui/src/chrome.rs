//! The two bars above the panes and the popovers they open.
//!
//! The command bar holds what starts and configures a scan; the context bar
//! holds where the views are looking and how they are narrowed. Anything that
//! is a property of one pane lives in that pane's header instead.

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
use crate::responsive::{Arrangement, first_visible_crumb};

/// Width of the search target selector.
const TARGET_WIDTH: f32 = 76.0;

/// Gap between the crumbs' separators and their labels.
const CRUMB_PADDING: f32 = 8.0;

/// Width of one crumb separator.
const CRUMB_SEPARATOR: f32 = 14.0;

impl Gui {
    /// Width of a button that shows `label`.
    fn button_width(ui: &egui::Ui, label: &str) -> f32 {
        text_width(ui.ctx(), label) + 2.0 * ui.spacing().button_padding.x + 10.0
    }

    /// Open, root path, scan, options, search and menu.
    pub(crate) fn command_bar(
        &mut self,
        ui: &mut egui::Ui,
        tokens: theme::Tokens,
        arrangement: Arrangement,
    ) {
        Panel::top("command")
            .frame(theme::bar_frame(tokens, 6))
            .show(ui, |ui| {
                let (running, can_scan, root, options) = {
                    let state = self.app.state();
                    (
                        matches!(state.scan, ScanStatus::Running { .. }),
                        state.root.is_some(),
                        state.root.clone(),
                        state.scan_options.changed(),
                    )
                };
                let dialog_pending = self.dialog_pending();
                if self.root_edit_root != root {
                    self.root_edit = root
                        .as_ref()
                        .map_or_else(String::new, |path| path.display().to_string());
                    self.root_edit_root = root;
                }
                let spacing = ui.spacing().item_spacing.x;
                let open_label = text::en(text::Msg::OpenFolder);
                let scan_label = text::en(if running {
                    text::Msg::Cancel
                } else {
                    text::Msg::Scan
                });
                let options_label = text::options_active(options);
                let menu_label = text::en(text::Msg::MenuLabel);
                let inline_search = arrangement.inline_search();
                let search_width = if inline_search {
                    (ui.available_width() * 0.2).clamp(150.0, 280.0)
                } else {
                    0.0
                };
                let mut fixed = Self::button_width(ui, open_label)
                    + Self::button_width(ui, scan_label).max(64.0)
                    + Self::button_width(ui, &options_label)
                    + Self::button_width(ui, menu_label);
                let mut items = 5.0;
                if inline_search {
                    fixed += search_width + TARGET_WIDTH + 12.0;
                    items += 2.0;
                }
                let path_width = (ui.available_width() - fixed - spacing * items).max(90.0);

                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!dialog_pending, egui::Button::new(open_label))
                        .on_hover_text(text::en(text::Msg::OpenFolderHint))
                        .clicked()
                    {
                        self.choose_directory();
                    }
                    let response = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.root_edit)
                                .id_salt("root-path")
                                .hint_text(text::en(text::Msg::RootPathHint))
                                .desired_width(path_width),
                        )
                        .on_hover_text(text::en(text::Msg::RootPathHint));
                    if response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter))
                    {
                        let path = self.root_edit.trim();
                        if !path.is_empty() {
                            self.start_root(PathBuf::from(path));
                        }
                    }
                    if running {
                        if theme::primary_button(ui, true, scan_label).clicked() {
                            self.app.handle(Command::CancelScan);
                        }
                    } else if theme::primary_button(ui, can_scan, scan_label).clicked() {
                        self.app.handle(Command::StartScan);
                    }
                    let button = ui
                        .button(options_label)
                        .on_hover_text(text::en(text::Msg::ScanOptionsHint));
                    self.scan_options_popover(&button);
                    if inline_search {
                        self.search_field(ui, search_width);
                    }
                    self.main_menu(ui, menu_label);
                });
            });
    }

    /// The search text field with its target selector.
    pub(crate) fn search_field(&mut self, ui: &mut egui::Ui, width: f32) {
        let target = self.app.state().search.target;
        let response = ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .id_salt("search-field")
                .hint_text(text::en(text::Msg::SearchHint))
                .desired_width(width),
        );
        if response.changed() {
            // Debounce the match pass; target and filter changes stay
            // immediate (FIND-001, FIND-003).
            self.search_deadline = Some(Instant::now() + SEARCH_DEBOUNCE);
            ui.ctx().request_repaint();
        }
        if std::mem::take(&mut self.focus_search) {
            response.request_focus();
        }
        let mut next = target;
        egui::ComboBox::from_id_salt("search-target")
            .width(TARGET_WIDTH)
            .selected_text(text::search_target(target))
            .show_ui(ui, |ui| {
                for option in SEARCH_TARGETS {
                    ui.selectable_value(&mut next, option, text::search_target(option));
                }
            });
        if next != target {
            self.app.handle(Command::SetSearchTarget(next));
        }
    }

    /// The one menu: snapshots, panels, analysis windows, theme and help.
    #[expect(
        clippy::too_many_lines,
        reason = "one menu: each entry is a short block over the same state snapshot"
    )]
    fn main_menu(&mut self, ui: &mut egui::Ui, label: &str) {
        let (can_save, persist_pending, running, theme) = {
            let state = self.app.state();
            (
                state.snapshot.is_some(),
                self.app.persist_pending(),
                matches!(state.scan, ScanStatus::Running { .. }),
                state.theme,
            )
        };
        let dialog_pending = self.dialog_pending();
        let cleanup = self.app.cleanup_available();
        let marked = self.app.marks().len();
        ui.menu_button(label, |ui| {
            ui.set_min_width(220.0);
            menu_heading(ui, text::en(text::Msg::SnapshotMenu));
            let idle = !persist_pending && !dialog_pending;
            if menu_item(
                ui,
                can_save && idle,
                text::en(text::Msg::SaveSnapshot),
                text::en(text::Msg::SaveSnapshotHint),
            ) {
                self.save_snapshot();
            }
            if menu_item(
                ui,
                idle,
                text::en(text::Msg::LoadSnapshot),
                text::en(text::Msg::LoadSnapshotHint),
            ) {
                self.load_snapshot();
            }
            if menu_item(
                ui,
                can_save && idle && !running,
                text::en(text::Msg::CompareSnapshot),
                text::en(text::Msg::CompareSnapshotHint),
            ) {
                self.compare_snapshot();
            }
            if menu_item(
                ui,
                can_save && idle,
                text::en(text::Msg::ExportSnapshotJson),
                text::en(text::Msg::ExportSnapshotJsonHint),
            ) {
                self.export_snapshot_json();
            }
            if menu_item(
                ui,
                can_save && idle,
                text::en(text::Msg::ExportSnapshotCsv),
                text::en(text::Msg::ExportSnapshotCsvHint),
            ) {
                self.export_snapshot_csv();
            }

            ui.separator();
            menu_heading(ui, text::en(text::Msg::MenuPanels));
            if ui
                .checkbox(&mut self.show_tree, text::en(text::Msg::TreeView))
                .clicked()
            {
                self.tab = PaneTab::Tree;
            }
            let was_shown = self.show_details;
            if ui
                .checkbox(&mut self.show_details, text::en(text::Msg::Details))
                .clicked()
            {
                self.tab = PaneTab::Details;
                if !was_shown {
                    self.last_details = None;
                }
            }
            ui.checkbox(&mut self.show_legend, text::en(text::Msg::MapLegend));

            ui.separator();
            menu_heading(ui, text::en(text::Msg::MenuTools));
            if menu_item(
                ui,
                can_save,
                text::en(text::Msg::ScanReportMenu),
                text::en(text::Msg::ScanReportHint),
            ) {
                self.show_report = true;
            }
            if menu_item(ui, can_save, text::en(text::Msg::Largest), "") {
                self.show_largest = true;
            }
            if menu_item(ui, can_save, text::en(text::Msg::Statistics), "") {
                self.show_statistics = true;
            }
            if menu_item(ui, true, text::en(text::Msg::Catalog), "") {
                self.show_catalog = true;
            }
            if cleanup {
                let review = if marked == 0 {
                    text::en(text::Msg::Review).to_owned()
                } else {
                    format!("{} ({})", text::en(text::Msg::Review), text::marked(marked))
                };
                if menu_item(ui, true, &review, text::en(text::Msg::ReviewHint)) {
                    self.app.handle(Command::OpenReview);
                }
            }

            ui.separator();
            menu_heading(ui, text::en(text::Msg::Theme));
            let mut next = theme;
            ui.horizontal(|ui| {
                for option in THEMES {
                    ui.selectable_value(&mut next, option, text::theme(option));
                }
            });
            if next != theme {
                self.app.handle(Command::SetTheme(next));
            }

            ui.separator();
            if menu_item(
                ui,
                true,
                text::en(text::Msg::Shortcuts),
                text::en(text::Msg::HelpHint),
            ) {
                self.show_help = true;
            }
        });
    }

    /// Threads, pseudo filesystems, mounts and exclusions (SCAN-014/015/020).
    fn scan_options_popover(&mut self, button: &egui::Response) {
        let mut mount_policy = self.app.state().mount_policy;
        let before_policy = mount_policy;
        let mut changed = false;
        let draft = &mut self.options;
        egui::Popup::from_toggle_button_response(button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::BOTTOM_END)
            .width(340.0)
            .show(|ui| {
                ui.strong(text::en(text::Msg::ScanOptionsHeading));
                ui.add_space(4.0);
                egui::Grid::new("scan-options")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(text::en(text::Msg::Mounts));
                        egui::ComboBox::from_id_salt("mount-policy")
                            .width(190.0)
                            .selected_text(text::mount_policy(mount_policy))
                            .show_ui(ui, |ui| {
                                for option in MOUNT_POLICIES {
                                    ui.selectable_value(
                                        &mut mount_policy,
                                        option,
                                        text::mount_policy(option),
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label(text::en(text::Msg::Workers));
                        ui.horizontal(|ui| {
                            changed |= ui
                                .checkbox(&mut draft.automatic, text::en(text::Msg::WorkersAuto))
                                .changed();
                            ui.add_enabled_ui(!draft.automatic, |ui| {
                                changed |= ui
                                    .add(
                                        egui::DragValue::new(&mut draft.workers)
                                            .range(1..=MAX_SCAN_WORKERS),
                                    )
                                    .changed();
                            });
                        });
                        ui.end_row();
                    });
                changed |= ui
                    .checkbox(
                        &mut draft.include_pseudo,
                        text::en(text::Msg::IncludePseudo),
                    )
                    .changed();
                ui.add_space(4.0);
                ui.label(text::en(text::Msg::ExcludeNames));
                changed |= ui
                    .add(
                        egui::TextEdit::multiline(&mut draft.names)
                            .id_salt("exclude-names")
                            .hint_text(text::en(text::Msg::ExcludeNamesHint))
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    )
                    .changed();
                ui.label(text::en(text::Msg::ExcludePaths));
                changed |= ui
                    .add(
                        egui::TextEdit::multiline(&mut draft.paths)
                            .id_salt("exclude-paths")
                            .hint_text(text::en(text::Msg::ExcludePathsHint))
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    )
                    .changed();
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button(text::en(text::Msg::ResetOptions)).clicked() {
                        *draft = OptionsDraft::default();
                        mount_policy = MountPolicy::default();
                        changed = true;
                    }
                    ui.label(
                        egui::RichText::new(text::en(text::Msg::ScanOptionsNote))
                            .color(ui.visuals().weak_text_color()),
                    );
                });
            });
        if mount_policy != before_policy {
            self.app.handle(Command::SetMountPolicy(mount_policy));
        }
        if changed || self.options.differs_from(&self.app.state().scan_options) {
            let options = self.options.to_options();
            if options != self.app.state().scan_options {
                self.app.handle(Command::SetScanOptions(options));
            }
        }
    }

    /// Navigation, breadcrumbs and the narrowing controls.
    pub(crate) fn context_bar(
        &mut self,
        ui: &mut egui::Ui,
        tokens: theme::Tokens,
        arrangement: Arrangement,
    ) {
        Panel::top("context")
            .frame(theme::bar_frame(tokens, 4))
            .show(ui, |ui| {
                let (back, forward, snapshot, filters) = {
                    let state = self.app.state();
                    (
                        state.history.can_go_back(),
                        state.history.can_go_forward(),
                        state.snapshot.is_some(),
                        state.filter.active_count(),
                    )
                };
                let crumbs = self.app.breadcrumbs();
                let spacing = ui.spacing().item_spacing.x;
                let filters_label = text::filters_active(filters);
                let search_label = text::en(text::Msg::SearchButton);
                let compact = !arrangement.inline_search();
                let mut right = Self::button_width(ui, &filters_label);
                if compact {
                    right += Self::button_width(ui, search_label) + spacing;
                }
                if filters > 0 {
                    right += Self::button_width(ui, text::en(text::Msg::ClearFilters)) + spacing;
                }
                let nav =
                    28.0 * 2.0 + Self::button_width(ui, text::en(text::Msg::GoUp)) + spacing * 3.0;
                let crumb_width = (ui.available_width() - right - nav - spacing).max(40.0);
                ui.horizontal(|ui| {
                    if nav_button(ui, back, true, text::en(text::Msg::BackHint)) {
                        self.app.handle(Command::Back);
                    }
                    if nav_button(ui, forward, false, text::en(text::Msg::ForwardHint)) {
                        self.app.handle(Command::Forward);
                    }
                    if ui
                        .add_enabled(
                            snapshot && crumbs.len() > 1,
                            egui::Button::new(text::en(text::Msg::GoUp)),
                        )
                        .on_hover_text(text::en(text::Msg::GoUpHint))
                        .clicked()
                    {
                        self.app.handle(Command::ZoomOut);
                    }
                    ui.allocate_ui_with_layout(
                        egui::vec2(crumb_width, ui.spacing().interact_size.y),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| self.breadcrumbs(ui, &crumbs, crumb_width),
                    );
                    if compact {
                        let button = ui.button(search_label);
                        self.search_popover(&button);
                    }
                    let filter_button = ui
                        .button(filters_label)
                        .on_hover_text(text::en(text::Msg::FiltersHint));
                    self.filters_popover(&filter_button);
                    if filters > 0 && ui.button(text::en(text::Msg::ClearFilters)).clicked() {
                        self.app.handle(Command::ClearFilters);
                    }
                });
            });
    }

    /// The crumbs of the view root, elided from the left when they do not fit.
    fn breadcrumbs(&mut self, ui: &mut egui::Ui, crumbs: &[(NodeId, String)], width: f32) {
        if crumbs.is_empty() {
            let muted = ui.visuals().weak_text_color();
            let root = self
                .app
                .state()
                .root
                .as_ref()
                .map(|path| path.display().to_string());
            ui.add(
                egui::Label::new(
                    egui::RichText::new(
                        root.unwrap_or_else(|| text::en(text::Msg::NoSnapshot).to_owned()),
                    )
                    .color(muted),
                )
                .truncate(),
            );
            return;
        }
        let widths: Vec<f32> = crumbs
            .iter()
            .map(|(_, label)| text_width(ui.ctx(), label) + CRUMB_PADDING)
            .collect();
        let first = first_visible_crumb(
            &widths,
            width,
            CRUMB_SEPARATOR,
            text_width(ui.ctx(), "…") + CRUMB_PADDING,
        );
        let last = crumbs.len() - 1;
        ui.spacing_mut().item_spacing.x = 2.0;
        if first > 0 {
            ui.menu_button("…", |ui| {
                for (id, label) in &crumbs[..first] {
                    if ui.button(label).clicked() {
                        self.app.handle(Command::ZoomTo(*id));
                    }
                }
            });
            ui.label("›");
        }
        for (index, (id, label)) in crumbs.iter().enumerate().skip(first) {
            if index > first {
                ui.label("›");
            }
            if index == last {
                ui.add(egui::Label::new(egui::RichText::new(label).strong()).truncate());
            } else if ui.link(label).clicked() {
                self.app.handle(Command::ZoomTo(*id));
            }
        }
    }

    /// Search field and target as a popover of the narrow layout.
    fn search_popover(&mut self, button: &egui::Response) {
        if std::mem::take(&mut self.focus_search) {
            egui::Popup::open_id(&button.ctx, egui::Popup::default_response_id(button));
            self.focus_popup_search = true;
        }
        let focus = std::mem::take(&mut self.focus_popup_search);
        egui::Popup::from_toggle_button_response(button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::BOTTOM_END)
            .width(300.0)
            .show(|ui| {
                ui.horizontal(|ui| {
                    if focus {
                        self.focus_search = true;
                    }
                    self.search_field(ui, 170.0);
                });
            });
    }

    /// Size, age, type and visibility filters (FIND-002).
    #[expect(
        clippy::too_many_lines,
        reason = "one popover: every row shares the filter snapshot and the command set"
    )]
    fn filters_popover(&mut self, button: &egui::Response) {
        let filter = self.app.state().filter.clone();
        let reference = self
            .app
            .state()
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.reference_time());
        let mut commands = Vec::new();
        egui::Popup::from_toggle_button_response(button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::BOTTOM_END)
            .width(330.0)
            .show(|ui| {
                ui.strong(text::en(text::Msg::Filters));
                ui.add_space(4.0);
                egui::Grid::new("filters-grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(text::en(text::Msg::FilterSize));
                        ui.horizontal(|ui| {
                            let mut min = format::size_f64(filter.min_size);
                            let speed = (min / 64.0).max(1024.0);
                            if ui
                                .add(
                                    egui::DragValue::new(&mut min)
                                        .speed(speed)
                                        .range(0.0..=format::MAX_SIZE)
                                        .custom_formatter(format::size_edit)
                                        .custom_parser(format::parse_size),
                                )
                                .changed()
                            {
                                commands.push(Command::SetMinSize(format::size_bound(min)));
                            }
                            ui.label("≤");
                            let mut max = format::size_f64(filter.max_size);
                            let speed = (max / 64.0).max(1024.0);
                            if ui
                                .add(
                                    egui::DragValue::new(&mut max)
                                        .speed(speed)
                                        .range(0.0..=format::MAX_SIZE)
                                        .custom_formatter(format::size_edit)
                                        .custom_parser(format::parse_size),
                                )
                                .changed()
                            {
                                commands.push(Command::SetMaxSize(format::size_bound(max)));
                            }
                        });
                        ui.end_row();

                        if let Some(reference) = reference {
                            ui.label(text::en(text::Msg::FilterModified));
                            ui.horizontal(|ui| {
                                let mut after = format::days_f64(
                                    filter
                                        .mtime_after
                                        .map_or(0, |bound| days_ago(reference, bound)),
                                );
                                let changed_after = ui
                                    .add(
                                        egui::DragValue::new(&mut after)
                                            .speed(1.0)
                                            .range(0.0..=format::MAX_SIZE)
                                            .custom_formatter(format::days_edit)
                                            .custom_parser(format::parse_days),
                                    )
                                    .changed();
                                ui.label("≤");
                                let mut before = format::days_f64(
                                    filter
                                        .mtime_before
                                        .map_or(0, |bound| days_ago(reference, bound)),
                                );
                                let changed_before = ui
                                    .add(
                                        egui::DragValue::new(&mut before)
                                            .speed(1.0)
                                            .range(0.0..=format::MAX_SIZE)
                                            .custom_formatter(format::days_edit)
                                            .custom_parser(format::parse_days),
                                    )
                                    .changed();
                                if changed_after {
                                    commands.push(Command::SetMtimeAfter(
                                        format::days_bound(after)
                                            .map(|days| days_before(reference, days)),
                                    ));
                                }
                                if changed_before {
                                    commands.push(Command::SetMtimeBefore(
                                        format::days_bound(before)
                                            .map(|days| days_before(reference, days)),
                                    ));
                                }
                            });
                            ui.end_row();
                        }

                        ui.label(text::en(text::Msg::FilterType));
                        ui.horizontal(|ui| {
                            let mut kind = filter.kind;
                            egui::ComboBox::from_id_salt("kind-filter")
                                .width(90.0)
                                .selected_text(
                                    kind.map_or(text::en(text::Msg::Any), text::node_kind),
                                )
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut kind, None, text::en(text::Msg::Any));
                                    for option in KINDS {
                                        ui.selectable_value(
                                            &mut kind,
                                            Some(option),
                                            text::node_kind(option),
                                        );
                                    }
                                });
                            if kind != filter.kind {
                                commands.push(Command::SetKind(kind));
                            }
                            let mut extension = filter.extension.clone().unwrap_or_default();
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut extension)
                                        .hint_text(text::en(text::Msg::Extension))
                                        .desired_width(90.0),
                                )
                                .changed()
                            {
                                let extension = extension.strip_prefix('.').unwrap_or(&extension);
                                commands.push(Command::SetExtensionFilter(
                                    (!extension.is_empty()).then(|| extension.to_owned()),
                                ));
                            }
                        });
                        ui.end_row();

                        ui.label(text::en(text::Msg::FilterVisibility));
                        let mut hidden = filter.hidden;
                        egui::ComboBox::from_id_salt("hidden-filter")
                            .width(190.0)
                            .selected_text(text::hidden_filter(hidden))
                            .show_ui(ui, |ui| {
                                for option in HIDDEN {
                                    ui.selectable_value(
                                        &mut hidden,
                                        option,
                                        text::hidden_filter(option),
                                    );
                                }
                            });
                        if hidden != filter.hidden {
                            commands.push(Command::SetHiddenFilter(hidden));
                        }
                        ui.end_row();
                    });
                ui.add_space(4.0);
                if ui
                    .add_enabled(
                        filter.active_count() > 0,
                        egui::Button::new(text::en(text::Msg::ClearFilters)),
                    )
                    .clicked()
                {
                    commands.push(Command::ClearFilters);
                }
            });
        for command in commands {
            self.app.handle(command);
        }
    }
}

/// A small caption over a group of menu entries.
fn menu_heading(ui: &mut egui::Ui, title: &str) {
    ui.label(
        egui::RichText::new(title)
            .small()
            .color(ui.visuals().weak_text_color()),
    );
}

/// A menu entry that closes the menu when it is clicked; `true` on a click.
fn menu_item(ui: &mut egui::Ui, enabled: bool, label: &str, hint: &str) -> bool {
    let mut response = ui.add_enabled(enabled, egui::Button::new(label).frame(false));
    if !hint.is_empty() {
        response = response.on_hover_text(hint);
    }
    let clicked = response.clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// Editable copy of the scan options; the text boxes keep what the user typed
/// even where the app normalises it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OptionsDraft {
    pub(crate) automatic: bool,
    pub(crate) workers: usize,
    pub(crate) include_pseudo: bool,
    pub(crate) names: String,
    pub(crate) paths: String,
}

impl Default for OptionsDraft {
    fn default() -> Self {
        Self {
            automatic: true,
            workers: disk_scan::default_workers().get(),
            include_pseudo: false,
            names: String::new(),
            paths: String::new(),
        }
    }
}

impl OptionsDraft {
    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    /// The options this draft stands for.
    pub(crate) fn to_options(&self) -> disk_app::ScanOptions {
        disk_app::ScanOptions {
            workers: (!self.automatic)
                .then(|| std::num::NonZeroUsize::new(self.workers))
                .flatten(),
            include_pseudo: self.include_pseudo,
            exclude_names: Self::lines(&self.names),
            exclude_paths: Self::lines(&self.paths),
        }
        .normalised()
    }

    /// Whether the draft no longer describes `options`.
    pub(crate) fn differs_from(&self, options: &disk_app::ScanOptions) -> bool {
        self.to_options() != *options
    }
}
