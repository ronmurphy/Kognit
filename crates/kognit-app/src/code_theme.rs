//! Code colours that follow the theme.
//!
//! Two ways to colour code, both built from the current `Palette` so every
//! theme (built-in, shipped, or a user's `theme.toml`) colours code in its
//! own colours:
//!
//! - **Quiet** (default): Rougier's attention "faces". Keywords and names
//!   being defined are *strong* (same colour, bold); comments are *faded*;
//!   strings are *salient* (the accent); numbers and constants *pop out*
//!   (the warn hue); errors are *critical*. Code reads like a page and
//!   colour is left for what the AI is doing.
//! - **Full**: the usual rainbow, but from the palette's `syntax` colours
//!   (keyword, string, number, type, function, comment).
//!
//! Both are expressed as a syntect `Theme`, so the same mapping drives the
//! editor (through `highlight`, our own layouter) and the Markdown code
//! blocks in the chat and the preview (through a generated `.tmTheme` that
//! `egui_commonmark` loads).

use std::hash::{Hash, Hasher};
use std::str::FromStr;
use std::sync::OnceLock;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontFamily, FontId};
use syntect::highlighting::{
    Color, FontStyle, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings,
};
use syntect::parsing::SyntaxSet;

use crate::theme::Palette;

/// Which flavour of code colouring.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CodeColors {
    #[default]
    Quiet,
    Full,
}

impl CodeColors {
    pub fn from_setting(s: &str) -> Self {
        if s == "full" {
            Self::Full
        } else {
            Self::Quiet
        }
    }

    pub fn to_setting(self) -> &'static str {
        match self {
            Self::Quiet => "quiet",
            Self::Full => "full",
        }
    }
}

/// Names the generated Markdown themes are registered under.
pub const DARK_TM: &str = "kognit-dark";
pub const LIGHT_TM: &str = "kognit-light";

/// The font family for the *strong* face (registered in `fonts.rs`).
pub const BOLD_FAMILY: &str = "mono-bold";

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

/// One rule: which scopes, what colour, bold, italic.
struct Rule {
    scopes: &'static str,
    color: Option<Color32>,
    bold: bool,
    italic: bool,
}

/// The mapping for a palette and a flavour. Order matters: later rules win
/// for the same scope, as in any syntect theme.
fn rules(p: &Palette, mode: CodeColors) -> Vec<Rule> {
    let r = |scopes, color: Option<Color32>, bold, italic| Rule {
        scopes,
        color,
        bold,
        italic,
    };
    let s = &p.syntax;
    match mode {
        CodeColors::Quiet => {
            vec![
            r("comment, punctuation.definition.comment", Some(p.muted), false, true),
            r("keyword, storage", Some(p.text), true, false),
            r("keyword.operator, punctuation", Some(p.text), false, false),
            r("string", Some(p.accent), false, false),
            r("punctuation.definition.string", Some(p.accent), false, false),
            r(
                "constant.numeric, constant.language, constant.character, constant.other",
                Some(p.warn),
                false,
                false,
            ),
            r(
                "entity.name.function, entity.name.type, entity.name.struct, entity.name.enum, \
                 entity.name.class, entity.name.trait, entity.name.impl, entity.name.module",
                Some(p.text),
                true,
                false,
            ),
            r("support.type, support.class, support.function", Some(p.text), false, false),
            r("meta.attribute, meta.annotation, support.macro", Some(p.muted), false, false),
            r("variable.parameter", Some(p.text), false, false),
            r("invalid", Some(p.err), false, false),
            r("markup.heading, entity.name.section", Some(p.text), true, false),
            r("markup.bold", None, true, false),
            r("markup.italic", None, false, true),
            r("markup.raw, markup.inline.raw", Some(p.muted), false, false),
            r("markup.underline.link", Some(p.accent), false, false),
        ]
        }
        CodeColors::Full => vec![
            r(
                "comment, punctuation.definition.comment",
                Some(s.comment),
                false,
                true,
            ),
            r("keyword, storage", Some(s.keyword), false, false),
            r("keyword.operator, punctuation", Some(p.text), false, false),
            r(
                "string, punctuation.definition.string",
                Some(s.string),
                false,
                false,
            ),
            r(
                "constant.numeric, constant.language, constant.character, constant.other",
                Some(s.number),
                false,
                false,
            ),
            r(
                "entity.name.type, entity.name.struct, entity.name.enum, entity.name.class, \
                 entity.name.trait, support.type, support.class",
                Some(s.type_),
                false,
                false,
            ),
            r(
                "entity.name.function, support.function, support.macro",
                Some(s.function),
                false,
                false,
            ),
            r(
                "meta.attribute, meta.annotation",
                Some(p.muted),
                false,
                false,
            ),
            r("invalid", Some(p.err), false, false),
            r(
                "markup.heading, entity.name.section",
                Some(s.keyword),
                true,
                false,
            ),
            r("markup.bold", None, true, false),
            r("markup.italic", None, false, true),
            r(
                "markup.raw, markup.inline.raw",
                Some(s.string),
                false,
                false,
            ),
            r("markup.underline.link", Some(p.accent), false, false),
        ],
    }
}

