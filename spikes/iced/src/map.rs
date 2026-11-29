//! Treemap pane: a `canvas::Program`.
//!
//! Two geometries per draw: the cell mesh (kept in `canvas::Cache`, rebuilt
//! only when the layout changes) and a small uncached overlay frame with the
//! hover highlight, the selection outline and the tooltip.

use crate::{App, Msg};
use common::{
    Layout, PROTOCOL_LABEL_FONT_PX, Rect as CRect, format_size, protocol_label_text,
    protocol_labels,
};
use iced::advanced::mouse::click::{self, Click};
use iced::mouse;
use iced::widget::canvas::{self, Frame, Geometry, Stroke, Text};
use iced::{Color, Event, Pixels, Point, Rectangle, Renderer, Size, Theme, window};

pub struct MapView<'a> {
    pub app: &'a App,
    /// False: cached cell layer (also owns input). True: overlay layer.
    pub overlay: bool,
}

/// Widget-local state (lives in the widget tree, mutated only in `update`).
#[derive(Default)]
pub struct Local {
    last_click: Option<Click>,
    inside: bool,
}

fn rgb(c: [u8; 4]) -> Color {
    Color::from_rgb8(c[0], c[1], c[2])
}

impl canvas::Program<Msg> for MapView<'_> {
    type State = Local;

    fn update(
        &self,
        local: &mut Local,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Msg>> {
        if self.overlay {
            return None;
        }
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let p = cursor.position_in(bounds);
                if p.is_none() && !local.inside {
                    return None;
                }
                local.inside = p.is_some();
                Some(canvas::Action::publish(Msg::MapHover(p)))
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                local.inside = false;
                Some(canvas::Action::publish(Msg::MapHover(None)))
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let p = cursor.position_in(bounds)?;
                let click = Click::new(p, mouse::Button::Left, local.last_click);
                local.last_click = Some(click);
                let msg = if click.kind() == click::Kind::Single {
                    Msg::MapClick(p)
                } else {
                    Msg::MapActivate(p)
                };
                Some(canvas::Action::publish(msg).and_capture())
            }
            Event::Window(window::Event::RedrawRequested(_)) => {
                // The layout needs the real pane size, which only the widget
                // knows. Report it when it differs from what the app assumed.
                let size = bounds.size();
                if (size.width.round(), size.height.round())
                    != (
                        self.app.map_size.width.round(),
                        self.app.map_size.height.round(),
                    )
                {
                    return Some(canvas::Action::publish(Msg::MapBounds(size)));
                }
                // Bench mode: keep the frame loop running.
                self.app
                    .bench
                    .is_some()
                    .then(canvas::Action::request_redraw)
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _local: &Local,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let app = self.app;
        if self.overlay {
            let mut overlay = Frame::new(renderer, bounds.size());
            paint_overlay(&mut overlay, app);
            let geometry = overlay.into_geometry();
            // Frame-end hook: this canvas is the last widget drawn in
            // `interface.draw`; `renderer.present` follows (see PARITY.md).
            let now = std::time::Instant::now();
            if let Some(s) = app.seg_open.take() {
                app.work_acc
                    .set(app.work_acc.get() + now.saturating_duration_since(s));
            }
            app.draw_end.set(Some(now));
            return vec![geometry];
        }
        if app.seg_open.get().is_none() {
            app.seg_open.set(Some(std::time::Instant::now()));
        }
        vec![
            app.cells_cache
                .draw(renderer, bounds.size(), |frame| paint_cells(frame, app)),
        ]
    }
}

fn paint_cells(frame: &mut Frame, app: &App) {
    let Some(layout) = app.s.cached_layout() else {
        return;
    };
    let tree = &app.s.tree;
    for cell in &layout.cells {
        let mut r = cell.rect;
        // Same border rule as the other prototypes: leaves are inset by
        // 0.5 px per side so the darker parent shows as a 1 px line.
        if !cell.is_dir && r.w > 3.0 && r.h > 3.0 {
            r = CRect::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0);
        }
        frame.fill_rectangle(
            Point::new(r.x, r.y),
            Size::new(r.w, r.h),
            rgb(common::cell_color(tree, cell, false, false)),
        );
    }
    // Labels on directory headers (shared selection rule, at most 250).
    for i in protocol_labels(layout) {
        let cell = &layout.cells[i];
        let Some(node) = cell.node else { continue };
        frame.fill_text(Text {
            content: protocol_label_text(&app.s, node, cell.rect.w),
            position: Point::new(cell.rect.x + 2.0, cell.rect.y),
            color: Color::from_rgb8(225, 230, 240),
            size: Pixels(PROTOCOL_LABEL_FONT_PX),
            ..Text::default()
        });
    }
}

fn highlight_rect(layout: &Layout, i: usize) -> Rectangle {
    let c = &layout.cells[i];
    let h = if c.is_dir && c.header_h > 0.0 {
        c.header_h
    } else {
        c.rect.h
    };
    Rectangle::new(Point::new(c.rect.x, c.rect.y), Size::new(c.rect.w, h))
}

fn paint_overlay(frame: &mut Frame, app: &App) {
    let Some(layout) = app.s.cached_layout() else {
        return;
    };
    if let Some(i) = app.sel_cell.filter(|&i| i < layout.cells.len()) {
        let r = highlight_rect(layout, i);
        frame.fill_rectangle(
            r.position(),
            r.size(),
            Color::from_rgba8(255, 214, 64, 0.55),
        );
        let o = layout.cells[i].rect;
        frame.stroke_rectangle(
            Point::new(o.x + 1.0, o.y + 1.0),
            Size::new((o.w - 2.0).max(1.0), (o.h - 2.0).max(1.0)),
            Stroke::default()
                .with_color(Color::from_rgb8(255, 214, 64))
                .with_width(2.0),
        );
    }
    let (Some(i), Some(pt)) = (app.hover_cell, app.hover_pt) else {
        return;
    };
    if i >= layout.cells.len() {
        return;
    }
    let r = highlight_rect(layout, i);
    frame.fill_rectangle(
        r.position(),
        r.size(),
        Color::from_rgba8(255, 255, 255, 0.35),
    );
    let cell = &layout.cells[i];
    let text = match cell.node {
        Some(n) => app.s.tooltip(n),
        None => format!("(small items)\n{}", format_size(cell.weight)),
    };
    let lines = text.lines().count() as f32;
    let widest = text.lines().map(|l| l.chars().count()).max().unwrap_or(1) as f32;
    let (w, h) = (widest * 6.8 + 14.0, lines * 15.0 + 8.0);
    let fs = frame.size();
    let mut x = pt.x + 14.0;
    let mut y = pt.y + 18.0;
    if x + w > fs.width {
        x = (pt.x - w - 6.0).max(0.0);
    }
    if y + h > fs.height {
        y = (pt.y - h - 6.0).max(0.0);
    }
    frame.fill_rectangle(
        Point::new(x, y),
        Size::new(w, h),
        Color::from_rgba8(20, 22, 28, 0.94),
    );
    frame.stroke_rectangle(
        Point::new(x, y),
        Size::new(w, h),
        Stroke::default()
            .with_color(Color::from_rgb8(120, 130, 150))
            .with_width(1.0),
    );
    frame.fill_text(Text {
        content: text,
        position: Point::new(x + 7.0, y + 4.0),
        color: Color::from_rgb8(235, 238, 245),
        size: Pixels(12.0),
        ..Text::default()
    });
}
