//! Thin egui front end (GUI-002, ADR-0008, ADR-0015).
//!
//! The crate contains layout wiring and input only: every decision comes from
//! [`disk_app`], which is driven with [`Command`]s. The shell has the toolbar,
//! the tree table, the treemap, the status bar and the details panel.

pub mod bench;
pub mod format;
mod layout;
#[cfg(target_os = "macos")]
mod macos;
pub mod platform;
mod theme;

use std::borrow::Cow;
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, Wake, Waker as TaskWaker};
use std::time::{Duration, Instant, SystemTime};

use disk_app::map::MapPalette;
use disk_app::text;
use disk_app::tree::percent_of_parent;
use disk_app::{
    Action, AgeStats, App, BUCKET_COUNT, ColourScheme, Command, Direction, HandoffConfirmation,
    HandoffOutcome, HiddenFilter, MAX_OLDER_THAN, Marks, Method, Metric, Order, Outcome, Pane,
    Plan, PlanItem, Platform, Report, Review, Risk, Row, RuleMatch, ScanStatus, SearchState,
    SearchTarget, SelectMode, SizeDistributionState, Theme, TreeColumns, TreeModel, Waker, Warning,
};
use disk_app::{Column as TreeColumn, Overlay};
use disk_core::diff::{DiffEntry, DiffEntryValues, DiffTotals, DirectoryDelta};
use disk_core::snapshot::{NodeId, NodeKind, NodePath, Snapshot};
use disk_core::stats::{LargestEntry, SizeDistribution, Stats};
use disk_scan::MountPolicy;
use disk_treemap::{CellKind, Layout, Point, Rect as LayoutRect};
use eframe::egui::{self, Align2, Color32, FontId, Panel, Pos2, Sense, Shape, Stroke, StrokeKind};
use egui_extras::{Column as ExtraColumn, TableBuilder};

pub use platform::platform;

const METRICS: [Metric; 4] = [
    Metric::Allocated,
    Metric::Apparent,
    Metric::Files,
    Metric::OlderThan,
];
const COLOURS: [ColourScheme; 3] = [ColourScheme::Type, ColourScheme::Age, ColourScheme::Depth];
const THEMES: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];
const MOUNT_POLICIES: [MountPolicy; 3] = [
    MountPolicy::StayOnMount,
    MountPolicy::StayOnFilesystem,
    MountPolicy::CrossAll,
];
const SEARCH_TARGETS: [SearchTarget; 3] = [
    SearchTarget::Name,
    SearchTarget::Path,
    SearchTarget::Extension,
];
const KINDS: [NodeKind; 4] = [
    NodeKind::File,
    NodeKind::Dir,
    NodeKind::Symlink,
    NodeKind::Special,
];
const HIDDEN: [HiddenFilter; 3] = [
    HiddenFilter::Any,
    HiddenFilter::Hidden,
    HiddenFilter::Visible,
];
/// Seconds in one day, for the day-relative modification-time filters.
const DAY_SECS: u64 = 24 * 60 * 60;
/// How long search typing waits before the matches are recomputed (FIND-001).
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// Width of the editable root path in the app bar (T12.10).
const ROOT_EDIT_WIDTH: f32 = 260.0;

/// Row height of the tree and catalog tables in points (TREE-003).
///
/// The height must clear the 13.5 pt body font with room for ascenders and
/// descenders, and it must fit the 23 pt action buttons of a catalog row:
/// a shorter row clipped glyphs and painted a sliver of the next row, which
/// the review saw as fragments while scrolling (T10.6).
const ROW_HEIGHT: f32 = 24.0;
/// Indentation of one tree level.
const INDENT: f32 = 12.0;
/// Header height of the tree and catalog tables.
///
/// The header holds frame-less sort buttons whose height follows
/// `spacing.interact_size.y` (26 pt); a 20 pt header clipped them and let the
/// pane-focus strip cross the column titles (T10.6).
const HEADER_HEIGHT: f32 = 28.0;

/// Columns of the tree view (TREE-001): key, title, initial width.
///
/// Widths are in points, as is everything the shell lays out, so the same
/// logical size holds at any `pixels_per_point` (UX-001, `HiDPI`).
const COLUMNS: [(TreeColumn, &str, f32); 8] = [
    (TreeColumn::Name, text::en(text::Msg::ColumnName), 220.0),
    (TreeColumn::Type, text::en(text::Msg::ColumnType), 60.0),
    (TreeColumn::Allocated, text::en(text::Msg::Allocated), 80.0),
    (TreeColumn::Apparent, text::en(text::Msg::Apparent), 80.0),
    (
        TreeColumn::Percentage,
        text::en(text::Msg::ColumnPercentage),
        50.0,
    ),
    (TreeColumn::Files, text::en(text::Msg::ColumnFiles), 50.0),
    (
        TreeColumn::Directories,
        text::en(text::Msg::ColumnDirectories),
        50.0,
    ),
    (
        TreeColumn::Modified,
        text::en(text::Msg::ColumnModified),
        140.0,
    ),
];

/// The columns the tree table draws, in the configured order (TREE-004).
///
/// The table reads its order and visibility from the settings; the default
/// metadata above only supplies the title and initial width of each column.
fn table_columns(settings: &TreeColumns) -> Vec<(TreeColumn, &'static str, f32)> {
    settings
        .visible()
        .into_iter()
        .map(|column| {
            let (title, width) = column_meta(column);
            (column, title, width)
        })
        .collect()
}

/// Title and initial width of a tree column (TREE-001).
fn column_meta(column: TreeColumn) -> (&'static str, f32) {
    COLUMNS
        .iter()
        .find(|(known, _, _)| *known == column)
        .map_or(("", 50.0), |&(_, title, width)| (title, width))
}

/// Narrowest a table column may become in points (M11 review #4).
const MIN_COLUMN_WIDTH: f32 = 40.0;

/// Narrowest a tree column may become in points (T12.3, review #10).
///
/// Lower than [`MIN_COLUMN_WIDTH`] so the tree pane can shrink until almost
/// every column is only a few characters wide; the headers elide and the cells
/// keep their tooltips.
const TREE_MIN_COLUMN_WIDTH: f32 = 28.0;

/// Characters of a tree header kept at the minimum width before the ellipsis.
const TREE_MIN_HEADER_CHARS: usize = 2;

/// Gap between table columns, matching `theme`'s `item_spacing.x` (T11.4).
const COLUMN_SPACING: f32 = 8.0;

/// Width a vertical scrollbar allocates in a table (T11.4, T11.6).
const SCROLLBAR_WIDTH: f32 = 8.0;

/// Height of a resizable window's title bar, matching `theme`'s
/// `interact_size.y` (M11 review #12).
const TITLE_BAR_HEIGHT: f32 = 26.0;

/// Narrowest value column the details panel must keep for readable values
/// (M11 review #13).
const DETAILS_VALUE_WIDTH: f32 = 160.0;

/// Bounded number of rows sampled for a column's desired width.
///
/// The sample keeps the per-frame cost independent of the row count
/// (TREE-003); it is only walked when the cached widths go stale.
const WIDTH_SAMPLE: usize = 256;

/// Cached desired and minimum widths of one table (M11 review #3/#4).
struct WidthCache {
    snapshot: Arc<Snapshot>,
    row_count: usize,
    columns: Vec<TreeColumn>,
    desired: Vec<f32>,
    at_least: Vec<f32>,
}

/// Width of `text` in the body font, in points.
fn text_width(ctx: &egui::Context, text: &str) -> f32 {
    let font = FontId::proportional(13.5);
    ctx.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font, Color32::WHITE)
            .size()
            .x
    })
}

/// Room a cell needs for `text`, including its horizontal padding.
fn cell_width(ctx: &egui::Context, text: &str) -> f32 {
    text_width(ctx, text) + 12.0
}

/// Room a header needs for `title`, including button padding.
fn header_width(ctx: &egui::Context, title: &str) -> f32 {
    text_width(ctx, title) + 16.0
}

/// Narrowest width a tree header keeps: the first characters plus an ellipsis.
fn tree_header_min_width(ctx: &egui::Context, title: &str) -> f32 {
    let mut elided: String = title.chars().take(TREE_MIN_HEADER_CHARS).collect();
    elided.push('…');
    cell_width(ctx, &elided).max(TREE_MIN_COLUMN_WIDTH)
}

/// Narrowest width the tree table needs for its visible columns.
///
/// It is the sum of the column minima, the gaps, one vertical scrollbar and the
/// pane inset. Giving the pane this exact minimum stops the drag where the
/// table still fits, instead of leaving a dark strip and snapping back (T12.3,
/// review #2/#10).
fn tree_min_width(ctx: &egui::Context, columns: &[(TreeColumn, &'static str, f32)]) -> f32 {
    let gaps =
        COLUMN_SPACING * u16::try_from(columns.len().saturating_sub(1)).map_or(f32::MAX, f32::from);
    let widths: f32 = columns
        .iter()
        .map(|&(_, title, _)| tree_header_min_width(ctx, title))
        .sum();
    widths + gaps + SCROLLBAR_WIDTH + theme::pane_inset().sum().x + 2.0
}

/// Shows a resizable panel with an intentional hover/drag highlight.
///
/// egui paints its own transient edge from `widgets.active`/`hovered.fg_stroke`
/// after the contents; that line stopped short of the window corner, and simply
/// removing it left no feedback at all. The built-in stroke is suppressed and
/// the shell paints a full-length accent edge along the side being resized,
/// with a thicker edge while the drag is active (T12.5, review #15).
fn quiet_panel<R>(
    ui: &mut egui::Ui,
    id: &str,
    side: Dock,
    panel: Panel,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let original = ui.style().clone();
    let mut quiet = original.as_ref().clone();
    quiet.visuals.widgets.active.fg_stroke = Stroke::NONE;
    quiet.visuals.widgets.hovered.fg_stroke = Stroke::NONE;
    ui.set_style(quiet);
    let response = panel.show(ui, |ui| {
        ui.set_style(original.clone());
        add_contents(ui)
    });
    ui.set_style(original);
    let resize_id = ui.scope_id().with(id).with("__resize");
    if let Some(resize) = ui.ctx().read_response(resize_id)
        && (resize.hovered() || resize.dragged())
    {
        paint_panel_highlight(
            ui,
            resize_id,
            side,
            response.response.rect,
            resize.dragged(),
        );
    }
    response
}

/// Paints the accent edge of a docked pane next to its resize handle.
///
/// The line runs the whole pane side, including the corners, so it does not
/// stop short the way egui's own transient stroke did (T12.5, review #15).
fn paint_panel_highlight(
    ui: &egui::Ui,
    layer: egui::Id,
    side: Dock,
    rect: egui::Rect,
    dragging: bool,
) {
    let tokens = theme::Tokens::of(ui.visuals());
    let width = if dragging { 3.0 } else { 2.0 };
    let painter = ui
        .ctx()
        .layer_painter(egui::LayerId::new(egui::Order::Middle, layer))
        .with_clip_rect(ui.ctx().content_rect());
    let stroke = Stroke::new(width, tokens.accent);
    match side {
        Dock::Left => {
            painter.vline(width.mul_add(-0.5, rect.right()), rect.y_range(), stroke);
        }
        Dock::Right => {
            painter.vline(width.mul_add(0.5, rect.left()), rect.y_range(), stroke);
        }
        Dock::Bottom => {
            painter.hline(rect.x_range(), width.mul_add(0.5, rect.top()), stroke);
        }
        Dock::Hidden | Dock::Floating => {}
    }
}

/// Distributes the tree table's width without growing columns that fit.
///
/// A column whose content already fits keeps its desired width; the columns
/// that still need room share the rest equally, so widening the pane grows the
/// truncated columns (Modified in the review) and never the small ones (Dirs).
/// Space beyond every desire goes to the flex column, normally Name. A manual
/// width is exact: it is removed from the shared pool, and the flex column
/// absorbs the surplus only when it is not the manually sized one
/// (T12.3 review #8).
fn tree_column_widths(
    available: f32,
    spacing: f32,
    desired: &[f32],
    at_least: &[f32],
    overrides: &[Option<f32>],
    flex: usize,
) -> Vec<f32> {
    let count = desired.len().min(at_least.len());
    if count == 0 {
        return Vec::new();
    }
    let gaps = spacing * u16::try_from(count.saturating_sub(1)).map_or(f32::MAX, f32::from);
    let budget = (available - gaps).max(0.0);
    let mut widths = vec![0.0_f32; count];
    let mut fixed = 0.0_f32;
    let mut free = Vec::new();
    for index in 0..count {
        match overrides.get(index).copied().flatten() {
            Some(width) => {
                let width = width.max(at_least[index]);
                widths[index] = width;
                fixed += width;
            }
            None => free.push(index),
        }
    }
    if free.is_empty() {
        return layout::round_to_pixels(&widths);
    }
    let free_budget = (budget - fixed).max(0.0);
    let free_desired: Vec<f32> = free.iter().map(|&index| desired[index]).collect();
    let free_min: Vec<f32> = free.iter().map(|&index| at_least[index]).collect();
    let mut allocated = water_fill(free_budget, &free_desired, &free_min);
    let assigned: f32 = allocated.iter().sum();
    let surplus = free_budget - assigned;
    if surplus > 0.0 {
        // Everything fits; only the flex column may take the extra room. A
        // manual width stays exact, so the surplus then goes to another free
        // column.
        let flex_is_manual = overrides.get(flex).copied().flatten().is_some();
        let target = if flex_is_manual {
            free.last().copied()
        } else {
            Some(flex)
        };
        let position = target
            .and_then(|index| free.iter().position(|&free_index| free_index == index))
            .unwrap_or_else(|| free.len().saturating_sub(1));
        allocated[position] += surplus;
    }
    for (&index, width) in free.iter().zip(allocated) {
        widths[index] = width;
    }
    layout::round_to_pixels(&widths)
}

/// Fills `budget` with widths between each minimum and desire.
///
/// Every column below the common level gets its whole desire; the columns
/// above it get the level. The level is found by bisection, so growth is
/// monotone and continuous (T12.3 review #8).
fn water_fill(budget: f32, desired: &[f32], at_least: &[f32]) -> Vec<f32> {
    let count = desired.len().min(at_least.len());
    let sum_min: f32 = at_least.iter().take(count).sum();
    if budget <= sum_min {
        return at_least.iter().take(count).copied().collect();
    }
    let sum_desired: f32 = desired.iter().take(count).sum();
    if budget >= sum_desired {
        return desired.iter().take(count).copied().collect();
    }
    let highest = desired.iter().take(count).copied().fold(0.0, f32::max);
    let mut low = 0.0_f32;
    let mut high = highest;
    for _ in 0..60 {
        let level = low + (high - low) / 2.0;
        let used: f32 = (0..count)
            .map(|index| level.max(at_least[index]).min(desired[index]))
            .sum();
        if used < budget {
            low = level;
        } else {
            high = level;
        }
    }
    (0..count)
        .map(|index| high.max(at_least[index]).min(desired[index]))
        .collect()
}

/// Distributes `available` points across columns by desire (M11 review #3/#4).
///
/// The widths fill the available width exactly when the minimums allow it,
/// keep a column that wants more room proportionally wider, and never go below
/// its minimum. When even the minima do not fit, the minima win and the table
/// overflows instead of squeezing a column into unreadable fragments.
///
/// This is the [`layout::distribute`] solver with an unlimited cap: a table
/// column may always take the extra room of a wide pane (T12.1).
fn column_widths(available: f32, spacing: f32, desired: &[f32], at_least: &[f32]) -> Vec<f32> {
    let count = desired.len().min(at_least.len());
    if count == 0 {
        return Vec::new();
    }
    let gaps = spacing * u16::try_from(count.saturating_sub(1)).map_or(f32::MAX, f32::from);
    let total = (available - gaps).max(0.0);
    let items: Vec<layout::Demand> = (0..count)
        .map(|index| layout::Demand::new(at_least[index], desired[index], f32::INFINITY))
        .collect();
    layout::round_to_pixels(&layout::distribute(&items, total))
}

/// Desired and minimum widths of the tree columns from a bounded row sample
/// (TREE-001, TREE-003).
fn tree_widths(
    ctx: &egui::Context,
    app: &App,
    columns: &[(TreeColumn, &'static str, f32)],
) -> (Vec<f32>, Vec<f32>) {
    let state = app.state();
    let mut desired: Vec<f32> = columns
        .iter()
        .map(|&(_, title, _)| header_width(ctx, title))
        .collect();
    let at_least: Vec<f32> = columns
        .iter()
        .map(|&(_, title, _)| tree_header_min_width(ctx, title))
        .collect();
    let Some(snapshot) = state.snapshot.as_deref() else {
        return (desired, at_least);
    };
    let row_count = state.tree.rows().len();
    let stride = row_count.div_ceil(WIDTH_SAMPLE).max(1);
    let mut index = 0;
    let mut sampled = 0;
    while index < row_count && sampled < WIDTH_SAMPLE {
        let Some(row) = state.tree.rows_in(index..index + 1).first().copied() else {
            break;
        };
        let Some(node) = snapshot.node(row.id) else {
            index += stride;
            continue;
        };
        let is_package = node.kind() == NodeKind::Dir && app.is_package(row.id);
        for (slot, &(column, _, _)) in desired.iter_mut().zip(columns) {
            let content = match column {
                TreeColumn::Name => {
                    let depth =
                        u16::try_from(row.depth).map_or_else(|_| f32::from(u16::MAX), f32::from);
                    let name = snapshot
                        .name(row.id)
                        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
                    depth.mul_add(INDENT, text_width(ctx, &name))
                }
                TreeColumn::Type => text_width(
                    ctx,
                    if is_package {
                        text::en(text::Msg::Package)
                    } else {
                        text::node_kind(node.kind())
                    },
                ),
                TreeColumn::Allocated => text_width(ctx, &format::bytes(node.alloc_total())),
                TreeColumn::Apparent => text_width(ctx, &format::bytes(node.apparent_total())),
                TreeColumn::Percentage => {
                    let percent = percent_of_parent(snapshot, row.id)
                        .map_or_else(|| "—".to_owned(), |value| format!("{value:.1}%"));
                    text_width(ctx, &percent)
                }
                TreeColumn::Files => text_width(ctx, &node.files().to_string()),
                TreeColumn::Directories => text_width(ctx, &node.dirs().to_string()),
                TreeColumn::Modified => {
                    let modified = node
                        .mtime()
                        .map_or_else(|| text::en(text::Msg::Unknown).to_owned(), format::utc);
                    text_width(ctx, &modified)
                }
            };
            *slot = slot.max(content + 12.0);
        }
        index += stride;
        sampled += 1;
    }
    for (desired, at_least) in desired.iter_mut().zip(&at_least) {
        *desired = desired.max(*at_least);
    }
    (desired, at_least)
}

/// Catalog table columns: title and minimum width (CAT-001).
const fn catalog_columns() -> [(&'static str, f32); 7] {
    [
        (text::en(text::Msg::Rule), MIN_COLUMN_WIDTH),
        (text::en(text::Msg::Path), MIN_COLUMN_WIDTH),
        (text::en(text::Msg::Allocated), MIN_COLUMN_WIDTH),
        (text::en(text::Msg::Apparent), MIN_COLUMN_WIDTH),
        (text::en(text::Msg::ColumnPercentage), MIN_COLUMN_WIDTH),
        (text::en(text::Msg::Risk), MIN_COLUMN_WIDTH),
        (text::en(text::Msg::Action), MIN_COLUMN_WIDTH),
    ]
}

/// The widest label the action cell may draw for `row` (CAT-001).
fn catalog_action_label(row: &CatalogRow) -> String {
    match &row.action {
        Action::Mark => text::en(text::Msg::Unmark).to_owned(),
        Action::Handoff(handoff) => {
            format!("{} {}", text::en(text::Msg::HandOff), handoff.owner())
        }
    }
}

/// Desired and minimum widths of the catalog columns from a bounded sample
/// (CAT-001).
fn catalog_widths(ctx: &egui::Context, rows: &[CatalogRow], total: u64) -> (Vec<f32>, Vec<f32>) {
    let columns = catalog_columns();
    let mut desired: Vec<f32> = columns
        .iter()
        .map(|&(title, _)| header_width(ctx, title))
        .collect();
    let at_least: Vec<f32> = columns
        .iter()
        .map(|&(title, minimum)| header_width(ctx, title).max(minimum))
        .collect();
    let stride = rows.len().div_ceil(WIDTH_SAMPLE).max(1);
    let mut index = 0;
    let mut sampled = 0;
    while index < rows.len() && sampled < WIDTH_SAMPLE {
        let row = &rows[index];
        let values = [
            text::rule(&row.rule, &row.description),
            row.path.display().to_string(),
            format::bytes(row.allocated),
            format::bytes(row.apparent),
            format::percentage(Stats::percentage(row.allocated, total)),
            text::risk(row.risk).to_owned(),
            catalog_action_label(row),
        ];
        for (slot, value) in desired.iter_mut().zip(&values) {
            *slot = slot.max(cell_width(ctx, value));
        }
        index += stride;
        sampled += 1;
    }
    for (desired, at_least) in desired.iter_mut().zip(&at_least) {
        *desired = desired.max(*at_least);
    }
    (desired, at_least)
}

/// Narrowest and shortest size of a resizable table window (M11 review #12).
///
/// The width is the absolute minimum: the window inset, every column at its
/// minimum, the gaps between them and one vertical scrollbar. The height stops
/// the title bar from compressing and always leaves the header and one row
/// visible. Both values are independent of the rows.
fn table_window_min_size(
    column_minima: &[f32],
    spacing: f32,
    scrollbar: f32,
    inset: egui::Margin,
    title_height: f32,
) -> egui::Vec2 {
    let count = column_minima.len();
    let gaps = spacing * u16::try_from(count.saturating_sub(1)).map_or(f32::MAX, f32::from);
    let width = column_minima.iter().sum::<f32>() + gaps + scrollbar + inset.sum().x;
    let height = inset.sum().y + title_height + HEADER_HEIGHT + ROW_HEIGHT;
    egui::vec2(width.max(0.0), height.max(0.0))
}

/// Narrowest size of the details panel (M11 review #13).
///
/// The label and value widths come from the fixed row set, not from the
/// selected node, so selecting a deep path cannot raise the minimum.
fn details_panel_min_size(
    label_width: f32,
    value_width: f32,
    spacing: f32,
    inset: egui::Margin,
    heading_width: f32,
    heading_height: f32,
) -> egui::Vec2 {
    let heading = layout::Demand::new(heading_width, heading_width, heading_width);
    let row = layout::main_axis(
        &[
            layout::Demand::new(label_width, label_width, label_width),
            layout::Demand::new(value_width, value_width, value_width),
        ],
        spacing,
    );
    let width = layout::cross_axis(&[heading, row]).min;
    let height = layout::main_axis(
        &[
            layout::Demand::new(heading_height, heading_height, heading_height),
            layout::Demand::new(ROW_HEIGHT, ROW_HEIGHT, ROW_HEIGHT),
        ],
        spacing,
    )
    .min;
    egui::vec2(
        (width + inset.sum().x).max(0.0),
        (height + inset.sum().y).max(0.0),
    )
}

/// Widest fixed label of the details grid (M11 review #13).
fn details_label_width(ctx: &egui::Context) -> f32 {
    [
        text::Msg::Kind,
        text::Msg::Package,
        text::Msg::Apparent,
        text::Msg::Allocated,
        text::Msg::Mode,
        text::Msg::Owner,
        text::Msg::Links,
        text::Msg::Modified,
        text::Msg::Created,
        text::Msg::Changed,
        text::Msg::Identity,
        text::Msg::Target,
    ]
    .into_iter()
    .map(|label| text_width(ctx, text::en(label)))
    .fold(0.0, f32::max)
}

/// Allocates the statistics window height across sections (M11 review #5).
///
/// The heights fill `available` exactly when the section minima fit, keeping a
/// section that wants more room proportionally taller. The returned overflow
/// is positive only when even the minima do not fit; the caller then falls
/// back to one outer scroll area instead of clipping the lower sections.
fn section_heights(
    available: f32,
    spacing: f32,
    desired: &[f32],
    at_least: &[f32],
) -> (Vec<f32>, f32) {
    let heights = column_widths(available, spacing, desired, at_least);
    let count = heights.len();
    let gaps = spacing * u16::try_from(count.saturating_sub(1)).map_or(f32::MAX, f32::from);
    let used = heights.iter().sum::<f32>() + gaps;
    let overflow = (used - available).max(0.0);
    (heights, overflow)
}

/// Height of one statistics table section: heading, header and `rows` rows
/// (STAT-002).
///
/// `heading` is the measured height of the section heading plus the gap below
/// it; leaving it out made the content taller than the window every frame and
/// the window grew to the screen (T12.3, review #4).
fn table_section_height(rows: usize, heading: f32) -> f32 {
    let rows = u16::try_from(rows).map_or_else(|_| f32::from(u16::MAX), f32::from);
    ROW_HEIGHT.mul_add(rows, heading + HEADER_HEIGHT)
}

/// Height of a statistics section that is not a table: `rows` lines of text
/// below its heading (STAT-003, STAT-004).
fn block_section_height(rows: usize, heading: f32) -> f32 {
    let rows = u16::try_from(rows).map_or_else(|_| f32::from(u16::MAX), f32::from);
    ROW_HEIGHT.mul_add(rows, heading)
}

/// Draws one tree-table cell (TREE-001, TREE-004).
///
/// Returns whether the expand triangle was clicked; the row then skips its own
/// selection handling.
#[expect(
    clippy::too_many_arguments,
    reason = "one row cell needs its model, snapshot, row, column and command sink"
)]
fn tree_cell(
    ui: &mut egui::Ui,
    tree: &TreeModel,
    snapshot: &Snapshot,
    row: Row,
    is_package: bool,
    column: TreeColumn,
    highlight: Option<Color32>,
    commands: &mut Vec<Command>,
) -> bool {
    if let Some(fill) = highlight {
        ui.painter().rect_filled(ui.max_rect(), 0.0, fill);
    }
    let id = row.id;
    let Some(node) = snapshot.node(id) else {
        return false;
    };
    match column {
        TreeColumn::Name => {
            let depth = u16::try_from(row.depth).unwrap_or(u16::MAX);
            ui.add_space(f32::from(depth) * INDENT);
            let mut toggled = false;
            if node.kind() == NodeKind::Dir {
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(INDENT, ROW_HEIGHT), Sense::click());
                let center = rect.center();
                let color = ui.visuals().text_color();
                let points = if tree.is_expanded(id) {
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
                    commands.push(if tree.is_expanded(id) {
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
            toggled
        }
        TreeColumn::Type => {
            ui.label(if is_package {
                text::en(text::Msg::Package)
            } else {
                text::node_kind(node.kind())
            });
            false
        }
        TreeColumn::Allocated => {
            ui.label(format::bytes(node.alloc_total()));
            false
        }
        TreeColumn::Apparent => {
            ui.label(format::bytes(node.apparent_total()));
            false
        }
        TreeColumn::Percentage => {
            let percent = percent_of_parent(snapshot, id)
                .map_or_else(|| "—".to_owned(), |value| format!("{value:.1}%"));
            ui.label(percent);
            false
        }
        TreeColumn::Files => {
            ui.label(node.files().to_string());
            false
        }
        TreeColumn::Directories => {
            ui.label(node.dirs().to_string());
            false
        }
        TreeColumn::Modified => {
            let modified = node
                .mtime()
                .map_or_else(|| text::en(text::Msg::Unknown).to_owned(), format::utc);
            ui.label(modified);
            false
        }
    }
}

/// The application window.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the GUI root tracks independent toolbar and window visibility toggles"
)]
pub struct Gui {
    app: App,
    search: String,
    /// When the pending search text is sent to the app (FIND-001).
    search_deadline: Option<Instant>,
    /// Dock position of the Tree View pane (T12.2).
    tree: DockSlot,
    /// Dock position of the Details pane (T12.2).
    details: DockSlot,
    show_largest: bool,
    show_statistics: bool,
    /// Whether the known-locations catalog panel is open (CAT-001).
    show_catalog: bool,
    /// Whether the keyboard-shortcut help window is open (T12.6).
    show_help: bool,
    /// Set by the search shortcut and consumed by the toolbar.
    focus_search: bool,
    /// Text of the editable root path in the app bar (T12.10).
    root_edit: String,
    /// Root the editable path was last synchronised with.
    root_edit_root: Option<PathBuf>,
    /// Node whose details were last requested.
    last_details: Option<NodeId>,
    /// Primary selection the tree last scrolled to.
    last_tree_scroll: Option<NodeId>,
    /// Cached treemap mesh and header labels for one layout.
    mesh: Option<MeshCache>,
    /// Cached search highlight for one layout and match set (FIND-003).
    search_cache: Option<SearchCache>,
    /// Cached desired column widths of the tree table (M11 review #4).
    tree_widths: Option<WidthCache>,
    /// Manual tree-column widths from dragging a header divider (T12.3 #8).
    ///
    /// Session-only, like the dock layout; a restart starts from the content
    /// widths. Keyed by column so hiding and showing keeps the width.
    tree_column_overrides: HashMap<TreeColumn, f32>,
    /// Cached desired column widths of the catalog table (M11 review #4).
    catalog_widths: Option<WidthCache>,
    /// Catalog rows of the installed snapshot, reused across frames (T10.4).
    catalog_cache: Option<CatalogCache>,
    /// Bounds of the last treemap layout, for the benchmark report.
    last_map_bounds: Option<LayoutRect>,
    /// Synthetic hover position in 0..1 pane coordinates (benchmark only).
    scripted_hover: Option<(f32, f32)>,
    /// Active benchmark run, if started with `--bench`.
    bench: Option<bench::BenchRun>,
    /// Theme last applied to the context; `None` before the first frame.
    theme: Option<Theme>,
    /// Pending platform file dialog, if any (T10.2).
    dialog: Option<DialogState>,
    /// When the last dialog finished; used to swallow a queued click.
    dialog_cooldown: Option<Instant>,
    /// Native application menu (macOS only, MAC-007).
    #[cfg(target_os = "macos")]
    menu: Option<macos::MacMenu>,
}

/// Cached drawing of one layout: fills and header labels.
struct MeshCache {
    layout: Arc<Layout<NodeId>>,
    origin: Pos2,
    colour: ColourScheme,
    /// Theme palette the fills and overlays were built for (T12.8).
    palette: MapPalette,
    /// The mark set the fills were built for; marks change without a layout.
    marks: Marks,
    /// Label colour the galleys were laid out with (UX-001).
    label_colour: Color32,
    /// Scale factor the galleys were rasterised at (UX-001, `HiDPI`).
    pixels_per_point: f32,
    mesh: Arc<egui::Mesh>,
    labels: Vec<Shape>,
}

/// Cached search highlight of one layout and one match set (FIND-003).
///
/// Classifying every cell costs O(cells), so the shapes are built once per
/// match set instead of once per frame; a frame only copies them.
struct SearchCache {
    layout: Arc<Layout<NodeId>>,
    origin: Pos2,
    accent: Color32,
    matches: Vec<NodeId>,
    shapes: Vec<Shape>,
}

/// Catalog rows of one snapshot, reused across frames (T10.4, CAT-001).
///
/// Matching walks every node against every rule, so the catalog panel used to
/// repeat that work whenever it was drawn or scrolled. The rows and the
/// snapshot total depend only on the installed snapshot: the catalog rules are
/// loaded once at startup (CAT-002) and never change while the application
/// runs. The cache is therefore invalidated by pointer identity of the snapshot
/// ([`Arc::ptr_eq`]) and by nothing else; marks only affect the action button
/// label and are read separately.
struct CatalogCache {
    /// Snapshot the rows were built from.
    snapshot: Arc<Snapshot>,
    /// Rows in match order, which is snapshot preorder (ADR-0013 §3).
    rows: Vec<CatalogRow>,
    /// Allocated bytes of the snapshot root, the share column's denominator.
    total: u64,
}

/// How long a finished dialog stays closed against a queued click.
///
/// A modal picker used to run inside the click handler; when it returned,
/// the still-queued click could activate the same button again (T10.2).
const DIALOG_COOLDOWN: Duration = Duration::from_millis(250);

/// Which command a pending file dialog will produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DialogPurpose {
    ChooseDirectory,
    SaveSnapshot,
    LoadSnapshot,
    CompareSnapshot,
    ExportJson,
    ExportCsv,
}

/// A file dialog polled by the event loop instead of blocking it (T10.2).
struct DialogState {
    purpose: DialogPurpose,
    future: Pin<Box<dyn Future<Output = Option<rfd::FileHandle>> + Send>>,
}

/// Where a movable pane sits in the shell (T12.2).
///
/// The GUI owns this state and never writes it to the settings, so a restart
/// starts from the default layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dock {
    /// The pane is closed; its last position is remembered for re-opening.
    Hidden,
    /// A column at the left edge.
    Left,
    /// A column at the right edge.
    Right,
    /// A row above the status bar, between the side columns.
    Bottom,
    /// A separate floating window.
    Floating,
}

/// A dockable main pane (T12.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DockPane {
    Tree,
    Details,
}

/// The two movable panes, in the fixed order they share a side (T12.2).
const DOCK_PANES: [DockPane; 2] = [DockPane::Tree, DockPane::Details];

/// Height of a pane docked at the bottom, in points (T12.2).
const DOCK_BOTTOM_HEIGHT: f32 = 240.0;

/// Smallest height of a pane docked at the bottom, in points (T12.2).
const DOCK_MIN_HEIGHT: f32 = 96.0;

/// Position and remembered position of one movable pane (T12.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DockSlot {
    /// Current position.
    dock: Dock,
    /// Last position that was not [`Dock::Hidden`], used when re-opening.
    last: Dock,
}