fn to_syntect(c: Color32) -> Color {
    Color {
        r: c.r(),
        g: c.g(),
        b: c.b(),
        a: 255,
    }
}

fn font_style(bold: bool, italic: bool) -> FontStyle {
    let mut f = FontStyle::empty();
    if bold {
        f |= FontStyle::BOLD;
    }
    if italic {
        f |= FontStyle::ITALIC;
    }
    f
}

/// A syntect theme for the editor.
pub fn syntect_theme(p: &Palette, mode: CodeColors) -> Theme {
    let scopes = rules(p, mode)
        .into_iter()
        .map(|rule| ThemeItem {
            scope: ScopeSelectors::from_str(rule.scopes).expect("valid scope selector"),
            style: StyleModifier {
                foreground: rule.color.map(to_syntect),
                background: None,
                font_style: Some(font_style(rule.bold, rule.italic)),
            },
        })
        .collect();
    Theme {
        name: Some("kognit".into()),
        author: None,
        settings: ThemeSettings {
            foreground: Some(to_syntect(p.text)),
            background: Some(to_syntect(p.base)),
            ..Default::default()
        },
        scopes,
    }
}

/// The same theme as a TextMate `.tmTheme` (a plist), which is the only form
/// `egui_commonmark` can load. Generated, never shipped.
pub fn tm_theme_xml(p: &Palette, mode: CodeColors, name: &str) -> String {
    fn hex(c: Color32) -> String {
        format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b())
    }
    let mut items = String::new();
    for rule in rules(p, mode) {
        let mut settings = String::new();
        if let Some(c) = rule.color {
            settings.push_str(&format!("<key>foreground</key><string>{}</string>", hex(c)));
        }
        let style = match (rule.bold, rule.italic) {
            (true, true) => "bold italic",
            (true, false) => "bold",
            (false, true) => "italic",
            (false, false) => "",
        };
        if !style.is_empty() {
            settings.push_str(&format!("<key>fontStyle</key><string>{style}</string>"));
        }
        items.push_str(&format!(
            "<dict><key>scope</key><string>{}</string><key>settings</key><dict>{settings}</dict></dict>",
            rule.scopes
        ));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>name</key><string>{name}</string>
<key>settings</key><array>
<dict><key>settings</key><dict>
<key>background</key><string>{bg}</string>
<key>foreground</key><string>{fg}</string>
</dict></dict>
{items}
</array></dict></plist>"#,
        bg = hex(p.base),
        fg = hex(p.text),
    )
}

/// Register the generated dark and light themes with a Markdown cache if
/// `installed` does not match `key` yet (the theme generation plus the
/// flavour). Cheap to call every frame.
pub fn ensure_markdown_theme(
    cache: &mut egui_commonmark::CommonMarkCache,
    installed: &mut u64,
    key: u64,
    mode: CodeColors,
) {
    if *installed == key {
        return;
    }
    let dark = Palette::for_theme(egui::Theme::Dark);
    let light = Palette::for_theme(egui::Theme::Light);
    for (name, p) in [(DARK_TM, &dark), (LIGHT_TM, &light)] {
        let xml = tm_theme_xml(p, mode, name);
        if let Err(e) = cache.add_syntax_theme_from_bytes(name, xml.as_bytes()) {
            tracing::warn!("markdown code theme {name}: {e}");
        }
    }
    // Rendered blocks are cached per viewer; drop them so they recolour.
    cache.clear_viewers();
    *installed = key;
}

