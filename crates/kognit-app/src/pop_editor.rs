//! The new code editor (View ▸ New code editor): egui-pop-editors'
//! `CodeEditor` in place of egui's `TextEdit`, for folding, matching
//! brackets and drawing only the lines on screen
//! (https://crates.io/crates/egui-pop-editors).
//!
//! It is drawn in Kognit's colours: a "scoped theme" (egui-pop's theme
//! for one part of the window) made from the palette, so the rest of
//! Kognit keeps its own look. Kognit's cursor and selection (`Caret`, in
//! characters) are read from it after each frame and written to it by
//! `set_selection`, so Find, Go to line, the Ln/Col display and the
//! agent's selection tools work with either editor.
//!
//! Its versions are pinned in Cargo.toml (`=`): egui-pop is young and
//! changes quickly, so an update is a deliberate step (TASKLIST.md).

use egui_pop_core::theme::{ScopedTheme, ThemeSpec, Themes, Tokens};
use egui_pop_editors::buffer::Pos;
use egui_pop_editors::selection::Selection;
use egui_pop_editors::{CodeEditor, EditorState, Signal};
use serde_json::json;

use crate::editor::Caret;
use crate::theme::Palette;

/// One tab's editor, and the text it last agreed with Kognit on.
pub struct PopEditor {
    state: EditorState,
    /// The text as of the last frame, to notice a change made from
    /// outside (a reload, Edit ▸ Undo, an edit the agent made).
    synced: String,
    /// `select` asked for the keyboard: `Some(false)` until a frame has
    /// passed, then `Some(true)`, when it is given. Given at once, the key
    /// that asked (Enter in Find or Go to line) would reach the editor in
    /// the same frame and type over the selection.
    focus: Option<bool>,
}

impl PopEditor {
    /// An editor for the file `name` (its path, or "untitled"), coloured
    /// as `language` (an extension or a file name).
    pub fn new(name: &str, language: &str, text: &str) -> Self {
        PopEditor {
            state: EditorState::new(name, text).language(language),
            synced: text.to_owned(),
            focus: None,
        }
    }

    /// The file it was made for.
    pub fn name(&self) -> String {
        self.state.id()
    }

    /// Draws the editor over `text`. A change from outside is loaded
    /// first, keeping the cursor where it was; a change typed here is
    /// written back to `text`. Returns whether the user changed it.
    pub fn show(&mut self, ui: &mut egui::Ui, text: &mut String, read_only: bool) -> bool {
        if *text != self.synced {
            // `load` starts afresh (its undo history and folds go too),
            // so the cursor is put back by hand.
            let caret = self.caret();
            self.state.load(text);
            self.synced = text.clone();
            self.select(caret.cursor, caret.cursor);
        }
        match self.focus {
            Some(true) => {
                self.state.request_focus();
                self.focus = None;
            }
            Some(false) => self.focus = Some(true),
            None => {}
        }
        let palette = crate::theme::palette(ui.ctx());
        let theme = theme_for(ui.ctx(), &palette);
        let state = self.state.clone().read_only(read_only);
        let out = theme.show(ui, |ui| {
            CodeEditor::new()
                .label("Code")
                // Kognit's header line shows the line and column.
                .status(false)
                // No breakpoints in Kognit: its gutter shows numbers and folds.
                .markers(false)
                // Completion comes later, from the language servers.
                .assist(false)
                .show(ui, &state)
        });
        let changed = out
            .signals
            .iter()
            .any(|s| matches!(s, Signal::Changed { .. }));
        if changed {
            *text = self.state.text();
            self.synced = text.clone();
        }
        changed
    }

    /// Kognit's cursor and selection, in characters from the start.
    pub fn caret(&self) -> Caret {
        let s = self.state.selection();
        let head = index_of(&self.synced, s.head);
        let anchor = index_of(&self.synced, s.anchor);
        Caret {
            cursor: head,
            selection: (anchor != head).then(|| (anchor.min(head), anchor.max(head))),
        }
    }

    /// Selects `start..end` (characters from the start; the cursor at
    /// `end`), scrolls to it, and takes the keyboard a frame later.
    pub fn select(&mut self, start: usize, end: usize) {
        let anchor = pos_of(&self.synced, start);
        let head = pos_of(&self.synced, end);
        self.state.set_selection(Selection::new(anchor, head));
        self.focus = Some(false);
    }
}

