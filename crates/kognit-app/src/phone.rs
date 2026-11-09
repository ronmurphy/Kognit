//! Remote Control's link as a QR code, for the phone's camera.
//!
//! The `qrcode` crate works out which squares of the code are dark; this
//! draws them with egui's painter, one filled rectangle per square, so no
//! image has to be made and uploaded as a texture.

/// Light squares round the code: scanners need this quiet margin.
const QUIET: usize = 4;

/// Draw `text` as a QR code with squares `module` points wide. Text too
/// long for a QR code gets a note instead.
pub fn qr_code(ui: &mut egui::Ui, text: &str, module: f32) {
    let Ok(code) = qrcode::QrCode::new(text.as_bytes()) else {
        ui.weak("(This link is too long for a QR code.)");
        return;
    };
    // The code is `width` squares across and down; `to_colors` lists them
    // row by row, top left first.
    let width = code.width();
    let colors = code.to_colors();
    let side = (width + 2 * QUIET) as f32 * module;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    // Dark on white, whatever the theme: that is what cameras look for.
    painter.rect_filled(rect, 0.0, egui::Color32::WHITE);
    for (i, color) in colors.iter().enumerate() {
        if *color == qrcode::Color::Dark {
            let (x, y) = (i % width + QUIET, i / width + QUIET);
            let min = rect.min + egui::vec2(x as f32 * module, y as f32 * module);
            let square = egui::Rect::from_min_size(min, egui::vec2(module, module));
            painter.rect_filled(square, 0.0, egui::Color32::BLACK);
        }
    }
}
