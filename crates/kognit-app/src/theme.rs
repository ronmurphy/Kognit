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
//!
//! Themes are data. The built-in palettes can be overridden by a
//! `theme.toml` with `[dark]` and `[light]` tables of `#rrggbb` colours:
//! `~/.config/kognit/theme.toml` for the user, `.kognit/theme.toml` in the
//! workspace for a project (the project one wins). Missing keys fall back
//! to the built-in value, so a file can change just the accent. The files
//! are watched (by modification time, once a second) and re-applied when
//! they change, so the in-app assistant can write one and the user sees it
//! at once.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime};

use egui::{Color32, CornerRadius, Margin, Stroke, Vec2};
use serde::{Deserialize, Serialize};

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
    /// Colours for the "full" code highlighting.
    pub syntax: Syntax,
}

/// Token colours for full syntax highlighting. Themes may set them in a
/// `[dark.syntax]` / `[light.syntax]` table; otherwise they are derived
/// from the palette (`Syntax::derived`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Syntax {
    pub keyword: Color32,
    pub string: Color32,
    pub number: Color32,
    pub type_: Color32,
    pub function: Color32,
    pub comment: Color32,
}

impl Syntax {
    /// Sensible token colours from a palette that sets none: keywords in
    /// the accent, strings in `ok`, numbers in `warn`, types between accent
    /// and text, functions in text, comments muted.
    pub fn derived(
        base: Color32,
        accent: Color32,
        text: Color32,
        muted: Color32,
        ok: Color32,
        warn: Color32,
    ) -> Self {
        let _ = base;
        Self {
            keyword: accent,
            string: ok,
            number: warn,
            type_: mix(accent, text, 0.5),
            function: text,
            comment: muted,
        }
    }
}

/// Linear blend of two colours, `t` towards `b`.
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()))
}

