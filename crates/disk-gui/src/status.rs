//! The selection bar and the status bar at the bottom of the window.

#![cfg_attr(
    not(test),
    expect(
        clippy::wildcard_imports,
        reason = "a child of the window module: it shares the private helpers of its parent"
    )
)]

use super::*;
use crate::responsive::Arrangement;

impl Gui {
    /// What is selected and what can be done with it, always in the same place.
    pub(crate) fn selection_bar(&mut self, ui: &mut egui::Ui, tokens: theme::Tokens) {
        Panel::bottom("selection")
            .frame(theme::bar_frame(tokens, 4))
            .show(ui, |ui| {
                let state = self.app.state();
                let primary = state.selection.primary();
                let cleanup = self.app.cleanup_available();
                let snapshot = state.snapshot.clone();
                let node = primary.and_then(|id| snapshot.as_deref().and_then(|s| s.node(id)));
                let path = primary.and_then(|id| snapshot.as_deref().and_then(|s| s.path(id)));
                let selected = state.selection.paths();
                let marked =
                    !selected.is_empty() && selected.iter().all(|path| self.app.is_marked(path));
                let is_dir = node.is_some_and(|node| node.kind() == NodeKind::Dir);
                let share = primary
                    .zip(snapshot.as_deref())
                    .and_then(|(id, snapshot)| percent_of_parent(snapshot, id));
                let count = state.selection.ids().len();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if cleanup {
                            let marks = self.app.marks().len();
                            if marks > 0
                                && ui
                                    .button(format!("{} ({marks})", text::en(text::Msg::Review)))
                                    .on_hover_text(text::en(text::Msg::ReviewHint))
                                    .clicked()
                            {
                                self.app.handle(Command::OpenReview);
                            }
                            let (label, hint) = if marked {
                                (text::en(text::Msg::Unmark), text::en(text::Msg::UnmarkHint))
                            } else {
                                (text::en(text::Msg::Mark), text::en(text::Msg::MarkHint))
                            };
                            let label = if count > 1 {
                                format!("{label} ({count})")
                            } else {
                                label.to_owned()
                            };
                            if ui
                                .add_enabled(primary.is_some(), egui::Button::new(label))
                                .on_hover_text(hint)
                                .clicked()
                            {
                                self.app.handle(Command::ToggleMarkSelection);
                            }
                        }
                        if ui
                            .add_enabled(primary.is_some(), egui::Button::new(text::reveal()))
                            .on_hover_text(text::en(text::Msg::RevealHint))
                            .clicked()
                        {
                            self.reveal_selection();
                        }
                        if ui
                            .add_enabled(is_dir, egui::Button::new(text::en(text::Msg::ZoomInto)))
                            .on_hover_text(text::en(text::Msg::ZoomIntoHint))
                            .clicked()
                        {
                            self.zoom_to_selection();
                        }
                        if let Some(node) = node {
                            let size = format::bytes(node.alloc_total());
                            let summary = share.map_or_else(
                                || size.clone(),
                                |share| {
                                    format!(
                                        "{size} · {share:.1}% {}",
                                        text::en(text::Msg::SelectionOfParent)
                                    )
                                },
                            );
                            ui.label(egui::RichText::new(summary).strong());
                        }
                        match &path {
                            Some(path) => {
                                let mut shown = path.display().to_string();
                                if count > 1 {
                                    shown = format!("{shown}  (+{})", count - 1);
                                }
                                ui.add(
                                    egui::Label::new(shown.as_str())
                                        .truncate()
                                        .show_tooltip_when_elided(true),
                                );
                            }
                            None => {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(text::en(text::Msg::SelectionNone))
                                            .color(tokens.muted),
                                    )
                                    .truncate(),
                                );
                            }
                        }
                    });
                });
            });
    }

    /// One row: scan state, totals, free space and the latest notice.
    #[expect(
        clippy::too_many_lines,
        reason = "one row of independent items, each a short block"
    )]
    pub(crate) fn status_bar(
        &mut self,
        ui: &mut egui::Ui,
        tokens: theme::Tokens,
        arrangement: Arrangement,
    ) {
        Panel::bottom("status")
            .frame(theme::status_frame(tokens))
            .show(ui, |ui| {
                let state = self.app.state();
                let compact = arrangement == Arrangement::Compact;
                let mut open_report = false;
                ui.horizontal(|ui| {
                    match &state.scan {
                        ScanStatus::Idle => {
                            theme::status(ui, tokens.muted, text::en(text::Msg::Idle));
                        }
                        ScanStatus::Running { progress } => {
                            ui.spinner();
                            if let Some(progress) = progress {
                                ui.label(text::counts(
                                    progress.files,
                                    progress.dirs,
                                    progress.errors,
                                ));
                                if !compact {
                                    ui.label(text::sizes(
                                        &format::bytes(progress.apparent_bytes),
                                        &format::bytes(progress.allocated_bytes),
                                    ));
                                }
                                ui.label(format::duration(progress.elapsed));
                            } else {
                                ui.label(text::en(text::Msg::Starting));
                            }
                        }
                        ScanStatus::Failed(message) => {
                            ui.colored_label(
                                ui.visuals().error_fg_color,
                                text::scan_failed(message),
                            );
                        }
                    }
                    // Waiting for the result of a background search, not for the
                    // debounce of typing.
                    if state.search.pending {
                        ui.spinner();
                        ui.label(text::en(text::Msg::Searching));
                    }
                    if let Some(matches) = &state.search.matches {
                        ui.separator();
                        ui.label(text::matches(matches.len()));
                    }
                    if let Some(snapshot) = &state.snapshot {
                        let summary = snapshot.summary();
                        ui.separator();
                        let counts = text::counts(summary.files, summary.dirs, summary.errors);
                        if summary.errors > 0 || summary.incomplete {
                            let label = if summary.incomplete {
                                format!("{counts} · {}", text::en(text::Msg::Incomplete))
                            } else {
                                counts
                            };
                            if ui
                                .link(label)
                                .on_hover_text(text::en(text::Msg::ScanReportHint))
                                .clicked()
                            {
                                open_report = true;
                            }
                        } else {
                            ui.label(counts);
                        }
                    }
                    if !compact && let Some(space) = &state.fs.space {
                        ui.separator();
                        if space.total > 0 {
                            ui.add(
                                egui::ProgressBar::new(progress_fraction_u64(
                                    space.used,
                                    space.total,
                                ))
                                .desired_width(60.0)
                                .desired_height(8.0),
                            );
                        }
                        let distinguishes_available = state.fs.distinguishes_available();
                        ui.label(text::space(
                            &format::bytes(space.used),
                            &format::bytes(space.total),
                            &format::bytes(if distinguishes_available {
                                space.available
                            } else {
                                space.free
                            }),
                            distinguishes_available,
                        ));
                    }
                    if let Some(error) = &state.fs.error {
                        ui.separator();
                        ui.label(text::fs_error(error));
                    }
                    if let Some(notice) = state.messages.last() {
                        ui.separator();
                        let text = text::en(notice.msg);
                        let message = notice.detail.as_ref().map_or_else(
                            || text.to_owned(),
                            |detail| text::with_detail(text, detail),
                        );
                        ui.add(egui::Label::new(message).truncate());
                    }
                });
                if open_report {
                    self.show_report = true;
                }
            });
    }

    /// Notice about entries a platform privacy mechanism hid (MAC-002).
    pub(crate) fn privacy_notice(&self, ui: &mut egui::Ui, tokens: theme::Tokens) {
        let count = self.app.state().privacy_denials;
        if count == 0 {
            return;
        }
        Panel::top("full-disk-access")
            .frame(theme::bar_frame(tokens, 4))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        text::en(text::Msg::FullDiskAccessNeeded),
                    );
                    ui.label(text::skipped(count));
                });
            });
    }
}

/// `used / total` as a fraction of a progress bar.
#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "a progress bar needs no more precision than an f32"
)]
fn progress_fraction_u64(used: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    (used as f64 / total as f64).clamp(0.0, 1.0) as f32
}
