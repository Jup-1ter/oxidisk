//! Virtualized tree view: `egui_extras::TableBuilder` over `common::RowModel`.

use common::{SortKey, SpikeState};
use eframe::egui::{
    Align, Button, Id, Label, Layout, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2,
};
use egui_extras::{Column, TableBuilder};

/// Id of the invisible focus anchor that represents the tree pane.
pub const TREE_FOCUS_ID: &str = "tree-pane-focus";

/// Row height in points. With zero vertical item spacing, 1M rows are 16M
/// points, just below the 2^24 limit where `f32` loses whole-point precision.
const ROW_H: f32 = common::PROTOCOL_ROW_H;
const INDENT: f32 = 14.0;

/// What the user did in the tree view this frame.
#[derive(Debug, Clone, Copy)]
pub enum TreeAction {
    /// Row clicked.
    Select(usize),
    /// Disclosure triangle clicked.
    Toggle(usize),
    /// Header clicked.
    SetSort(SortKey),
}

/// Scroll request: row and alignment (`None` = scroll just enough).
pub type ScrollTo = (usize, Option<Align>);

pub fn show(ui: &mut Ui, state: &SpikeState, scroll_to: Option<ScrollTo>) -> Vec<TreeAction> {
    let mut actions = Vec::new();
    let pane_rect = ui.available_rect_before_wrap();
    // Registers the pane for keyboard focus without taking pointer input.
    let anchor = ui.interact(
        pane_rect,
        Id::unique(TREE_FOCUS_ID),
        Sense::focusable_noninteractive(),
    );
    ui.spacing_mut().item_spacing.y = 0.0;

    let mut table = TableBuilder::new(ui)
        .id_salt("tree-table")
        .resizable(true)
        .sense(Sense::click())
        .animate_scrolling(false)
        .cell_layout(Layout::left_to_right(Align::Center))
        .column(Column::remainder().at_least(160.0).clip(true))
        .column(Column::initial(90.0).at_least(60.0))
        .column(Column::initial(70.0).at_least(50.0))
        .max_scroll_height(common::PROTOCOL_PANE.h - common::PROTOCOL_TREE_HEADER_H);
    if let Some((row, align)) = scroll_to {
        table = table.scroll_to_row(row, align);
    }

    let sort = state.rows.sort();
    let tree = &state.tree;
    let rows = state.rows.rows();
    table
        .header(common::PROTOCOL_TREE_HEADER_H, |mut header| {
            header.col(|ui| {
                let arrow = if sort == SortKey::NameAsc {
                    " (A-Z)"
                } else {
                    ""
                };
                if ui
                    .add(Button::new(format!("Name{arrow}")).frame(false))
                    .clicked()
                {
                    actions.push(TreeAction::SetSort(SortKey::NameAsc));
                }
            });
            header.col(|ui| {
                let arrow = if sort == SortKey::SizeDesc {
                    " (desc)"
                } else {
                    ""
                };
                if ui
                    .add(Button::new(format!("Size{arrow}")).frame(false))
                    .clicked()
                {
                    actions.push(TreeAction::SetSort(SortKey::SizeDesc));
                }
            });
            header.col(|ui| {
                ui.label("Files");
            });
        })
        .body(|body| {
            body.rows(ROW_H, rows.len(), |mut row| {
                let index = row.index();
                let r = rows[index];
                row.set_selected(state.selected == Some(r.id));
                row.col(|ui| {
                    ui.add_space(f32::from(r.depth) * INDENT);
                    let (rect, resp) = ui.allocate_exact_size(vec2(INDENT, ROW_H), Sense::click());
                    if r.has_children {
                        let c = rect.center();
                        let color = ui.visuals().text_color();
                        let pts = if r.expanded {
                            vec![
                                pos2(c.x - 4.0, c.y - 2.5),
                                pos2(c.x + 4.0, c.y - 2.5),
                                pos2(c.x, c.y + 3.5),
                            ]
                        } else {
                            vec![
                                pos2(c.x - 2.5, c.y - 4.0),
                                pos2(c.x - 2.5, c.y + 4.0),
                                pos2(c.x + 3.5, c.y),
                            ]
                        };
                        ui.painter()
                            .add(Shape::convex_polygon(pts, color, Stroke::NONE));
                        if resp.clicked() {
                            actions.push(TreeAction::Toggle(index));
                        }
                    }
                    ui.add(Label::new(tree.name(r.id)).selectable(false).truncate());
                });
                row.col(|ui| {
                    ui.add(Label::new(common::format_size(tree.size(r.id))).selectable(false));
                });
                row.col(|ui| {
                    ui.add(Label::new(tree.files(r.id).to_string()).selectable(false));
                });
                let resp = row.response();
                if resp.clicked()
                    && !matches!(actions.last(), Some(TreeAction::Toggle(i)) if *i == index)
                {
                    actions.push(TreeAction::Select(index));
                }
            });
        });

    if anchor.has_focus() {
        ui.painter().rect_stroke(
            pane_rect.shrink(1.0),
            0.0,
            Stroke::new(2.0, ui.visuals().selection.bg_fill),
            StrokeKind::Inside,
        );
    }
    actions
}