impl DockSlot {
    /// A visible pane at `dock`.
    const fn new(dock: Dock) -> Self {
        Self { dock, last: dock }
    }

    /// A closed pane that re-opens at `last`.
    const fn hidden(last: Dock) -> Self {
        Self {
            dock: Dock::Hidden,
            last,
        }
    }

    /// Whether the pane is rendered.
    const fn shown(self) -> bool {
        !matches!(self.dock, Dock::Hidden)
    }

    /// Moves the pane, remembering a position that can be restored.
    const fn set(&mut self, dock: Dock) {
        if !matches!(dock, Dock::Hidden) {
            self.last = dock;
        }
        self.dock = dock;
    }

    /// Shows a hidden pane at its last position, or hides a visible one.
    const fn toggle(&mut self) {
        if self.shown() {
            self.dock = Dock::Hidden;
        } else {
            self.dock = self.last;
        }
    }
}

/// The panes docked on `side`, in render order (T12.2).
///
/// Both panes on one side stack as two strips with the Tree View outermost;
/// the order is fixed so a move never depends on the previous layout.
fn docked_on(tree: Dock, details: Dock, side: Dock) -> impl Iterator<Item = DockPane> {
    DOCK_PANES.into_iter().filter(move |pane| {
        let dock = match pane {
            DockPane::Tree => tree,
            DockPane::Details => details,
        };
        dock == side
    })
}

/// Side of the square dock-header buttons, matching the row height (T12.2).
const DOCK_BUTTON_SIZE: f32 = 26.0;

/// Pane-header dock control; returns the requested position (T12.2).
///
/// The control is a square button with a painted vertical ellipsis. The
/// bundled fonts have no `⋮` (U+22EE), so the glyph is painted instead of
/// written as text, and the button matches the close control next to it
/// (T12.2 review follow-up).
fn dock_menu(ui: &mut egui::Ui, current: Dock) -> Option<Dock> {
    let mut next = None;
    let response = dock_header_button(ui);
    let ink = ui.style().interact(&response).fg_stroke.color;
    let center = response.rect.center();
    for offset in [-5.0, 0.0, 5.0] {
        ui.painter()
            .circle_filled(center + egui::vec2(0.0, offset), 1.6, ink);
    }
    egui::Popup::menu(&response).show(|ui| {
        for (dock, label) in [
            (Dock::Left, text::Msg::DockLeft),
            (Dock::Right, text::Msg::DockRight),
            (Dock::Bottom, text::Msg::DockBottom),
            (Dock::Floating, text::Msg::DockFloating),
        ] {
            if ui.radio(current == dock, text::en(label)).clicked() {
                next = Some(dock);
                ui.close();
            }
        }
        ui.separator();
        if ui.button(text::en(text::Msg::DockClose)).clicked() {
            next = Some(Dock::Hidden);
            ui.close();
        }
    });
    response.on_hover_text(text::en(text::Msg::Dock));
    next
}

/// A square, frame-styled button for a dock header.
fn dock_header_button(ui: &mut egui::Ui) -> egui::Response {
    ui.add(egui::Button::new("").min_size(egui::vec2(DOCK_BUTTON_SIZE, DOCK_BUTTON_SIZE)))
}

/// The close control of a dock header, sized like [`dock_menu`].
fn dock_close_button(ui: &mut egui::Ui) -> egui::Response {
    let response = dock_header_button(ui);
    let ink = ui.style().interact(&response).fg_stroke.color;
    let center = response.rect.center();
    let arm = 4.5;
    ui.painter().line_segment(
        [
            center + egui::vec2(-arm, -arm),
            center + egui::vec2(arm, arm),
        ],
        Stroke::new(1.6, ink),
    );
    ui.painter().line_segment(
        [
            center + egui::vec2(-arm, arm),
            center + egui::vec2(arm, -arm),
        ],
        Stroke::new(1.6, ink),
    );
    response.on_hover_text(text::en(text::Msg::DockClose))
}

/// Erases the distinct opaque types of the platform dialog futures (T10.2).
fn dialog_future(
    future: impl Future<Output = Option<rfd::FileHandle>> + Send + 'static,
) -> Pin<Box<dyn Future<Output = Option<rfd::FileHandle>> + Send>> {
    Box::pin(future)
}

/// Wakes the UI thread when the platform dialog completes.
struct RepaintWake(egui::Context);

impl Wake for RepaintWake {
    fn wake(self: Arc<Self>) {
        self.0.request_repaint();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.request_repaint();
    }
}

impl Gui {
    /// Builds the window around a headless [`App`].
    #[must_use]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        platform: Platform,
        options: Option<bench::BenchOptions>,
    ) -> Self {
        theme::install(&cc.egui_ctx);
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
            search_deadline: None,
            tree: DockSlot::new(Dock::Left),
            details: if bench_mode {
                DockSlot::hidden(Dock::Right)
            } else {
                DockSlot::new(Dock::Right)
            },
            show_largest: false,
            show_statistics: false,
            show_catalog: false,
            show_help: false,
            focus_search: false,
            root_edit: state
                .root
                .as_ref()
                .map_or_else(String::new, |path| path.display().to_string()),
            root_edit_root: state.root.clone(),
            last_details: None,
            last_tree_scroll: None,
            mesh: None,
            search_cache: None,
            tree_widths: None,
            tree_column_overrides: HashMap::new(),
            catalog_widths: None,
            catalog_cache: None,
            last_map_bounds: None,
            scripted_hover: None,
            bench: options.map(bench::BenchRun::new),
            theme: None,
            dialog: None,
            dialog_cooldown: None,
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
        self.poll_dialog(&ctx);
        self.poll_search(&ctx);
        self.apply_theme(&ctx);
        #[cfg(target_os = "macos")]
        self.menu_events(&ctx);
        self.bench_frame(&ctx);
        self.shortcuts(&ctx);
        let tokens = theme::Tokens::of(ui.visuals());
        self.app_bar(ui, tokens);
        self.navigation_bar(ui, tokens);
        self.filter_bar(ui, tokens);
        self.pre_scan_banner(ui);
        self.fda_banner(ui);
        self.review_window(&ctx);
        self.largest_window(&ctx);
        self.statistics_window(&ctx);
        self.comparison_window(&ctx);
        self.catalog_window(&ctx);
        self.handoff_window(&ctx);
        self.help_window(&ctx);
        self.status_bar(ui);
        self.dock_panels(ui, &ctx);
        if self.bench.is_some() {
            ctx.request_repaint();
        }
    }
}

/// One keyboard action offered by the help window (T12.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShortcutAction {
    ChooseDirectory,
    Scan,
    Search,
    Back,
    Forward,
    ZoomIn,
    ZoomOut,
    SwitchPane,
    FocusTree,
    FocusMap,
    ToggleDetails,
    ToggleStatistics,
    ToggleLargest,
    ToggleCatalog,
    ClearFilters,
    ToggleMark,
    RevealTree,
    Quit,
    Help,
}

/// Every shortcut, its action and the help-row text.
///
/// One table drives both the keyboard handling and the help window, so a new
/// binding cannot appear in one and be missing from the other (T12.6). The
/// order is the order the keys are consumed in.
const SHORTCUTS: [(egui::KeyboardShortcut, ShortcutAction, text::Msg); 20] = shortcut_table();

#[expect(
    clippy::too_many_lines,
    reason = "one literal table; splitting it would hide a binding from the help"
)]
const fn shortcut_table() -> [(egui::KeyboardShortcut, ShortcutAction, text::Msg); 20] {
    let cmd = egui::Modifiers::COMMAND;
    let cmd_shift = egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT);
    let shortcut = egui::KeyboardShortcut::new;
    [
        (
            shortcut(cmd, egui::Key::O),
            ShortcutAction::ChooseDirectory,
            text::Msg::ChooseDirectory,
        ),
        (
            shortcut(cmd, egui::Key::Enter),
            ShortcutAction::Scan,
            text::Msg::ShortcutScan,
        ),
        (
            shortcut(cmd, egui::Key::F),
            ShortcutAction::Search,
            text::Msg::Search,
        ),
        (
            shortcut(cmd_shift, egui::Key::F),
            ShortcutAction::ClearFilters,
            text::Msg::ClearFilters,
        ),
        (
            shortcut(egui::Modifiers::ALT, egui::Key::ArrowLeft),
            ShortcutAction::Back,
            text::Msg::BackHint,
        ),
        (
            shortcut(egui::Modifiers::ALT, egui::Key::ArrowRight),
            ShortcutAction::Forward,
            text::Msg::ForwardHint,
        ),
        (
            shortcut(egui::Modifiers::NONE, egui::Key::Enter),
            ShortcutAction::ZoomIn,
            text::Msg::ShortcutOpen,
        ),
        (
            shortcut(egui::Modifiers::NONE, egui::Key::Backspace),
            ShortcutAction::ZoomOut,
            text::Msg::ShortcutUp,
        ),
        (
            shortcut(egui::Modifiers::NONE, egui::Key::Tab),
            ShortcutAction::SwitchPane,
            text::Msg::ShortcutSwitchPane,
        ),
        (
            shortcut(egui::Modifiers::SHIFT, egui::Key::Tab),
            ShortcutAction::SwitchPane,
            text::Msg::ShortcutSwitchPane,
        ),
        (
            shortcut(cmd, egui::Key::Num1),
            ShortcutAction::FocusTree,
            text::Msg::ShortcutTree,
        ),
        (
            shortcut(cmd, egui::Key::Num2),
            ShortcutAction::FocusMap,
            text::Msg::ShortcutMap,
        ),
        (
            shortcut(cmd, egui::Key::D),
            ShortcutAction::ToggleDetails,
            text::Msg::Details,
        ),
        (
            shortcut(cmd_shift, egui::Key::S),
            ShortcutAction::ToggleStatistics,
            text::Msg::Statistics,
        ),
        (
            shortcut(cmd_shift, egui::Key::L),
            ShortcutAction::ToggleLargest,
            text::Msg::Largest,
        ),
        (
            shortcut(cmd_shift, egui::Key::C),
            ShortcutAction::ToggleCatalog,
            text::Msg::Catalog,
        ),
        (
            shortcut(egui::Modifiers::NONE, egui::Key::Space),
            ShortcutAction::ToggleMark,
            text::Msg::ShortcutMark,
        ),
        (
            shortcut(cmd_shift, egui::Key::T),
            ShortcutAction::RevealTree,
            text::Msg::RevealInTree,
        ),
        (
            shortcut(cmd, egui::Key::Q),
            ShortcutAction::Quit,
            text::Msg::ShortcutQuit,
        ),
        (
            shortcut(egui::Modifiers::NONE, egui::Key::F1),
            ShortcutAction::Help,
            text::Msg::ShortcutHelp,
        ),
    ]
}

