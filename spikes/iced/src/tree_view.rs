//! Tree-view pane: hand-rolled virtualization on top of `scrollable`.
//!
//! iced has no virtual list. The scrollable gets a fixed-height spacer for
//! the rows above the window, the visible rows (plus overscan), and a spacer
//! for the rows below, so its content height equals `rows * ROW_H` and the
//! native scrollbar and wheel handling keep working. The app tracks the
//! scroll offset from `on_scroll` and decides which rows to build.

use crate::{App, Msg};
use common::{Row, SortKey, format_size};
use iced::widget::{Column, button, column, container, mouse_area, row, scrollable, space, text};
use iced::{Background, Color, Element, Length, alignment};

/// Row height in logical px. 1 M rows * 16 px = 16 M px, the largest content
/// height that is still exact in f32 (2^24 = 16 777 216).
pub const ROW_H: f32 = common::PROTOCOL_ROW_H;
pub const HEADER_H: f32 = common::PROTOCOL_TREE_HEADER_H;
const OVERSCAN: usize = 3;
const INDENT: f32 = 14.0;
const SIZE_W: f32 = 90.0;
const FILES_W: f32 = 80.0;
const TEXT_PX: f32 = 12.0;

pub const SCROLL_ID: &str = "tree-scroll";

/// Index range of the rows to build for the current scroll offset.
pub fn visible_range(app: &App) -> std::ops::Range<usize> {
    let n = app.s.rows.len();
    let first = ((app.tree_offset / ROW_H) as usize)
        .saturating_sub(OVERSCAN)
        .min(n);
    let count = (app.tree_view_h / ROW_H).ceil() as usize + 2 * OVERSCAN + 1;
    first..(first + count).min(n)
}

pub fn view(app: &App) -> Element<'_, Msg> {
    let rows = app.s.rows.rows();
    let range = visible_range(app);

    let mut col = Column::with_capacity(range.len() + 2);
    col = col.push(space().height(range.start as f32 * ROW_H));
    for i in range.clone() {
        col = col.push(row_view(app, i, rows[i]));
    }
    col = col.push(space().height((rows.len() - range.end) as f32 * ROW_H));

    let list = scrollable(col)
        .id(SCROLL_ID)
        .width(Length::Fill)
        .height(Length::Fill)
        .on_scroll(|vp| Msg::TreeScrolled {
            offset: vp.absolute_offset().y,
            height: vp.bounds().height,
        });

    column![header(app), list].into()
}

fn header(app: &App) -> Element<'_, Msg> {
    let sort = app.s.rows.sort();
    let arrow = |on: bool, s: &'static str| if on { s } else { "" };
    let name = button(text(format!("Name {}", arrow(sort == SortKey::NameAsc, "▲"))).size(TEXT_PX))
        .on_press(Msg::SortBy(SortKey::NameAsc))
        .padding([1, 6])
        .width(Length::Fill)
        .style(button::text);
    let size = button(
        text(format!("Size {}", arrow(sort == SortKey::SizeDesc, "▼")))
            .size(TEXT_PX)
            .align_x(alignment::Horizontal::Right)
            .width(Length::Fill),
    )
    .on_press(Msg::SortBy(SortKey::SizeDesc))
    .padding([1, 6])
    .width(SIZE_W + 12.0)
    .style(button::text);
    let files = text("Files")
        .size(TEXT_PX)
        .align_x(alignment::Horizontal::Right)
        .width(FILES_W + 12.0);
    container(row![name, size, files].align_y(alignment::Vertical::Center))
        .height(HEADER_H)
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgb8(38, 42, 52))),
            ..container::Style::default()
        })
        .into()
}

fn row_view<'a>(app: &'a App, index: usize, r: Row) -> Element<'a, Msg> {
    let t = &app.s.tree;
    let selected = app.s.selected == Some(r.id);

    let glyph = match (r.has_children, r.expanded) {
        (false, _) => "",
        (true, true) => "▼",
        (true, false) => "▶",
    };
    let disclosure = mouse_area(
        container(text(glyph).size(9.0))
            .width(14.0)
            .height(ROW_H)
            .align_y(alignment::Vertical::Center),
    )
    .on_press(Msg::RowToggle(index));

    let line = row![
        space().width(f32::from(r.depth) * INDENT + 4.0),
        disclosure,
        text(t.name(r.id)).size(TEXT_PX).width(Length::Fill),
        text(format_size(t.size(r.id)))
            .size(TEXT_PX)
            .width(SIZE_W)
            .align_x(alignment::Horizontal::Right),
        text(t.files(r.id).to_string())
            .size(TEXT_PX)
            .width(FILES_W)
            .align_x(alignment::Horizontal::Right),
        space().width(12.0),
    ]
    .align_y(alignment::Vertical::Center);

    let body = container(line)
        .height(ROW_H)
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: selected.then_some(Background::Color(Color::from_rgb8(52, 86, 140))),
            ..container::Style::default()
        });

    mouse_area(body)
        .on_press(Msg::RowPress(index))
        .on_double_click(Msg::RowActivate(index))
        .into()
}
