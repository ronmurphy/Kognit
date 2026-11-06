//! Font setup.
//!
//! egui ships a small set of fonts that lack many common symbols (arrows,
//! check marks, folder icons), which show up as boxes. Kognit embeds two
//! fonts in the binary with `include_bytes!` so rendering never depends on
//! what is installed on the machine:
//!
//! - **JetBrains Mono Nerd Font** is the code font (primary monospace) and a
//!   fallback for proportional text, which makes its thousands of developer
//!   icons usable anywhere in the UI.
//! - **Noto Sans Symbols 2** is a fallback for both families, covering the
//!   plain Unicode symbol blocks.
//!
//! Anything in `~/.config/kognit/fonts/` is added as an extra fallback, so
//! you can drop in a font without rebuilding. Licences are in `assets/fonts/`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily};

// `include_bytes!` reads the file at compile time and bakes it into the
// executable. The path is relative to this source file.
const JETBRAINS_MONO_NERD: &[u8] =
    include_bytes!("../../../assets/fonts/JetBrainsMonoNerdFont-Regular.ttf");
const NOTO_SYMBOLS: &[u8] = include_bytes!("../../../assets/fonts/NotoSansSymbols2-Regular.ttf");
/// The bold weight, for the "strong" face in quiet code highlighting.
const JETBRAINS_MONO_BOLD: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Bold.ttf");

/// What got loaded, for the Settings window.
#[derive(Debug, Default, Clone)]
pub struct FontReport {
    pub extra_fonts: Vec<PathBuf>,
}

pub fn install_fonts(ctx: &egui::Context) -> FontReport {
    let mut fonts = FontDefinitions::default();
    let mut report = FontReport::default();

    // Code font: first choice for monospace, fallback for proportional.
    fonts.font_data.insert(
        "jetbrains-mono-nerd".to_owned(),
        Arc::new(FontData::from_static(JETBRAINS_MONO_NERD)),
    );
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "jetbrains-mono-nerd".to_owned());
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .push("jetbrains-mono-nerd".to_owned());

    // Symbols: fallback for both families.
    fonts.font_data.insert(
        "noto-symbols".to_owned(),
        Arc::new(FontData::from_static(NOTO_SYMBOLS)),
    );
    push_fallback(&mut fonts, "noto-symbols");

    // Bold monospace, its own family: egui has no weight axis, so "bold" is
    // a different font. Regular and symbols follow as fallbacks for glyphs
    // the bold file lacks (Nerd Font icons).
    fonts.font_data.insert(
        "jetbrains-mono-bold".to_owned(),
        Arc::new(FontData::from_static(JETBRAINS_MONO_BOLD)),
    );
    fonts.families.insert(
        FontFamily::Name(crate::code_theme::BOLD_FAMILY.into()),
        vec![
            "jetbrains-mono-bold".to_owned(),
            "jetbrains-mono-nerd".to_owned(),
            "noto-symbols".to_owned(),
        ],
    );

    // User fonts, if any.
    if let Some(dir) = user_font_dir() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| is_font_file(p))
                .collect();
            paths.sort();
            for (i, path) in paths.into_iter().enumerate() {
                match std::fs::read(&path) {
                    Ok(bytes) => {
                        let key = format!("user-{i}");
                        fonts
                            .font_data
                            .insert(key.clone(), Arc::new(FontData::from_owned(bytes)));
                        push_fallback(&mut fonts, &key);
                        report.extra_fonts.push(path);
                    }
                    Err(e) => tracing::warn!("could not read font {}: {e}", path.display()),
                }
            }
        }
    }

    ctx.set_fonts(fonts);
    report
}

fn push_fallback(fonts: &mut FontDefinitions, key: &str) {
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push(key.to_owned());
    }
}

fn is_font_file(p: &Path) -> bool {
    matches!(
        p.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("ttf") | Some("otf")
    )
}

pub fn user_font_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("kognit").join("fonts"))
}
