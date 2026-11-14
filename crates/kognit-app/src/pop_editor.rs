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

/// What a frame of the editor gave: whether the user changed the text,
/// and the text area's response (for the right-click menu).
pub struct Shown {
    pub changed: bool,
    pub response: egui::Response,
}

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
    /// written back to `text`.
    pub fn show(&mut self, ui: &mut egui::Ui, text: &mut String, read_only: bool) -> Shown {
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
        Shown {
            changed,
            response: out.response,
        }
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
        assert!(
            painted.contains(&p.syntax.keyword),
            "`fn` in the keyword colour"
        );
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

    // ---- Driving the editor as a user does, with egui_kittest ----
    //
    // A `Harness` runs real egui frames with no window. Each queued event
    // gets a frame of its own, so a press and its release land in
    // different frames, as they do with a mouse (the editor acts on a
    // press only while the button is down).

    use egui::{pos2, Event, Key, Modifiers, PointerButton, Pos2, Rect};
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    /// What the test harness keeps between frames.
    struct Bench {
        editor: PopEditor,
        text: String,
        /// The editor's area on screen, as of the last frame.
        rect: Rect,
        /// The user changed the text at some frame.
        changed: bool,
        /// Enter selects `0..3` before the editor is drawn, as Enter in
        /// Find does when it selects a match.
        enter_selects: bool,
    }

    fn bench(text: &str) -> Harness<'static, Bench> {
        let state = Bench {
            editor: PopEditor::new("a.py", "py", text),
            text: text.to_owned(),
            rect: Rect::NOTHING,
            changed: false,
            enter_selects: false,
        };
        let mut h = Harness::builder()
            .with_size(egui::vec2(500.0, 300.0))
            .build_ui_state(
                |ui, b: &mut Bench| {
                    if b.enter_selects && ui.input(|i| i.key_pressed(Key::Enter)) {
                        b.editor.select(0, 3);
                    }
                    let shown = b.editor.show(ui, &mut b.text, false);
                    b.rect = shown.response.rect;
                    b.changed |= shown.changed;
                },
                state,
            );
        h.run_steps(3);
        h
    }

    /// A row's height and the gutter's fold column, measured as egui-pop
    /// measures them (its `geometry`), for this file's number of lines.
    fn row_height(h: &Harness<'_, Bench>) -> f32 {
        let font = egui::TextStyle::Monospace.resolve(&h.ctx.global_style());
        h.ctx.fonts_mut(|f| f.row_height(&font).ceil() + 2.0)
    }

    fn fold_arrow(h: &Harness<'_, Bench>, line: usize) -> Pos2 {
        let font = egui::TextStyle::Monospace.resolve(&h.ctx.global_style());
        let digit = h.ctx.fonts_mut(|f| f.glyph_width(&font, '0'));
        // Kognit's theme changes colours only, so the spacing is egui-pop's.
        let pad = Tokens::new(Themes::default().resolve(&ThemeSpec::new("pop-dark")))
            .space
            .s;
        let row = row_height(h);
        let column = (row * 0.9).round();
        let numbers = 2.0 * digit + pad; // two digits at least
        let r = h.state().rect;
        pos2(
            r.min.x + numbers + column / 2.0,
            r.min.y + row * (line as f32 + 0.5),
        )
    }

    /// The middle of `line`, `x` points into the text area's right side.
    fn on_line(h: &Harness<'_, Bench>, line: usize) -> Pos2 {
        let r = h.state().rect;
        pos2(
            r.max.x - 20.0,
            r.min.y + row_height(h) * (line as f32 + 0.5),
        )
    }

    /// Press, then release, in frames of their own.
    fn click(h: &mut Harness<'_, Bench>, pos: Pos2) {
        h.event(Event::PointerMoved(pos));
        for pressed in [true, false] {
            h.event(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        h.run_steps(2);
    }

    const CODE: &str = "def a():\n    one()\n    two()\n\nb = 1\n";

    #[test]
    fn the_editor_is_named_for_screen_readers() {
        let h = bench(CODE);
        let code = h.get_by_label("Code");
        assert_eq!(code.value().as_deref(), Some(CODE));
        egui_pop_test::assert_all_named(&h);
    }

    #[test]
    fn a_click_in_the_text_puts_the_cursor_there() {
        let mut h = bench(CODE);
        // Past the end of line 1 ("    one()"): the cursor goes to its end.
        let pos = on_line(&h, 1);
        click(&mut h, pos);
        let end_of_one = "def a():\n    one()".chars().count();
        assert_eq!(h.state().editor.caret().cursor, end_of_one);
        // The keyboard is the editor's now: typing goes there.
        h.event(Event::Text("!".into()));
        h.run_steps(2);
        assert_eq!(h.state().text, "def a():\n    one()!\n    two()\n\nb = 1\n");
        assert!(h.state().changed);
    }

    #[test]
    fn the_gutters_arrow_folds_and_unfolds_a_block() {
        let mut h = bench(CODE);
        let arrow = fold_arrow(&h, 0);
        click(&mut h, arrow);
        assert_eq!(h.state().editor.state.folded(), vec![0], "def a() folded");
        // Lines 1 and 2 are hidden: the blank line 3 is the second row on
        // screen, and line 4 ("b = 1") the third.
        let pos = on_line(&h, 2);
        click(&mut h, pos);
        assert_eq!(h.state().editor.caret().cursor, CODE.len() - 1);
        // Folding hides lines but keeps them: the text is unchanged.
        assert_eq!(h.state().text, CODE);
        let arrow = fold_arrow(&h, 0);
        click(&mut h, arrow);
        assert!(h.state().editor.state.folded().is_empty(), "unfolded");
        assert!(!h.state().changed);
    }

    #[test]
    fn enter_that_selects_a_match_does_not_type_over_it() {
        // Find's Enter selects a match and hands the editor the keyboard;
        // that same Enter must not reach the editor.
        let mut h = bench(CODE);
        h.state_mut().enter_selects = true;
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().text, CODE, "Enter typed nothing");
        assert_eq!(h.state().editor.caret().selection, Some((0, 3)));
        // The editor has the keyboard a frame later: typing replaces "def".
        h.state_mut().enter_selects = false;
        h.event(Event::Text("fn".into()));
        h.run_steps(2);
        assert!(h.state().text.starts_with("fn a():"), "{}", h.state().text);
    }

    #[test]
    fn a_change_from_outside_is_loaded_and_the_cursor_kept() {
        let mut h = bench(CODE);
        h.state_mut().editor.select(5, 5);
        h.run_steps(2);
        // As a reload or the agent's edit would.
        h.state_mut().text = "def b():\n    pass\n".into();
        h.run_steps(2);
        assert_eq!(
            h.get_by_label("Code").value().as_deref(),
            Some("def b():\n    pass\n")
        );
        assert_eq!(h.state().editor.caret().cursor, 5);
        assert!(!h.state().changed, "not the user's change");
    }
}
