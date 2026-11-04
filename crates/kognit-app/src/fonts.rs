//! Font setup.
//!
//! egui ships a small set of fonts that lack many common symbols (arrows,
//! check marks, folder icons), which show up as boxes. We fix that in two
//! layers:
//!
//! 1. **Noto Sans Symbols 2** is embedded in the binary with `include_bytes!`
//!    and added as a *fallback* to both font families. It is always there.
//! 2. **JetBrains Mono** (ideally the Nerd Font build, which adds thousands of
//!    developer icons) is loaded from disk if we can find it, and becomes the
//!    primary monospace font. It is too large to commit, and most Linux
//!    desktops already have it installed.
//!
//! Anything in `~/.config/kognit/fonts/` is added as an extra fallback, so
//! you can drop in any font you like without rebuilding.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily};

/// Embedded at compile time. ~1.2 MB, SIL Open Font License.
const NOTO_SYMBOLS: &[u8] = include_bytes!("../../../assets/fonts/NotoSansSymbols2-Regular.ttf");

/// File names we recognise as "the code font", best first.
const CODE_FONT_CANDIDATES: &[&str] = &[
    "JetBrainsMonoNerdFontMono-Regular.ttf",
    "JetBrainsMonoNLNerdFontMono-Regular.ttf",
    "JetBrainsMonoNerdFont-Regular.ttf",
    "JetBrainsMono-Regular.ttf",
    "FiraCodeNerdFontMono-Regular.ttf",
    "FiraCodeNerdFont-Regular.ttf",
];

/// What got loaded, for the Settings window.
#[derive(Debug, Default, Clone)]
pub struct FontReport {
    pub code_font: Option<PathBuf>,
    pub extra_fonts: Vec<PathBuf>,
}

pub fn install_fonts(ctx: &egui::Context) -> FontReport {
    let mut fonts = FontDefinitions::default();
    let mut report = FontReport::default();

    // --- 1. Symbols fallback (always available) ---------------------------
    fonts.font_data.insert(
        "noto-symbols".to_owned(),
        Arc::new(FontData::from_static(NOTO_SYMBOLS)),
    );
    push_fallback(&mut fonts, "noto-symbols");

    // --- 2. Code font from disk ------------------------------------------
    if let Some(path) = find_code_font() {
        match std::fs::read(&path) {
            Ok(bytes) => {
                fonts
                    .font_data
                    .insert("code".to_owned(), Arc::new(FontData::from_owned(bytes)));
                // Primary monospace font: put it first in the list.
                fonts
                    .families
                    .entry(FontFamily::Monospace)
                    .or_default()
                    .insert(0, "code".to_owned());
                // Also a fallback for proportional text, so Nerd Font icons
                // work in labels and the file tree.
                fonts
                    .families
                    .entry(FontFamily::Proportional)
                    .or_default()
                    .push("code".to_owned());
                report.code_font = Some(path);
            }
            Err(e) => tracing::warn!("could not read font {}: {e}", path.display()),
        }
    } else {
        tracing::info!("no JetBrains Mono / Fira Code font found; using egui's default monospace");
    }

    // --- 3. User fonts ---------------------------------------------------
    if let Some(dir) = user_font_dir() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| is_font_file(p))
                .collect();
            paths.sort();
            for (i, path) in paths.into_iter().enumerate() {
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
                };
                let key = format!("user-{i}");
                fonts
                    .font_data
                    .insert(key.clone(), Arc::new(FontData::from_owned(bytes)));
                push_fallback(&mut fonts, &key);
                report.extra_fonts.push(path);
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

fn user_font_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("kognit").join("fonts"))
}

/// Directories to search for the code font, in priority order.
fn font_dirs() -> Vec<PathBuf> {
    let mut dirs_out = Vec::new();

    // The repo's assets folder, when running via `cargo run` from a checkout.
    // `CARGO_MANIFEST_DIR` is baked in at compile time and points at
    // crates/kognit-app, so go up two levels.
    dirs_out.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("assets")
            .join("fonts"),
    );
    // Next to the executable (for a packaged build).
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs_out.push(dir.join("assets").join("fonts"));
            dirs_out.push(dir.join("..").join("share").join("kognit").join("fonts"));
        }
    }
    if let Some(d) = user_font_dir() {
        dirs_out.push(d);
    }
    // System font locations (Linux). Searched recursively, a few levels deep.
    if let Some(home) = dirs::home_dir() {
        dirs_out.push(home.join(".local").join("share").join("fonts"));
        dirs_out.push(home.join(".fonts"));
    }
    dirs_out.push(PathBuf::from("/usr/share/fonts"));
    dirs_out.push(PathBuf::from("/usr/local/share/fonts"));
    dirs_out
}

fn find_code_font() -> Option<PathBuf> {
    // Try each candidate name across all dirs, so the best font wins even if
    // it lives in a lower-priority directory.
    for name in CODE_FONT_CANDIDATES {
        for dir in font_dirs() {
            if let Some(found) = find_file(&dir, name, 4) {
                return Some(found);
            }
        }
    }
    None
}

/// Look for `name` under `dir`, at most `depth` levels down.
fn find_file(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, name, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}
