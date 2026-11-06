//! Colours and spacing for the whole app, in one place.
//!
//! egui's defaults are made for demos: bright separators, grey boxes around
//! everything, tight padding. A modern editor is built from a few *layers*
//! of nearly-the-same colour instead of lines. Every panel and widget reads
//! its colours from the `Palette` here; nothing else in the app should name
//! a `Color32` except for semantic colours (diff green/red) which also come
//! from here.
//!
//! The user's choice (System / Dark / Light) stays in egui's
//! `ThemePreference`; `apply` is called every frame and re-applies the
//! matching palette only when the resolved theme changes.

use egui::{Color32, CornerRadius, Margin, Stroke, Vec2};

/// The layered colour set for one theme. Dark values are the ones in the
/// design mock-up; light mirrors them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    /// Editor and terminal background: the deepest layer.
    pub base: Color32,
    /// Side panels (files, chat, bottom panel).
    pub surface: Color32,
    /// Title bar, tab bar, cards, inputs: sits "above" the surface.
    pub raised: Color32,
    /// Widget fill when hovered / pressed.
    pub hover: Color32,
    pub active: Color32,
    /// The 1px line between panes.
    pub border: Color32,
    /// Focus, selection, the active tab's underline, links.
    pub accent: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub err: Color32,
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            base: Color32::from_rgb(0x16, 0x16, 0x16),
            surface: Color32::from_rgb(0x1e, 0x1e, 0x1e),
            raised: Color32::from_rgb(0x25, 0x25, 0x25),
            hover: Color32::from_rgb(0x2c, 0x2c, 0x2c),
            active: Color32::from_rgb(0x33, 0x33, 0x33),
            border: Color32::from_rgb(0x2a, 0x2a, 0x2a),
            accent: Color32::from_rgb(0x4f, 0xc1, 0xe9),
            text: Color32::from_rgb(0xe6, 0xe6, 0xe6),
            muted: Color32::from_rgb(0x9a, 0x9a, 0x9a),
            ok: Color32::from_rgb(0x6c, 0xc0, 0x70),
            warn: Color32::from_rgb(0xe0, 0xb3, 0x4a),
            err: Color32::from_rgb(0xe0, 0x6c, 0x6c),
        }
    }

    pub fn light() -> Self {
        Self {
            base: Color32::from_rgb(0xff, 0xff, 0xff),
            surface: Color32::from_rgb(0xf5, 0xf5, 0xf5),
            raised: Color32::from_rgb(0xec, 0xec, 0xec),
            hover: Color32::from_rgb(0xe2, 0xe2, 0xe2),
            active: Color32::from_rgb(0xd8, 0xd8, 0xd8),
            border: Color32::from_rgb(0xdc, 0xdc, 0xdc),
            accent: Color32::from_rgb(0x1a, 0x73, 0xe8),
            text: Color32::from_rgb(0x1f, 0x1f, 0x1f),
            muted: Color32::from_rgb(0x6b, 0x6b, 0x6b),
            ok: Color32::from_rgb(0x2e, 0x8b, 0x3a),
            warn: Color32::from_rgb(0xb0, 0x7a, 0x00),
            err: Color32::from_rgb(0xc0, 0x39, 0x39),
        }
    }

    pub fn for_theme(theme: egui::Theme) -> Self {
        match theme {
            egui::Theme::Dark => Self::dark(),
            egui::Theme::Light => Self::light(),
        }
    }

    /// `accent` at partial opacity, for selection backgrounds.
    pub fn accent_soft(&self) -> Color32 {
        self.accent.gamma_multiply(0.35)
    }

    /// Soft tints for diff lines: `(added, removed)` backgrounds.
    pub fn diff_tints(&self) -> (Color32, Color32) {
        (self.ok.gamma_multiply(0.2), self.err.gamma_multiply(0.2))
    }
}

/// The palette for the theme egui is currently showing.
pub fn palette(ctx: &egui::Context) -> Palette {
    Palette::for_theme(ctx.theme())
}

/// Install the palette and spacing for the current theme, if they are not
/// installed yet. Cheap to call every frame: it compares one enum.
pub fn apply(ctx: &egui::Context) {
    let theme = ctx.theme();
    let key = egui::Id::unique("kognit_theme_applied");
    let applied: Option<egui::Theme> = ctx.data(|d| d.get_temp(key));
    if applied == Some(theme) {
        return;
    }
    let p = Palette::for_theme(theme);
    let mut style = (*ctx.style_of(theme)).clone();
    style_spacing(&mut style);
    style.visuals = visuals(theme, &p);
    ctx.set_style_of(theme, style);
    ctx.data_mut(|d| d.insert_temp(key, theme));
}

