//! One visual language for the shell (T10.1, UX-001).
//!
//! The tokens are the only place that knows about spacing, radii, typography
//! and the light/dark surfaces. Every widget reads them through
//! [`Tokens::of`], so switching the theme cannot leave a control with the
//! previous palette. The module installs the same tokens into egui's own
//! light and dark styles, which keeps built-in widgets consistent with the
//! custom bars and panes.

#![expect(
    clippy::redundant_pub_crate,
    reason = "conflicts with `unreachable_pub`: the module is crate-internal"
)]

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Response, RichText, Stroke,
    TextStyle,
};
use std::collections::BTreeMap;

use disk_app::map::MapPalette;

/// Colours, spacing and radii of one surface family.
///
/// `System` uses the palette that matches the theme egui actually resolved,
/// so the custom-painted parts follow a live system theme change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tokens {
    /// Whether this is the dark family.
    pub dark: bool,
    /// Window background behind the panes.
    pub bg: Color32,
    /// Surface of bars and panes.
    pub panel: Color32,
    /// Slightly raised controls and stripes.
    pub raised: Color32,
    /// Borders and separators.
    pub border: Color32,
    /// Primary action and selection.
    pub accent: Color32,
    /// Translucent accent used behind the selected row or the pre-scan banner.
    pub accent_soft: Color32,
    /// Normal text.
    pub text: Color32,
    /// Secondary text and captions.
    pub muted: Color32,
    /// Warning text.
    pub warn: Color32,
    /// Error text.
    pub error: Color32,
    /// Success text.
    pub ok: Color32,
    /// Radius of panes and cards.
    pub radius: u8,
    /// Radius of buttons, fields and chips.
    pub radius_small: u8,
}

impl Tokens {
    /// The dark family.
    #[must_use]
    pub(crate) const fn dark() -> Self {
        Self {
            dark: true,
            bg: Color32::from_rgb(0x0d, 0x12, 0x19),
            panel: Color32::from_rgb(0x14, 0x1b, 0x24),
            raised: Color32::from_rgb(0x1d, 0x26, 0x32),
            border: Color32::from_rgb(0x2a, 0x36, 0x45),
            accent: Color32::from_rgb(0x4c, 0x9a, 0xff),
            accent_soft: Color32::from_rgb(0x1a, 0x2e, 0x4a),
            text: Color32::from_rgb(0xe6, 0xec, 0xf4),
            muted: Color32::from_rgb(0x95, 0xa3, 0xb6),
            warn: Color32::from_rgb(0xf0, 0xb4, 0x4c),
            error: Color32::from_rgb(0xff, 0x6b, 0x6b),
            ok: Color32::from_rgb(0x5c, 0xc9, 0x8a),
            radius: 8,
            radius_small: 5,
        }
    }

    /// The light family.
    #[must_use]
    pub(crate) const fn light() -> Self {
        Self {
            dark: false,
            bg: Color32::from_rgb(0xf2, 0xf5, 0xf9),
            panel: Color32::from_rgb(0xff, 0xff, 0xff),
            raised: Color32::from_rgb(0xec, 0xf0, 0xf5),
            border: Color32::from_rgb(0xd5, 0xdd, 0xe8),
            accent: Color32::from_rgb(0x2f, 0x6f, 0xdb),
            accent_soft: Color32::from_rgb(0xdf, 0xea, 0xfd),
            text: Color32::from_rgb(0x1c, 0x24, 0x30),
            muted: Color32::from_rgb(0x5d, 0x6a, 0x7a),
            warn: Color32::from_rgb(0x9a, 0x62, 0x00),
            error: Color32::from_rgb(0xc0, 0x39, 0x2b),
            ok: Color32::from_rgb(0x2f, 0x8f, 0x5b),
            radius: 8,
            radius_small: 5,
        }
    }

    /// Tokens for the palette that matches `visuals`.
    #[must_use]
    pub(crate) const fn of(visuals: &egui::Visuals) -> Self {
        if visuals.dark_mode {
            Self::dark()
        } else {
            Self::light()
        }
    }

    /// Treemap palette of this family (T12.8).
    ///
    /// The map keeps its scheme and layout; only these colours follow the
    /// theme, so the light theme no longer gets the dark palette.
    #[must_use]
    pub(crate) const fn map_palette(self) -> MapPalette {
        if self.dark {
            MapPalette::dark()
        } else {
            MapPalette::light()
        }
    }