impl Gui {
    fn shortcuts(&mut self, ctx: &egui::Context) {
        // A focused text field owns plain, Alt and Shift keys (cursor movement,
        // reverse focus). Command shortcuts stay global, and Help works
        // everywhere (T12.6).
        let text_edit = ctx.text_edit_focused();
        for (shortcut, action, _) in SHORTCUTS {
            if text_edit && !shortcut.modifiers.command && action != ShortcutAction::Help {
                continue;
            }
            if ctx.input_mut(|input| input.consume_shortcut(&shortcut)) {
                self.run_shortcut(ctx, action);
            }
        }
        // Only a text field owns the navigation keys; a focused table row or
        // button must not stop the keyboard from driving the panes.
        if text_edit {
            return;
        }
        // Mouse side buttons (MAP-006): Extra1 is Back, Extra2 is Forward.
        if ctx.input(|input| input.pointer.button_pressed(egui::PointerButton::Extra1)) {
            self.app.handle(Command::Back);
        }
        if ctx.input(|input| input.pointer.button_pressed(egui::PointerButton::Extra2)) {
            self.app.handle(Command::Forward);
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
    }

    /// Runs one keyboard action from [`shortcut_table`] (T12.6).
    fn run_shortcut(&mut self, ctx: &egui::Context, action: ShortcutAction) {
        match action {
            ShortcutAction::ChooseDirectory => self.choose_directory(),
            ShortcutAction::Scan => {
                if matches!(self.app.state().scan, ScanStatus::Running { .. }) {
                    self.app.handle(Command::CancelScan);
                } else {
                    self.app.handle(Command::StartScan);
                }
            }
            ShortcutAction::Search => self.focus_search = true,
            ShortcutAction::Back => self.app.handle(Command::Back),
            ShortcutAction::Forward => self.app.handle(Command::Forward),
            ShortcutAction::ZoomIn => self.zoom_to_selection(),
            ShortcutAction::ZoomOut => self.app.handle(Command::ZoomOut),
            ShortcutAction::SwitchPane => {
                let next = match self.app.state().focus {
                    Pane::Tree => Pane::Map,
                    Pane::Map => Pane::Tree,
                };
                self.app.handle(Command::SetFocus(next));
            }
            ShortcutAction::FocusTree => self.app.handle(Command::SetFocus(Pane::Tree)),
            ShortcutAction::FocusMap => self.app.handle(Command::SetFocus(Pane::Map)),
            ShortcutAction::ToggleDetails => {
                let was_shown = self.details.shown();
                self.details.toggle();
                if !was_shown {
                    self.last_details = None;
                }
            }
            ShortcutAction::ToggleStatistics => {
                if self.app.state().snapshot.is_some() {
                    self.show_statistics = !self.show_statistics;
                }
            }
            ShortcutAction::ToggleLargest => {
                if self.app.state().snapshot.is_some() {
                    self.show_largest = !self.show_largest;
                }
            }
            ShortcutAction::ToggleCatalog => self.show_catalog = !self.show_catalog,
            ShortcutAction::ClearFilters => self.app.handle(Command::ClearFilters),
            ShortcutAction::ToggleMark => self.toggle_primary_mark(),
            ShortcutAction::RevealTree => {
                if let Some(id) = self.app.state().selection.primary() {
                    self.last_tree_scroll = None;
                    self.app.handle(Command::RevealInTree(id));
                }
            }
            ShortcutAction::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            ShortcutAction::Help => self.show_help = true,
        }
    }

    /// Shows the shortcut list (T12.6).
    fn help_window(&mut self, ctx: &egui::Context) {
        if !self.show_help {
            return;
        }
        let mut open = self.show_help;
        egui::Window::new(text::en(text::Msg::Shortcuts))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(520.0)
            .show(ctx, |ui| {
                ui.label(text::en(text::Msg::ShortcutsHint));
                ui.add_space(6.0);
                egui::Grid::new("shortcut-help")
                    .num_columns(2)
                    .spacing([24.0, 6.0])
                    .striped(true)
                    .show(ui, |ui| {
                        for (shortcut, _, label) in SHORTCUTS {
                            ui.monospace(ctx.format_shortcut(&shortcut));
                            ui.label(text::en(label));
                            ui.end_row();
                        }
                    });
            });
        self.show_help = open;
    }

    /// Marks or unmarks the primary selection (CLEAN-010).
    fn toggle_primary_mark(&mut self) {
        let Some(path) = self.app.state().selection.primary().and_then(|id| {
            self.app
                .state()
                .snapshot
                .as_deref()
                .and_then(|snapshot| snapshot.node_path(id))
        }) else {
            return;
        };
        let command = if self.app.is_marked(&path) {
            Command::Unmark(path)
        } else {
            Command::Mark(path)
        };
        self.app.handle(command);
    }

    fn choose_directory(&mut self) {
        self.open_dialog(DialogPurpose::ChooseDirectory);
    }

    /// Selects `path` as the scan root and starts a scan (T12.7, T12.10).
    ///
    /// A typed path goes through the same [`Command::ChooseRoot`] as the file
    /// dialog, so the GUI never touches the filesystem itself and an
    /// unreadable or missing path fails the scan with the usual notice.
    fn start_root(&mut self, path: PathBuf) {
        self.root_edit = path.display().to_string();
        self.root_edit_root = Some(path.clone());
        self.app.handle(Command::ChooseRoot(path));
        self.app.handle(Command::StartScan);
    }

    /// Asks for a `.dascan` path and starts saving the snapshot (SAVE-001).
    fn save_snapshot(&mut self) {
        self.open_dialog(DialogPurpose::SaveSnapshot);
    }

    /// Asks for a `.dascan` path and starts loading it (SAVE-001).
    fn load_snapshot(&mut self) {
        self.open_dialog(DialogPurpose::LoadSnapshot);
    }

    /// Asks for a `.dascan` baseline and compares it with the current snapshot
    /// (DIFF-001).
    fn compare_snapshot(&mut self) {
        self.open_dialog(DialogPurpose::CompareSnapshot);
    }

    /// Asks for a JSON path and starts exporting the current snapshot
    /// (SAVE-002).
    fn export_snapshot_json(&mut self) {
        self.open_dialog(DialogPurpose::ExportJson);
    }

    /// Asks for a CSV path and starts exporting the current snapshot
    /// (SAVE-002).
    fn export_snapshot_csv(&mut self) {
        self.open_dialog(DialogPurpose::ExportCsv);
    }

    /// Whether a new dialog may open now (T10.2).
    ///
    /// The short cooldown swallows the click that was queued while the
    /// previous modal picker was open, so Cancel cannot reopen it.
    fn dialog_available(&mut self) -> bool {
        if self.dialog.is_some() {
            return false;
        }
        match self.dialog_cooldown {
            Some(since) if since.elapsed() < DIALOG_COOLDOWN => false,
            Some(_) => {
                self.dialog_cooldown = None;
                true
            }
            None => true,
        }
    }

    /// Whether a platform file dialog is waiting for the user (T10.2).
    const fn dialog_pending(&self) -> bool {
        self.dialog.is_some()
    }

    /// Starts the picker for `purpose` without blocking the event loop (T10.2).
    fn open_dialog(&mut self, purpose: DialogPurpose) {
        if !self.dialog_available() {
            return;
        }
        let dialog = match purpose {
            DialogPurpose::ChooseDirectory => {
                dialog_future(rfd::AsyncFileDialog::new().pick_folder())
            }
            DialogPurpose::SaveSnapshot => dialog_future(
                rfd::AsyncFileDialog::new()
                    .add_filter(text::en(text::Msg::SnapshotFileFilter), &["dascan"])
                    .set_file_name(text::en(text::Msg::SnapshotFileName))
                    .save_file(),
            ),
            DialogPurpose::LoadSnapshot | DialogPurpose::CompareSnapshot => dialog_future(
                rfd::AsyncFileDialog::new()
                    .add_filter(text::en(text::Msg::SnapshotFileFilter), &["dascan"])
                    .pick_file(),
            ),
            DialogPurpose::ExportJson => dialog_future(
                rfd::AsyncFileDialog::new()
                    .add_filter(text::en(text::Msg::JsonFileFilter), &["json"])
                    .set_file_name(text::en(text::Msg::JsonFileName))
                    .save_file(),
            ),
            DialogPurpose::ExportCsv => dialog_future(
                rfd::AsyncFileDialog::new()
                    .add_filter(text::en(text::Msg::CsvFileFilter), &["csv"])
                    .set_file_name(text::en(text::Msg::CsvFileName))
                    .save_file(),
            ),
        };
        self.dialog = Some(DialogState {
            purpose,
            future: dialog,
        });
    }

    /// Polls the pending picker once per frame (T10.2).
    ///
    /// The platform dialog runs on its own thread (or the portal's event
    /// source); the UI thread only checks whether it finished, so the window
    /// keeps repainting and never turns into "application not responding".
    fn poll_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let waker = TaskWaker::from(Arc::new(RepaintWake(ctx.clone())));
        let mut task = TaskContext::from_waker(&waker);
        match dialog.future.as_mut().poll(&mut task) {
            Poll::Pending => {
                ctx.request_repaint_after(Duration::from_millis(100));
                self.dialog = Some(dialog);
            }
            Poll::Ready(handle) => {
                self.dialog_cooldown = Some(Instant::now());
                let Some(handle) = handle else {
                    return;
                };
                let path = handle.path().to_path_buf();
                let command = match dialog.purpose {
                    DialogPurpose::ChooseDirectory => Command::ChooseRoot(path),
                    DialogPurpose::SaveSnapshot => Command::SaveSnapshot(path),
                    DialogPurpose::LoadSnapshot => Command::LoadSnapshot(path),
                    DialogPurpose::CompareSnapshot => Command::CompareSnapshot(path),
                    DialogPurpose::ExportJson => Command::ExportSnapshotJson(path),
                    DialogPurpose::ExportCsv => Command::ExportSnapshotCsv(path),
                };
                self.app.handle(command);
            }
        }
    }

    /// Sends the debounced search text once typing has paused (FIND-001).
    ///
    /// Keystrokes only move the deadline; this keeps the costly match pass off
    /// the frame that produced a character and coalesces fast typing into one
    /// query. The frame is repainted when the deadline passes.
    fn poll_search(&mut self, ctx: &egui::Context) {
        let Some(deadline) = self.search_deadline else {
            return;
        };
        let now = Instant::now();
        if now >= deadline {
            self.search_deadline = None;
            self.app.handle(Command::SetSearch(self.search.clone()));
        } else {
            ctx.request_repaint_after(deadline.saturating_duration_since(now));
        }
    }

    /// Applies the app's theme to egui and to the native window (UX-001).
    ///
    /// egui works in points with `pixels_per_point`, so the same code draws
    /// `HiDPI` correctly; only the theme needs to be pushed into the context.
    fn apply_theme(&mut self, ctx: &egui::Context) {
        let theme = self.app.state().theme;
        if self.theme == Some(theme) {
            return;
        }
        self.theme = Some(theme);
        let (preference, system) = match theme {
            Theme::System => (
                egui::ThemePreference::System,
                egui::SystemTheme::SystemDefault,
            ),
            Theme::Light => (egui::ThemePreference::Light, egui::SystemTheme::Light),
            Theme::Dark => (egui::ThemePreference::Dark, egui::SystemTheme::Dark),
        };
        ctx.set_theme(preference);
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(system));
        theme::install(ctx);
        ctx.request_repaint();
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

    /// Shows the Review screen and the report (CLEAN-002, CLEAN-011, CLEAN-032).
    fn review_window(&mut self, ctx: &egui::Context) {
        if !self.app.cleanup_available() {
            return;
        }
        let Some(review) = self.app.review().cloned() else {
            return;
        };
        let observed = self.app.state().observed_space.clone();
        let refresh_pending = self.app.refresh_pending();
        let remaining = self.app.marks().len();
        let title = if review.report.is_some() {
            text::en(text::Msg::ReportHeading)
        } else {
            text::en(text::Msg::ReviewHeading)
        };
        let mut commands = Vec::new();
        let mut open = true;
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(1020.0)
            .default_height(420.0)
            .show(ctx, |ui| {
                if let Some(report) = &review.report {
                    report_contents(ui, report, observed.as_ref(), refresh_pending, remaining);
                    if ui.button(text::en(text::Msg::CloseReport)).clicked() {
                        commands.push(Command::CancelReview);
                    }
                } else if !review.confirming.is_empty() {
                    permanent_confirmation(ui, &review, &mut commands);
                } else {
                    review_contents(ui, &review, &review.unmark_paths, &mut commands);
                }
            });
        if !open {
            commands.push(Command::CancelReview);
        }
        for command in commands {
            self.app.handle(command);
        }
    }