fn style_spacing(style: &mut egui::Style) {
    let s = &mut style.spacing;
    s.item_spacing = Vec2::new(10.0, 6.0);
    s.button_padding = Vec2::new(10.0, 5.0);
    s.window_margin = Margin::same(10);
    s.menu_margin = Margin::same(8);
    s.interact_size = Vec2::new(40.0, 24.0);
    s.indent = 16.0;
    s.text_edit_width = 320.0;
    s.menu_spacing = 4.0;
}

fn visuals(theme: egui::Theme, p: &Palette) -> egui::Visuals {
    let mut v = match theme {
        egui::Theme::Dark => egui::Visuals::dark(),
        egui::Theme::Light => egui::Visuals::light(),
    };
    let radius = CornerRadius::same(4);

    v.panel_fill = p.surface;
    v.window_fill = p.raised;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(6);
    v.menu_corner_radius = CornerRadius::same(6);
    v.window_shadow = egui::Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(if theme == egui::Theme::Dark { 120 } else { 40 }),
    };
    v.popup_shadow = v.window_shadow;
    // TextEdit and other "deep" widgets sit on the base layer.
    v.extreme_bg_color = p.base;
    v.faint_bg_color = p.hover;
    v.code_bg_color = p.raised;
    v.selection.bg_fill = p.accent_soft();
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.hyperlink_color = p.accent;
    v.weak_text_color = Some(p.muted);
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.err;
    v.striped = false;

    // Widgets: a quiet raised fill, no outline, accent only when focused.
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.surface;
    w.noninteractive.weak_bg_fill = p.surface;
    // `ui.separator()` draws with this stroke: a 1px border line.
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    w.noninteractive.corner_radius = radius;
    w.inactive.bg_fill = p.raised;
    w.inactive.weak_bg_fill = p.raised;
    w.inactive.bg_stroke = Stroke::NONE;
    w.inactive.fg_stroke = Stroke::new(1.0, p.text);
    w.inactive.corner_radius = radius;
    w.hovered.bg_fill = p.hover;
    w.hovered.weak_bg_fill = p.hover;
    w.hovered.bg_stroke = Stroke::new(1.0, p.border);
    w.hovered.fg_stroke = Stroke::new(1.0, p.text);
    w.hovered.corner_radius = radius;
    w.hovered.expansion = 0.0;
    w.active.bg_fill = p.active;
    w.active.weak_bg_fill = p.active;
    w.active.bg_stroke = Stroke::new(1.0, p.accent);
    w.active.fg_stroke = Stroke::new(1.0, p.text);
    w.active.corner_radius = radius;
    w.active.expansion = 0.0;
    w.open.bg_fill = p.active;
    w.open.weak_bg_fill = p.active;
    w.open.bg_stroke = Stroke::new(1.0, p.border);
    w.open.fg_stroke = Stroke::new(1.0, p.text);
    w.open.corner_radius = radius;
    v
}

/// A panel frame: edge to edge (no rounding), a flat fill, modest padding.
pub fn panel_frame(fill: Color32) -> egui::Frame {
    egui::Frame::NONE.fill(fill).inner_margin(Margin::same(8))
}

/// The frame for the editor and terminal area: the deepest layer, with a
/// little more room on the left so text does not touch the pane edge.
pub fn base_frame(p: &Palette) -> egui::Frame {
    egui::Frame::NONE.fill(p.base).inner_margin(Margin {
        left: 12,
        right: 8,
        top: 8,
        bottom: 8,
    })
}

/// A small muted heading for a pane ("FILES", "CHAT"), like modern editors
/// label their side bars.
pub fn pane_title(ui: &mut egui::Ui, p: &Palette, text: &str) {
    ui.add_space(2.0);
    ui.label(
        egui::RichText::new(text.to_uppercase())
            .small()
            .strong()
            .color(p.muted),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palettes_are_layered_and_readable() {
        let d = Palette::dark();
        // Each layer is lighter than the one below it in the dark theme.
        assert!(d.base.r() < d.surface.r() && d.surface.r() < d.raised.r());
        assert!(d.raised.r() < d.hover.r() && d.hover.r() < d.active.r());
        let l = Palette::light();
        assert!(l.base.r() > l.surface.r() && l.surface.r() > l.raised.r());
        assert_ne!(
            Palette::for_theme(egui::Theme::Dark),
            Palette::for_theme(egui::Theme::Light)
        );
    }
}