    fn apply(self, style: &mut egui::Style) {
        let mut visuals = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        visuals.dark_mode = self.dark;
        visuals.override_text_color = Some(self.text);
        visuals.panel_fill = self.panel;
        visuals.window_fill = self.panel;
        visuals.extreme_bg_color = self.bg;
        visuals.faint_bg_color = self.raised;
        visuals.code_bg_color = self.raised;
        visuals.window_stroke = Stroke::new(1.0, self.border);
        visuals.window_corner_radius = CornerRadius::same(self.radius);
        visuals.menu_corner_radius = CornerRadius::same(self.radius);
        visuals.selection.bg_fill = self.accent;
        visuals.selection.stroke = Stroke::new(1.0, self.text);
        visuals.hyperlink_color = self.accent;
        visuals.warn_fg_color = self.warn;
        visuals.error_fg_color = self.error;
        visuals.widgets.noninteractive = widget(
            self.raised,
            self.raised,
            self.border,
            self.muted,
            self.radius_small,
        );
        visuals.widgets.inactive = widget(
            self.raised,
            self.raised,
            self.border,
            self.text,
            self.radius_small,
        );
        visuals.widgets.hovered = widget(
            self.accent_soft,
            self.accent_soft,
            self.accent,
            self.text,
            self.radius_small,
        );
        visuals.widgets.active = widget(
            self.accent,
            self.accent,
            self.accent,
            Color32::WHITE,
            self.radius_small,
        );
        visuals.widgets.open = visuals.widgets.hovered;
        style.visuals = visuals;

        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
        style.spacing.menu_margin = Margin::same(8);
        style.spacing.window_margin = window_inset();
        style.spacing.indent = 14.0;
        style.spacing.interact_size = egui::vec2(44.0, 26.0);
        style.spacing.combo_width = 120.0;

        style.text_styles = BTreeMap::from([
            (
                TextStyle::Heading,
                FontId::new(17.0, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(13.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Small,
                FontId::new(11.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(12.5, FontFamily::Monospace),
            ),
        ]);
    }
}

fn widget(
    weak_bg_fill: Color32,
    bg_fill: Color32,
    bg_stroke: Color32,
    fg_stroke: Color32,
    radius: u8,
) -> egui::style::WidgetVisuals {
    egui::style::WidgetVisuals {
        bg_fill,
        weak_bg_fill,
        bg_stroke: Stroke::new(1.0, bg_stroke),
        fg_stroke: Stroke::new(1.0, fg_stroke),
        corner_radius: CornerRadius::same(radius),
        expansion: 0.0,
    }
}

/// Installs the tokens into both egui theme styles.
///
/// Both are written because `Theme::System` can switch at any time without
/// another call from the shell.
pub(crate) fn install(ctx: &egui::Context) {
    ctx.style_mut_of(egui::Theme::Dark, |style| Tokens::dark().apply(style));
    ctx.style_mut_of(egui::Theme::Light, |style| Tokens::light().apply(style));
}

/// Frame of the app bar, navigation bar and filter bar.
pub(crate) fn bar_frame(tokens: Tokens, vertical: i8) -> Frame {
    Frame::new()
        .fill(tokens.panel)
        .inner_margin(Margin::symmetric(12, vertical))
        .stroke(Stroke::new(1.0, tokens.border))
}

/// Frame of a pane (tree, treemap, details).
pub(crate) fn pane_frame(tokens: Tokens) -> Frame {
    Frame::new()
        .fill(tokens.panel)
        .inner_margin(pane_inset())
        .stroke(Stroke::new(1.0, tokens.border))
}

/// Inner margin of a pane frame, in points (M11 review #13).
pub(crate) const fn pane_inset() -> Margin {
    Margin::symmetric(10, 8)
}

/// Inner margin of a resizable window, in points (M11 review #12).
pub(crate) const fn window_inset() -> Margin {
    Margin::same(12)
}

/// Frame of the bottom status bar.
pub(crate) fn status_frame(tokens: Tokens) -> Frame {
    Frame::new()
        .fill(tokens.bg)
        .inner_margin(Margin::symmetric(12, 5))
        .stroke(Stroke::new(1.0, tokens.border))
}

/// Frame of the explicit pre-scan banner.
pub(crate) fn notice_frame(tokens: Tokens) -> Frame {
    Frame::new()
        .fill(tokens.accent_soft)
        .inner_margin(Margin::symmetric(12, 8))
        .stroke(Stroke::new(1.0, tokens.accent))
        .corner_radius(CornerRadius::same(tokens.radius_small))
}

/// Caption above a group of controls.
///
/// The caption allocates the full interaction height even though its text is
/// smaller, so a wrapped toolbar row that starts with a caption keeps the same
/// spacing as a row of buttons (T12.5, review #14).
pub(crate) fn caption(ui: &mut egui::Ui, text: &str) {
    let tokens = Tokens::of(ui.visuals());
    glyph(ui, text, 11.0, tokens.muted);
}

/// A small text token that still allocates the full interaction height.
///
/// A plain [`egui::Ui::label`] inside a wrapping toolbar makes the row as short
/// as the text, so the vertical gap to the next row collapses. Every glyph of
/// the filter row goes through this helper for the same row height (T12.5,
/// review #14).
pub(crate) fn glyph(ui: &mut egui::Ui, text: &str, size: f32, color: Color32) {
    let font = FontId::proportional(size);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let size = egui::vec2(
        galley.size().x + 2.0,
        ui.spacing().interact_size.y.max(galley.size().y),
    );
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().galley(
        rect.left_center() - egui::vec2(0.0, galley.size().y * 0.5),
        galley,
        color,
    );
}

/// A fixed-height vertical rule between toolbar groups.
///
/// Unlike [`egui::Ui::separator`] inside a wrapping horizontal layout, this
/// rule never asks for the toolbar's whole height, so it cannot collapse the
/// gap between wrapped rows (T12.5, review #14).
pub(crate) fn divider(ui: &mut egui::Ui) {
    let tokens = Tokens::of(ui.visuals());
    let size = egui::vec2(7.0, ui.spacing().interact_size.y);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().vline(
        rect.center().x,
        rect.shrink2(egui::vec2(0.0, 5.0)).y_range(),
        Stroke::new(1.0, tokens.border),
    );
}

/// A small painted status dot.
///
/// The bundled faces have no `●` (U+25CF), so the dot is painted instead of
/// written as text (UX-001, M11 review #8).
pub(crate) fn dot(ui: &mut egui::Ui, color: Color32) {
    let side = ui.spacing().interact_size.y.max(8.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
}

/// A small coloured status dot followed by `text`.
pub(crate) fn status(ui: &mut egui::Ui, color: Color32, text: &str) {
    let tokens = Tokens::of(ui.visuals());
    dot(ui, color);
    ui.label(RichText::new(text).color(tokens.text));
}

/// A filled accent button for the primary action of a bar.
pub(crate) fn primary_button(ui: &mut egui::Ui, enabled: bool, label: &str) -> Response {
    let tokens = Tokens::of(ui.visuals());
    let (fill, stroke, foreground) = if enabled {
        (tokens.accent, tokens.accent, Color32::WHITE)
    } else {
        (tokens.raised, tokens.border, tokens.muted)
    };
    let button = egui::Button::new(RichText::new(label).strong().color(foreground))
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(tokens.radius_small));
    ui.add_enabled(enabled, button)
}

/// A quiet chip used for panel toggles and filter groups.
///
/// Returns the click response; the caller owns the state. The colours are
/// installed per interaction state instead of through [`egui::Button::fill`],
/// because a fixed fill overrides egui's hover and press feedback
/// (T12.4 review follow-up).
pub(crate) fn chip(ui: &mut egui::Ui, active: bool, label: &str) -> Response {
    let tokens = Tokens::of(ui.visuals());
    let original = ui.style().clone();
    let mut style = original.as_ref().clone();
    {
        let widgets = &mut style.visuals.widgets;
        if active {
            widgets.inactive.weak_bg_fill = tokens.accent_soft;
            widgets.inactive.bg_stroke = Stroke::new(1.0, tokens.accent);
            widgets.inactive.fg_stroke = Stroke::new(1.0, tokens.text);
            widgets.hovered.weak_bg_fill = tokens.accent;
            widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        } else {
            widgets.inactive.weak_bg_fill = tokens.raised;
            widgets.inactive.bg_stroke = Stroke::new(1.0, tokens.border);
            widgets.inactive.fg_stroke = Stroke::new(1.0, tokens.muted);
            widgets.hovered.weak_bg_fill = tokens.accent_soft;
            widgets.hovered.fg_stroke = Stroke::new(1.0, tokens.text);
        }
        // Hovering and pressing always show the accent, so a chip responds even
        // when it is already active.
        widgets.hovered.bg_stroke = Stroke::new(1.0, tokens.accent);
        widgets.active.weak_bg_fill = tokens.accent;
        widgets.active.bg_stroke = Stroke::new(1.0, tokens.accent);
        widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    }
    let button = egui::Button::new(label)
        .corner_radius(CornerRadius::same(tokens.radius_small))
        .min_size(egui::vec2(0.0, ui.spacing().interact_size.y.max(22.0)));
    ui.scope(|ui| {
        ui.set_style(style);
        ui.add(button)
    })
    .inner
}

/// Paints the pane-focus marker as a left accent strip.
///
/// The strip lives in the pane frame's margin, to the left of the content
/// rect, so it never covers a glyph or a table cell (T12.5, review #5). It
/// starts below `top_inset` so it never touches the pane title or the column
/// header either (T10.1, TREE-001).
pub(crate) fn focus_strip(ui: &egui::Ui, rect: egui::Rect, top_inset: f32) {
    let tokens = Tokens::of(ui.visuals());
    let top = rect.top() + top_inset;
    let bottom = rect.bottom();
    if bottom <= top {
        return;
    }
    let right = rect.left() - 3.0;
    let left = right - 3.0;
    let strip = egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom));
    ui.painter()
        .rect_filled(strip, CornerRadius::same(1), tokens.accent);
}