impl Palette {
    pub fn dark() -> Self {
        let (base, accent, text, muted, ok, warn) = (
            Color32::from_rgb(0x16, 0x16, 0x16),
            Color32::from_rgb(0x4f, 0xc1, 0xe9),
            Color32::from_rgb(0xe6, 0xe6, 0xe6),
            Color32::from_rgb(0x9a, 0x9a, 0x9a),
            Color32::from_rgb(0x6c, 0xc0, 0x70),
            Color32::from_rgb(0xe0, 0xb3, 0x4a),
        );
        Self {
            syntax: Syntax::derived(base, accent, text, muted, ok, warn),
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
        let (base, accent, text, muted, ok, warn) = (
            Color32::from_rgb(0xff, 0xff, 0xff),
            Color32::from_rgb(0x1a, 0x73, 0xe8),
            Color32::from_rgb(0x1f, 0x1f, 0x1f),
            Color32::from_rgb(0x6b, 0x6b, 0x6b),
            Color32::from_rgb(0x2e, 0x8b, 0x3a),
            Color32::from_rgb(0xb0, 0x7a, 0x00),
        );
        Self {
            syntax: Syntax::derived(base, accent, text, muted, ok, warn),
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

    /// The built-in palette for a theme.
    pub fn builtin(theme: egui::Theme) -> Self {
        match theme {
            egui::Theme::Dark => Self::dark(),
            egui::Theme::Light => Self::light(),
        }
    }

    /// The palette in use for a theme: the built-in one, overridden by any
    /// loaded theme file.
    pub fn for_theme(theme: egui::Theme) -> Self {
        let base = Self::builtin(theme);
        let store = store().lock().expect("theme store");
        match (&store.file, theme) {
            (Some(f), egui::Theme::Dark) => base.with_overrides(&f.dark),
            (Some(f), egui::Theme::Light) => base.with_overrides(&f.light),
            (None, _) => base,
        }
    }

    /// Apply the colours set in `spec` on top of `self`.
    fn with_overrides(mut self, spec: &PaletteSpec) -> Self {
        let set = |slot: &mut Color32, value: &Option<String>| {
            if let Some(c) = value.as_deref().and_then(parse_hex) {
                *slot = c;
            }
        };
        set(&mut self.base, &spec.base);
        set(&mut self.surface, &spec.surface);
        set(&mut self.raised, &spec.raised);
        set(&mut self.hover, &spec.hover);
        set(&mut self.active, &spec.active);
        set(&mut self.border, &spec.border);
        set(&mut self.accent, &spec.accent);
        set(&mut self.text, &spec.text);
        set(&mut self.muted, &spec.muted);
        set(&mut self.ok, &spec.ok);
        set(&mut self.warn, &spec.warn);
        set(&mut self.err, &spec.err);
        // Syntax colours: re-derive from the (possibly changed) palette, then
        // apply any the file sets explicitly.
        self.syntax = Syntax::derived(
            self.base,
            self.accent,
            self.text,
            self.muted,
            self.ok,
            self.warn,
        );
        set(&mut self.syntax.keyword, &spec.syntax.keyword);
        set(&mut self.syntax.string, &spec.syntax.string);
        set(&mut self.syntax.number, &spec.syntax.number);
        set(&mut self.syntax.type_, &spec.syntax.type_);
        set(&mut self.syntax.function, &spec.syntax.function);
        set(&mut self.syntax.comment, &spec.syntax.comment);
        self
    }

    /// The palette as a file section, every key written out.
    fn to_spec(self) -> PaletteSpec {
        PaletteSpec {
            base: Some(hex(self.base)),
            surface: Some(hex(self.surface)),
            raised: Some(hex(self.raised)),
            hover: Some(hex(self.hover)),
            active: Some(hex(self.active)),
            border: Some(hex(self.border)),
            accent: Some(hex(self.accent)),
            text: Some(hex(self.text)),
            muted: Some(hex(self.muted)),
            ok: Some(hex(self.ok)),
            warn: Some(hex(self.warn)),
            err: Some(hex(self.err)),
            syntax: SyntaxSpec {
                keyword: Some(hex(self.syntax.keyword)),
                string: Some(hex(self.syntax.string)),
                number: Some(hex(self.syntax.number)),
                type_: Some(hex(self.syntax.type_)),
                function: Some(hex(self.syntax.function)),
                comment: Some(hex(self.syntax.comment)),
            },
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

// ---- Theme files -----------------------------------------------------------

/// One `[dark]` / `[light]` table of a theme file. Every key is optional.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PaletteSpec {
    pub base: Option<String>,
    pub surface: Option<String>,
    pub raised: Option<String>,
    pub hover: Option<String>,
    pub active: Option<String>,
    pub border: Option<String>,
    pub accent: Option<String>,
    pub text: Option<String>,
    pub muted: Option<String>,
    pub ok: Option<String>,
    pub warn: Option<String>,
    pub err: Option<String>,
    /// `[dark.syntax]` / `[light.syntax]`: colours for full highlighting.
    #[serde(default)]
    pub syntax: SyntaxSpec,
}

/// The optional `syntax` table of a theme file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SyntaxSpec {
    pub keyword: Option<String>,
    pub string: Option<String>,
    pub number: Option<String>,
    #[serde(rename = "type")]
    pub type_: Option<String>,
    pub function: Option<String>,
    pub comment: Option<String>,
}

/// A whole theme file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThemeFile {
    #[serde(default)]
    pub dark: PaletteSpec,
    #[serde(default)]
    pub light: PaletteSpec,
}

/// Palettes that ship with Kognit, as theme files under `assets/themes/`.
/// `(name shown in the menu, file text)`.
pub const SHIPPED: &[(&str, &str)] = &[
    ("Nord", include_str!("../../../assets/themes/nord.toml")),
    (
        "Catppuccin",
        include_str!("../../../assets/themes/catppuccin.toml"),
    ),
    (
        "Gruvbox",
        include_str!("../../../assets/themes/gruvbox.toml"),
    ),
    (
        "Tokyo Night",
        include_str!("../../../assets/themes/tokyo-night.toml"),
    ),
    // Non-ASCII names are fine: the name is also the value saved in
    // Settings (`theme_palette`), and TOML strings are UTF-8.
    (
        "Rosé Pine",
        include_str!("../../../assets/themes/rose-pine.toml"),
    ),
];

/// Which palette the user asked for (Settings `theme_palette`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// The project file if there is one, else the user file, else built-in.
    Auto,
    Builtin,
    User,
    Project,
    /// One of `SHIPPED`, by name.
    Shipped(String),
}

impl Choice {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "auto" | "" => Self::Auto,
            "builtin" => Self::Builtin,
            "user" => Self::User,
            "project" => Self::Project,
            other => Self::Shipped(other.to_owned()),
        }
    }