    /// Shows the largest files and directories of the snapshot (STAT-001).
    fn largest_window(&mut self, ctx: &egui::Context) {
        if !self.show_largest {
            return;
        }
        let Some(snapshot) = self.app.state().snapshot.clone() else {
            self.show_largest = false;
            return;
        };
        let largest = self.app.largest().clone();
        let mut top_n = self.app.state().settings.top_n;
        let mut commands = Vec::new();
        let mut open = true;
        egui::Window::new(text::en(text::Msg::Largest))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(560.0)
            .default_height(520.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(text::en(text::Msg::TopN));
                    let response = ui.add(
                        egui::DragValue::new(&mut top_n)
                            .range(disk_app::settings::MIN_TOP_N..=disk_app::settings::MAX_TOP_N),
                    );
                    if response.changed() {
                        commands.push(Command::SetTopN(top_n));
                    }
                });
                ui.separator();
                largest_list(
                    ui,
                    text::en(text::Msg::LargestFiles),
                    &largest.files,
                    snapshot.as_ref(),
                    &mut commands,
                );
                ui.separator();
                largest_list(
                    ui,
                    text::en(text::Msg::LargestDirectories),
                    &largest.dirs,
                    snapshot.as_ref(),
                    &mut commands,
                );
            });
        if !open {
            self.show_largest = false;
        }
        for command in commands {
            self.app.handle(command);
        }
    }

    /// Shows the known-locations catalog and its current matches (CAT-001,
    /// CAT-002). Selecting a row navigates to the matched object; a mark goes
    /// through the normal [`Command::Mark`] path and Review (CLEAN-002), and a
    /// hand-off is only shown here, never run (PKG-002).
    ///
    /// The matches are computed once per snapshot by [`Self::refresh_catalog_cache`];
    /// redrawing or scrolling the window reuses them (T10.4).
    fn catalog_window(&mut self, ctx: &egui::Context) {
        if !self.show_catalog {
            return;
        }
        self.refresh_catalog_cache();
        let widths = self.catalog_table_widths(ctx);
        let cleanup_available = self.app.cleanup_available();
        let marks = self.app.marks().clone();
        let mut commands = Vec::new();
        let mut open = true;
        let cache = self.catalog_cache.as_ref();
        let column_minima = widths.as_ref().map_or_else(
            || vec![MIN_COLUMN_WIDTH; catalog_columns().len()],
            |(_, at_least)| at_least.clone(),
        );
        let min_size = table_window_min_size(
            &column_minima,
            COLUMN_SPACING,
            SCROLLBAR_WIDTH,
            theme::window_inset(),
            TITLE_BAR_HEIGHT,
        );
        egui::Window::new(text::en(text::Msg::Catalog))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(820.0)
            .default_height(420.0)
            .min_size(min_size)
            .show(ctx, |ui| {
                let (Some(cache), Some((desired, at_least))) = (cache, &widths) else {
                    ui.label(text::en(text::Msg::CatalogNoSnapshot));
                    return;
                };
                if cache.rows.is_empty() {
                    ui.label(text::en(text::Msg::NoCatalogMatches));
                    return;
                }
                catalog_table(
                    ui,
                    &cache.rows,
                    cache.total,
                    desired,
                    at_least,
                    cleanup_available,
                    &marks,
                    &mut commands,
                );
            });
        if !open {
            self.show_catalog = false;
        }
        for command in commands {
            self.app.handle(command);
        }
    }

    /// Rebuilds [`Self::catalog_cache`] only when the installed snapshot is not
    /// the one the rows were built from (T10.4, CAT-001).
    fn refresh_catalog_cache(&mut self) {
        let Some(snapshot) = self.app.state().snapshot.clone() else {
            self.catalog_cache = None;
            return;
        };
        if self
            .catalog_cache
            .as_ref()
            .is_some_and(|cache| Arc::ptr_eq(&cache.snapshot, &snapshot))
        {
            return;
        }
        let matches = self.app.catalog_matches();
        let rows = catalog_rows(&matches, &snapshot);
        let total = snapshot
            .node(snapshot.root())
            .map_or(0, |node| node.alloc_total());
        self.catalog_cache = Some(CatalogCache {
            snapshot,
            rows,
            total,
        });
    }

    /// Desired and minimum widths of the catalog columns, cached per snapshot
    /// (M11 review #3/#4).
    ///
    /// The rows come from [`Self::catalog_cache`], so the sample only runs when
    /// the snapshot or the row count changes, never per frame.
    fn catalog_table_widths(&mut self, ctx: &egui::Context) -> Option<(Vec<f32>, Vec<f32>)> {
        let cache = self.catalog_cache.as_ref()?;
        let stale = self.catalog_widths.as_ref().is_none_or(|widths| {
            !Arc::ptr_eq(&widths.snapshot, &cache.snapshot) || widths.row_count != cache.rows.len()
        });
        if stale {
            let (desired, at_least) = catalog_widths(ctx, &cache.rows, cache.total);
            self.catalog_widths = Some(WidthCache {
                snapshot: Arc::clone(&cache.snapshot),
                row_count: cache.rows.len(),
                columns: Vec::new(),
                desired,
                at_least,
            });
        }
        self.catalog_widths
            .as_ref()
            .map(|widths| (widths.desired.clone(), widths.at_least.clone()))
    }

    /// Shows the pending hand-off confirmation and its result (PKG-002).
    ///
    /// The confirmation lists the owner and the exact argv; the command runs
    /// only from the Run button, which sends the second explicit
    /// [`Command::ConfirmHandoff`]. Closing or cancelling clears the state.
    fn handoff_window(&mut self, ctx: &egui::Context) {
        let handoff = self.app.handoff().clone();
        let Some(owner) = handoff
            .running
            .as_ref()
            .or(handoff.confirmation.as_ref())
            .map(|confirmation| confirmation.owner.clone())
            .or_else(|| {
                handoff
                    .result
                    .as_ref()
                    .map(|result| result.confirmation.owner.clone())
            })
        else {
            return;
        };
        let title = format!("{} {owner}", text::en(text::Msg::HandOff));
        let mut commands = Vec::new();
        let mut open = true;
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(620.0)
            .show(ctx, |ui| {
                if let Some(running) = &handoff.running {
                    handoff_command(ui, running);
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(text::en(text::Msg::HandoffRunning));
                    });
                } else if let Some(confirmation) = &handoff.confirmation {
                    ui.heading(text::en(text::Msg::HandoffConfirm));
                    handoff_command(ui, confirmation);
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button(text::en(text::Msg::Run)).clicked() {
                            commands.push(Command::ConfirmHandoff);
                        }
                        if ui.button(text::en(text::Msg::Cancel)).clicked() {
                            commands.push(Command::CancelHandoff);
                        }
                    });
                } else if let Some(result) = &handoff.result {
                    let heading = if result.outcome.succeeded() {
                        text::Msg::HandoffComplete
                    } else {
                        text::Msg::HandoffFailed
                    };
                    let color = if result.outcome.succeeded() {
                        ui.visuals().text_color()
                    } else {
                        ui.visuals().error_fg_color
                    };
                    ui.colored_label(color, text::en(heading));
                    handoff_command(ui, &result.confirmation);
                    ui.separator();
                    match &result.outcome {
                        HandoffOutcome::SpawnFailed(error) => {
                            ui.colored_label(ui.visuals().error_fg_color, error.as_str());
                        }
                        HandoffOutcome::Ran(output) => {
                            let exit = output.exit.map_or_else(
                                || text::en(text::Msg::Unknown).to_owned(),
                                |code| code.to_string(),
                            );
                            ui.label(format!("{}: {exit}", text::en(text::Msg::HandoffExit)));
                            ui.separator();
                            ui.strong(text::en(text::Msg::HandoffStdout));
                            ui.monospace(text::handoff_output(&output.stdout));
                            ui.separator();
                            ui.strong(text::en(text::Msg::HandoffStderr));
                            ui.monospace(text::handoff_output(&output.stderr));
                        }
                    }
                    ui.separator();
                    if ui.button(text::en(text::Msg::Close)).clicked() {
                        commands.push(Command::CancelHandoff);
                    }
                }
            });
        if !open {
            commands.push(Command::CancelHandoff);
        }
        for command in commands {
            self.app.handle(command);
        }
    }

    /// Shows extension and category statistics of the snapshot (STAT-002).
    #[expect(
        clippy::too_many_lines,
        reason = "one statistics window: all five sections share its height allocation"
    )]
    fn statistics_window(&mut self, ctx: &egui::Context) {
        if !self.show_statistics {
            return;
        }
        if self.app.state().snapshot.is_none() {
            self.show_statistics = false;
            return;
        }
        let snapshot = self.app.state().snapshot.clone();
        let extensions = self.app.extensions().clone();
        let categories = self.app.category_stats().clone();
        let size_distribution = self.app.size_distribution().clone();
        let age_stats = self.app.age_stats().clone();
        let unaccounted = self.app.unaccounted().clone();
        let unaccounted_available = self.app.unaccounted_available();
        let size_bin_width = self.app.state().settings.size_bin_width;
        let extension_rows = extensions
            .entries
            .iter()
            .map(|entry| (text::extension(&entry.extension), entry.stats, entry.file))
            .collect::<Vec<_>>();
        let category_rows = categories
            .entries
            .iter()
            .map(|entry| (entry.category.label().to_owned(), entry.stats, entry.file))
            .collect::<Vec<_>>();
        let mut commands = Vec::new();
        let mut open = true;
        let min_size = table_window_min_size(
            &[MIN_COLUMN_WIDTH; 5],
            COLUMN_SPACING,
            SCROLLBAR_WIDTH,
            theme::window_inset(),
            TITLE_BAR_HEIGHT,
        );
        egui::Window::new(text::en(text::Msg::Statistics))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(620.0)
            .default_height(560.0)
            .min_size(min_size)
            .show(ctx, |ui| {
                let distribution_rows = size_distribution
                    .distribution
                    .as_ref()
                    .map_or(2, |dist| dist.bins.len().saturating_add(3));
                let age_rows = if age_stats.histogram.is_some() {
                    BUCKET_COUNT.saturating_add(5)
                } else {
                    2
                };
                let unaccounted_rows = if unaccounted_available { 6 } else { 2 };
                let heading_height =
                    ui.text_style_height(&egui::TextStyle::Heading) + ui.spacing().item_spacing.y;
                let desired = [
                    table_section_height(extension_rows.len(), heading_height),
                    table_section_height(category_rows.len(), heading_height),
                    block_section_height(distribution_rows, heading_height),
                    block_section_height(age_rows, heading_height),
                    block_section_height(unaccounted_rows, heading_height),
                ];
                let at_least = [
                    table_section_height(1, heading_height),
                    table_section_height(1, heading_height),
                    block_section_height(2, heading_height),
                    block_section_height(2, heading_height),
                    block_section_height(2, heading_height),
                ];
                // A separator costs its own spacing plus the item spacing
                // around it; the zero-height separator below makes this exact
                // (M11 review #5, T12.3 review #4).
                let spacing = ui.spacing().item_spacing.y * 2.0;
                // The window is auto-expanding, so `available_height()` can be
                // the whole screen. Feeding that back into the sections made
                // the content grow every frame and dragged the window to full
                // height once it passed the natural size. The sections share
                // only up to their natural height; extra window space stays
                // empty (T12.3, review #4).
                let gaps =
                    u16::try_from(desired.len().saturating_sub(1)).map_or(f32::MAX, f32::from);
                let natural = spacing.mul_add(gaps, desired.iter().sum::<f32>());
                let available = ui.available_height().min(natural);
                let (heights, overflow) = section_heights(available, spacing, &desired, &at_least);
                let mut sections = |ui: &mut egui::Ui| {
                    let body = |index: usize| {
                        (heights[index] - heading_height - HEADER_HEIGHT).max(ROW_HEIGHT)
                    };
                    statistics_table(
                        ui,
                        text::en(text::Msg::Extensions),
                        &extension_rows,
                        extensions.total,
                        snapshot.as_deref(),
                        body(0),
                        &mut commands,
                    );
                    ui.add(egui::Separator::default().spacing(0.0));
                    statistics_table(
                        ui,
                        text::en(text::Msg::Categories),
                        &category_rows,
                        categories.total,
                        snapshot.as_deref(),
                        body(1),
                        &mut commands,
                    );
                    ui.add(egui::Separator::default().spacing(0.0));
                    egui::ScrollArea::vertical()
                        .id_salt("statistics-size-distribution")
                        .max_height(heights[2].max(ROW_HEIGHT))
                        .auto_shrink([false, false])
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                        )
                        .show(ui, |ui| {
                            size_distribution_section(
                                ui,
                                &size_distribution,
                                size_bin_width,
                                &mut commands,
                            );
                        });
                    ui.add(egui::Separator::default().spacing(0.0));
                    egui::ScrollArea::vertical()
                        .id_salt("statistics-age")
                        .max_height(heights[3].max(ROW_HEIGHT))
                        .auto_shrink([false, false])
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                        )
                        .show(ui, |ui| {
                            age_section(ui, &age_stats);
                        });
                    ui.add(egui::Separator::default().spacing(0.0));
                    egui::ScrollArea::vertical()
                        .id_salt("statistics-unaccounted")
                        .max_height(heights[4].max(ROW_HEIGHT))
                        .auto_shrink([false, false])
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                        )
                        .show(ui, |ui| {
                            unaccounted_section(
                                ui,
                                &unaccounted,
                                unaccounted_available,
                                &mut commands,
                            );
                        });
                };
                if overflow > 0.0 {
                    // Only the fallback when even the section minima do not
                    // fit; the normal path below stays flat (M11 review #5).
                    egui::ScrollArea::vertical()
                        .id_salt("statistics")
                        .auto_shrink([false, false])
                        .show(ui, &mut sections);
                } else {
                    sections(ui);
                }
            });
        if !open {
            self.show_statistics = false;
        }
        for command in commands {
            self.app.handle(command);
        }
    }

    /// Shows the stored snapshot comparison (DIFF-001).
    ///
    /// The window exists only while a comparison is stored; closing it either
    /// through the title bar or the Close button drops the comparison.
    fn comparison_window(&mut self, ctx: &egui::Context) {
        let Some(comparison) = self.app.comparison().cloned() else {
            return;
        };
        let mut commands = Vec::new();
        let mut open = true;
        egui::Window::new(text::en(text::Msg::Comparison))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(900.0)
            .default_height(620.0)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(text::en(text::Msg::Baseline));
                    ui.monospace(comparison.baseline.display().to_string());
                });
                ui.separator();
                comparison_totals(ui, &comparison.diff.totals);
                ui.separator();
                comparison_entries(ui, text::en(text::Msg::Added), &comparison.diff.added);
                ui.separator();
                comparison_entries(ui, text::en(text::Msg::Removed), &comparison.diff.removed);
                ui.separator();
                comparison_changed(ui, &comparison.diff.changed);
                ui.separator();
                comparison_directories(ui, &comparison.diff.directories);
                ui.separator();
                if ui.button(text::en(text::Msg::Close)).clicked() {
                    commands.push(Command::ClearComparison);
                }
            });
        if !open {
            commands.push(Command::ClearComparison);
        }
        for command in commands {
            self.app.handle(command);
        }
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
                ui.label(text::skipped(count));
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
        reason = "one app bar; splitting it would scatter the primary actions and their ids"
    )]
    fn app_bar(&mut self, ui: &mut egui::Ui, tokens: theme::Tokens) {
        Panel::top("app-bar")
            .frame(theme::bar_frame(tokens, 6))
            .show(ui, |ui| {
                let (
                    running,
                    can_scan,
                    back,
                    forward,
                    can_reveal,
                    can_save,
                    persist_pending,
                    root,
                ) = {
                    let state = self.app.state();
                    (
                        matches!(state.scan, ScanStatus::Running { .. }),
                        state.root.is_some(),
                        state.history.can_go_back(),
                        state.history.can_go_forward(),
                        !state.selection.is_empty(),
                        state.snapshot.is_some(),
                        self.app.persist_pending(),
                        state.root.clone(),
                    )
                };
                let dialog_pending = self.dialog_pending();
                if self.root_edit_root != root {
                    self.root_edit = root
                        .as_ref()
                        .map_or_else(String::new, |path| path.display().to_string());
                    self.root_edit_root = root;
                }
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(text::APP_NAME)
                            .strong()
                            .size(16.0)
                            .color(tokens.text),
                    );
                    ui.label(egui::RichText::new("›").size(12.0).color(tokens.muted));
                    let response = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.root_edit)
                                .id_salt("root-path")
                                .hint_text(text::en(text::Msg::RootPathHint))
                                .desired_width(ROOT_EDIT_WIDTH),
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
                    ui.add_space(6.0);
                    ui.separator();

                    if ui
                        .add_enabled(
                            !dialog_pending,
                            egui::Button::new(text::en(text::Msg::ChooseDirectory)),
                        )
                        .clicked()
                    {
                        self.choose_directory();
                    }
                    if running {
                        if theme::primary_button(ui, true, text::en(text::Msg::Cancel)).clicked() {
                            self.app.handle(Command::CancelScan);
                        }
                    } else if theme::primary_button(ui, can_scan, text::en(text::Msg::Scan))
                        .clicked()
                    {
                        self.app.handle(Command::StartScan);
                    }
                    if dialog_pending {
                        ui.spinner();
                        ui.label(
                            egui::RichText::new(text::en(text::Msg::DialogPending))
                                .color(tokens.muted),
                        );
                    }

                    if self.app.cleanup_available() {
                        let mark_count = self.app.marks().len();
                        let review_label = if mark_count == 0 {
                            text::en(text::Msg::Review).to_owned()
                        } else {
                            format!(
                                "{} ({})",
                                text::en(text::Msg::Review),
                                text::marked(mark_count)
                            )
                        };
                        if ui
                            .button(review_label)
                            .on_hover_text(text::en(text::Msg::ReviewHint))
                            .clicked()
                        {
                            self.app.handle(Command::OpenReview);
                        }
                        let primary_path = self.app.state().selection.primary().and_then(|id| {
                            self.app
                                .state()
                                .snapshot
                                .as_deref()
                                .and_then(|snapshot| snapshot.node_path(id))
                        });
                        if let Some(path) = &primary_path {
                            let marked = self.app.is_marked(path);
                            let (label, hint, command) = if marked {
                                (
                                    text::en(text::Msg::Unmark),
                                    text::en(text::Msg::UnmarkHint),
                                    Command::Unmark(path.clone()),
                                )
                            } else {
                                (
                                    text::en(text::Msg::Mark),
                                    text::en(text::Msg::MarkHint),
                                    Command::Mark(path.clone()),
                                )
                            };
                            if ui.button(label).on_hover_text(hint).clicked() {
                                self.app.handle(command);
                            }
                        }
                    }

                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.menu_button(text::en(text::Msg::SnapshotMenu), |ui| {
                                if ui
                                    .add_enabled(
                                        can_save && !persist_pending && !dialog_pending,
                                        egui::Button::new(text::en(text::Msg::SaveSnapshot)),
                                    )
                                    .on_hover_text(text::en(text::Msg::SaveSnapshotHint))
                                    .clicked()
                                {
                                    self.save_snapshot();
                                    ui.close();
                                }
                                if ui
                                    .add_enabled(
                                        !persist_pending && !dialog_pending,
                                        egui::Button::new(text::en(text::Msg::LoadSnapshot)),
                                    )
                                    .on_hover_text(text::en(text::Msg::LoadSnapshotHint))
                                    .clicked()
                                {
                                    self.load_snapshot();
                                    ui.close();
                                }
                                if ui
                                    .add_enabled(
                                        can_save && !persist_pending && !running && !dialog_pending,
                                        egui::Button::new(text::en(text::Msg::CompareSnapshot)),
                                    )
                                    .on_hover_text(text::en(text::Msg::CompareSnapshotHint))
                                    .clicked()
                                {
                                    self.compare_snapshot();
                                    ui.close();
                                }
                                ui.separator();
                                if ui
                                    .add_enabled(
                                        can_save && !persist_pending && !dialog_pending,
                                        egui::Button::new(text::en(
                                            text::Msg::ExportSnapshotJson,
                                        )),
                                    )
                                    .on_hover_text(text::en(text::Msg::ExportSnapshotJsonHint))
                                    .clicked()
                                {
                                    self.export_snapshot_json();
                                    ui.close();
                                }
                                if ui
                                    .add_enabled(
                                        can_save && !persist_pending && !dialog_pending,
                                        egui::Button::new(text::en(
                                            text::Msg::ExportSnapshotCsv,
                                        )),
                                    )
                                    .on_hover_text(text::en(text::Msg::ExportSnapshotCsvHint))
                                    .clicked()
                                {
                                    self.export_snapshot_csv();
                                    ui.close();
                                }
                            });
                            if ui
                                .add_enabled(can_reveal, egui::Button::new(text::reveal()))
                                .on_hover_text(text::en(text::Msg::RevealHint))
                                .clicked()
                            {
                                self.reveal_selection();
                            }
                            if nav_button(ui, forward, false, text::en(text::Msg::ForwardHint)) {
                                self.app.handle(Command::Forward);
                            }
                            if nav_button(ui, back, true, text::en(text::Msg::BackHint)) {
                                self.app.handle(Command::Back);
                            }
                            ui.separator();
                            if ui
                                .button(text::en(text::Msg::Help))
                                .on_hover_text(text::en(text::Msg::HelpHint))
                                .clicked()
                            {
                                self.show_help = true;
                            }
                        },
                    );
                });
            });
    }

    /// Directory, history depth and status of the current view (T10.1).
    ///
    /// The files/directories/errors counts live in the status bar only; the
    /// navigation bar used to repeat them (M11 review #9).
    fn navigation_bar(&mut self, ui: &mut egui::Ui, tokens: theme::Tokens) {
        Panel::top("navigation-bar")
            .frame(theme::bar_frame(tokens, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    theme::caption(ui, text::en(text::Msg::Location));
                    self.breadcrumbs(ui);
                });
            });
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one filter bar: the controls share a row and a command set"
    )]
    fn filter_bar(&mut self, ui: &mut egui::Ui, tokens: theme::Tokens) {
        Panel::top("filters")
            .frame(theme::bar_frame(tokens, 5))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let state = self.app.state();
                    let metric = state.map.metric;
                    let colour = state.map.colour;
                    let older_than = state.map.older_than;
                    let theme = state.theme;
                    let filter = state.filter.clone();
                    let mount_policy = state.mount_policy;
                    let target = state.search.target;
                    let reference = state
                        .snapshot
                        .as_ref()
                        .map(|snapshot| snapshot.reference_time());

                    theme::caption(ui, text::en(text::Msg::View));
                    let mut next_metric = metric;
                    egui::ComboBox::from_id_salt("metric")
                        .selected_text(text::metric_label(metric, older_than))
                        .show_ui(ui, |ui| {
                            for option in METRICS {
                                ui.selectable_value(
                                    &mut next_metric,
                                    option,
                                    text::metric_label(option, older_than),
                                );
                            }
                        });
                    if next_metric != metric {
                        self.app.handle(Command::SetMetric(next_metric));
                    }
                    if metric == Metric::OlderThan {
                        let mut next_older_than = older_than;
                        egui::ComboBox::from_id_salt("older-than")
                            .selected_text(text::age_bound(older_than))
                            .show_ui(ui, |ui| {
                                for index in 0..=MAX_OLDER_THAN {
                                    ui.selectable_value(
                                        &mut next_older_than,
                                        index,
                                        text::age_bound(index),
                                    );
                                }
                            });
                        if next_older_than != older_than {
                            self.app.handle(Command::SetOlderThan(next_older_than));
                        }
                    }
                    let mut next_colour = colour;
                    egui::ComboBox::from_id_salt("colour")
                        .selected_text(text::colour(colour))
                        .show_ui(ui, |ui| {
                            for option in COLOURS {
                                ui.selectable_value(&mut next_colour, option, text::colour(option));
                            }
                        });
                    if next_colour != colour {
                        self.app.handle(Command::SetColourScheme(next_colour));
                    }

                    theme::divider(ui);
                    theme::caption(ui, text::en(text::Msg::Search));
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text(text::en(text::Msg::SearchHint))
                            .desired_width(180.0),
                    );
                    if response.changed() {
                        // Debounce the match pass; target and filter changes
                        // stay immediate (FIND-001, FIND-003).
                        self.search_deadline = Some(Instant::now() + SEARCH_DEBOUNCE);
                        ui.ctx().request_repaint();
                    }
                    if std::mem::take(&mut self.focus_search) {
                        response.request_focus();
                    }
                    let mut next_target = target;
                    egui::ComboBox::from_id_salt("search-target")
                        .selected_text(text::search_target(target))
                        .show_ui(ui, |ui| {
                            for option in SEARCH_TARGETS {
                                ui.selectable_value(
                                    &mut next_target,
                                    option,
                                    text::search_target(option),
                                );
                            }
                        });
                    if next_target != target {
                        self.app.handle(Command::SetSearchTarget(next_target));
                    }

                    theme::divider(ui);
                    theme::caption(ui, text::en(text::Msg::Filters));
                    let mut min_size_value = format::size_f64(filter.min_size);
                    let min_speed = (min_size_value / 64.0).max(1024.0);
                    let response = ui.add(
                        egui::DragValue::new(&mut min_size_value)
                            .speed(min_speed)
                            .range(0.0..=format::MAX_SIZE)
                            .custom_formatter(format::size_edit)
                            .custom_parser(format::parse_size),
                    );
                    if response.changed() {
                        self.app
                            .handle(Command::SetMinSize(format::size_bound(min_size_value)));
                    }
                    ui.label(egui::RichText::new("≤").color(tokens.muted));
                    let mut max_size_value = format::size_f64(filter.max_size);
                    let max_speed = (max_size_value / 64.0).max(1024.0);
                    let response = ui.add(
                        egui::DragValue::new(&mut max_size_value)
                            .speed(max_speed)
                            .range(0.0..=format::MAX_SIZE)
                            .custom_formatter(format::size_edit)
                            .custom_parser(format::parse_size),
                    );
                    if response.changed() {
                        self.app
                            .handle(Command::SetMaxSize(format::size_bound(max_size_value)));
                    }
                    let mut extension = filter.extension.clone().unwrap_or_default();
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut extension)
                            .hint_text(text::en(text::Msg::Extension))
                            .desired_width(80.0),
                    );
                    if response.changed() {
                        let extension = extension.strip_prefix('.').unwrap_or(&extension);
                        self.app.handle(Command::SetExtensionFilter(
                            (!extension.is_empty()).then(|| extension.to_owned()),
                        ));
                    }
                    let mut next_kind = filter.kind;
                    egui::ComboBox::from_id_salt("kind-filter")
                        .selected_text(
                            filter
                                .kind
                                .map_or(text::en(text::Msg::Any), text::node_kind),
                        )
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut next_kind, None, text::en(text::Msg::Any));
                            for option in KINDS {
                                ui.selectable_value(
                                    &mut next_kind,
                                    Some(option),
                                    text::node_kind(option),
                                );
                            }
                        });
                    if next_kind != filter.kind {
                        self.app.handle(Command::SetKind(next_kind));
                    }
                    let mut next_hidden = filter.hidden;
                    egui::ComboBox::from_id_salt("hidden-filter")
                        .selected_text(text::hidden_filter(filter.hidden))
                        .show_ui(ui, |ui| {
                            for option in HIDDEN {
                                ui.selectable_value(
                                    &mut next_hidden,
                                    option,
                                    text::hidden_filter(option),
                                );
                            }
                        });
                    if next_hidden != filter.hidden {
                        self.app.handle(Command::SetHiddenFilter(next_hidden));
                    }
                    theme::caption(ui, text::en(text::Msg::Mounts));
                    let mut next_mount_policy = mount_policy;
                    egui::ComboBox::from_id_salt("mount-policy")
                        .selected_text(text::mount_policy(mount_policy))
                        .show_ui(ui, |ui| {
                            for option in MOUNT_POLICIES {
                                ui.selectable_value(
                                    &mut next_mount_policy,
                                    option,
                                    text::mount_policy(option),
                                );
                            }
                        });
                    if next_mount_policy != mount_policy {
                        self.app.handle(Command::SetMountPolicy(next_mount_policy));
                    }
                    if let Some(reference) = reference {
                        let mut after_days = format::days_f64(
                            filter
                                .mtime_after
                                .map_or(0, |bound| days_ago(reference, bound)),
                        );
                        theme::glyph(ui, "≥", 13.5, tokens.muted);
                        let after = ui.add(
                            egui::DragValue::new(&mut after_days)
                                .speed(1.0)
                                .range(0.0..=format::MAX_SIZE)
                                .custom_formatter(format::days_edit)
                                .custom_parser(format::parse_days),
                        );
                        let mut before_days = format::days_f64(
                            filter
                                .mtime_before
                                .map_or(0, |bound| days_ago(reference, bound)),
                        );
                        theme::glyph(ui, "≤", 13.5, tokens.muted);
                        let before = ui.add(
                            egui::DragValue::new(&mut before_days)
                                .speed(1.0)
                                .range(0.0..=format::MAX_SIZE)
                                .custom_formatter(format::days_edit)
                                .custom_parser(format::parse_days),
                        );
                        if after.changed() {
                            self.app.handle(Command::SetMtimeAfter(
                                format::days_bound(after_days)
                                    .map(|days| days_before(reference, days)),
                            ));
                        }
                        if before.changed() {
                            self.app.handle(Command::SetMtimeBefore(
                                format::days_bound(before_days)
                                    .map(|days| days_before(reference, days)),
                            ));
                        }
                    }
                    if theme::chip(ui, false, text::en(text::Msg::ClearFilters)).clicked() {
                        self.app.handle(Command::ClearFilters);
                    }

                    theme::divider(ui);
                    theme::caption(ui, text::en(text::Msg::Panels));
                    if theme::chip(ui, self.tree.shown(), text::en(text::Msg::TreeView)).clicked() {
                        self.tree.toggle();
                    }
                    if theme::chip(ui, self.details.shown(), text::en(text::Msg::Details)).clicked()
                    {
                        let was_shown = self.details.shown();
                        self.details.toggle();
                        if !was_shown {
                            self.last_details = None;
                        }
                    }
                    let has_snapshot = self.app.state().snapshot.is_some();
                    if has_snapshot
                        && theme::chip(ui, self.show_largest, text::en(text::Msg::Largest))
                            .clicked()
                    {
                        self.show_largest = !self.show_largest;
                    }
                    if has_snapshot
                        && theme::chip(ui, self.show_statistics, text::en(text::Msg::Statistics))
                            .clicked()
                    {
                        self.show_statistics = !self.show_statistics;
                    }
                    if theme::chip(ui, self.show_catalog, text::en(text::Msg::Catalog)).clicked() {
                        self.show_catalog = !self.show_catalog;
                    }

                    theme::divider(ui);
                    theme::caption(ui, text::en(text::Msg::Theme));
                    let mut next_theme = theme;
                    egui::ComboBox::from_id_salt("theme")
                        .selected_text(text::theme(theme))
                        .show_ui(ui, |ui| {
                            for option in THEMES {
                                ui.selectable_value(&mut next_theme, option, text::theme(option));
                            }
                        });
                    if next_theme != theme {
                        self.app.handle(Command::SetTheme(next_theme));
                    }
                });
            });
    }

    /// Makes the chosen-but-unscanned state explicit (T10.1).
    ///
    /// Before this banner the only feedback was the Scan button becoming
    /// enabled, which the review could not see.
    fn pre_scan_banner(&mut self, ui: &mut egui::Ui) {
        let (root, idle) = {
            let state = self.app.state();
            (
                state.root.clone(),
                state.snapshot.is_none() && matches!(state.scan, ScanStatus::Idle),
            )
        };
        let Some(root) = root.filter(|_| idle) else {
            return;
        };
        let tokens = theme::Tokens::of(ui.visuals());
        Panel::top("pre-scan")
            .frame(theme::notice_frame(tokens))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    theme::dot(ui, tokens.accent);
                    ui.strong(text::en(text::Msg::ReadyToScan));
                    ui.label(egui::RichText::new(root.display().to_string()).color(tokens.muted));
                    ui.label(
                        egui::RichText::new(text::en(text::Msg::ReadyToScanHint))
                            .color(tokens.muted),
                    );
                    if theme::primary_button(ui, true, text::en(text::Msg::ScanNow)).clicked() {
                        self.app.handle(Command::StartScan);
                    }
                });
            });
    }

    fn breadcrumbs(&mut self, ui: &mut egui::Ui) {
        let crumbs = self.app.breadcrumbs();
        if crumbs.is_empty() {
            ui.label(text::en(text::Msg::NoSnapshot));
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
        let tokens = theme::Tokens::of(ui.visuals());
        Panel::bottom("status")
            .frame(theme::status_frame(tokens))
            .show(ui, |ui| {
                let state = self.app.state();
                ui.horizontal(|ui| match &state.scan {
                    ScanStatus::Idle => {
                        theme::status(ui, tokens.muted, text::en(text::Msg::Idle));
                    }
                    ScanStatus::Running { progress } => {
                        ui.spinner();
                        if let Some(progress) = progress {
                            ui.label(text::counts(progress.files, progress.dirs, progress.errors));
                            ui.label(text::sizes(
                                &format::bytes(progress.apparent_bytes),
                                &format::bytes(progress.allocated_bytes),
                            ));
                            ui.label(format::duration(progress.elapsed));
                        } else {
                            ui.label(text::en(text::Msg::Starting));
                        }
                    }
                    ScanStatus::Failed(message) => {
                        ui.colored_label(ui.visuals().error_fg_color, text::scan_failed(message));
                    }
                });
                if self.search_deadline.is_some() {
                    ui.spinner();
                    ui.label(text::en(text::Msg::Searching));
                }
                if let Some(search_matches) = &state.search.matches {
                    ui.separator();
                    ui.label(text::matches(search_matches.len()));
                }
                if let Some(snapshot) = &state.snapshot {
                    let summary = snapshot.summary();
                    ui.separator();
                    ui.label(text::counts(summary.files, summary.dirs, summary.errors));
                    if summary.incomplete {
                        ui.label(text::en(text::Msg::Incomplete));
                    }
                }
                if let Some(space) = &state.fs.space {
                    ui.separator();
                    if let Some(info) = &state.fs.info {
                        ui.label(text::mount(
                            &info.fs_type.to_string_lossy(),
                            &info.mount_point.display().to_string(),
                        ));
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
                    match &notice.detail {
                        Some(detail) => ui.label(text::with_detail(text, detail)),
                        None => ui.label(text),
                    };
                }
            });
    }

    /// Renders the Details pane docked at `side` (T12.2).
    fn details_panel(&mut self, ui: &mut egui::Ui, side: Dock) {
        let tokens = theme::Tokens::of(ui.visuals());
        let ctx = ui.ctx().clone();
        let heading = text::en(text::Msg::Details);
        let min_size = details_panel_min_size(
            details_label_width(&ctx),
            DETAILS_VALUE_WIDTH,
            COLUMN_SPACING,
            theme::pane_inset(),
            text_width(&ctx, heading) + COLUMN_SPACING + TITLE_BAR_HEIGHT,
            TITLE_BAR_HEIGHT,
        );
        // Leave room for the tree pane's own minimum when it is the left
        // column and the details pane is docked right, so the two minima
        // always fit and the details pane can still be shrunk after it grew
        // over the tree (T12.3, review #12). Any other tree position either
        // was rendered first or does not share the row.
        let tree_min = tree_min_width(
            &ctx,
            &table_columns(&self.app.state().settings.tree_columns),
        );
        let tree_reserves =
            self.tree.shown() && self.details.dock == Dock::Right && self.tree.dock == Dock::Left;
        let max_width = if tree_reserves {
            (ui.available_width() - tree_min).max(min_size.x)
        } else {
            ui.available_width().max(min_size.x)
        };
        let mut next = None;
        let panel = match side {
            Dock::Left => Panel::left("details"),
            Dock::Right => Panel::right("details"),
            Dock::Bottom => Panel::bottom("details"),
            Dock::Hidden | Dock::Floating => return,
        };
        let panel = match side {
            Dock::Bottom => panel
                .resizable(true)
                .default_size(DOCK_BOTTOM_HEIGHT)
                .min_size(DOCK_MIN_HEIGHT),
            _ => panel
                .resizable(true)
                .default_size(320.0)
                .min_size(min_size.x)
                .max_size(max_width),
        };
        quiet_panel(
            ui,
            "details",
            side,
            panel.frame(theme::pane_frame(tokens)),
            |ui| {
                next = self.details_contents(ui, true);
            },
        );
        if let Some(dock) = next {
            self.details.set(dock);
        }
    }

    /// Renders the floating Details window (T12.2).
    fn details_window(&mut self, ctx: &egui::Context) {
        let mut open = true;
        let mut next = None;
        egui::Window::new(text::en(text::Msg::Details))
            .open(&mut open)
            .resizable(true)
            .default_size([320.0, 360.0])
            .min_size([200.0, 120.0])
            .show(ctx, |ui| {
                next = self.details_contents(ui, false);
            });
        if let Some(dock) = next {
            self.details.set(dock);
        } else if !open {
            self.details.set(Dock::Hidden);
        }
    }

    fn details_contents(&self, ui: &mut egui::Ui, show_heading: bool) -> Option<Dock> {
        let mut next = None;
        ui.horizontal(|ui| {
            if show_heading {
                ui.heading(text::en(text::Msg::Details));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(dock) = dock_menu(ui, self.details.dock) {
                    next = Some(dock);
                }
                if dock_close_button(ui).clicked() {
                    next = Some(Dock::Hidden);
                }
            });
        });
        let state = self.app.state();
        let Some(node) = state.details.node else {
            ui.label(text::en(text::Msg::NoSelectionDetails));
            return next;
        };
        if let Some(snapshot) = &state.snapshot
            && let Some(path) = snapshot.path(node)
        {
            let path = path.display().to_string();
            ui.add_sized(
                [ui.available_width(), ui.spacing().interact_size.y],
                egui::Label::new(path.as_str())
                    .truncate()
                    .show_tooltip_when_elided(false),
            )
            .on_hover_text(path.as_str());
        }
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
        next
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

    /// Renders the movable panes in dock order around the central treemap
    /// (T12.2).
    ///
    /// Right docks come first so a left or right tree reserves its minimum
    /// before the details pane caps its own width (T12.3). Bottom panes then
    /// sit between the columns and above the status bar.
    fn dock_panels(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        for pane in docked_on(self.tree.dock, self.details.dock, Dock::Right) {
            self.docked_pane(pane, ui, Dock::Right);
        }
        for pane in docked_on(self.tree.dock, self.details.dock, Dock::Left) {
            self.docked_pane(pane, ui, Dock::Left);
        }
        for pane in docked_on(self.tree.dock, self.details.dock, Dock::Bottom) {
            self.docked_pane(pane, ui, Dock::Bottom);
        }
        self.map_panel(ui);
        for pane in docked_on(self.tree.dock, self.details.dock, Dock::Floating) {
            self.floating_pane(pane, ctx);
        }
        if self.details.shown() {
            self.request_details();
        }
    }

    fn docked_pane(&mut self, pane: DockPane, ui: &mut egui::Ui, side: Dock) {
        match pane {
            DockPane::Tree => self.tree_panel(ui, side),
            DockPane::Details => self.details_panel(ui, side),
        }
    }

    fn floating_pane(&mut self, pane: DockPane, ctx: &egui::Context) {
        match pane {
            DockPane::Tree => self.tree_window(ctx),
            DockPane::Details => self.details_window(ctx),
        }
    }

    /// Renders the Tree View pane docked at `side` (T12.2).
    fn tree_panel(&mut self, ui: &mut egui::Ui, side: Dock) {
        let mut commands = Vec::new();
        let tokens = theme::Tokens::of(ui.visuals());
        let ctx = ui.ctx().clone();
        let tree_columns = table_columns(&self.app.state().settings.tree_columns);
        let min_width = tree_min_width(&ctx, &tree_columns);
        let mut next = None;
        let panel = match side {
            Dock::Left => Panel::left("tree"),
            Dock::Right => Panel::right("tree"),
            Dock::Bottom => Panel::bottom("tree"),
            Dock::Hidden | Dock::Floating => return,
        };
        let panel = match side {
            Dock::Bottom => panel
                .resizable(true)
                .default_size(DOCK_BOTTOM_HEIGHT)
                .min_size(DOCK_MIN_HEIGHT),
            _ => panel
                .resizable(true)
                .default_size(420.0)
                .min_size(min_width),
        };
        quiet_panel(
            ui,
            "tree",
            side,
            panel.frame(theme::pane_frame(tokens)),
            |ui| {
                next = self.tree_contents(ui, &mut commands, true);
            },
        );
        if let Some(dock) = next {
            self.tree.set(dock);
        }
        for command in commands {
            self.app.handle(command);
        }
    }

    /// Renders the floating Tree View window (T12.2).
    fn tree_window(&mut self, ctx: &egui::Context) {
        let mut open = true;
        let mut commands = Vec::new();
        let mut next = None;
        egui::Window::new(text::en(text::Msg::TreeView))
            .open(&mut open)
            .resizable(true)
            .default_size([420.0, 420.0])
            .min_size([160.0, 120.0])
            .show(ctx, |ui| {
                next = self.tree_contents(ui, &mut commands, false);
            });
        if let Some(dock) = next {
            self.tree.set(dock);
        } else if !open {
            self.tree.set(Dock::Hidden);
        }
        for command in commands {
            self.app.handle(command);
        }
    }

    fn tree_contents(
        &mut self,
        ui: &mut egui::Ui,
        commands: &mut Vec<Command>,
        show_heading: bool,
    ) -> Option<Dock> {
        let mut next = None;
        ui.horizontal(|ui| {
            if show_heading {
                ui.heading(text::en(text::Msg::TreeView));
            }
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
                if let Some(dock) = dock_menu(ui, self.tree.dock) {
                    next = Some(dock);
                }
                if dock_close_button(ui).clicked() {
                    next = Some(Dock::Hidden);
                }
                ui.label(text::rows(self.app.state().tree.rows().len()));
            });
        });
        if self.app.state().snapshot.is_none() {
            ui.label(text::en(text::Msg::NoSnapshotHint));
            return next;
        }
        self.tree_table(ui, commands);
        next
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

        let columns = table_columns(&state.settings.tree_columns);
        let available_width = ui.available_width() - ui.spacing().scroll.allocated_width();
        let spacing = ui.spacing().item_spacing.x;
        let ctx = ui.ctx().clone();
        let order: Vec<TreeColumn> = columns.iter().map(|&(column, _, _)| column).collect();
        let snapshot = state.snapshot.clone();
        let flex = columns
            .iter()
            .position(|&(column, _, _)| column == TreeColumn::Name)
            .unwrap_or(0);
        let overrides: Vec<Option<f32>> = columns
            .iter()
            .map(|&(column, _, _)| self.tree_column_overrides.get(&column).copied())
            .collect();
        let widths = if let Some(snapshot) = &snapshot {
            let widths_stale = self.tree_widths.as_ref().is_none_or(|cache| {
                !Arc::ptr_eq(&cache.snapshot, snapshot)
                    || cache.row_count != row_count
                    || cache.columns != order
            });
            if widths_stale {
                let (desired, at_least) = tree_widths(&ctx, &self.app, &columns);
                self.tree_widths = Some(WidthCache {
                    snapshot: Arc::clone(snapshot),
                    row_count,
                    columns: order,
                    desired,
                    at_least,
                });
            }
            self.tree_widths.as_ref().map_or_else(
                || columns.iter().map(|&(_, _, width)| width).collect(),
                |cache| {
                    tree_column_widths(
                        available_width,
                        spacing,
                        &cache.desired,
                        &cache.at_least,
                        &overrides,
                        flex,
                    )
                },
            )
        } else {
            columns.iter().map(|&(_, _, width)| width).collect()
        };
        let available_height = ui.available_height();
        let pane_rect = ui.max_rect();
        // The focus strip starts below the table header, so it can never draw
        // over the column titles (T10.6).
        let header_bottom = ui.cursor().top() + HEADER_HEIGHT;
        let modifiers = ui.input(|input| input.modifiers);
        let mut resized: Option<(TreeColumn, f32)> = None;
        let mut table = TableBuilder::new(ui)
            .id_salt("tree-table")
            .sense(Sense::click())
            .animate_scrolling(false)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
        for &width in &widths {
            table = table.column(ExtraColumn::exact(width).clip(true));
        }
        let mut table = table.max_scroll_height(available_height);
        if let Some(row) = scroll_to {
            table = table.scroll_to_row(row, None);
        }

        table
            .header(HEADER_HEIGHT, |mut header| {
                for (index, &(column, title, _)) in columns.iter().enumerate() {
                    header.col(|ui| {
                        let cell = ui.max_rect();
                        let active = column == sort_column;
                        let response = ui.add(egui::Button::new(title).frame(false).truncate());
                        if active {
                            let (rect, _) =
                                ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
                            let up = sort_order == Order::Ascending;
                            paint_triangle(
                                ui.painter(),
                                rect.center(),
                                up,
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
                        // The divider owns the right edge of the header cell.
                        // Dragging it stores a manual width for this column;
                        // the next frame allocates the other columns around it
                        // (T12.3 review #8).
                        let handle = egui::Rect::from_min_max(
                            egui::pos2(cell.right() - 3.0, cell.top()),
                            egui::pos2(cell.right() + 3.0, cell.bottom()),
                        );
                        let response = ui.interact(
                            handle,
                            ui.make_persistent_id(("tree-column-resize", column)),
                            Sense::drag(),
                        );
                        if response.hovered() || response.dragged() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                            let color = ui.visuals().selection.bg_fill;
                            ui.painter().vline(
                                cell.right() - 0.5,
                                cell.y_range(),
                                Stroke::new(1.5, color),
                            );
                        }
                        if response.dragged() {
                            let width =
                                widths.get(index).copied().unwrap_or(0.0) + response.drag_delta().x;
                            resized = Some((column, width.max(TREE_MIN_COLUMN_WIDTH)));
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
                    for &(column, _, _) in &columns {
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

        if let Some((column, width)) = resized {
            self.tree_column_overrides.insert(column, width);
        }

        if self.app.state().focus == Pane::Tree {
            let strip = egui::Rect::from_min_max(
                egui::pos2(pane_rect.left(), header_bottom),
                pane_rect.max,
            );
            theme::focus_strip(ui, strip, 0.0);
        }
        self.last_tree_scroll = primary;
    }

    fn map_panel(&mut self, ui: &mut egui::Ui) {
        let mut commands = Vec::new();
        let tokens = theme::Tokens::of(ui.visuals());
        egui::CentralPanel::default()
            .frame(theme::pane_frame(tokens))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(text::en(text::Msg::Treemap));
                });
                ui.separator();
                self.map_contents(ui, &mut commands);
            });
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

    #[expect(
        clippy::too_many_lines,
        reason = "one treemap frame: layout, fills, overlays and input in order"
    )]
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
                text::en(text::Msg::NoSnapshotHint),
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
        let palette = theme::Tokens::of(ui.visuals()).map_palette();
        let marks = self.app.marks().clone();
        let label_colour = ui.visuals().text_color();
        let pixels_per_point = ui.ctx().pixels_per_point();
        let stale = self.mesh.as_ref().is_none_or(|cache| {
            cache.colour != colour
                || cache.palette != palette
                || cache.origin != rect.min
                || cache.marks != marks
                || cache.label_colour != label_colour
                || cache.pixels_per_point.to_bits() != pixels_per_point.to_bits()
                || !Arc::ptr_eq(&cache.layout, &layout)
        });
        if stale {
            let (mesh, labels) = build_mesh(
                &self.app,
                &layout,
                rect.min,
                &painter,
                label_colour,
                palette,
            );
            self.mesh = Some(MeshCache {
                layout: Arc::clone(&layout),
                origin: rect.min,
                colour,
                palette,
                marks,
                label_colour,
                pixels_per_point,
                mesh,
                labels,
            });
        }
        if let Some(cache) = &self.mesh {
            painter.add(Shape::mesh(Arc::clone(&cache.mesh)));
            painter.extend(cache.labels.iter().cloned());
        }

        let accent = ui.visuals().selection.bg_fill;
        // Matched cells and the path to them are highlighted while a search
        // is active (M11 review #10). Rebuilding the shapes costs O(cells) and
        // happens only when the layout or the match set changes; copying them
        // costs O(matches) per frame (PERF-003).
        let matched = self
            .app
            .state()
            .search
            .matches
            .as_ref()
            .map_or_default(|set| set.nodes().to_vec());
        let stale_search = self.search_cache.as_ref().is_none_or(|cache| {
            !Arc::ptr_eq(&cache.layout, &layout)
                || cache.origin != rect.min
                || cache.accent != accent
                || cache.matches != matched
        });
        if stale_search {
            let shapes = {
                let search = &self.app.state().search;
                search_highlight(&layout, rect.min, search, accent)
            };
            self.search_cache = Some(SearchCache {
                layout: Arc::clone(&layout),
                origin: rect.min,
                accent,
                matches: matched,
                shapes,
            });
        }
        if let Some(cache) = &self.search_cache {
            painter.extend(cache.shapes.iter().cloned());
        }

        // Every selected node is visible in the treemap, not only the primary
        // one (M11 review #11). The selection is painted over the cached mesh
        // so a selection change never rebuilds it (PERF-003).
        let selection = self.app.state().selection.ids();
        let primary = self.app.state().selection.primary();
        let selected_fill = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 45);
        for &id in selection {
            if let Some(cell) = layout.index_of(id).and_then(|index| layout.cell(index)) {
                painter.rect_filled(to_rect(rect.min, cell.rect).shrink(0.5), 0.0, selected_fill);
            }
        }
        for &id in selection {
            if let Some(cell) = layout.index_of(id).and_then(|index| layout.cell(index)) {
                let width = if Some(id) == primary { 2.5 } else { 1.5 };
                painter.rect_stroke(
                    to_rect(rect.min, cell.rect).shrink(0.5),
                    0.0,
                    Stroke::new(width, accent),
                    StrokeKind::Inside,
                );
            }
        }
        if let Some(index) = primary.and_then(|id| layout.index_of(id)) {
            draw_parent_highlight(&painter, &layout, rect.min, index, accent);
        }
        if let Some(index) = hovered
            && Some(index) != primary.and_then(|id| layout.index_of(id))
            && let Some(cell) = layout.cell(index)
        {
            painter.rect_stroke(
                to_rect(rect.min, cell.rect).shrink(0.5),
                0.0,
                Stroke::new(1.5, color32(palette.hover)),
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
        let context_path = context_target.and_then(|id| {
            self.app
                .state()
                .snapshot
                .as_deref()
                .and_then(|snapshot| snapshot.node_path(id))
        });
        let context_marked = context_path
            .as_ref()
            .is_some_and(|path| self.app.is_marked(path));
        entry_context_menu(
            &response,
            context_target,
            context_path,
            context_marked,
            self.app.cleanup_available(),
            true,
            commands,
        );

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
            theme::focus_strip(ui, rect, 0.0);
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

/// Toolbar button with a painted arrow (the default font has no arrow glyphs).
///
/// A `Button` with an empty label keeps the hover frame, the disabled state
/// and keyboard focus; the triangle is drawn on top in points, so it stays
/// crisp at any `pixels_per_point`.
fn nav_button(ui: &mut egui::Ui, enabled: bool, left: bool, hint: &str) -> bool {
    let button = egui::Button::new("").min_size(egui::vec2(26.0, 18.0));
    let response = ui
        .add_enabled(enabled, button)
        .on_hover_text(hint.to_owned());
    let color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    paint_arrow(ui.painter(), response.rect.center(), left, color);
    response.clicked()
}

/// Paints a solid triangle centred on `center`, pointing left when `left`.
fn paint_arrow(painter: &egui::Painter, center: Pos2, left: bool, color: Color32) {
    let (apex, base) = if left { (-4.5, 3.0) } else { (4.5, -3.0) };
    let points = vec![
        center + egui::vec2(base, -4.5),
        center + egui::vec2(base, 4.5),
        center + egui::vec2(apex, 0.0),
    ];
    painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

/// Whole days between `reference` and an earlier `bound` (0 when later).
fn days_ago(reference: SystemTime, bound: SystemTime) -> u64 {
    reference
        .duration_since(bound)
        .map_or(0, |elapsed| elapsed.as_secs() / DAY_SECS)
}

/// The instant `days` whole days before `reference`, clamped at the epoch.
fn days_before(reference: SystemTime, days: u64) -> SystemTime {
    reference
        .checked_sub(Duration::from_secs(days.saturating_mul(DAY_SECS)))
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

/// Paints a solid triangle pointing up or down, for the sorted column.
fn paint_triangle(painter: &egui::Painter, center: Pos2, up: bool, color: Color32) {
    let sign = if up { -1.0 } else { 1.0 };
    let points = vec![
        center + egui::vec2(-4.0, 2.0 * sign),
        center + egui::vec2(4.0, 2.0 * sign),
        center + egui::vec2(0.0, -3.0 * sign),
    ];
    painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

/// The plan body: per-item estimates, filesystems, warnings and unmark.
#[expect(
    clippy::too_many_lines,
    reason = "one table row per marked item; splitting it would repeat the grid setup"
)]
fn review_contents(
    ui: &mut egui::Ui,
    review: &Review,
    unmark_paths: &[Option<NodePath>],
    commands: &mut Vec<Command>,
) {
    let running = review.progress.is_some();
    if let Some(progress) = review.progress {
        ui.add(
            egui::ProgressBar::new(progress_fraction(progress.completed, progress.total))
                .show_percentage()
                .text(format!("{}/{}", progress.completed, progress.total)),
        );
    }
    ui.horizontal(|ui| {
        ui.label(text::marked(review.permanent.len()));
        if let Some(trash) = &review.trash
            && !plan_has_allowed(trash)
        {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                text::en(text::Msg::NoAllowedItems),
            );
        }
    });
    ui.separator();

    egui::ScrollArea::vertical()
        .max_height(380.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("review-plan")
                .num_columns(if review.trash.is_some() { 7 } else { 6 })
                .striped(true)
                .show(ui, |ui| {
                    ui.strong(text::en(text::Msg::Path));
                    ui.strong(text::en(text::Msg::Measured));
                    if review.trash.is_some() {
                        ui.strong(estimate_header(Method::Trash));
                    }
                    ui.strong(estimate_header(Method::Permanent));
                    ui.strong(text::en(text::Msg::Filesystem));
                    ui.strong(text::en(text::Msg::Warnings));
                    ui.end_row();

                    for (index, item) in review.permanent.items.iter().enumerate() {
                        let trash_item = review.trash.as_ref().and_then(|plan| {
                            plan.items.iter().find(|trash| trash.path == item.path)
                        });
                        let path = item.path.display().to_string();
                        ui.add_sized(
                            [260.0, ui.spacing().interact_size.y],
                            egui::Label::new(path.as_str())
                                .truncate()
                                .show_tooltip_when_elided(false),
                        )
                        .on_hover_text(path.as_str());
                        ui.label(format::bytes(item.estimate.measured));
                        if review.trash.is_some() {
                            estimate_cell(ui, trash_item);
                        }
                        estimate_cell(ui, Some(item));
                        let filesystem = review
                            .filesystems
                            .get(index)
                            .and_then(Option::as_ref)
                            .map_or_else(
                                || text::en(text::Msg::Unknown).to_owned(),
                                |info| info.mount_point.display().to_string(),
                            );
                        ui.label(filesystem);
                        ui.label(warnings(item, trash_item));
                        match unmark_paths.get(index).and_then(Option::as_ref) {
                            Some(path) => {
                                if ui
                                    .add_enabled(
                                        !running,
                                        egui::Button::new(text::en(text::Msg::UnmarkItem)),
                                    )
                                    .clicked()
                                {
                                    commands.push(Command::Unmark(path.clone()));
                                }
                            }
                            None => {
                                ui.label(text::en(text::Msg::Unknown));
                            }
                        }
                        ui.end_row();
                    }
                });
        });

    ui.separator();
    ui.horizontal(|ui| {
        if let Some(trash) = &review.trash
            && ui
                .add_enabled(
                    !running && plan_has_allowed(trash),
                    egui::Button::new(text::method(Method::Trash)),
                )
                .clicked()
        {
            commands.push(Command::ConfirmTrash);
        }
        if ui
            .add_enabled(
                !running && plan_has_allowed(&review.permanent),
                egui::Button::new(text::method(Method::Permanent)),
            )
            .clicked()
        {
            commands.push(Command::ConfirmPermanent);
        }
        if ui.button(text::en(text::Msg::CancelReview)).clicked() {
            commands.push(Command::CancelReview);
        }
    });
}

/// One scrollable largest list; every row navigates to its object.
fn largest_list(
    ui: &mut egui::Ui,
    title: &str,
    entries: &[LargestEntry],
    snapshot: &Snapshot,
    commands: &mut Vec<Command>,
) {
    ui.heading(title);
    egui::ScrollArea::vertical()
        .id_salt(title)
        .max_height(180.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for entry in entries {
                let full = snapshot
                    .path(entry.id)
                    .map_or_else(String::new, |path| path.display().to_string());
                let label = format!("{}  {full}", format::bytes(entry.allocated));
                let response = ui.add(
                    egui::Label::new(label.as_str())
                        .selectable(false)
                        .truncate()
                        .show_tooltip_when_elided(false)
                        .sense(Sense::click()),
                );
                // One tooltip only, and it keeps the size that the row may
                // have elided (M11 review #1).
                if response.on_hover_text(label.as_str()).clicked() {
                    commands.push(Command::SelectId(entry.id, SelectMode::Replace));
                    commands.push(Command::ZoomTo(entry.id));
                }
            }
        });
}

/// On-demand size distribution controls, summary values and histogram
/// (STAT-003).
fn size_distribution_section(
    ui: &mut egui::Ui,
    state: &SizeDistributionState,
    selected_width: Option<u64>,
    commands: &mut Vec<Command>,
) {
    size_distribution_controls(ui, state, selected_width, commands);
    if let Some(error) = &state.error {
        ui.colored_label(
            ui.visuals().error_fg_color,
            text::with_detail(text::en(text::Msg::SizeDistributionFailed), error),
        );
    }
    let Some(distribution) = state.distribution.as_ref() else {
        if !state.loading && state.error.is_none() {
            ui.label(text::en(text::Msg::NotComputed));
        }
        return;
    };
    size_distribution_summary(ui, distribution);
    ui.add_space(4.0);
    ui.heading(text::en(text::Msg::Histogram));
    size_distribution_histogram(ui, distribution);
}

/// Compute/refresh button, bin-mode control and loading indicator (STAT-003).
fn size_distribution_controls(
    ui: &mut egui::Ui,
    state: &SizeDistributionState,
    selected_width: Option<u64>,
    commands: &mut Vec<Command>,
) {
    ui.heading(text::en(text::Msg::SizeDistribution));
    ui.horizontal_wrapped(|ui| {
        let label = if state.distribution.is_some() {
            text::en(text::Msg::Refresh)
        } else {
            text::en(text::Msg::Compute)
        };
        if ui.button(label).clicked() {
            commands.push(Command::ComputeSizeDistribution);
        }
        let mut log2 = selected_width.is_none();
        if ui
            .checkbox(&mut log2, text::en(text::Msg::Log2Bins))
            .changed()
        {
            commands.push(Command::SetSizeBinWidth(if log2 {
                None
            } else {
                Some(disk_app::settings::DEFAULT_FIXED_SIZE_BIN_WIDTH)
            }));
        }
        if !log2 {
            ui.label(text::en(text::Msg::BinWidth));
            let mut width =
                selected_width.unwrap_or(disk_app::settings::DEFAULT_FIXED_SIZE_BIN_WIDTH);
            let response = ui.add(
                egui::DragValue::new(&mut width)
                    .range(disk_app::settings::MIN_SIZE_BIN_WIDTH..=u64::MAX)
                    .suffix(" B"),
            );
            if response.changed() {
                commands.push(Command::SetSizeBinWidth(Some(width)));
            }
        }
        if state.loading {
            ui.spinner();
            ui.label(text::en(text::Msg::Computing));
        }
    });
}

/// Count, byte totals and percentile values of a computed distribution
/// (STAT-003).
fn size_distribution_summary(ui: &mut egui::Ui, distribution: &SizeDistribution) {
    let count = distribution.count.to_string();
    let apparent = format::bytes(distribution.apparent);
    let allocated = format::bytes(distribution.allocated);
    let minimum = optional_bytes(distribution.min);
    let maximum = optional_bytes(distribution.max);
    let mean = distribution.mean.map_or_else(
        || text::en(text::Msg::Unknown).to_owned(),
        format::mean_bytes,
    );
    let p50 = optional_bytes(distribution.median());
    let p90 = optional_bytes(distribution.percentiles.p90);
    let p95 = optional_bytes(distribution.percentiles.p95);
    let p99 = optional_bytes(distribution.percentiles.p99);
    ui.horizontal_wrapped(|ui| {
        summary_pair(ui, text::en(text::Msg::Count), &count);
        summary_pair(ui, text::en(text::Msg::Apparent), &apparent);
        summary_pair(ui, text::en(text::Msg::Allocated), &allocated);
        summary_pair(ui, text::en(text::Msg::Minimum), &minimum);
        summary_pair(ui, text::en(text::Msg::Maximum), &maximum);
        summary_pair(ui, text::en(text::Msg::Mean), &mean);
        summary_pair(ui, &text::percentile(50), &p50);
        summary_pair(ui, &text::percentile(90), &p90);
        summary_pair(ui, &text::percentile(95), &p95);
        summary_pair(ui, &text::percentile(99), &p99);
    });
}

/// Histogram rows with a text bar per bin (STAT-003). The statistics window's
/// scroll area handles overflow (T10.4).
fn size_distribution_histogram(ui: &mut egui::Ui, distribution: &SizeDistribution) {
    if distribution.bins.is_empty() {
        ui.label(text::en(text::Msg::Unknown));
        return;
    }
    let max_apparent = distribution
        .bins
        .iter()
        .map(|bin| bin.apparent)
        .max()
        .unwrap_or(0);
    egui::Grid::new("size-distribution-bins")
        .num_columns(5)
        .striped(true)
        .show(ui, |ui| {
            for heading in [
                text::Msg::Size,
                text::Msg::Count,
                text::Msg::Apparent,
                text::Msg::Allocated,
                text::Msg::Share,
            ] {
                ui.strong(text::en(heading));
            }
            ui.end_row();
            for bin in &distribution.bins {
                ui.label(text::size_range(
                    &format::bytes(bin.lower),
                    &format::bytes(bin.upper),
                ));
                ui.label(bin.count.to_string());
                ui.label(format::bytes(bin.apparent));
                ui.label(format::bytes(bin.allocated));
                let share = Stats::percentage(bin.apparent, distribution.apparent);
                ui.horizontal(|ui| {
                    histogram_bar(ui, bin.apparent, max_apparent);
                    ui.label(format::percentage(share));
                });
                ui.end_row();
            }
        });
}

/// Age statistics of the view root by fixed bucket (STAT-004, METR-032/033).
///
/// The table shows the nine fixed buckets and the unknown-age entries; the
/// summary shows the size-weighted mean, the approximate median and the count
/// of future mtimes. The caveat makes clear that mtime is not last-use time.
fn age_section(ui: &mut egui::Ui, stats: &AgeStats) {
    ui.heading(text::en(text::Msg::Age));
    ui.label(text::en(text::Msg::AgeCaveat));
    let Some(histogram) = stats.histogram.as_ref() else {
        ui.label(text::en(text::Msg::Unknown));
        return;
    };
    let known = histogram.known_alloc();
    let total = known.saturating_add(histogram.unknown_alloc);
    egui::Grid::new("age-bucket-table")
        .num_columns(4)
        .striped(true)
        .show(ui, |ui| {
            for heading in [
                text::Msg::Age,
                text::Msg::Count,
                text::Msg::Allocated,
                text::Msg::Share,
            ] {
                ui.strong(text::en(heading));
            }
            ui.end_row();
            for index in 0..BUCKET_COUNT {
                let allocated = histogram.alloc.get(index).copied().unwrap_or(0);
                let files = histogram.files.get(index).copied().unwrap_or(0);
                ui.label(text::age_bucket(index));
                ui.label(files.to_string());
                ui.label(format::bytes(allocated));
                ui.label(format::percentage(Stats::percentage(allocated, total)));
                ui.end_row();
            }
            ui.label(text::en(text::Msg::UnknownAge));
            ui.label(histogram.unknown_files.to_string());
            ui.label(format::bytes(histogram.unknown_alloc));
            ui.label(format::percentage(Stats::percentage(
                histogram.unknown_alloc,
                total,
            )));
            ui.end_row();
        });
    ui.add_space(4.0);
    let mean = stats
        .mean
        .map_or_else(|| text::en(text::Msg::Unknown).to_owned(), format::age);
    let median = stats.median.map_or_else(
        || text::en(text::Msg::Unknown).to_owned(),
        format::age_estimate,
    );
    ui.horizontal_wrapped(|ui| {
        summary_pair(ui, text::en(text::Msg::Mean), &mean);
        summary_pair(ui, text::en(text::Msg::Median), &median);
        summary_pair(
            ui,
            text::en(text::Msg::FutureMtime),
            &histogram.future_files.to_string(),
        );
    });
}

/// Unaccounted space of a scan root that covers a whole filesystem (FS-002).
///
/// A scan of a subdirectory cannot be compared with the filesystem's used
/// bytes, so the section explains why it is unavailable instead of showing a
/// misleading number. The incomplete-scan caveat comes from SCAN-031.
fn unaccounted_section(
    ui: &mut egui::Ui,
    state: &disk_app::UnaccountedState,
    available: bool,
    commands: &mut Vec<Command>,
) {
    ui.heading(text::en(text::Msg::Unaccounted));
    if !available {
        ui.label(text::en(text::Msg::UnaccountedNotMountPoint));
        return;
    }
    ui.horizontal_wrapped(|ui| {
        let label = if state.value.is_some() {
            text::en(text::Msg::Refresh)
        } else {
            text::en(text::Msg::Compute)
        };
        if ui.button(label).clicked() {
            commands.push(Command::ComputeUnaccounted);
        }
        if state.loading {
            ui.spinner();
            ui.label(text::en(text::Msg::Computing));
        }
    });
    if let Some(error) = &state.error {
        ui.colored_label(
            ui.visuals().error_fg_color,
            text::with_detail(text::en(text::Msg::UnaccountedFailed), error),
        );
    }
    let Some(value) = state.value else {
        if !state.loading && state.error.is_none() {
            ui.label(text::en(text::Msg::NotComputed));
        }
        return;
    };
    let used = format::bytes(value.used);
    let scanned = format::bytes(value.scanned);
    let difference = format::signed_difference(value.difference);
    let share = format::percentage(value.percentage());
    ui.horizontal_wrapped(|ui| {
        summary_pair(ui, text::en(text::Msg::Used), &used);
        summary_pair(ui, text::en(text::Msg::Scanned), &scanned);
        summary_pair(ui, text::en(text::Msg::Difference), &difference);
        summary_pair(ui, text::en(text::Msg::Share), &share);
    });
    if value.incomplete {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            text::en(text::Msg::UnaccountedLowerBound),
        );
    }
    ui.label(text::en(text::Msg::UnaccountedCauses));
    for explanation in value.explanations() {
        ui.label(format!("• {}", text::explanation(*explanation)));
    }
}

/// One label/value pair of a statistics summary (STAT-003, STAT-004).
///
/// It is meant to be called inside [`egui::Ui::horizontal_wrapped`]: the pairs
/// flow with the window width and a value wraps below its label instead of
/// being clipped when the window is narrow (T10.4).
fn summary_pair(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.label(label);
    ui.strong(value);
    ui.add_space(16.0);
}

/// A byte value or the unknown marker (STAT-003).
fn optional_bytes(value: Option<u64>) -> String {
    value.map_or_else(|| text::en(text::Msg::Unknown).to_owned(), format::bytes)
}

/// The filled fraction of a histogram bar (STAT-003).
///
/// The fraction is computed in integer per-mille so it never casts a `u64` to
/// a float.
fn bar_fraction(value: u64, max: u64) -> f32 {
    if max == 0 {
        return 0.0;
    }
    let permille = u128::from(value.min(max)) * 1_000 / u128::from(max);
    let permille = u16::try_from(permille).unwrap_or(1_000);
    f32::from(permille) / 1_000.0
}

/// A fixed-width bar for one histogram bin (STAT-003).
///
/// The bundled faces lack `█` (U+2588), so the bar is painted instead of
/// written as text (M11 review #8).
fn histogram_bar(ui: &mut egui::Ui, value: u64, max: u64) {
    const WIDTH: f32 = 120.0;
    const HEIGHT: f32 = 8.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(WIDTH, HEIGHT), Sense::hover());
    let tokens = theme::Tokens::of(ui.visuals());
    let radius = egui::CornerRadius::same(tokens.radius_small);
    ui.painter().rect_filled(rect, radius, tokens.raised);
    let fraction = bar_fraction(value, max);
    if fraction > 0.0 {
        let filled =
            egui::Rect::from_min_size(rect.min, egui::vec2(rect.width() * fraction, rect.height()));
        ui.painter().rect_filled(filled, radius, tokens.accent);
    }
}

