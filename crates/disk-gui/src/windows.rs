//! The shell of every floating window.
//!
//! A window's size belongs to the window, not to its content: the content
//! scrolls inside. That keeps a window shrinkable down to a small minimum, stops
//! it from growing to the screen with its content, and keeps it on screen.

#![expect(
    clippy::redundant_pub_crate,
    reason = "private module: `pub(crate)` documents the surface the window uses"
)]

use eframe::egui;

/// Smallest a floating window may become.
const MIN_SIZE: egui::Vec2 = egui::vec2(300.0, 160.0);

/// Room left between a window and the screen edge.
const SCREEN_MARGIN: f32 = 16.0;

/// How the content of a window scrolls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scroll {
    /// Both ways; the content is as tall as it needs to be.
    Both,
    /// Sideways only; the content, a table, scrolls vertically by itself.
    Sideways,
}

/// Size of a window of `wanted` points on a screen of `screen` points.
pub(crate) fn fit_to_screen(wanted: egui::Vec2, screen: egui::Vec2) -> egui::Vec2 {
    let room = egui::vec2(
        (screen.x - SCREEN_MARGIN).max(MIN_SIZE.x),
        (screen.y - SCREEN_MARGIN).max(MIN_SIZE.y),
    );
    egui::vec2(wanted.x.min(room.x), wanted.y.min(room.y))
}

/// Shows a floating window.
///
/// `content_width` is the narrowest the content can be laid out in; a window
/// narrower than that scrolls sideways instead of squeezing the content.
pub(crate) fn tool_window(
    ctx: &egui::Context,
    title: &str,
    open: &mut bool,
    scroll: Scroll,
    content_width: f32,
    wanted: (f32, f32),
    contents: impl FnOnce(&mut egui::Ui),
) {
    let screen = ctx.content_rect().size();
    let size = fit_to_screen(egui::vec2(wanted.0, wanted.1), screen);
    let max = fit_to_screen(screen, screen);
    egui::Window::new(title)
        .open(open)
        .collapsible(false)
        .resizable(true)
        .constrain(true)
        .default_size(size)
        .min_size(MIN_SIZE.min(max))
        .max_size(max)
        .show(ctx, |ui| {
            let width =
                (ui.available_width() - ui.spacing().scroll.allocated_width()).max(content_width);
            let area = match scroll {
                Scroll::Both => egui::ScrollArea::both(),
                Scroll::Sideways => egui::ScrollArea::horizontal(),
            };
            area.auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(width);
                contents(ui);
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: UX-001
    #[test]
    fn windows_never_exceed_the_screen() {
        let screen = egui::vec2(800.0, 500.0);
        let size = fit_to_screen(egui::vec2(1020.0, 620.0), screen);
        assert_eq!(size, egui::vec2(784.0, 484.0));
        assert_eq!(
            fit_to_screen(egui::vec2(400.0, 300.0), screen),
            egui::vec2(400.0, 300.0)
        );
    }

    #[test]
    fn tiny_screens_still_get_a_usable_window() {
        let size = fit_to_screen(egui::vec2(900.0, 900.0), egui::vec2(200.0, 100.0));
        assert_eq!(size, MIN_SIZE);
    }
}