    pub fn to_setting(&self) -> String {
        match self {
            Self::Auto => "auto".into(),
            Self::Builtin => "builtin".into(),
            Self::User => "user".into(),
            Self::Project => "project".into(),
            Self::Shipped(n) => n.clone(),
        }
    }
}

/// What is loaded right now, and from where.
#[derive(Default)]
struct Store {
    choice: Option<Choice>,
    code_colors: crate::code_theme::CodeColors,
    file: Option<ThemeFile>,
    /// Which file it came from (for the Settings window).
    source: Option<PathBuf>,
    /// The candidates and their last seen modification times, to notice
    /// edits without a file watcher.
    watched: Vec<(PathBuf, Option<SystemTime>)>,
    last_check: Option<Instant>,
    /// Bumped whenever the loaded theme changes; `apply` compares it.
    generation: u64,
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(Store::default()))
}

/// `~/.config/kognit/theme.toml`.
pub fn user_theme_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("kognit").join("theme.toml"))
}

/// `<workspace>/.kognit/theme.toml`.
pub fn workspace_theme_path(root: &Path) -> PathBuf {
    root.join(crate::workspace::KOGNIT_DIR).join("theme.toml")
}

/// Where the loaded theme came from, if a file is in use.
pub fn theme_source() -> Option<PathBuf> {
    store().lock().expect("theme store").source.clone()
}

/// Bumped whenever the loaded palette or the code-colour flavour changes;
/// caches of coloured things compare it.
pub fn generation() -> u64 {
    store().lock().expect("theme store").generation
}

/// Quiet or full code colours. Bumps the generation so highlighted text
/// and Markdown code blocks recolour.
pub fn set_code_colors(mode: crate::code_theme::CodeColors) {
    let mut store = store().lock().expect("theme store");
    if store.code_colors != mode {
        store.code_colors = mode;
        store.generation += 1;
    }
}

pub fn code_colors() -> crate::code_theme::CodeColors {
    store().lock().expect("theme store").code_colors
}

/// Tell the theme which palette to use. Takes effect on the next frame.
pub fn set_choice(choice: Choice) {
    let mut store = store().lock().expect("theme store");
    if store.choice.as_ref() != Some(&choice) {
        store.choice = Some(choice);
        store.watched.clear(); // force a reload on the next poll
        store.last_check = None;
    }
}