/// One row of the catalog panel: everything the table shows about one match
/// (CAT-001, CAT-002).
#[derive(Debug, Clone, PartialEq)]
struct CatalogRow {
    /// Matched node, used for selection and zooming.
    node: NodeId,
    /// Rule identity.
    rule: String,
    /// Rule description.
    description: String,
    /// Full path of the match.
    path: PathBuf,
    /// Path below the scan root, the identity [`Command::Mark`] expects.
    relative: NodePath,
    /// Allocated bytes of the subtree.
    allocated: u64,
    /// Apparent bytes of the subtree.
    apparent: u64,
    /// Risk of reclaiming the match.
    risk: Risk,
    /// Action the rule offers.
    action: Action,
}

/// Builds the catalog panel rows in the match order, which is snapshot
/// preorder (CAT-001, ADR-0013 §3).
fn catalog_rows(matches: &[RuleMatch<'_>], snapshot: &Snapshot) -> Vec<CatalogRow> {
    matches
        .iter()
        .filter_map(|matched| {
            let node = snapshot.node(matched.node)?;
            let relative = snapshot.node_path(matched.node)?;
            Some(CatalogRow {
                node: matched.node,
                rule: matched.rule.id().to_owned(),
                description: matched.rule.description().to_owned(),
                path: matched.path.clone(),
                relative,
                allocated: node.alloc_total(),
                apparent: node.apparent_total(),
                risk: matched.rule.risk(),
                action: matched.rule.action().clone(),
            })
        })
        .collect()
}

/// The owner and exact argv of a hand-off, one argument per line, so the
/// confirmation is unambiguous (PKG-002).
fn handoff_command(ui: &mut egui::Ui, confirmation: &HandoffConfirmation) {
    ui.label(text::handoff(&confirmation.owner, &confirmation.argv));
    egui::ScrollArea::vertical()
        .id_salt("handoff-argv")
        .max_height(160.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for argument in &confirmation.argv {
                ui.monospace(text::handoff_argument(argument));
            }
        });
}