/// The line and column (both from 0, in characters) of a character
/// index in `text`; past the end, the end.
fn pos_of(text: &str, index: usize) -> Pos {
    let (mut line, mut col) = (0, 0);
    for c in text.chars().take(index) {
        if c == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    Pos::new(line, col)
}

/// The character index of a line and column in `text`. A column past
/// its line's end is the line's end; a line past the last is the end.
fn index_of(text: &str, pos: Pos) -> usize {
    let mut index = 0;
    for (number, line) in text.split('\n').enumerate() {
        let length = line.chars().count();
        if number == pos.line {
            return index + pos.col.min(length);
        }
        index += length + 1; // the line and its line break
    }
    text.chars().count()
}

/// `#rrggbb` (or `#rrggbbaa` when not opaque) for egui-pop's tokens.
fn hex(c: egui::Color32) -> serde_json::Value {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    if a == 255 {
        json!(format!("#{r:02x}{g:02x}{b:02x}"))
    } else {
        json!(format!("#{r:02x}{g:02x}{b:02x}{a:02x}"))
    }
}

/// egui-pop's theme with Kognit's palette written over it: the editor's
/// own tokens (`editor.*`, `syntax.*`) and the general ones they fall
/// back to. Kognit's six code colours cover egui-pop's fourteen kinds.
fn scoped_theme(ctx: &egui::Context, p: &Palette) -> ScopedTheme {
    let dark = p.base.r() as u32 + p.base.g() as u32 + p.base.b() as u32 <= 3 * 128;
    let mut spec = ThemeSpec::new(if dark { "pop-dark" } else { "pop-light" });
    let s = &p.syntax;
    let colours = [
        // The general tokens the editor and its frame fall back to.
        ("surface.panel", p.base),
        ("surface.hover", p.hover),
        ("text.default", p.text),
        ("text.strong", p.text),
        ("text.muted", p.muted),
        ("border.default", p.border),
        ("border.strong", p.border),
        ("accent.default", p.accent),
        ("editor-frame.rest.fill", p.base),
        // The editor's own.
        ("editor.gutter", p.base),
        ("editor.line-number", p.muted),
        ("editor.line-number-active", p.text),
        ("editor.current-line", p.raised),
        ("editor.selection", p.accent.gamma_multiply(0.35)),
        ("editor.cursor", p.accent),
        ("editor.indent-guide", p.border),
        ("editor.bracket", p.muted),
        ("editor.match", p.accent.gamma_multiply(0.25)),
        ("editor.match-current", p.accent.gamma_multiply(0.5)),
        ("editor.fold", p.muted),
        ("editor.error", p.err),
        ("editor.warning", p.warn),
        ("editor.info", p.accent),
        ("editor.diff-added", p.ok),
        ("editor.diff-modified", p.accent),
        ("editor.diff-removed", p.err),
        // Code, from the theme's `[syntax]` colours.
        ("syntax.plain", p.text),
        ("syntax.keyword", s.keyword),
        ("syntax.string", s.string),
        ("syntax.number", s.number),
        ("syntax.constant", s.number),
        ("syntax.escape", s.string),
        ("syntax.comment", s.comment),
        ("syntax.function", s.function),
        ("syntax.type", s.type_),
        ("syntax.macro", s.function),
        ("syntax.tag", s.keyword),
        ("syntax.operator", p.text),
        ("syntax.punctuation", p.text),
        ("syntax.invalid", p.err),
    ];
    for (path, colour) in colours {
        spec = spec.override_token(path, hex(colour));
    }
    let resolved = Themes::default().resolve(&spec);
    ScopedTheme::new(ctx, Tokens::new(resolved))
}

/// The scoped theme for `p`, made once per palette (making one compiles
/// egui-pop's widget kit, which costs) and kept in egui's memory, so a
/// theme change is picked up at the next frame.
fn theme_for(ctx: &egui::Context, p: &Palette) -> ScopedTheme {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{p:?}").hash(&mut h);
    let key = egui::Id::unique(("kognit-pop-theme", h.finish()));
    if let Some(t) = ctx.data(|d| d.get_temp::<ScopedTheme>(key)) {
        return t;
    }
    let t = scoped_theme(ctx, p);
    ctx.data_mut(|d| d.insert_temp(key, t.clone()));
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn character_indices_and_lines_convert_both_ways() {
        let text = "fn main() {\n    héllo();\n}\n";
        assert_eq!(pos_of(text, 0), Pos::new(0, 0));
        // `h` of héllo: line 1, after four spaces.
        assert_eq!(pos_of(text, 16), Pos::new(1, 4));
        assert_eq!(index_of(text, Pos::new(1, 4)), 16);
        // Characters, not bytes: `é` is one.
        assert_eq!(index_of(text, Pos::new(1, 6)), 18);
        // Past a line's end, or past the last line: clamped.
        assert_eq!(index_of(text, Pos::new(0, 99)), 11);
        assert_eq!(index_of(text, Pos::new(9, 0)), text.chars().count());
        for i in 0..=text.chars().count() {
            assert_eq!(index_of(text, pos_of(text, i)), i, "{i}");
        }
    }

    #[test]
    fn the_editor_is_drawn_in_kognits_colours() {
        let ctx = egui::Context::default();
        let p = Palette::dark();
        let theme = scoped_theme(&ctx, &p);
        let state = EditorState::new("a.rs", "fn main() {}\n").language("rs");
        let mut painted = Vec::new();
        // The highlighter catches up over a frame or two.
        for _ in 0..3 {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                theme.show(ui, |ui| {
                    CodeEditor::new().status(false).show(ui, &state);
                });
            });
            out.textures_delta.clear();
            for clipped in &out.shapes {
                if let egui::Shape::Text(t) = &clipped.shape {
                    painted.extend(t.galley.job.sections.iter().map(|s| s.format.color));
                }
            }
        }
        assert!(painted.contains(&p.syntax.keyword), "`fn` in the keyword colour");
        assert!(painted.contains(&p.text), "the rest in the text colour");
    }

    #[test]
    fn the_cursor_is_read_and_set_in_characters() {
        let text = "one\ntwo\nthree\n";
        let mut editor = PopEditor::new("a.txt", "txt", text);
        editor.select(4, 7);
        assert_eq!(
            editor.caret(),
            Caret {
                cursor: 7,
                selection: Some((4, 7))
            }
        );
        editor.select(9, 9);
        assert_eq!(
            editor.caret(),
            Caret {
                cursor: 9,
                selection: None
            }
        );
    }
}