/// Write the built-in palettes as a theme file the user can edit. Does not
/// overwrite an existing file.
pub fn write_default_theme(path: &Path) -> Result<(), String> {
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let file = ThemeFile {
        dark: Palette::dark().to_spec(),
        light: Palette::light().to_spec(),
    };
    let body = toml::to_string_pretty(&file).map_err(|e| e.to_string())?;
    let text = format!(
        "# Kognit theme. Colours are #rrggbb. Every key is optional: a missing one\n\
         # keeps the built-in value, so a file can change only the accent.\n\
         # Layers: base (editor) < surface (side panels) < raised (bars, cards)\n\
         # < hover < active. border is the 1px line between panes; accent marks\n\
         # what the AI is doing (selection, focus, links). Saved on change, applied\n\
         # at once.\n\n{body}"
    );
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// Parse a theme file's text.
pub fn parse_theme(text: &str) -> Result<ThemeFile, String> {
    let file: ThemeFile = toml::from_str(text).map_err(|e| e.to_string())?;
    for (name, spec) in [("dark", &file.dark), ("light", &file.light)] {
        for (key, value) in spec_entries(spec) {
            if let Some(v) = value {
                if parse_hex(v).is_none() {
                    return Err(format!("[{name}] {key} = {v:?} is not a #rrggbb colour"));
                }
            }
        }
    }
    Ok(file)
}

fn spec_entries(s: &PaletteSpec) -> [(&'static str, Option<&str>); 18] {
    [
        ("syntax.keyword", s.syntax.keyword.as_deref()),
        ("syntax.string", s.syntax.string.as_deref()),
        ("syntax.number", s.syntax.number.as_deref()),
        ("syntax.type", s.syntax.type_.as_deref()),
        ("syntax.function", s.syntax.function.as_deref()),
        ("syntax.comment", s.syntax.comment.as_deref()),
        ("base", s.base.as_deref()),
        ("surface", s.surface.as_deref()),
        ("raised", s.raised.as_deref()),
        ("hover", s.hover.as_deref()),
        ("active", s.active.as_deref()),
        ("border", s.border.as_deref()),
        ("accent", s.accent.as_deref()),
        ("text", s.text.as_deref()),
        ("muted", s.muted.as_deref()),
        ("ok", s.ok.as_deref()),
        ("warn", s.warn.as_deref()),
        ("err", s.err.as_deref()),
    ]
}

/// `#rrggbb` (or `#rgb`) to a colour.
pub fn parse_hex(s: &str) -> Option<Color32> {
    let h = s.trim().strip_prefix('#')?;
    let v = u32::from_str_radix(h, 16).ok()?;
    match h.len() {
        6 => Some(Color32::from_rgb(
            (v >> 16) as u8,
            (v >> 8 & 0xff) as u8,
            (v & 0xff) as u8,
        )),
        3 => {
            let r = ((v >> 8) & 0xf) as u8;
            let g = ((v >> 4) & 0xf) as u8;
            let b = (v & 0xf) as u8;
            Some(Color32::from_rgb(r * 17, g * 17, b * 17))
        }
        _ => None,
    }
}

fn hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

/// Look at the candidate theme files (at most once a second) and reload if
/// one changed. Returns true when the loaded theme changed.
fn poll_theme_files(workspace: Option<&Path>) -> bool {
    let mut store = store().lock().expect("theme store");
    if store
        .last_check
        .is_some_and(|t| t.elapsed().as_secs_f32() < 1.0)
    {
        return false;
    }
    store.last_check = Some(Instant::now());
    let choice = store.choice.clone().unwrap_or(Choice::Auto);
    // A shipped palette needs no files.
    if let Choice::Shipped(name) = &choice {
        let parsed = SHIPPED
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, text)| parse_theme(text).ok());
        let changed = parsed != store.file || store.source.is_some();
        if changed {
            store.file = parsed;
            store.source = None;
            store.watched.clear();
            store.generation += 1;
        }
        return changed;
    }
    if choice == Choice::Builtin {
        let changed = store.file.is_some();
        store.file = None;
        store.source = None;
        store.watched.clear();
        if changed {
            store.generation += 1;
        }
        return changed;
    }
    // Project file first: it wins when both exist (Auto), or just the one
    // the user picked.
    let mut candidates: Vec<PathBuf> = Vec::new();
    if matches!(choice, Choice::Auto | Choice::Project) {
        if let Some(root) = workspace {
            candidates.push(workspace_theme_path(root));
        }
    }
    if matches!(choice, Choice::Auto | Choice::User) {
        if let Some(p) = user_theme_path() {
            candidates.push(p);
        }
    }
    let watched: Vec<(PathBuf, Option<SystemTime>)> = candidates
        .iter()
        .map(|p| {
            (
                p.clone(),
                std::fs::metadata(p).and_then(|m| m.modified()).ok(),
            )
        })
        .collect();
    if watched == store.watched {
        return false;
    }
    store.watched = watched;
    // Something changed: load the first file that exists and parses.
    let mut loaded: Option<(ThemeFile, PathBuf)> = None;
    for p in &candidates {
        let Ok(text) = std::fs::read_to_string(p) else {
            continue;
        };
        match parse_theme(&text) {
            Ok(f) => {
                loaded = Some((f, p.clone()));
                break;
            }
            Err(e) => tracing::warn!("theme file {} ignored: {e}", p.display()),
        }
    }
    let (file, source) = match loaded {
        Some((f, p)) => (Some(f), Some(p)),
        None => (None, None),
    };
    if file != store.file {
        store.file = file;
        store.source = source;
        store.generation += 1;
        return true;
    }
    false
}