/// The virtualized catalog table (CAT-001, CAT-002). Selecting a row navigates;
/// a mark row emits the normal [`Command::Mark`] and a hand-off row only shows
/// its owner and argv (PKG-002).
///
/// [`egui_extras::TableBuilder`] lays out only the visible rows, so scrolling a
/// large match set does not rebuild the whole grid every frame (T10.4).
#[expect(
    clippy::too_many_arguments,
    reason = "one catalog table needs its rows, totals, widths, marks and command sink"
)]
fn catalog_table(
    ui: &mut egui::Ui,
    rows: &[CatalogRow],
    total: u64,
    desired: &[f32],
    at_least: &[f32],
    cleanup_available: bool,
    marks: &Marks,
    commands: &mut Vec<Command>,
) {
    let available_width = ui.available_width() - ui.spacing().scroll.allocated_width();
    let spacing = ui.spacing().item_spacing.x;
    let widths = column_widths(available_width, spacing, desired, at_least);
    let available_height = ui.available_height();
    let mut table = TableBuilder::new(ui)
        .id_salt("catalog-table")
        .striped(true)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
    for width in widths {
        table = table.column(ExtraColumn::exact(width).clip(true));
    }
    let table = table.max_scroll_height(available_height);
    table
        .header(HEADER_HEIGHT, |mut header| {
            for (title, _) in catalog_columns() {
                header.col(|ui| {
                    ui.strong(title);
                });
            }
        })
        .body(|body| {
            body.rows(ROW_HEIGHT, rows.len(), |mut row| {
                let data = &rows[row.index()];
                let full_path = data.path.display().to_string();
                let rule = text::rule(&data.rule, &data.description);
                row.col(|ui| {
                    let response = ui.add(
                        egui::Label::new(rule.as_str())
                            .selectable(false)
                            .truncate()
                            .sense(Sense::click()),
                    );
                    if response.clicked() {
                        commands.push(Command::SelectId(data.node, SelectMode::Replace));
                        commands.push(Command::ZoomTo(data.node));
                    }
                });
                row.col(|ui| {
                    ui.add(
                        egui::Label::new(full_path.as_str())
                            .selectable(false)
                            .truncate(),
                    );
                });
                row.col(|ui| {
                    ui.label(format::bytes(data.allocated));
                });
                row.col(|ui| {
                    ui.label(format::bytes(data.apparent));
                });
                row.col(|ui| {
                    ui.label(format::percentage(Stats::percentage(data.allocated, total)));
                });
                row.col(|ui| {
                    ui.label(text::risk(data.risk));
                });
                row.col(|ui| {
                    catalog_action_cell(ui, data, cleanup_available, marks, commands);
                });
            });
        });
}

