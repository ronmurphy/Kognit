//! Usage drawn as bars: the agent's context window and plan limits, each
//! a name, a percentage at the right, a bar, and a small line under it
//! (how many tokens, when it resets).
//!
//! Two sizes. [`card`] is the full one, in the Usage pane and in the
//! status bar's tooltip. [`compact`] is one meter in a line, "5h ▬▬▬ 38%",
//! for the status bar. Both draw [`Meter`]s, which `usage::meters` builds
//! from whatever the agent reported, so they know nothing of Claude Code.

use egui::{Color32, Rect, RichText, Sense, Vec2};

use crate::theme::Palette;
use crate::usage::{Level, Meter};

/// The bar's colour: the accent while fine, amber when close, red when
/// used up.
fn fill(p: &Palette, level: Level) -> Color32 {
    match level {
        Level::Fine => p.accent,
        Level::Close => p.warn,
        Level::Out => p.err,
    }
}

/// Paint a bar in `rect`: the track, and over it the used part.
fn paint_bar(ui: &egui::Ui, p: &Palette, rect: Rect, meter: &Meter) {
    let radius = rect.height() / 2.0; // fully rounded ends
    ui.painter().rect_filled(rect, radius, p.hover);
    if let Some(pct) = meter.percent {
        let frac = (pct / 100.0).clamp(0.0, 1.0) as f32;
        if frac > 0.0 {
            // At least as wide as it is tall, so a sliver still shows round.
            let width = (rect.width() * frac).max(rect.height());
            let used = Rect::from_min_size(rect.min, Vec2::new(width, rect.height()));
            ui.painter().rect_filled(used, radius, fill(p, meter.level));
        }
    }
}

/// The full card, at least `width` points wide (wider when the agent's
/// name needs it): an optional "Agent" line, then each meter, then the
/// session's cost when known.
pub fn card(
    ui: &mut egui::Ui,
    p: &Palette,
    agent: Option<&str>,
    meters: &[Meter],
    cost: Option<f64>,
    width: f32,
) {
    // A long name ("@agentclientprotocol/claude-agent-acp") would run into
    // "Running": measure the line and widen the card to fit it.
    let width = match agent {
        Some(name) => {
            let font = egui::TextStyle::Body.resolve(ui.style());
            let line = format!("Running    {name}"); // the spaces are the gap
            let galley = ui.painter().layout_no_wrap(line, font, p.text);
            width.max(galley.size().x)
        }
        None => width,
    };
    ui.set_width(width);
    let heading = |ui: &mut egui::Ui, text: &str| {
        ui.label(RichText::new(text).small().strong().color(p.muted));
        ui.add_space(2.0);
    };
    if let Some(name) = agent {
        heading(ui, "AGENT");
        two_ends(ui, p, "Running", name, p.text);
        ui.add_space(8.0);
    }
    heading(ui, "USAGE");
    if meters.is_empty() {
        ui.label(
            RichText::new("No report yet: the agent sends one as it replies.")
                .small()
                .color(p.muted),
        );
    }
    for meter in meters {
        let value_colour = match meter.level {
            Level::Fine => p.text,
            level => fill(p, level),
        };
        two_ends(ui, p, &meter.title, &meter.value, value_colour);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 6.0), Sense::hover());
        paint_bar(ui, p, rect, meter);
        if !meter.note.is_empty() {
            ui.label(RichText::new(&meter.note).small().color(p.muted));
        }
        ui.add_space(6.0);
    }
    if let Some(cost) = cost {
        ui.label(
            RichText::new(format!(
                "This session: ${cost:.2} at API prices (a subscription is not \
                 charged this; it counts toward the plan's limits)."
            ))
            .small()
            .color(p.muted),
        );
    }
}

/// A line with `left` at the left edge and `right` at the right edge.
fn two_ends(ui: &mut egui::Ui, p: &Palette, left: &str, right: &str, right_colour: Color32) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let painter = ui.painter();
    let l = painter.layout_no_wrap(left.to_owned(), font.clone(), p.text);
    let r = painter.layout_no_wrap(right.to_owned(), font, right_colour);
    let height = l.size().y.max(r.size().y);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let r_pos = egui::pos2(rect.right() - r.size().x, rect.top());
    ui.painter().galley(rect.min, l, p.text);
    ui.painter().galley(r_pos, r, right_colour);
}

/// One meter in a line, for the status bar: its short name, a small bar,
/// and its value. Drawn as one widget (sized first, then painted), so it
/// lays out the same in the status bar's right-to-left row.
pub fn compact(ui: &mut egui::Ui, p: &Palette, meter: &Meter) -> egui::Response {
    const BAR: Vec2 = Vec2::new(40.0, 5.0);
    const GAP: f32 = 5.0;
    let font = egui::TextStyle::Body.resolve(ui.style());
    let value_colour = match meter.level {
        Level::Fine => p.muted,
        level => fill(p, level),
    };
    let name = ui
        .painter()
        .layout_no_wrap(meter.short.clone(), font.clone(), p.muted);
    let value = ui
        .painter()
        .layout_no_wrap(meter.value.clone(), font, value_colour);
    let height = name.size().y.max(value.size().y);
    let width = name.size().x + GAP + BAR.x + GAP + value.size().x;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let mut x = rect.left();
    ui.painter()
        .galley(egui::pos2(x, rect.top()), name.clone(), p.muted);
    x += name.size().x + GAP;
    let bar = Rect::from_min_size(egui::pos2(x, rect.center().y - BAR.y / 2.0), BAR);
    paint_bar(ui, p, bar, meter);
    x += BAR.x + GAP;
    ui.painter()
        .galley(egui::pos2(x, rect.top()), value, value_colour);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}