/// Relative luminance ratio between two colours (1 = same, 21 = max).
fn contrast(a: Color32, b: Color32) -> f32 {
    fn lum(c: Color32) -> f32 {
        let ch = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
    }
    let (l1, l2) = (lum(a) + 0.05, lum(b) + 0.05);
    if l1 > l2 {
        l1 / l2
    } else {
        l2 / l1
    }
}

/// Warn (debug builds) when a palette would make something invisible: text
/// on the surface below 4.5:1, or a hover / active fill that does not
/// stand out from what it sits on. Returns the complaints so a test can
/// check the built-ins pass.
pub fn check_contrast(name: &str, p: &Palette) -> Vec<String> {
    let mut out = Vec::new();
    let mut need = |what: &str, a: Color32, b: Color32, min: f32| {
        let c = contrast(a, b);
        if c < min {
            out.push(format!("{name}: {what} contrast {c:.2} (< {min})"));
        }
    };
    need("text on surface", p.text, p.surface, 4.5);
    need("text on base", p.text, p.base, 4.5);
    need("muted text on surface", p.muted, p.surface, 3.0);
    // Hover and active fills sit on the side panels (rows, lists), so they
    // are judged against `surface`.
    need("hover fill on surface", p.hover, p.surface, 1.15);
    need("active fill on surface", p.active, p.surface, 1.25);
    need("accent on surface", p.accent, p.surface, 3.0);
    need("border on surface", p.border, p.surface, 1.05);
    // Status colours mark diff lines and tool results on the editor and
    // the panels, and the full-colour syntax tokens sit on the editor, so
    // all of them need the 3:1 that large or coloured text needs. Added
    // after a theme round where a light side passed with its strings at
    // 2:1 (Rosé Pine Dawn's gold on cream).
    for (what, c) in [("ok", p.ok), ("warn", p.warn), ("err", p.err)] {
        need(&format!("{what} on base"), c, p.base, 3.0);
        need(&format!("{what} on surface"), c, p.surface, 3.0);
    }
    for (what, c) in [
        ("syntax.keyword", p.syntax.keyword),
        ("syntax.string", p.syntax.string),
        ("syntax.number", p.syntax.number),
        ("syntax.type", p.syntax.type_),
        ("syntax.function", p.syntax.function),
        ("syntax.comment", p.syntax.comment),
    ] {
        need(&format!("{what} on base"), c, p.base, 3.0);
    }
    if cfg!(debug_assertions) {
        for line in &out {
            tracing::warn!("theme: {line}");
        }
    }
    out
}

/// `kognit --check-theme <file>`: parse the file, lay it over the built-in
/// palettes, print every contrast ratio the check looks at for both sides,
/// and return the exit code (0 = all clear, 1 = something too faint,
/// 2 = the file could not be read or parsed).
pub fn check_theme_file(path: &Path) -> i32 {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            return 2;
        }
    };
    let file = match parse_theme(&text) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            return 2;
        }
    };
    let mut failures = 0;
    for (name, base, spec) in [
        ("dark", Palette::dark(), &file.dark),
        ("light", Palette::light(), &file.light),
    ] {
        let p = base.with_overrides(spec);
        println!("[{name}]");
        let pairs: [(&str, Color32, Color32); 10] = [
            ("text on base", p.text, p.base),
            ("text on surface", p.text, p.surface),
            ("muted on surface", p.muted, p.surface),
            ("accent on surface", p.accent, p.surface),
            ("hover on surface", p.hover, p.surface),
            ("active on surface", p.active, p.surface),
            ("border on surface", p.border, p.surface),
            ("ok on base", p.ok, p.base),
            ("warn on base", p.warn, p.base),
            ("err on base", p.err, p.base),
        ];
        for (what, a, b) in pairs {
            println!("  {what:<20} {:5.2}", contrast(a, b));
        }
        for (what, c) in [
            ("syntax.keyword", p.syntax.keyword),
            ("syntax.string", p.syntax.string),
            ("syntax.number", p.syntax.number),
            ("syntax.type", p.syntax.type_),
            ("syntax.function", p.syntax.function),
            ("syntax.comment", p.syntax.comment),
        ] {
            println!("  {what:<20} {:5.2}  (on base)", contrast(c, p.base));
        }
        let complaints = check_contrast(name, &p);
        for c in &complaints {
            println!("  FAIL {c}");
        }
        failures += complaints.len();
    }
    if failures == 0 {
        println!("ok: passes the contrast check on both sides");
        0
    } else {
        println!("{failures} check(s) failed");
        1
    }
}