/// The action cell of a catalog row: a mark toggle, a plain Mark label when
/// cleanup is unavailable, or a hand-off that only shows its owner and argv
/// (CLEAN-002, PKG-002).
fn catalog_action_cell(
    ui: &mut egui::Ui,
    row: &CatalogRow,
    cleanup_available: bool,
    marks: &Marks,
    commands: &mut Vec<Command>,
) {
    match &row.action {
        Action::Mark if cleanup_available => {
            let marked = marks.contains(&row.relative);
            let (label, hint, command) = if marked {
                (
                    text::en(text::Msg::Unmark),
                    text::en(text::Msg::UnmarkHint),
                    Command::Unmark(row.relative.clone()),
                )
            } else {
                (
                    text::en(text::Msg::Mark),
                    text::en(text::Msg::MarkHint),
                    Command::Mark(row.relative.clone()),
                )
            };
            if ui
                .add(egui::Button::new(label).small())
                .on_hover_text(hint)
                .clicked()
            {
                commands.push(command);
            }
        }
        Action::Mark => {
            ui.label(text::en(text::Msg::Mark));
        }
        Action::Handoff(handoff) => {
            let label = format!("{} {}", text::en(text::Msg::HandOff), handoff.owner());
            let hint = text::handoff(handoff.owner(), &handoff.argv(&row.path));
            if ui
                .add(egui::Button::new(label).small())
                .on_hover_text(hint)
                .clicked()
            {
                // The app looks the rule up and derives the argv; the UI never
                // passes a command (PKG-002).
                commands.push(Command::RequestHandoff {
                    rule: row.rule.clone(),
                    path: row.relative.clone(),
                });
            }
        }
    }
}

/// One statistics table; every row navigates to its file (STAT-002).
fn statistics_table(
    ui: &mut egui::Ui,
    heading: &str,
    rows: &[(String, Stats, NodeId)],
    total: Stats,
    snapshot: Option<&Snapshot>,
    body_height: f32,
    commands: &mut Vec<Command>,
) {
    ui.heading(heading);
    let titles = [
        heading,
        text::en(text::Msg::Count),
        text::en(text::Msg::Allocated),
        text::en(text::Msg::Apparent),
        text::en(text::Msg::ColumnPercentage),
    ];
    let ctx = ui.ctx().clone();
    let available_width = ui.available_width() - ui.spacing().scroll.allocated_width();
    let spacing = ui.spacing().item_spacing.x;
    let desired = [220.0, 80.0, 100.0, 100.0, 80.0];
    let at_least = titles
        .iter()
        .map(|title| header_width(&ctx, title).max(MIN_COLUMN_WIDTH))
        .collect::<Vec<_>>();
    let widths = column_widths(available_width, spacing, &desired, &at_least);
    let mut table = TableBuilder::new(ui)
        .id_salt(heading)
        .striped(true)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .max_scroll_height(body_height.max(ROW_HEIGHT));
    for width in widths {
        table = table.column(ExtraColumn::exact(width).clip(true));
    }
    table
        .header(HEADER_HEIGHT, |mut header| {
            for title in titles {
                header.col(|ui| {
                    ui.strong(title);
                });
            }
        })
        .body(|body| {
            body.rows(ROW_HEIGHT, rows.len(), |mut row| {
                let (label, stats, file) = &rows[row.index()];
                let hover = snapshot
                    .and_then(|snapshot| snapshot.path(*file))
                    .map_or_else(
                        || text::en(text::Msg::Unknown).to_owned(),
                        |path| text::largest_file(&path.display().to_string()),
                    );
                row.col(|ui| {
                    let response = ui.add(
                        egui::Label::new(label.as_str())
                            .selectable(false)
                            .truncate()
                            .show_tooltip_when_elided(false)
                            .sense(Sense::click()),
                    );
                    if response.on_hover_text(hover).clicked() {
                        commands.push(Command::SelectId(*file, SelectMode::Replace));
                        commands.push(Command::ZoomTo(*file));
                    }
                });
                row.col(|ui| {
                    ui.label(stats.count.to_string());
                });
                row.col(|ui| {
                    ui.label(format::bytes(stats.allocated));
                });
                row.col(|ui| {
                    ui.label(format::bytes(stats.apparent));
                });
                row.col(|ui| {
                    ui.label(format::percentage(Stats::percentage(
                        stats.allocated,
                        total.allocated,
                    )));
                });
            });
        });
}

/// Whole-snapshot totals and the summed topmost added and removed entries
/// (DIFF-001).
fn comparison_totals(ui: &mut egui::Ui, totals: &DiffTotals) {
    ui.heading(text::en(text::Msg::Totals));
    egui::Grid::new("comparison-totals")
        .num_columns(4)
        .striped(true)
        .show(ui, |ui| {
            ui.strong("");
            ui.strong(text::en(text::Msg::Old));
            ui.strong(text::en(text::Msg::New));
            ui.strong(text::en(text::Msg::Delta));
            ui.end_row();

            ui.label(text::en(text::Msg::Allocated));
            ui.label(format::bytes(totals.old.alloc_total));
            ui.label(format::bytes(totals.new.alloc_total));
            ui.label(format::signed_difference(totals.alloc_delta));
            ui.end_row();

            ui.label(text::en(text::Msg::Apparent));
            ui.label(format::bytes(totals.old.apparent_total));
            ui.label(format::bytes(totals.new.apparent_total));
            ui.label(format::signed_difference(totals.apparent_delta));
            ui.end_row();

            ui.label(text::en(text::Msg::ColumnFiles));
            ui.label(totals.old.files.to_string());
            ui.label(totals.new.files.to_string());
            ui.label(signed_count(totals.files_delta));
            ui.end_row();

            ui.label(text::en(text::Msg::ColumnDirectories));
            ui.label(totals.old.dirs.to_string());
            ui.label(totals.new.dirs.to_string());
            ui.label(signed_count(totals.dirs_delta));
            ui.end_row();
        });
    egui::Grid::new("comparison-totals-added")
        .num_columns(3)
        .striped(true)
        .show(ui, |ui| {
            ui.strong("");
            ui.strong(text::en(text::Msg::Allocated));
            ui.strong(text::en(text::Msg::Apparent));
            ui.end_row();

            ui.label(text::en(text::Msg::Added));
            ui.label(format::bytes(totals.added_alloc_total));
            ui.label(format::bytes(totals.added_apparent_total));
            ui.end_row();

            ui.label(text::en(text::Msg::Removed));
            ui.label(format::bytes(totals.removed_alloc_total));
            ui.label(format::bytes(totals.removed_apparent_total));
            ui.end_row();
        });
}

/// Topmost added or removed entries of the comparison (DIFF-001).
fn comparison_entries(ui: &mut egui::Ui, heading: &str, entries: &[DiffEntry]) {
    ui.heading(heading);
    if entries.is_empty() {
        ui.label(text::en(text::Msg::NoChanges));
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt(heading)
        .max_height(180.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new(heading)
                .num_columns(6)
                .striped(true)
                .show(ui, |ui| {
                    ui.strong(text::en(text::Msg::Path));
                    ui.strong(text::en(text::Msg::Kind));
                    ui.strong(text::en(text::Msg::Allocated));
                    ui.strong(text::en(text::Msg::Apparent));
                    ui.strong(text::en(text::Msg::ColumnFiles));
                    ui.strong(text::en(text::Msg::ColumnDirectories));
                    ui.end_row();
                    for entry in entries {
                        ui.label(comparison_path(&entry.path));
                        ui.label(text::node_kind(entry.kind));
                        ui.label(format::bytes(entry.alloc_total));
                        ui.label(format::bytes(entry.apparent_total));
                        ui.label(entry.files.to_string());
                        ui.label(entry.dirs.to_string());
                        ui.end_row();
                    }
                });
        });
}

/// Nodes whose subtree values changed in both snapshots (DIFF-001).
fn comparison_changed(ui: &mut egui::Ui, entries: &[DiffEntryValues]) {
    ui.heading(text::en(text::Msg::Changed));
    if entries.is_empty() {
        ui.label(text::en(text::Msg::NoChanges));
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("comparison-changed")
        .max_height(180.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("comparison-changed-grid")
                .num_columns(8)
                .striped(true)
                .show(ui, |ui| {
                    ui.strong(text::en(text::Msg::Path));
                    ui.strong(text::en(text::Msg::Kind));
                    ui.strong(text::en(text::Msg::Old));
                    ui.strong(text::en(text::Msg::New));
                    ui.strong(text::en(text::Msg::Delta));
                    ui.strong(format!("{} Δ", text::en(text::Msg::Apparent)));
                    ui.strong(format!("{} Δ", text::en(text::Msg::ColumnFiles)));
                    ui.strong(format!("{} Δ", text::en(text::Msg::ColumnDirectories)));
                    ui.end_row();
                    for entry in entries {
                        ui.label(comparison_path(&entry.path));
                        ui.label(text::node_kind(entry.kind));
                        ui.label(format::bytes(entry.old.alloc_total));
                        ui.label(format::bytes(entry.new.alloc_total));
                        ui.label(format::signed_difference(entry.alloc_delta));
                        ui.label(format::signed_difference(entry.apparent_delta));
                        ui.label(signed_count(entry.files_delta));
                        ui.label(signed_count(entry.dirs_delta));
                        ui.end_row();
                    }
                });
        });
}

/// Directories present in both snapshots with old, new and delta values
/// (DIFF-001).
fn comparison_directories(ui: &mut egui::Ui, entries: &[DirectoryDelta]) {
    ui.heading(text::en(text::Msg::Directories));
    if entries.is_empty() {
        ui.label(text::en(text::Msg::NoChanges));
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("comparison-directories")
        .max_height(220.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("comparison-directories-grid")
                .num_columns(7)
                .striped(true)
                .show(ui, |ui| {
                    ui.strong(text::en(text::Msg::Path));
                    ui.strong(text::en(text::Msg::Old));
                    ui.strong(text::en(text::Msg::New));
                    ui.strong(text::en(text::Msg::Delta));
                    ui.strong(format!("{} Δ", text::en(text::Msg::Apparent)));
                    ui.strong(format!("{} Δ", text::en(text::Msg::ColumnFiles)));
                    ui.strong(format!("{} Δ", text::en(text::Msg::ColumnDirectories)));
                    ui.end_row();
                    for entry in entries {
                        ui.label(comparison_path(&entry.path));
                        ui.label(format::bytes(entry.old.alloc_total));
                        ui.label(format::bytes(entry.new.alloc_total));
                        ui.label(format::signed_difference(entry.alloc_delta));
                        ui.label(format::signed_difference(entry.apparent_delta));
                        ui.label(signed_count(entry.files_delta));
                        ui.label(signed_count(entry.dirs_delta));
                        ui.end_row();
                    }
                });
        });
}

/// A relative path as slash-separated display text; the root is `/`
/// (DIFF-001).
fn comparison_path(path: &NodePath) -> String {
    if path.is_empty() {
        return "/".to_owned();
    }
    path.as_os_strings()
        .iter()
        .map(|component| component.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// A signed count with an explicit `+`/`-`; zero has no sign (DIFF-001).
fn signed_count(change: i64) -> String {
    if change == 0 {
        "0".to_owned()
    } else {
        format!("{change:+}")
    }
}

/// One method's estimate for an item, or the guard that refused it.
fn estimate_cell(ui: &mut egui::Ui, item: Option<&PlanItem>) {
    match item {
        Some(item) => match (&item.refusal, item.estimate.releasable) {
            (Some(refusal), _) => {
                ui.colored_label(ui.visuals().error_fg_color, refusal.to_string());
            }
            (None, Some(bytes)) => {
                ui.label(format::bytes(bytes));
            }
            (None, None) => {
                ui.label(text::en(text::Msg::Unknown));
            }
        },
        None => {
            ui.label(text::en(text::Msg::Unknown));
        }
    }
}

/// The warnings of both method plans, without duplicates.
fn warnings(permanent: &PlanItem, trash: Option<&PlanItem>) -> String {
    let mut warnings: Vec<&Warning> = Vec::new();
    for warning in permanent
        .warnings
        .iter()
        .chain(trash.into_iter().flat_map(|item| item.warnings.iter()))
    {
        if !warnings.contains(&warning) {
            warnings.push(warning);
        }
    }
    if warnings.is_empty() {
        return text::en(text::Msg::NoWarnings).to_owned();
    }
    warnings
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

/// The separate confirmation that lists every permanent deletion (CLEAN-032).
fn permanent_confirmation(ui: &mut egui::Ui, review: &Review, commands: &mut Vec<Command>) {
    ui.heading(text::en(text::Msg::ConfirmPermanent));
    ui.label(text::en(text::Msg::PermanentPathList));
    egui::ScrollArea::vertical()
        .max_height(260.0)
        .show(ui, |ui| {
            for path in &review.confirming {
                ui.monospace(path.display().to_string());
            }
        });
    ui.separator();
    ui.horizontal(|ui| {
        if ui
            .button(text::en(text::Msg::ConfirmDeletePermanently))
            .clicked()
        {
            commands.push(Command::ConfirmPermanent);
        }
        if ui.button(text::en(text::Msg::CancelReview)).clicked() {
            commands.push(Command::CancelReview);
        }
    });
}

/// The result of the last run, including a cancelled one (CLEAN-050).
fn report_contents(
    ui: &mut egui::Ui,
    report: &Report,
    observed: Option<&disk_app::ObservedSpace>,
    refresh_pending: bool,
    remaining: usize,
) {
    let mut succeeded = 0_usize;
    let mut failed = 0_usize;
    let mut skipped = 0_usize;
    for item in &report.items {
        match &item.outcome {
            Outcome::Done => succeeded = succeeded.saturating_add(1),
            Outcome::Failed(_) => failed = failed.saturating_add(1),
            Outcome::Skipped(_) => skipped = skipped.saturating_add(1),
        }
    }
    ui.label(text::report(succeeded, failed, skipped));
    ui.label(text::remaining(remaining));
    if report.cancelled {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            text::en(text::Msg::CleanupCancelled),
        );
    }
    ui.separator();

    egui::ScrollArea::vertical()
        .max_height(240.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("cleanup-report")
                .num_columns(3)
                .striped(true)
                .show(ui, |ui| {
                    ui.strong(text::en(text::Msg::Path));
                    ui.strong(text::en(text::Msg::Method));
                    ui.strong(text::en(text::Msg::Outcome));
                    ui.end_row();
                    for item in &report.items {
                        ui.label(item.path.display().to_string());
                        ui.label(text::method(item.method));
                        let (label, detail, error) = match &item.outcome {
                            Outcome::Done => (text::en(text::Msg::Succeeded), None, false),
                            Outcome::Skipped(reason) => (
                                text::en(text::Msg::Skipped),
                                Some(reason.to_string()),
                                false,
                            ),
                            Outcome::Failed(reason) => {
                                (text::en(text::Msg::Failed), Some(reason.to_string()), true)
                            }
                        };
                        ui.horizontal(|ui| {
                            if error {
                                ui.colored_label(ui.visuals().error_fg_color, label);
                            } else {
                                ui.label(label);
                            }
                            if let Some(detail) = detail {
                                ui.label(detail);
                            }
                        });
                        ui.end_row();
                    }
                });
        });

    ui.separator();
    ui.heading(text::en(text::Msg::ObservedSpace));
    if let Some(observed) = observed {
        for change in &observed.filesystems {
            ui.label(change.info.mount_point.display().to_string());
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "{} {}",
                    text::en(text::Msg::Free),
                    format::signed_bytes(change.observed_free_change)
                ));
                ui.label(format!(
                    "{} {}",
                    text::en(text::Msg::Available),
                    format::signed_bytes(change.observed_available_change)
                ));
                ui.label(format!(
                    "{} {}",
                    text::en(text::Msg::Used),
                    format::signed_bytes(change.observed_used_change)
                ));
            });
        }
        ui.colored_label(
            ui.visuals().warn_fg_color,
            text::en(text::Msg::FreeSpaceMayIncludeUnrelatedActivity),
        );
    } else if refresh_pending {
        ui.label(text::en(text::Msg::ObservedSpacePending));
    } else {
        ui.label(text::en(text::Msg::NoObservedSpace));
    }
}

/// A per-method estimate column header (METR-020).
fn estimate_header(method: Method) -> String {
    format!(
        "{} ({})",
        text::method(method),
        text::en(text::Msg::Estimate)
    )
}

/// Whether at least one item of `plan` can run (CLEAN-011).
fn plan_has_allowed(plan: &Plan) -> bool {
    plan.items
        .iter()
        .any(|item| item.refusal.is_none() && item.estimate.releasable.is_some())
}

fn progress_fraction(completed: usize, total: usize) -> f32 {
    if total == 0 {
        return 0.0;
    }
    let completed = u16::try_from(completed).unwrap_or(u16::MAX);
    let total = u16::try_from(total).unwrap_or(u16::MAX);
    f32::from(completed) / f32::from(total)
}

/// Adds the reveal, reveal-in-tree and mark actions to a context menu
/// (MAC-007, CLEAN-010).
///
/// `show_reveal_in_tree` is set only for the treemap, where jumping to the
/// tree is meaningful; the tree row already shows the item (TREE-002).
fn entry_context_menu(
    response: &egui::Response,
    target: Option<NodeId>,
    path: Option<NodePath>,
    marked: bool,
    cleanup: bool,
    show_reveal_in_tree: bool,
    commands: &mut Vec<Command>,
) {
    response.context_menu(|ui| {
        if show_reveal_in_tree {
            if ui
                .add_enabled(
                    target.is_some(),
                    egui::Button::new(text::en(text::Msg::RevealInTree)),
                )
                .on_hover_text(text::en(text::Msg::RevealInTreeHint))
                .clicked()
            {
                if let Some(id) = target {
                    commands.push(Command::RevealInTree(id));
                }
                ui.close();
            }
            ui.separator();
        }
        if ui
            .add_enabled(target.is_some(), egui::Button::new(text::reveal()))
            .clicked()
        {
            if let Some(id) = target {
                commands.push(Command::RevealInFileManager(id));
            }
            ui.close();
        }
        if cleanup && let Some(path) = path {
            ui.separator();
            let (label, hint, command) = if marked {
                (
                    text::en(text::Msg::Unmark),
                    text::en(text::Msg::UnmarkHint),
                    Command::Unmark(path),
                )
            } else {
                (
                    text::en(text::Msg::Mark),
                    text::en(text::Msg::MarkHint),
                    Command::Mark(path),
                )
            };
            if ui.button(label).on_hover_text(hint).clicked() {
                commands.push(command);
                ui.close();
            }
        }
    });
}

fn to_rect(origin: Pos2, rect: LayoutRect) -> egui::Rect {
    egui::Rect::from_min_size(
        origin + egui::vec2(rect.min.x, rect.min.y),
        egui::vec2(rect.width(), rect.height()),
    )
}

/// Gap left between neighbouring cell fills, in points (MAP-002, MAP-005).
const CELL_GUTTER: f32 = 0.5;

/// Shrinks `rect` by up to `gutter` points per side without collapsing it.
///
/// Very small cells shrink proportionally, so a layout with sub-point cells
/// still paints every cell instead of producing empty or inverted rectangles.
fn inset(rect: egui::Rect, gutter: f32) -> egui::Rect {
    let limit = rect.width().min(rect.height()) * 0.25;
    rect.shrink(gutter.min(limit).max(0.0))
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
    label_colour: Color32,
    palette: MapPalette,
) -> (Arc<egui::Mesh>, Vec<Shape>) {
    let mut mesh = egui::Mesh::default();
    mesh.reserve_vertices(layout.cells().len() * 4);
    mesh.reserve_triangles(layout.cells().len() * 2);
    for cell in layout.cells() {
        let style = app.cell_style_with(palette, cell);
        let base = cell
            .node
            .map_or(style.fill, |id| disk_app::map::tint(style.fill, id));
        let mut fill = color32(base);
        match style.overlay {
            Overlay::Marked => fill = blend(fill, color32(palette.marked)),
            Overlay::Incomplete => fill = blend(fill, color32(palette.incomplete)),
            Overlay::None | Overlay::Selection => {}
        }
        // Every level is inset, so a branch's fill shows between its children
        // even when parent and child share a scheme colour (MAP-002, MAP-005).
        mesh.add_colored_rect(inset(to_rect(origin, cell.rect), CELL_GUTTER), fill);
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
        let Some(name) = cell_label(snapshot, id) else {
            continue;
        };
        let name = name.as_ref();
        let max_chars = ((width - 4.0) / 6.0).max(1.0) as usize;
        let text: String = name.chars().take(max_chars).collect();
        let galley = painter.layout_no_wrap(text, FontId::proportional(10.0), label_colour);
        labels.push(Shape::galley(
            origin + egui::vec2(cell.rect.min.x + 2.0, cell.rect.min.y + 1.0),
            galley,
            Color32::PLACEHOLDER,
        ));
    }
    (Arc::new(mesh), labels)
}