/// A cache key that changes whenever the colours would.
pub fn theme_key(mode: CodeColors) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    crate::theme::generation().hash(&mut h);
    mode.hash(&mut h);
    h.finish()
}

/// Lay out `text` as highlighted code in the given palette and flavour.
/// `size` is the monospace font size. Unknown languages come out plain.
pub fn highlight(text: &str, lang: &str, p: &Palette, mode: CodeColors, size: f32) -> LayoutJob {
    use syntect::easy::HighlightLines;
    use syntect::util::LinesWithEndings;

    let ps = syntaxes();
    let syntax = ps
        .find_syntax_by_token(lang)
        .unwrap_or_else(|| ps.find_syntax_plain_text());
    let theme = syntect_theme(p, mode);
    let mut lines = HighlightLines::new(syntax, &theme);
    let mut job = LayoutJob::default();
    let regular = FontId::new(size, FontFamily::Monospace);
    let bold = FontId::new(size, FontFamily::Name(BOLD_FAMILY.into()));
    for line in LinesWithEndings::from(text) {
        let Ok(ranges) = lines.highlight_line(line, ps) else {
            job.append(line, 0.0, plain_format(p, size));
            continue;
        };
        for (style, piece) in ranges {
            let is_bold = style.font_style.contains(FontStyle::BOLD);
            let format = TextFormat {
                font_id: if is_bold {
                    bold.clone()
                } else {
                    regular.clone()
                },
                color: Color32::from_rgb(
                    style.foreground.r,
                    style.foreground.g,
                    style.foreground.b,
                ),
                italics: style.font_style.contains(FontStyle::ITALIC),
                line_height: Some(size * 1.35),
                ..Default::default()
            };
            job.append(piece, 0.0, format);
        }
    }
    job
}

fn plain_format(p: &Palette, size: f32) -> TextFormat {
    TextFormat {
        font_id: FontId::new(size, FontFamily::Monospace),
        color: p.text,
        line_height: Some(size * 1.35),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_makes_keywords_bold_and_strings_accent() {
        let p = Palette::dark();
        let job = highlight(
            "fn main() { let s = \"hi\"; }\n",
            "rs",
            &p,
            CodeColors::Quiet,
            14.0,
        );
        // syntect hands back pieces per scope run, so a string comes with
        // its quotes; look for the piece that contains the token.
        let section = |text: &str| {
            job.sections
                .iter()
                .find(|s| job.text[s.byte_range.start.0..s.byte_range.end.0].contains(text))
                .unwrap_or_else(|| panic!("no section containing {text:?}"))
                .format
                .clone()
        };
        let fn_kw = section("fn");
        assert_eq!(fn_kw.font_id.family, FontFamily::Name(BOLD_FAMILY.into()));
        assert_eq!(fn_kw.color, p.text, "strong = same colour, bolder");
        assert_eq!(section("hi").color, p.accent, "strings are salient");
        assert_eq!(
            section("main").font_id.family,
            FontFamily::Name(BOLD_FAMILY.into())
        );
    }

    #[test]
    fn full_uses_the_palette_syntax_colours_and_unknown_langs_are_plain() {
        let p = Palette::dark();
        let job = highlight("fn main() {}\n", "rs", &p, CodeColors::Full, 14.0);
        let kw = job
            .sections
            .iter()
            .find(|s| job.text[s.byte_range.start.0..s.byte_range.end.0].contains("fn"))
            .unwrap();
        assert_eq!(kw.format.color, p.syntax.keyword);
        let plain = highlight("hello\n", "nosuchlang", &p, CodeColors::Full, 14.0);
        assert!(plain.sections.iter().all(|s| s.format.color == p.text));
    }

    #[test]
    fn tm_theme_is_loadable_by_syntect() {
        let xml = tm_theme_xml(&Palette::light(), CodeColors::Quiet, "t");
        let mut cursor = std::io::Cursor::new(xml.into_bytes());
        let theme = syntect::highlighting::ThemeSet::load_from_reader(&mut cursor).unwrap();
        assert_eq!(theme.name.as_deref(), Some("t"));
        assert!(!theme.scopes.is_empty());
    }
}
