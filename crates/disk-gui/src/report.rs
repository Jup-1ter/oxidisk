//! The scan report window: what the last scan skipped, failed on and warned
//! about, with every affected entry one click away (SCAN-030..032).

#![cfg_attr(
    not(test),
    expect(
        clippy::wildcard_imports,
        reason = "a child of the window module: it shares the private helpers of its parent"
    )
)]
#![expect(
    clippy::redundant_pub_crate,
    reason = "private module: `pub(crate)` documents the surface the window uses"
)]

use super::*;
use disk_app::ScanReport;

/// The report of one snapshot, reused across frames.
pub(crate) struct ReportCache {
    snapshot: Arc<Snapshot>,
    report: ScanReport,
}

/// Rows of an error list shown without scrolling.
const LIST_ROWS: f32 = 8.0;

impl Gui {
    fn refresh_report_cache(&mut self) {
        let Some(snapshot) = self.app.state().snapshot.clone() else {
            self.report_cache = None;
            return;
        };
        if self
            .report_cache
            .as_ref()
            .is_some_and(|cache| Arc::ptr_eq(&cache.snapshot, &snapshot))
        {
            return;
        }
        let report = ScanReport::from_snapshot(&snapshot);
        self.report_cache = Some(ReportCache { snapshot, report });
    }

    /// Shows the scan report while it is open.
    pub(crate) fn report_window(&mut self, ctx: &egui::Context) {
        if !self.show_report {
            return;
        }
        self.refresh_report_cache();
        let mut open = true;
        let mut commands = Vec::new();
        tool_window(
            ctx,
            text::en(text::Msg::ScanReportMenu),
            &mut open,
            Scroll::Both,
            360.0,
            (560.0, 520.0),
            |ui| match &self.report_cache {
                None => {
                    ui.label(text::en(text::Msg::ReportNoSnapshot));
                }
                Some(cache) => report_contents_view(ui, cache, &mut commands),
            },
        );
        self.show_report = open;
        self.run_pane_commands(commands);
    }
}

fn heading(ui: &mut egui::Ui, title: &str) {
    ui.add_space(8.0);
    ui.label(egui::RichText::new(title).strong().size(14.0));
    ui.add_space(2.0);
}

#[expect(
    clippy::too_many_lines,
    reason = "one section per kind of finding, each a short grid"
)]
fn report_contents_view(ui: &mut egui::Ui, cache: &ReportCache, commands: &mut Vec<Command>) {
    let report = &cache.report;
    egui::Grid::new("report-totals")
        .num_columns(2)
        .striped(true)
        .spacing([16.0, 4.0])
        .show(ui, |ui| {
            row_pair(
                ui,
                text::en(text::Msg::ReportFiles),
                report.files.to_string(),
            );
            row_pair(
                ui,
                text::en(text::Msg::ReportInodes),
                report.inodes.to_string(),
            );
            row_pair(ui, text::en(text::Msg::ReportDirs), report.dirs.to_string());
            row_pair(
                ui,
                text::en(text::Msg::ReportApparent),
                format::bytes(report.apparent_bytes),
            );
            let allocated = if report.allocated_lower_bound {
                format!(
                    "{} {}",
                    text::en(text::Msg::ReportLowerBound),
                    format::bytes(report.allocated_bytes)
                )
            } else {
                format::bytes(report.allocated_bytes)
            };
            row_pair(ui, text::en(text::Msg::ReportAllocated), allocated);
            row_pair(
                ui,
                text::en(text::Msg::ReportDuration),
                format::duration(report.elapsed),
            );
            ui.label(text::en(text::Msg::ReportCompleteness));
            if report.complete {
                ui.label(text::en(text::Msg::ReportCompleteYes));
            } else {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    text::en(text::Msg::ReportCompleteNo),
                );
            }
            ui.end_row();
        });

    if report.hardlink_secondary_names > 0 || report.external_link_names > 0 {
        heading(ui, text::en(text::Msg::ReportHardLinks));
        egui::Grid::new("report-links")
            .num_columns(2)
            .striped(true)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                row_pair(
                    ui,
                    text::en(text::Msg::ReportExtraNames),
                    report.hardlink_secondary_names.to_string(),
                );
                row_pair(
                    ui,
                    text::en(text::Msg::ReportSavedApparent),
                    format::bytes(report.hardlink_deduped_apparent),
                );
                row_pair(
                    ui,
                    text::en(text::Msg::ReportSavedAllocated),
                    format::bytes(report.hardlink_deduped_allocated),
                );
                row_pair(
                    ui,
                    text::en(text::Msg::ReportExternalLinks),
                    report.external_link_names.to_string(),
                );
            });
    }

    if report.skipped.total() > 0 {
        heading(ui, text::en(text::Msg::ReportSkippedHeading));
        egui::Grid::new("report-skipped")
            .num_columns(2)
            .striped(true)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                for (label, count) in [
                    (
                        text::Msg::ReportMountBoundary,
                        report.skipped.mount_boundary,
                    ),
                    (text::Msg::ReportPseudo, report.skipped.pseudo),
                    (text::Msg::ReportAutomount, report.skipped.automount),
                    (text::Msg::ReportExcluded, report.skipped.excluded),
                ] {
                    if count > 0 {
                        row_pair(ui, text::en(label), count.to_string());
                    }
                }
            });
    }

    if !report.errors.is_empty() {
        heading(ui, text::en(text::Msg::ReportErrorsHeading));
        for group in &report.errors {
            let title = format!("{} ({})", text::error_kind(group.kind), group.nodes.len());
            egui::CollapsingHeader::new(title)
                .id_salt(("report-errors", format!("{:?}", group.kind)))
                .default_open(report.errors.len() == 1)
                .show(ui, |ui| {
                    let height = ui.spacing().interact_size.y;
                    egui::ScrollArea::vertical()
                        .id_salt(("report-errors-list", format!("{:?}", group.kind)))
                        .max_height(height * LIST_ROWS)
                        .auto_shrink([false, true])
                        .show_rows(ui, height, group.nodes.len(), |ui, range| {
                            for &id in &group.nodes[range] {
                                ui.horizontal(|ui| {
                                    if ui.small_button(text::en(text::Msg::ReportShow)).clicked() {
                                        commands.push(Command::SelectId(id, SelectMode::Replace));
                                        commands.push(Command::RevealInTree(id));
                                    }
                                    let path =
                                        cache.snapshot.path(id).map_or_else(String::new, |path| {
                                            path.display().to_string()
                                        });
                                    ui.add(egui::Label::new(path).truncate());
                                });
                            }
                        });
                });
        }
    }

    if !report.warnings.is_empty() {
        heading(ui, text::en(text::Msg::ReportWarningsHeading));
        for warning in &report.warnings {
            ui.add(egui::Label::new(text::scan_warning(warning)).wrap());
        }
    }

    if !report.has_findings() {
        ui.add_space(8.0);
        ui.label(text::en(text::Msg::ReportNothing));
    }
}

fn row_pair(ui: &mut egui::Ui, label: &str, value: String) {
    ui.label(egui::RichText::new(label).color(ui.visuals().weak_text_color()));
    ui.label(value);
    ui.end_row();
}