/// The label of one treemap cell: the node name, with `/` for a scan root
/// whose name is empty (M11 review #6).
fn cell_label(snapshot: &Snapshot, id: NodeId) -> Option<Cow<'_, str>> {
    match snapshot.name(id) {
        Some(name) if !name.is_empty() => Some(name.to_string_lossy()),
        _ if id == snapshot.root() => Some(Cow::Borrowed("/")),
        _ => None,
    }
}

/// A colour with the alpha of `color` replaced by `alpha`.
fn with_alpha(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

/// Highlight shapes for the active search: filled matches and faint outlines
/// on their ancestors (FIND-001, FIND-003).
///
/// Returns an empty vector when no search is active. Callers cache the result
/// because one call walks every cell.
fn search_highlight(
    layout: &Layout<NodeId>,
    origin: Pos2,
    search: &SearchState,
    accent: Color32,
) -> Vec<Shape> {
    if !search.is_active() {
        return Vec::new();
    }
    let fill = with_alpha(accent, 32);
    let match_stroke = Stroke::new(1.5, accent);
    let ancestor_stroke = Stroke::new(1.0, with_alpha(accent, 100));
    let mut shapes = Vec::new();
    for cell in layout.cells() {
        let Some(id) = cell.node else {
            continue;
        };
        let rect = to_rect(origin, cell.rect).shrink(0.5);
        if search.is_match(id) {
            shapes.push(Shape::rect_filled(rect, 0.0, fill));
            shapes.push(Shape::rect_stroke(
                rect,
                0.0,
                match_stroke,
                StrokeKind::Inside,
            ));
        } else if search.is_ancestor_of_match(id) {
            shapes.push(Shape::rect_stroke(
                rect,
                0.0,
                ancestor_stroke,
                StrokeKind::Inside,
            ));
        }
    }
    shapes
}

const fn color32(rgb: disk_app::map::Rgb) -> Color32 {
    Color32::from_rgb(rgb.r, rgb.g, rgb.b)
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
        Metric::Files => text::file_weight(cell.weight),
        Metric::Allocated | Metric::Apparent | Metric::OlderThan => format::bytes(cell.weight),
    };
    HoverText { name, detail }
}

/// Tooltip text of one treemap cell.
struct HoverText {
    name: Option<String>,
    detail: String,
}

/// Bounds of the treemap tooltip in points (UX-001).
///
/// The tooltip inherits the pointer's available width unless it is bounded;
/// with no bound a long name used to wrap at one glyph per row. epaint breaks
/// long text at spaces, ASCII punctuation (path separators) and only then at
/// arbitrary glyphs, so the minimum width keeps names readable (T10.3).
const HOVER_MIN_WIDTH: f32 = 220.0;
const HOVER_MAX_WIDTH: f32 = 360.0;

impl HoverText {
    fn show(self, response: &egui::Response) {
        response.clone().on_hover_ui_at_pointer(|ui| {
            ui.set_min_width(HOVER_MIN_WIDTH);
            ui.set_max_width(HOVER_MAX_WIDTH);
            if let Some(name) = &self.name {
                ui.add(egui::Label::new(name.as_str()).wrap());
                ui.label(self.detail.as_str());
            } else {
                ui.label(text::en(text::Msg::SmallerItems));
                ui.label(text::in_total(&self.detail));
            }
        });
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "one String feeds both the truncated label and its hover tooltip without a clone"
)]
fn row(ui: &mut egui::Ui, label: &str, value: String) {
    ui.label(label);
    // Values truncate to the panel width instead of raising its minimum
    // (M11 review #13); the full value stays in one hover tooltip.
    let response = ui.add_sized(
        [ui.available_width(), ROW_HEIGHT],
        egui::Label::new(value.as_str())
            .truncate()
            .show_tooltip_when_elided(false),
    );
    response.on_hover_text(value.as_str());
    ui.end_row();
}

fn row_time(ui: &mut egui::Ui, label: text::Msg, value: Option<SystemTime>) {
    match value {
        Some(time) => row(ui, text::en(label), format::utc(time)),
        None => row(ui, text::en(label), text::en(text::Msg::Unknown).to_owned()),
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
            .with_title(text::APP_NAME)
            .with_inner_size(size)
            .with_min_inner_size([800.0, 500.0]),
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        text::APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(Gui::new(cc, platform, bench)))),
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::time::UNIX_EPOCH;

    use disk_core::ports::Capabilities;
    use disk_core::snapshot::{NodeSpec, SnapshotBuilder};

    use super::*;

    fn push(
        builder: &mut SnapshotBuilder,
        parent: Option<NodeId>,
        name: &str,
        mut spec: NodeSpec,
    ) -> NodeId {
        spec.parent = parent;
        builder
            .push_node(OsString::from(name).as_os_str(), spec)
            .unwrap()
    }

    /// Gives every directory an inode identity, as a scan does (SCAN-031).
    fn set_file_ids(builder: &mut SnapshotBuilder, ids: &[NodeId]) {
        builder.set_file_ids(disk_core::snapshot::SideTable::from_rows(
            ids.iter()
                .copied()
                .zip(1..)
                .map(|(id, index)| (id, disk_core::ports::FileId::new(1, index)))
                .collect(),
        ));
    }

    /// `/scan/a/target` (marked by `rust-target`) and
    /// `/scan/b/node_modules` (marked by `node-modules`), in snapshot preorder.
    fn catalog_snapshot() -> Snapshot {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/scan"), UNIX_EPOCH, Capabilities::default());
        let root = push(
            &mut builder,
            None,
            "scan",
            NodeSpec {
                subtree_len: 7,
                kind: NodeKind::Dir,
                dirs: 5,
                files: 2,
                inodes: 2,
                alloc_total: 380,
                apparent_total: 380,
                ..NodeSpec::dir()
            },
        );
        let a = push(
            &mut builder,
            Some(root),
            "a",
            NodeSpec {
                subtree_len: 3,
                kind: NodeKind::Dir,
                dirs: 2,
                files: 1,
                inodes: 1,
                alloc_total: 220,
                apparent_total: 220,
                ..NodeSpec::dir()
            },
        );
        let _cargo = push(
            &mut builder,
            Some(a),
            "Cargo.toml",
            NodeSpec {
                alloc_total: 10,
                apparent_total: 10,
                ..NodeSpec::file()
            },
        );
        let target = push(
            &mut builder,
            Some(a),
            "target",
            NodeSpec {
                kind: NodeKind::Dir,
                dirs: 1,
                files: 0,
                inodes: 0,
                alloc_total: 200,
                apparent_total: 200,
                ..NodeSpec::dir()
            },
        );
        let b = push(
            &mut builder,
            Some(root),
            "b",
            NodeSpec {
                subtree_len: 3,
                kind: NodeKind::Dir,
                dirs: 2,
                files: 1,
                inodes: 1,
                alloc_total: 150,
                apparent_total: 150,
                ..NodeSpec::dir()
            },
        );
        let _package = push(
            &mut builder,
            Some(b),
            "package.json",
            NodeSpec {
                alloc_total: 5,
                apparent_total: 5,
                ..NodeSpec::file()
            },
        );
        let node_modules = push(
            &mut builder,
            Some(b),
            "node_modules",
            NodeSpec {
                kind: NodeKind::Dir,
                dirs: 1,
                files: 0,
                inodes: 0,
                alloc_total: 140,
                apparent_total: 140,
                ..NodeSpec::dir()
            },
        );
        set_file_ids(&mut builder, &[root, a, target, b, node_modules]);
        builder.build().unwrap()
    }

    // covers: CAT-001, CAT-002
    #[test]
    fn catalog_rows_follow_match_preorder_and_show_rule_size_risk_and_action() {
        let snapshot = catalog_snapshot();
        let catalog = disk_app::Catalog::builtin().unwrap();
        let matches = catalog.matches(&snapshot);
        let rows = catalog_rows(&matches, &snapshot);

        assert_eq!(
            rows.iter().map(|row| row.rule.as_str()).collect::<Vec<_>>(),
            ["rust-target", "node-modules"],
            "rows keep the preorder of the matches"
        );
        let target = &rows[0];
        assert_eq!(target.path, PathBuf::from("/scan/a/target"));
        assert_eq!(
            target.relative,
            NodePath::from_components([OsString::from("a"), OsString::from("target")])
        );
        assert_eq!(target.allocated, 200);
        assert_eq!(target.apparent, 200);
        assert_eq!(target.risk, Risk::Regenerable);
        assert_eq!(target.action, Action::Mark);
        assert_eq!(
            text::rule(&target.rule, &target.description),
            "rust-target — Cargo build output (regenerated by cargo build)"
        );
        assert_eq!(text::risk(target.risk), "Regenerable");
        assert_eq!(
            Stats::percentage(target.allocated, 380),
            Stats::percentage(200, 380)
        );
    }

    // covers: CAT-001, PKG-002
    #[test]
    fn catalog_rows_show_a_handoff_owner_and_its_argv_without_running_it() {
        let snapshot = catalog_snapshot();
        let catalog = disk_app::Catalog::parse(
            concat!(
                "[[rule]]\nid = \"node-modules\"\ndescription = \"Node packages\"\n",
                "risk = \"cache\"\npath_glob = \"b/node_modules\"\n",
                "action = { handoff = { owner = \"npm\", command = [\"npm\", \"cache\", \"{path}\"] } }\n",
            ),
            "catalog.toml",
        )
        .unwrap();
        let matches = catalog.matches(&snapshot);
        let rows = catalog_rows(&matches, &snapshot);

        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        let Action::Handoff(handoff) = &row.action else {
            panic!("the rule is a hand-off: {row:?}");
        };
        assert_eq!(handoff.owner(), "npm");
        assert_eq!(
            handoff.argv(&row.path),
            [
                OsString::from("npm"),
                OsString::from("cache"),
                OsString::from("/scan/b/node_modules"),
            ]
        );
        assert_eq!(
            text::handoff(handoff.owner(), &handoff.argv(&row.path)),
            "Hand-off to npm: \"npm\" \"cache\" \"/scan/b/node_modules\""
        );
    }

    // covers: MAP-002, MAP-006
    #[test]
    fn an_unnamed_scan_root_is_labelled_with_a_slash() {
        let mut builder =
            SnapshotBuilder::new(PathBuf::from("/"), UNIX_EPOCH, Capabilities::default());
        let root = push(
            &mut builder,
            None,
            "",
            NodeSpec {
                subtree_len: 1,
                kind: NodeKind::Dir,
                ..NodeSpec::dir()
            },
        );
        set_file_ids(&mut builder, &[root]);
        let snapshot = builder.build().unwrap();
        assert_eq!(cell_label(&snapshot, root).as_deref(), Some("/"));
    }

    // covers: FIND-001, FIND-003
    #[test]
    fn search_highlight_marks_matches_and_their_ancestors() {
        let snapshot = catalog_snapshot();
        let query = disk_core::find::Query {
            name_substring: Some("Cargo".to_owned()),
            ..disk_core::find::Query::default()
        };
        let set = disk_core::find::matches(&snapshot, &query);
        assert_eq!(set.len(), 1);
        let tree = disk_app::map::SnapshotTree::with_older_than(
            &snapshot,
            Metric::Allocated,
            MAX_OLDER_THAN,
        );
        let layout = disk_treemap::layout(
            &tree,
            snapshot.root(),
            LayoutRect::from_xywh(0.0, 0.0, 400.0, 300.0),
            &disk_treemap::Lod::default(),
        );
        let mut search = SearchState {
            text: "Cargo".to_owned(),
            target: SearchTarget::Name,
            matches: Some(set),
        };
        let shapes = search_highlight(&layout, Pos2::ZERO, &search, Color32::WHITE);
        assert_ne!(shapes.len(), 0);
        search.matches = None;
        assert_eq!(
            search_highlight(&layout, Pos2::ZERO, &search, Color32::WHITE).len(),
            0
        );
    }

    // covers: TREE-004, UX-001
    #[test]
    fn column_widths_fill_the_space_and_keep_wide_columns_wide() {
        let widths = column_widths(400.0, 8.0, &[200.0, 100.0], &[40.0, 40.0]);
        let used: f32 = widths.iter().sum::<f32>() + 8.0;
        assert!((used - 400.0).abs() < 0.5, "{widths:?} uses {used}");
        assert!(widths[0] > widths[1], "{widths:?}");

        let shrunk = column_widths(200.0, 8.0, &[200.0, 100.0], &[40.0, 40.0]);
        assert!(shrunk[0] > shrunk[1], "{shrunk:?}");

        let floored = column_widths(100.0, 8.0, &[200.0, 100.0], &[40.0, 40.0]);
        assert!(floored.iter().all(|width| *width >= 40.0), "{floored:?}");

        assert_eq!(column_widths(400.0, 0.0, &[], &[]).len(), 0);
        assert!(column_widths(0.0, 8.0, &[10.0], &[40.0])[0] >= 40.0);
    }

    // covers: TREE-001, UX-001
    #[test]
    fn tree_widths_grow_only_the_columns_that_do_not_fit() {
        let desired = [50.0, 140.0];
        let at_least = [28.0, 28.0];
        let narrow = tree_column_widths(148.0, 8.0, &desired, &at_least, &[None, None], 0);
        let wide = tree_column_widths(198.0, 8.0, &desired, &at_least, &[None, None], 0);
        assert!((narrow[0] - 50.0).abs() < 0.5, "{narrow:?}");
        assert!((wide[0] - 50.0).abs() < 0.5, "{wide:?}");
        assert!(wide[1] > narrow[1] + 1.0, "{narrow:?} -> {wide:?}");
        assert!((wide[1] - 140.0).abs() < 0.5, "{wide:?}");

        let roomy = tree_column_widths(248.0, 8.0, &desired, &at_least, &[None, None], 0);
        assert!(
            (roomy[0] - 100.0).abs() < 0.5,
            "surplus goes to the flex column"
        );
        assert!((roomy[1] - 140.0).abs() < 0.5, "{roomy:?}");
    }

    // covers: TREE-001, UX-001
    #[test]
    fn manual_tree_widths_are_exact_and_the_rest_share_the_space() {
        let desired = [50.0, 140.0];
        let at_least = [28.0, 28.0];

        let fixed_second =
            tree_column_widths(198.0, 8.0, &desired, &at_least, &[None, Some(100.0)], 0);
        assert!((fixed_second[0] - 90.0).abs() < 0.5, "{fixed_second:?}");
        assert!((fixed_second[1] - 100.0).abs() < 0.5, "{fixed_second:?}");

        let fixed_flex =
            tree_column_widths(198.0, 8.0, &desired, &at_least, &[Some(80.0), None], 0);
        assert!((fixed_flex[0] - 80.0).abs() < 0.5, "{fixed_flex:?}");
        assert!((fixed_flex[1] - 110.0).abs() < 0.5, "{fixed_flex:?}");

        let all_fixed = tree_column_widths(
            198.0,
            8.0,
            &desired,
            &at_least,
            &[Some(60.0), Some(100.0)],
            0,
        );
        assert_eq!(all_fixed, vec![60.0, 100.0]);

        let tiny = tree_column_widths(40.0, 8.0, &desired, &at_least, &[None, None], 0);
        assert!(tiny.iter().all(|width| *width >= 28.0), "{tiny:?}");
    }

    // covers: STAT-002, STAT-003, UX-001
    #[test]
    fn section_heights_fill_the_window_and_clamp_to_one_row() {
        let (heights, overflow) = section_heights(400.0, 8.0, &[200.0, 100.0], &[40.0, 40.0]);
        let used = heights.iter().sum::<f32>() + 8.0;
        assert!((used - 400.0).abs() < 0.5, "{heights:?} uses {used}");
        assert_eq!(overflow, 0.0);
        assert!(heights[0] > heights[1], "{heights:?}");

        let (floored, overflow) = section_heights(50.0, 8.0, &[200.0, 100.0], &[40.0, 40.0]);
        assert!(floored.iter().all(|height| *height >= 40.0), "{floored:?}");
        assert!(overflow > 0.0, "{overflow}");

        let (empty, overflow) = section_heights(400.0, 8.0, &[], &[]);
        assert_eq!(empty.len(), 0);
        assert_eq!(overflow, 0.0);

        assert!(table_section_height(5, 20.0) > table_section_height(1, 20.0));
        assert!(block_section_height(5, 20.0) > block_section_height(2, 20.0));
        assert!(table_section_height(1, 20.0) >= HEADER_HEIGHT + ROW_HEIGHT);
    }

    // covers: UX-001, STAT-002, CAT-001
    #[test]
    fn window_and_panel_minimums_follow_the_content() {
        let inset = theme::window_inset();
        let min = table_window_min_size(&[40.0, 60.0], 8.0, 8.0, inset, TITLE_BAR_HEIGHT);
        assert!((min.x - (40.0 + 60.0 + 8.0 + 8.0 + inset.sum().x)).abs() < f32::EPSILON);
        assert!(
            (min.y - (inset.sum().y + TITLE_BAR_HEIGHT + HEADER_HEIGHT + ROW_HEIGHT)).abs()
                < f32::EPSILON
        );

        let empty = table_window_min_size(&[], 8.0, 8.0, inset, TITLE_BAR_HEIGHT);
        assert!(empty.x >= inset.sum().x);

        let panel = theme::pane_inset();
        let details = details_panel_min_size(80.0, 160.0, 8.0, panel, 300.0, 26.0);
        assert!(
            (details.x - (300.0 + panel.sum().x)).abs() < f32::EPSILON,
            "{details:?}"
        );
        assert!(
            (details.y - (panel.sum().y + 26.0 + ROW_HEIGHT + 8.0)).abs() < f32::EPSILON,
            "{details:?}"
        );
        let narrow = details_panel_min_size(80.0, 160.0, 8.0, panel, 60.0, 26.0);
        assert!(narrow.x < details.x, "{narrow:?} vs {details:?}");
    }

    // covers: STAT-003, UX-001
    #[test]
    fn histogram_bars_are_bounded_and_proportional() {
        assert!(bar_fraction(0, 0) <= f32::EPSILON);
        assert!(bar_fraction(0, 10) <= f32::EPSILON);
        assert!((bar_fraction(10, 10) - 1.0).abs() <= f32::EPSILON);
        let half = bar_fraction(5, 10);
        assert!((0.49..=0.51).contains(&half), "{half}");
        assert!(bar_fraction(20, 10) <= 1.0);
    }

    // covers: TREE-001, TREE-004
    #[test]
    fn table_columns_follow_the_configured_order_and_visibility() {
        let mut columns = TreeColumns::default();
        let shown = |columns: &TreeColumns| {
            table_columns(columns)
                .into_iter()
                .map(|(column, _, _)| column)
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(&columns), TreeColumn::ALL.to_vec());
        for (_, title, width) in table_columns(&columns) {
            assert_ne!(title, "");
            assert!(width > 0.0);
        }

        assert!(columns.set_visible(TreeColumn::Type, false));
        assert!(columns.move_column(TreeColumn::Modified, true));
        let visible = shown(&columns);
        assert!(!visible.contains(&TreeColumn::Type));
        assert_eq!(visible.len(), TreeColumn::ALL.len() - 1);
        let modified = visible
            .iter()
            .position(|column| *column == TreeColumn::Modified);
        let directories = visible
            .iter()
            .position(|column| *column == TreeColumn::Directories);
        assert!(modified < directories, "{visible:?}");
    }

    // covers: UX-001, MAP-007
    #[test]
    fn shortcut_table_binds_each_key_once_and_labels_every_row() {
        for (index, (shortcut, _, label)) in SHORTCUTS.iter().enumerate() {
            assert_ne!(text::en(*label), "");
            for (other, _, _) in &SHORTCUTS[index + 1..] {
                assert_ne!(shortcut, other, "{shortcut:?} is bound twice");
            }
        }
    }

    // covers: TREE-004
    #[test]
    fn a_table_with_every_column_hidden_still_renders_the_name() {
        let mut columns = TreeColumns::default();
        for column in TreeColumn::ALL {
            if column != TreeColumn::Name {
                assert!(columns.set_visible(column, false));
            }
        }
        assert!(!columns.set_visible(TreeColumn::Name, false));
        let shown = table_columns(&columns);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].0, TreeColumn::Name);
    }

    // covers: UX-001
    #[test]
    fn a_hidden_pane_reopens_where_it_was_docked() {
        let mut slot = DockSlot::new(Dock::Right);
        slot.set(Dock::Bottom);
        slot.toggle();
        assert!(!slot.shown());
        slot.toggle();
        assert_eq!(slot.dock, Dock::Bottom);
        assert!(slot.shown());
    }

    // covers: UX-001
    #[test]
    fn closing_keeps_the_last_visible_position() {
        let mut slot = DockSlot::new(Dock::Left);
        slot.set(Dock::Floating);
        slot.set(Dock::Hidden);
        assert!(!slot.shown());
        assert_eq!(slot.last, Dock::Floating);
        slot.toggle();
        assert_eq!(slot.dock, Dock::Floating);
    }

    // covers: UX-001
    #[test]
    fn panes_share_a_side_in_a_fixed_order() {
        assert_eq!(
            docked_on(Dock::Left, Dock::Left, Dock::Left).collect::<Vec<_>>(),
            [DockPane::Tree, DockPane::Details]
        );
        assert_eq!(
            docked_on(Dock::Bottom, Dock::Right, Dock::Right).collect::<Vec<_>>(),
            [DockPane::Details]
        );
        assert_eq!(
            docked_on(Dock::Floating, Dock::Right, Dock::Floating).collect::<Vec<_>>(),
            [DockPane::Tree]
        );
        assert_eq!(docked_on(Dock::Hidden, Dock::Hidden, Dock::Left).count(), 0);
    }
}