/// The palette for the theme egui is currently showing.
pub fn palette(ctx: &egui::Context) -> Palette {
    Palette::for_theme(ctx.theme())
}

/// Install the palette and spacing for the current theme when the theme
/// or the theme file changed. Cheap to call every frame otherwise.
pub fn apply(ctx: &egui::Context, workspace: Option<&Path>) {
    let file_changed = poll_theme_files(workspace);
    let theme = ctx.theme();
    let generation = store().lock().expect("theme store").generation;
    let key = egui::Id::unique("kognit_theme_applied");
    let applied: Option<(egui::Theme, u64)> = ctx.data(|d| d.get_temp(key));
    if !file_changed && applied == Some((theme, generation)) {
        return;
    }
    let p = Palette::for_theme(theme);
    check_contrast(
        match theme {
            egui::Theme::Dark => "dark",
            egui::Theme::Light => "light",
        },
        &p,
    );
    let mut style = (*ctx.style_of(theme)).clone();
    style_spacing(&mut style);
    style.visuals = visuals(theme, &p);
    ctx.set_style_of(theme, style);
    ctx.data_mut(|d| d.insert_temp(key, (theme, generation)));
    ctx.request_repaint();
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
        left: 10, // the editor paints its own line-number gutter after this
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
    fn theme_files_parse_override_and_round_trip() {
        assert_eq!(
            parse_hex("#4fc1e9"),
            Some(Color32::from_rgb(0x4f, 0xc1, 0xe9))
        );
        assert_eq!(parse_hex("#fff"), Some(Color32::WHITE));
        assert_eq!(parse_hex("4fc1e9"), None);
        assert_eq!(parse_hex("#12345"), None);

        let file = parse_theme("[dark]\naccent = \"#ff0000\"\n").unwrap();
        let p = Palette::dark().with_overrides(&file.dark);
        assert_eq!(p.accent, Color32::from_rgb(255, 0, 0));
        assert_eq!(p.base, Palette::dark().base, "unset keys keep the built-in");
        assert!(parse_theme("[light]\ntext = \"blue\"\n").is_err());

        let dir = std::env::temp_dir().join(format!("kognit-theme-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("theme.toml");
        write_default_theme(&path).unwrap();
        assert!(write_default_theme(&path).is_err(), "never overwrites");
        let back = parse_theme(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(Palette::dark().with_overrides(&back.dark), Palette::dark());
        assert_eq!(
            Palette::light().with_overrides(&back.light),
            Palette::light()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shipped_palettes_parse_and_pass_the_contrast_check() {
        for (name, text) in SHIPPED {
            let file = parse_theme(text).unwrap_or_else(|e| panic!("{name}: {e}"));
            let dark = Palette::dark().with_overrides(&file.dark);
            let light = Palette::light().with_overrides(&file.light);
            assert_eq!(check_contrast(name, &dark), Vec::<String>::new());
            assert_eq!(
                check_contrast(&format!("{name} light"), &light),
                Vec::<String>::new()
            );
        }
        assert_eq!(Choice::from_setting("Nord"), Choice::Shipped("Nord".into()));
        assert_eq!(Choice::from_setting("").to_setting(), "auto");
    }

    #[test]
    fn built_in_palettes_pass_the_contrast_check() {
        assert_eq!(
            check_contrast("dark", &Palette::dark()),
            Vec::<String>::new()
        );
        assert_eq!(
            check_contrast("light", &Palette::light()),
            Vec::<String>::new()
        );
        // A broken theme is reported.
        let mut bad = Palette::dark();
        bad.text = bad.surface;
        assert!(!check_contrast("bad", &bad).is_empty());
    }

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
