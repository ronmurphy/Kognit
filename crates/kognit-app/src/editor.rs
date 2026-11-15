//! The editor pane: a syntax-highlighted text area, or a Markdown preview.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use kognit_core::Document;

/// If no keystroke arrives for this long, the typing run becomes one undo step.
const TYPING_GROUP_IDLE: Duration = Duration::from_millis(800);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Edit,
    Preview,
}

/// Where the user is in the document, in char indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Caret {
    pub cursor: usize,
    /// `Some((start, end))` with `start < end` when text is highlighted.
    pub selection: Option<(usize, usize)>,
}

/// Base for the text widget ids. Each pane mixes in its own number, so egui
/// keeps a separate cursor and scroll position per tab.
const EDITOR_ID: &str = "kognit_editor";

/// Hands out a fresh number per pane for the lifetime of the app.
static NEXT_PANE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// State of the Find bar (Ctrl+F).
#[derive(Default)]
pub struct FindState {
    pub open: bool,
    pub query: String,
    pub case_sensitive: bool,
    /// Give the query box keyboard focus on the next frame.
    focus_box: bool,
    /// Matches in the document for the current query, for the "n matches" label.
    count: usize,
}

/// State of the Go to Line dialog (Ctrl+G).
#[derive(Default)]
pub struct GotoState {
    pub open: bool,
    pub input: String,
}

/// How long the line jumped to (Go to line) is tinted for.
const FLASH_SECS: f32 = 1.5;

/// The tint on the line jumped to: a translucent band across the editor
/// over `row` (the line's, or its cursor's, rectangle) that fades out
/// over `FLASH_SECS`.
fn paint_flash(ui: &egui::Ui, row: egui::Rect, since: Instant, accent: egui::Color32) {
    let t = since.elapsed().as_secs_f32();
    if t >= FLASH_SECS {
        return;
    }
    let clip = ui.clip_rect();
    let band = egui::Rect::from_min_max(
        egui::pos2(clip.left(), row.top() - 1.0),
        egui::pos2(clip.right(), row.bottom() + 1.0),
    );
    let alpha = 70.0 * (1.0 - t / FLASH_SECS);
    ui.painter()
        .rect_filled(band, 2.0, accent.gamma_multiply(alpha / 255.0));
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(40));
}

/// A look-up asked for from the editor's right-click menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup {
    /// Go to where the name is defined (F12).
    Definition,
    /// Search the web for the word (F1).
    Web,
    /// Who uses the name (the Code map, Shift+F12).
    WhoUses,
}

pub struct EditorPane {
    /// Which tab this is, for widget ids.
    uid: u64,
    /// A preview tab shows a file the user single-clicked to look at. The
    /// next single-clicked file replaces it instead of adding a tab. Editing,
    /// saving or double-clicking pins it (clears this flag).
    pub preview: bool,
    pub doc: Document,
    /// Mirror of `doc.text()` that egui's TextEdit can mutate directly.
    /// After each frame we push changes back into `doc`.
    text: String,
    /// Draw code with the new editor (View ▸ New code editor, passed in by
    /// the app): egui-pop's, with folding. See `pop_editor.rs`.
    pub new_editor: bool,
    /// This tab's new editor, made when it is first drawn.
    pop: Option<crate::pop_editor::PopEditor>,
    pub mode: ViewMode,
    last_change: Option<Instant>,
    md_cache: CommonMarkCache,
    /// Which theme generation the Markdown cache's code theme matches.
    md_theme_key: u64,
    /// Last highlighted text: `(key, job)`, so typing a character does not
    /// re-run syntect over an unchanged file (egui caches the final layout
    /// by job, so a cached job is all that is needed).
    hl_cache: Option<(u64, egui::text::LayoutJob)>,
    /// A caret position to scroll into view on the next draw. egui only
    /// scrolls to a caret the widget moved itself, so `goto_line` (a link,
    /// a Problems row) asks for it here and the draw does it.
    pending_scroll: Option<usize>,
    /// A line to tint for a moment after a jump: `(char index, when)`.
    /// The eye finds the caret in a long file that way.
    flash: Option<(usize, Instant)>,
    pub status: String,
    /// Cursor and selection as of the last frame.
    pub caret: Caret,
    pub find: FindState,
    pub goto: GotoState,
    /// Set when the user picks "Ask Claude about selection"; the app moves
    /// it into the chat box.
    pub ask_claude: Option<String>,
    /// Set when the user picks a look-up in the right-click menu; the app
    /// runs it (the Web and Code map panes are the app's).
    pub lookup: Option<Lookup>,
    /// A Ctrl+click in the new editor found where a name is defined; the
    /// app goes there (and remembers where the click was, for Back).
    pub definition: Option<crate::pop_editor::Definition>,
    /// Go to line was used: the line the cursor was on before, for the
    /// app's back and forward history (`nav.rs`). The app takes it.
    pub jumped_from: Option<usize>,
    /// Whether Back and Forward have somewhere to go (set by the app each
    /// frame), and which was clicked in the header line (taken by the app):
    /// `Some(false)` is Back, `Some(true)` Forward.
    pub nav_enabled: (bool, bool),
    pub nav_clicked: Option<bool>,
    /// How many errors and warnings the last check reported in this file
    /// (set by the app each frame), shown in the header line; and whether
    /// the count was clicked (the app then shows the Problems tab).
    pub problem_counts: (usize, usize),
    /// Those problems (from the last check), for the new editor to
    /// underline. Set by the app each frame.
    pub problems: Vec<crate::shell::Diagnostic>,
    /// The open folder and the async runtime, for the new editor's
    /// completion from the project's language server. Set by the app.
    pub project: Option<(PathBuf, tokio::runtime::Handle)>,
    pub problems_clicked: bool,
    /// Draw indent guides (the View menu's setting, passed in by the app).
    pub indent_guides: bool,
    /// Show the minimap (also the View menu's), and where a click on it
    /// asked the text to scroll to, applied on the next frame.
    pub minimap: bool,
    minimap_scroll: Option<f32>,
    /// True while another widget (the terminal) owns the keyboard, so Ctrl+F
    /// and friends are not stolen from it.
    pub suppress_shortcuts: bool,
}

impl EditorPane {
    pub fn new() -> Self {
        Self {
            uid: NEXT_PANE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            preview: false,
            doc: Document::new(),
            text: String::new(),
            mode: ViewMode::Edit,
            last_change: None,
            md_cache: CommonMarkCache::default(),
            md_theme_key: u64::MAX,
            hl_cache: None,
            pending_scroll: None,
            flash: None,
            status: String::new(),
            caret: Caret::default(),
            find: FindState::default(),
            goto: GotoState::default(),
            ask_claude: None,
            lookup: None,
            definition: None,
            jumped_from: None,
            nav_enabled: (false, false),
            nav_clicked: None,
            problem_counts: (0, 0),
            problems: Vec::new(),
            project: None,
            problems_clicked: false,
            indent_guides: true,
            minimap: false,
            minimap_scroll: None,
            suppress_shortcuts: false,
            new_editor: false,
            pop: None,
        }
    }

    /// The id of this pane's text widget.
    fn widget_id(&self) -> egui::Id {
        egui::Id::unique(EDITOR_ID).with(self.uid)
    }

    // ---- Editing operations (Edit menu, context menu, shortcuts) ----------

    /// Move the caret, highlight `start..end`, focus the editor so it scrolls
    /// the selection into view, and remember it in `self.caret`.
    pub fn set_selection(&mut self, ctx: &egui::Context, start: usize, end: usize) {
        let len = self.doc.char_len();
        let (start, end) = (start.min(len), end.min(len));
        let id = self.widget_id();
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(start),
                egui::text::CCursor::new(end),
            )));
        egui::TextEdit::store_state(ctx, id, state);
        ctx.memory_mut(|m| m.request_focus(id));
        // The new editor keeps its own cursor: tell it too.
        if let Some(pop) = &mut self.pop {
            pop.select(start, end);
        }
        self.caret = Caret {
            cursor: end,
            selection: (start != end).then_some((start, end)),
        };
    }

    pub fn select_all(&mut self, ctx: &egui::Context) {
        self.set_selection(ctx, 0, self.doc.char_len());
    }

    /// Copy the selection to the system clipboard. Returns false if nothing
    /// was selected.
    pub fn copy(&self, ctx: &egui::Context) -> bool {
        match self.selected_text() {
            Some(text) if !text.is_empty() => {
                ctx.copy_text(text);
                true
            }
            _ => false,
        }
    }

    pub fn cut(&mut self, ctx: &egui::Context) -> bool {
        if !self.copy(ctx) {
            return false;
        }
        self.replace_selection(ctx, "");
        true
    }

    /// Paste from the system clipboard at the caret (replacing a selection).
    pub fn paste(&mut self, ctx: &egui::Context) {
        let text = arboard::Clipboard::new().and_then(|mut c| c.get_text());
        match text {
            Ok(text) if !text.is_empty() => self.replace_selection(ctx, &text),
            Ok(_) => self.status = "Clipboard is empty".into(),
            Err(e) => self.status = format!("Clipboard: {e}"),
        }
    }

    /// Replace the selection (or insert at the caret) with `text`, as one
    /// undo step, and leave the caret after the inserted text.
    pub fn replace_selection(&mut self, ctx: &egui::Context, text: &str) {
        let (start, end) = self
            .caret
            .selection
            .unwrap_or((self.caret.cursor, self.caret.cursor));
        let edit = kognit_core::Edit::new(start, end, text);
        if let Err(e) = self.doc.apply(&edit) {
            self.status = format!("Edit failed: {e}");
            return;
        }
        self.sync_from_doc();
        let after = start + text.chars().count();
        self.set_selection(ctx, after, after);
    }

    /// Put the caret at the start of 1-based `line`.
    pub fn goto_line(&mut self, ctx: &egui::Context, line: usize) {
        let mut idx = 0;
        let mut current = 1;
        for (i, c) in self.doc.text().chars().enumerate() {
            if current == line {
                idx = i;
                break;
            }
            if c == '\n' {
                current += 1;
                idx = i + 1;
            }
        }
        if line > current {
            idx = self.doc.char_len();
        }
        self.set_selection(ctx, idx, idx);
        self.pending_scroll = Some(idx);
    }

    /// Select columns `start..end` (in characters, from 0) of 1-based
    /// `line`, scroll there and flash the line: a definition gone to.
    pub fn goto_span(&mut self, ctx: &egui::Context, line: usize, start: usize, end: usize) {
        self.goto_line(ctx, line);
        // `goto_line` put the cursor at the start of the line.
        let line_start = self.caret.cursor;
        let line_len = self
            .doc
            .text()
            .split('\n')
            .nth(line.saturating_sub(1))
            .map_or(0, |l| l.chars().count());
        let (start, end) = (start.min(line_len), end.min(line_len));
        self.set_selection(ctx, line_start + start, line_start + end);
    }

    /// Select the next (or previous) match of the find query, starting from
    /// the caret and wrapping around. Returns false if there is no match.
    pub fn find_next(&mut self, ctx: &egui::Context, backwards: bool) -> bool {
        let matches = self.find_matches();
        self.find.count = matches.len();
        if matches.is_empty() {
            return false;
        }
        let (sel_start, sel_end) = self
            .caret
            .selection
            .unwrap_or((self.caret.cursor, self.caret.cursor));
        let pick = if backwards {
            matches
                .iter()
                .rev()
                .find(|&&(s, _)| s < sel_start)
                .or_else(|| matches.last())
        } else {
            matches
                .iter()
                .find(|&&(s, _)| s >= sel_end || (s > sel_start && s < sel_end))
                .or_else(|| matches.first())
        };
        let &(s, e) = pick.expect("non-empty");
        self.set_selection(ctx, s, e);
        true
    }

    /// Char ranges of every occurrence of the query. Case-insensitive unless
    /// asked otherwise; compared char by char so multi-byte text is safe.
    fn find_matches(&self) -> Vec<(usize, usize)> {
        let query: Vec<char> = self.find.query.chars().collect();
        if query.is_empty() {
            return Vec::new();
        }
        let text: Vec<char> = self.doc.text().chars().collect();
        let eq = |a: char, b: char| {
            if self.find.case_sensitive {
                a == b
            } else {
                a.to_lowercase().eq(b.to_lowercase())
            }
        };
        let mut out = Vec::new();
        let mut i = 0;
        while i + query.len() <= text.len() {
            if text[i..i + query.len()]
                .iter()
                .zip(&query)
                .all(|(&a, &b)| eq(a, b))
            {
                out.push((i, i + query.len()));
                i += query.len();
            } else {
                i += 1;
            }
        }
        out
    }

    pub fn open_find(&mut self) {
        self.find.open = true;
        self.find.focus_box = true;
        if let Some(sel) = self.selected_text() {
            if !sel.contains('\n') && !sel.is_empty() {
                self.find.query = sel;
            }
        }
    }

    pub fn open_goto(&mut self) {
        self.goto.open = true;
        self.goto.input = self.line_of(self.caret.cursor).to_string();
    }

    /// The Find bar, drawn above the text when open.
    fn find_bar(&mut self, ui: &mut egui::Ui) {
        if !self.find.open {
            return;
        }
        let ctx = ui.ctx().clone();
        let mut close = false;
        ui.horizontal(|ui| {
            ui.label("Find");
            let box_response = ui.add(
                egui::TextEdit::singleline(&mut self.find.query)
                    .desired_width(240.0)
                    .hint_text("text to find"),
            );
            if self.find.focus_box {
                box_response.request_focus();
                self.find.focus_box = false;
            }
            if box_response.changed() {
                self.find.count = self.find_matches().len();
            }
            let enter = box_response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let shift = ui.input(|i| i.modifiers.shift);
            if (ui.button("Next").clicked() || (enter && !shift)) && !self.find_next(&ctx, false) {
                self.status = "No matches".into();
            }
            if (ui.button("Previous").clicked() || (enter && shift)) && !self.find_next(&ctx, true)
            {
                self.status = "No matches".into();
            }
            ui.checkbox(&mut self.find.case_sensitive, "Aa")
                .on_hover_text("Case sensitive");
            if !self.find.query.is_empty() {
                ui.weak(format!(
                    "{} match{}",
                    self.find.count,
                    if self.find.count == 1 { "" } else { "es" }
                ));
            }
            if ui.button("Close").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
        });
        if close {
            self.find.open = false;
        }
    }

    fn goto_dialog(&mut self, ctx: &egui::Context) {
        if !self.goto.open {
            return;
        }
        let mut go = false;
        let mut cancel = false;
        egui::Window::new("Go to line")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let r = ui.text_edit_singleline(&mut self.goto.input);
                r.request_focus();
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    go = true;
                }
                ui.horizontal(|ui| {
                    if ui.button("Go").clicked() {
                        go = true;
                    }
                    if ui.button("Cancel").clicked()
                        || ui.input(|i| i.key_pressed(egui::Key::Escape))
                    {
                        cancel = true;
                    }
                });
            });
        if go {
            if let Ok(n) = self.goto.input.trim().parse::<usize>() {
                self.jumped_from = Some(self.line_of(self.caret.cursor));
                self.goto_line(ctx, n.max(1));
            }
            self.goto.open = false;
        }
        if cancel {
            self.goto.open = false;
        }
    }

    /// Ctrl+F / Ctrl+G / F3 while the editor pane is visible.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, KeyboardShortcut, Modifiers};
        let find = KeyboardShortcut::new(Modifiers::COMMAND, Key::F);
        let goto = KeyboardShortcut::new(Modifiers::COMMAND, Key::G);
        let next = KeyboardShortcut::new(Modifiers::NONE, Key::F3);
        let prev = KeyboardShortcut::new(Modifiers::SHIFT, Key::F3);
        if ctx.input_mut(|i| i.consume_shortcut(&find)) {
            self.open_find();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&goto)) {
            self.open_goto();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&prev)) {
            self.find_next(ctx, true);
        } else if ctx.input_mut(|i| i.consume_shortcut(&next)) {
            self.find_next(ctx, false);
        }
    }

    /// The highlighted text, if any.
    pub fn selected_text(&self) -> Option<String> {
        let (a, b) = self.caret.selection?;
        Some(self.doc.text().chars().skip(a).take(b - a).collect())
    }

    /// What to look up for the cursor: the selection if it is short and on
    /// one line, else the word the cursor is in or next to (letters,
    /// digits and `_`). `None` on blank space.
    pub fn lookup_text(&self) -> Option<String> {
        if let Some(sel) = self.selected_text() {
            let sel = sel.trim().to_owned();
            if !sel.is_empty() && sel.chars().count() <= 80 && !sel.contains('\n') {
                return Some(sel);
            }
        }
        let chars: Vec<char> = self.doc.text().chars().collect();
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let at = self.caret.cursor.min(chars.len());
        // Walk left and right from the cursor while the characters are
        // part of a word. A cursor just after a word still finds it.
        let mut start = at;
        while start > 0 && is_word(chars[start - 1]) {
            start -= 1;
        }
        let mut end = at;
        while end < chars.len() && is_word(chars[end]) {
            end += 1;
        }
        (start < end).then(|| chars[start..end].iter().collect())
    }

    /// 1-based line number of a char index.
    pub fn line_of(&self, char_idx: usize) -> usize {
        1 + self
            .doc
            .text()
            .chars()
            .take(char_idx)
            .filter(|&c| c == '\n')
            .count()
    }

    pub fn set_document(&mut self, doc: Document) {
        self.text = doc.text().to_owned();
        self.mode = ViewMode::Edit;
        self.doc = doc;
        self.caret = Caret::default();
    }

    /// Call after anything changes `doc` from outside the text widget
    /// (AI edits, undo, redo) so the on-screen text matches.
    pub fn sync_from_doc(&mut self) {
        self.text = self.doc.text().to_owned();
    }

    pub fn is_markdown(&self) -> bool {
        matches!(language_for(self.doc.path()), "md" | "markdown")
    }

    /// Replace the whole text with `new_text` in one step that Undo takes
    /// back (a formatter's result). The cursor stays on its line and
    /// column where the new text has them. `ctx` moves the cursor of the
    /// document on screen; a tab in the background passes `None`.
    pub fn replace_text(&mut self, ctx: Option<&egui::Context>, new_text: &str) {
        if new_text == self.doc.text() {
            return;
        }
        // Where the cursor is now, as a line and a column (both from 0).
        let before: Vec<char> = self.doc.text().chars().take(self.caret.cursor).collect();
        let line = before.iter().filter(|&&c| c == '\n').count();
        let column = before.iter().rev().take_while(|&&c| c != '\n').count();
        // A step of its own for Undo: not merged with the typing before
        // it, nor with the typing after.
        self.doc.end_edit_group();
        let edit = kognit_core::Edit::replace_all(self.doc.char_len(), new_text);
        if self.doc.apply(&edit).is_err() {
            return;
        }
        self.doc.end_edit_group();
        self.sync_from_doc();
        // The same line and column in the new text, as a character index.
        let mut at = 0;
        for (number, text) in new_text.split('\n').enumerate() {
            let length = text.chars().count();
            if number == line {
                at += column.min(length);
                break;
            }
            at += length + 1; // the line and its line break
        }
        let at = at.min(self.doc.char_len());
        match ctx {
            Some(ctx) => self.set_selection(ctx, at, at),
            None => {
                self.caret = Caret {
                    cursor: at,
                    selection: None,
                }
            }
        }
    }

    pub fn save(&mut self) {
        match self.doc.save() {
            Ok(()) => self.status = format!("Saved {}", self.doc.title()),
            Err(e) => self.status = format!("Save failed: {e}"),
        }
    }

    /// Draw the pane. `read_only` locks the text while the agent is editing.
    pub fn ui(&mut self, ui: &mut egui::Ui, read_only: bool, branch: Option<&str>) {
        self.header_line(ui, read_only, branch);
        ui.add_space(6.0);
        if !read_only && !self.suppress_shortcuts {
            self.shortcuts(&ui.ctx().clone());
        }
        self.find_bar(ui);
        self.goto_dialog(&ui.ctx().clone());

        if self.doc.path().is_none() && self.text.is_empty() && self.doc.char_len() == 0 {
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                ui.heading("Kognit");
                ui.weak(
                    "Open a folder or file from the File menu,\nor just start typing and Save As.",
                );
                ui.add_space(20.0);
            });
        }

        match self.mode {
            ViewMode::Preview if self.is_markdown() => self.preview(ui),
            _ => self.text_edit(ui, read_only),
        }
    }

    /// The header line: primary information on the left (file, dirty dot,
    /// branch), secondary on the right (position, language, view toggle,
    /// Save). Colour is used only for what the AI is doing.
    fn header_line(&mut self, ui: &mut egui::Ui, read_only: bool, branch: Option<&str>) {
        let p = crate::theme::palette(ui.ctx());
        ui.horizontal(|ui| {
            ui.add_space(2.0);
            // Back and forward through the places jumped from (`nav.rs`).
            let (can_back, can_forward) = self.nav_enabled;
            if ui
                .add_enabled(can_back, egui::Button::new("←").small())
                .on_hover_text("Back to where you were before the last jump (Alt+Left)")
                .clicked()
            {
                self.nav_clicked = Some(false);
            }
            if ui
                .add_enabled(can_forward, egui::Button::new("→").small())
                .on_hover_text("Forward again (Alt+Right)")
                .clicked()
            {
                self.nav_clicked = Some(true);
            }
            let dirty = if self.doc.is_dirty() { " ●" } else { "" };
            ui.label(
                egui::RichText::new(format!("{}{dirty}", self.doc.title()))
                    .strong()
                    .color(p.text),
            );
            if let Some(b) = branch {
                ui.label(egui::RichText::new(format!(" {b}")).color(p.muted));
            }
            if read_only {
                ui.add_space(8.0);
                ui.spinner();
                ui.label(egui::RichText::new("Claude is editing").color(p.accent));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.doc.is_dirty() && !read_only && ui.small_button("Save").clicked() {
                    self.save();
                }
                if self.is_markdown() {
                    let label = match self.mode {
                        ViewMode::Edit => "Preview",
                        ViewMode::Preview => "Edit",
                    };
                    if ui.small_button(label).clicked() {
                        self.mode = match self.mode {
                            ViewMode::Edit => ViewMode::Preview,
                            ViewMode::Preview => ViewMode::Edit,
                        };
                    }
                }
                let lang = language_for(self.doc.path());
                if !lang.is_empty() {
                    ui.label(egui::RichText::new(lang).color(p.muted));
                }
                let (line, col) = self.line_col(self.caret.cursor);
                ui.label(egui::RichText::new(format!("Ln {line}, Col {col}")).color(p.muted));
                // What the last check found in this file; a click shows
                // the Problems tab. Nothing is drawn for a clean file.
                if let Some(text) = problem_summary(self.problem_counts) {
                    let (errors, _) = self.problem_counts;
                    let colour = if errors > 0 { p.err } else { p.warn };
                    if ui
                        .add(
                            egui::Label::new(egui::RichText::new(text).color(colour))
                                .sense(egui::Sense::click()),
                        )
                        .on_hover_text("From the last check. Click to see them in Problems.")
                        .clicked()
                    {
                        self.problems_clicked = true;
                    }
                }
            });
        });
    }

    /// 1-based line and column of a char offset.
    pub fn line_col(&self, char_idx: usize) -> (usize, usize) {
        let mut line = 1;
        let mut col = 1;
        for c in self.doc.text().chars().take(char_idx) {
            if c == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        (line, col)
    }

    fn text_edit(&mut self, ui: &mut egui::Ui, read_only: bool) {
        if self.new_editor {
            self.new_editor_ui(ui, read_only);
            return;
        }
        // Back to the old editor: the new one's cursor goes with it.
        self.pop = None;
        let language = language_for(self.doc.path()).to_owned();
        let palette = crate::theme::palette(ui.ctx());
        let mode = crate::theme::code_colors();
        let theme_key = crate::code_theme::theme_key(mode);
        let size = egui::TextStyle::Monospace.resolve(ui.style()).size;
        let id = self.widget_id();
        // Taken out of `self` for the frame: the layouter below needs it
        // while the widgets also call methods on `self` (context menu).
        let mut cache = self.hl_cache.take();

        // A "layouter" tells TextEdit how to turn text into coloured glyphs.
        // Ours runs syntect with a theme built from the palette, and keeps
        // the last job so an unchanged file is not re-highlighted each frame.
        let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            buf.as_str().hash(&mut h);
            language.hash(&mut h);
            theme_key.hash(&mut h);
            size.to_bits().hash(&mut h);
            let key = h.finish();
            let hit = matches!(&cache, Some((k, _)) if *k == key);
            let mut job = if hit {
                cache.as_ref().map(|(_, j)| j.clone()).unwrap_or_default()
            } else {
                let job =
                    crate::code_theme::highlight(buf.as_str(), &language, &palette, mode, size);
                cache = Some((key, job.clone()));
                job
            };
            job.wrap.max_width = wrap_width;
            ui.fonts_mut(|f| f.layout_job(job))
        };

        // The gutter: room for the line numbers, sized by the line count.
        let font = egui::FontId::monospace(size);
        let char_w = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let line_count = self.text.split('\n').count().max(1);
        let digits = line_count.to_string().len().max(2);
        let gutter = (digits as f32 + 1.5) * char_w;
        let muted = palette.muted;
        let pending_scroll = self.pending_scroll.take();
        if let Some(idx) = pending_scroll {
            self.flash = Some((idx, Instant::now()));
        }
        let flash = self.flash;

        // The minimap, when on, takes a strip at the right of the pane;
        // the text scrolls in the rest.
        let full = ui.available_rect_before_wrap();
        let map_width = if self.minimap { MINIMAP_WIDTH } else { 0.0 };
        let mut text_rect = full;
        text_rect.max.x -= map_width;
        let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
        // A click on the minimap last frame: scroll there now.
        if let Some(y) = self.minimap_scroll.take() {
            scroll = scroll.vertical_scroll_offset(y);
        }
        let scrolled = ui
            .scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
                scroll.show(ui, |ui| {
                    let avail = ui.available_size();
                    // egui's text box moves its cursor on any button's
                    // press, so a right-click would drop the selection the
                    // menu is for. Its state from before is put back below.
                    let right_press =
                        ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Secondary));
                    let before = egui::TextEdit::load_state(ui.ctx(), id);
                    let output = ui
                        .horizontal_top(|ui| {
                            ui.add_space(gutter);
                            egui::TextEdit::multiline(&mut self.text)
                                .id(id)
                                .code_editor()
                                .frame(egui::Frame::NONE)
                                .interactive(!read_only)
                                .desired_width(f32::INFINITY)
                                .min_size(egui::vec2((avail.x - gutter).max(0.0), avail.y))
                                .layouter(&mut layouter)
                                .show(ui)
                        })
                        .inner;
                    let response = output.response.response.clone();
                    if let Some(before) = before.filter(|_| right_press && response.hovered()) {
                        egui::TextEdit::store_state(ui.ctx(), id, before);
                    }
                    // A name for screen readers (egui's text box has none
                    // without a hint), the same as the new editor's.
                    ui.ctx()
                        .accesskit_node_builder(id, |node| node.set_label("Code"));

                    // Line numbers, right-aligned in the gutter, one per
                    // paragraph (a wrapped line keeps its number on its first
                    // row). Only the rows on screen are painted.
                    {
                        let clip = ui.clip_rect();
                        let painter = ui.painter();
                        let x_right = output.galley_pos.x - char_w * 0.75;
                        let mut line_no = 1usize;
                        let mut starts_line = true;
                        for row in &output.galley.rows {
                            if starts_line {
                                let y = output.galley_pos.y + row.pos.y;
                                if y + row.rect().height() >= clip.top() && y <= clip.bottom() {
                                    painter.text(
                                        egui::pos2(x_right, y),
                                        egui::Align2::RIGHT_TOP,
                                        line_no.to_string(),
                                        font.clone(),
                                        muted,
                                    );
                                }
                                line_no += 1;
                            }
                            starts_line = row.ends_with_newline;
                        }
                    }
                    // Indent guides: a faint vertical line at each level of
                    // indentation a line sits inside, so the eye can follow a
                    // block down the page. Code only: prose has no blocks.
                    if self.indent_guides && !matches!(language.as_str(), "md" | "txt") {
                        let lines: Vec<&str> = self.text.split('\n').collect();
                        let levels = guide_levels(&lines);
                        let unit = indent_unit(&lines);
                        let clip = ui.clip_rect();
                        let stroke = egui::Stroke::new(1.0, palette.border);
                        let painter = ui.painter();
                        // Rows and lines go together as for the line numbers:
                        // a wrapped line's rows all belong to one line.
                        let mut line = 0usize;
                        for row in &output.galley.rows {
                            let top = output.galley_pos.y + row.pos.y;
                            let bottom = top + row.rect().height();
                            if bottom >= clip.top() && top <= clip.bottom() {
                                let level_count = levels.get(line).copied().unwrap_or(0);
                                for level in 0..level_count {
                                    // Half a point in, so the line is crisp
                                    // and clear of the first character.
                                    let x =
                                        output.galley_pos.x + (level * unit) as f32 * char_w + 0.5;
                                    painter.line_segment(
                                        [egui::pos2(x, top), egui::pos2(x, bottom)],
                                        stroke,
                                    );
                                }
                            }
                            if row.ends_with_newline {
                                line += 1;
                            }
                        }
                    }
                    // Bring a requested caret into view (centred), now that the
                    // galley says where it is.
                    if let Some(idx) = pending_scroll {
                        let rect = output
                            .galley
                            .pos_from_cursor(egui::text::CCursor::new(idx))
                            .translate(output.galley_pos.to_vec2());
                        ui.scroll_to_rect(rect, Some(egui::Align::Center));
                        ui.ctx().request_repaint();
                    }
                    // The tint: a translucent band over the jumped-to row that
                    // fades out over a second and a half.
                    if let Some((idx, since)) = flash {
                        let row = output
                            .galley
                            .pos_from_cursor(egui::text::CCursor::new(idx))
                            .translate(output.galley_pos.to_vec2());
                        paint_flash(ui, row, since, palette.accent);
                    }

                    if response.changed() {
                        self.doc.set_text(&self.text);
                        self.last_change = Some(Instant::now());
                    }

                    // Right-click menu (shared with the new editor).
                    self.context_menu(ui, &response);

                    // Read the cursor/selection back out of the widget's state.
                    // egui keeps it even when the widget loses focus, so a
                    // selection survives clicking into the chat box.
                    if let Some(state) = egui::TextEdit::load_state(ui.ctx(), id) {
                        if let Some(range) = state.cursor.char_range() {
                            // egui wraps char positions in a `CharIndex` newtype;
                            // `.into()` unwraps it to a plain usize.
                            let a: usize = range.primary.index.into();
                            let b: usize = range.secondary.index.into();
                            let len = self.doc.char_len();
                            let (a, b) = (a.min(len), b.min(len));
                            self.caret = Caret {
                                cursor: a,
                                selection: (a != b).then(|| (a.min(b), a.max(b))),
                            };
                        }
                    }

                    // Close the undo group when typing pauses or focus leaves.
                    let idle = self
                        .last_change
                        .is_some_and(|t| t.elapsed() > TYPING_GROUP_IDLE);
                    if idle || response.lost_focus() {
                        self.doc.end_edit_group();
                        self.last_change = None;
                    }
                    if self.last_change.is_some() {
                        // Make sure we get a frame to notice the idle timeout.
                        ui.ctx().request_repaint_after(TYPING_GROUP_IDLE);
                    }
                })
            })
            .inner;
        self.hl_cache = cache;
        if self.minimap {
            let map_rect =
                egui::Rect::from_min_max(egui::pos2(text_rect.max.x, full.min.y), full.max);
            self.minimap_ui(ui, map_rect, &palette, &scrolled);
        }
        self.end_flash();
    }

    /// The flash is over: forget it.
    fn end_flash(&mut self) {
        if self
            .flash
            .is_some_and(|(_, since)| since.elapsed().as_secs_f32() >= FLASH_SECS)
        {
            self.flash = None;
        }
    }

    /// The new code editor (`pop_editor.rs`) in place of the text area.
    /// Kognit's text and cursor are kept in step with it each frame.
    fn new_editor_ui(&mut self, ui: &mut egui::Ui, read_only: bool) {
        let name = self
            .doc
            .path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "untitled".into());
        // A tab that now shows another file (an untitled tab reused) gets
        // a new editor, coloured for that file's language.
        if self.pop.as_ref().is_some_and(|p| p.name() != name) {
            self.pop = None;
        }
        if self.pop.is_none() {
            // egui-pop's highlighter takes an extension or a file name.
            let language = self
                .doc
                .path()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "txt".into());
            // Completion and hover: from the project's language server
            // when one is running, else the file's words. Not in prose
            // (Markdown, plain text), where a list popping up while you
            // write is in the way.
            let prose = matches!(
                self.doc
                    .path()
                    .and_then(|p| p.extension())
                    .and_then(|e| e.to_str()),
                None | Some("md" | "markdown" | "txt")
            );
            let assist = match &self.project {
                Some((root, runtime)) if !prose => {
                    let live = self
                        .doc
                        .path()
                        .and_then(|path| crate::lsp::Live::for_file(root, path));
                    let assist = crate::lsp_assist::LspAssist::new(
                        live,
                        Some(root.clone()),
                        runtime.clone(),
                    );
                    Some(Box::new(assist) as Box<dyn egui_pop_editors::assist::AssistProvider>)
                }
                _ => None,
            };
            let mut pop = crate::pop_editor::PopEditor::new(&name, &language, &self.text, assist);
            // Start where the old editor's cursor was.
            pop.select(self.caret.cursor, self.caret.cursor);
            self.pop = Some(pop);
        }
        // `set_selection` has told the new editor already; it scrolls
        // there. The line still flashes, as in the old editor.
        if let Some(idx) = self.pending_scroll.take() {
            self.flash = Some((idx, Instant::now()));
        }
        let Some(pop) = self.pop.as_mut() else {
            return;
        };
        pop.set_problems(&self.problems);
        let shown = pop.show(ui, &mut self.text, read_only);
        if shown.changed {
            self.doc.set_text(&self.text);
            self.last_change = Some(Instant::now());
        }
        self.caret = pop.caret();
        if shown.definition.is_some() {
            self.definition = shown.definition;
        }
        // The flash, on the cursor's row (a jump puts the cursor on the
        // line). The editor reports its cursor once it has the keyboard
        // and the line is in view, which can take a moment (it scrolls
        // there smoothly); the flash's clock starts then.
        match (&mut self.flash, shown.cursor) {
            (Some((_, since)), Some(cursor)) => {
                paint_flash(ui, cursor, *since, crate::theme::palette(ui.ctx()).accent);
            }
            (Some((_, since)), None) => *since = Instant::now(),
            _ => {}
        }
        self.end_flash();
        self.context_menu(ui, &shown.response);
        // While the right-click menu is open, egui-pop's hover box (what
        // the language server says of the word under the pointer) would
        // sit over it, as the pointer still rests on the word. An empty
        // layer over the editor, above it and below the menu, takes the
        // pointer: to egui-pop it has left, so the box closes.
        if shown.response.context_menu_opened() {
            let rect = shown.response.rect;
            egui::Area::new(shown.response.id.with("hover-shield"))
                .order(egui::Order::Middle)
                .fixed_pos(rect.min)
                .show(ui.ctx(), |ui| {
                    ui.allocate_exact_size(rect.size(), egui::Sense::hover());
                });
        }
        // As the old editor does: a pause in typing closes the undo group.
        if self
            .last_change
            .is_some_and(|t| t.elapsed() > TYPING_GROUP_IDLE)
        {
            self.doc.end_edit_group();
            self.last_change = None;
        }
    }

    /// The editor's right-click menu: Cut, Copy, Paste, Select All, Ask
    /// Claude about the selection, and the look-ups of the word at the
    /// cursor (as F1 and Shift+F12). Shared by both editors. Actions are
    /// run after the menu closes, since they need `&mut self`.
    fn context_menu(&mut self, ui: &egui::Ui, response: &egui::Response) {
        let mut action: Option<&str> = None;
        let has_selection = self.caret.selection.is_some();
        let has_word = self.lookup_text().is_some();
        response.context_menu(|ui| {
            if ui
                .add_enabled(has_selection, egui::Button::new("Cut"))
                .clicked()
            {
                action = Some("cut");
                ui.close();
            }
            if ui
                .add_enabled(has_selection, egui::Button::new("Copy"))
                .clicked()
            {
                action = Some("copy");
                ui.close();
            }
            if ui.button("Paste").clicked() {
                action = Some("paste");
                ui.close();
            }
            if ui.button("Select All").clicked() {
                action = Some("select_all");
                ui.close();
            }
            ui.separator();
            if ui
                .add_enabled(
                    has_selection,
                    egui::Button::new("Ask Claude about selection"),
                )
                .clicked()
            {
                action = Some("ask");
                ui.close();
            }
            ui.separator();
            let definition = egui::Button::new("Go to Definition").shortcut_text("F12");
            if ui.add_enabled(has_word, definition).clicked() {
                action = Some("definition");
                ui.close();
            }
            let web = egui::Button::new("Look Up in the Web Pane").shortcut_text("F1");
            if ui.add_enabled(has_word, web).clicked() {
                action = Some("web");
                ui.close();
            }
            let uses = egui::Button::new("Who Uses This?").shortcut_text("Shift+F12");
            if ui.add_enabled(has_word, uses).clicked() {
                action = Some("who_uses");
                ui.close();
            }
        });
        if let Some(a) = action {
            let ctx = ui.ctx().clone();
            match a {
                "cut" => {
                    self.cut(&ctx);
                }
                "copy" => {
                    self.copy(&ctx);
                }
                "paste" => self.paste(&ctx),
                "select_all" => self.select_all(&ctx),
                "ask" => self.ask_claude = self.selected_text(),
                "definition" => self.lookup = Some(Lookup::Definition),
                "web" => self.lookup = Some(Lookup::Web),
                "who_uses" => self.lookup = Some(Lookup::WhoUses),
                _ => {}
            }
        }
    }

    /// The minimap: the whole file drawn small in a strip, one thin bar
    /// per line as long as the line, with a box over the part on screen.
    /// A click or a drag scrolls the text there. `scrolled` is what the
    /// text's scroll area reported this frame: where it is and how tall
    /// the text is.
    fn minimap_ui<R>(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        palette: &crate::theme::Palette,
        scrolled: &egui::scroll_area::ScrollAreaOutput<R>,
    ) {
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, palette.surface);
        painter.line_segment(
            [rect.left_top(), rect.left_bottom()],
            egui::Stroke::new(1.0, palette.border),
        );
        let lines: Vec<&str> = self.text.split('\n').collect();
        let bands = minimap_bands(&lines, rect.height());
        if bands.is_empty() {
            return;
        }
        // Each line gets at most `MINIMAP_LINE` points of height; a file
        // too long for that is squeezed to fit the strip.
        let used = (lines.len() as f32 * MINIMAP_LINE).min(rect.height());
        let band_height = used / bands.len() as f32;
        // The strip's width stands for `MINIMAP_COLUMNS` columns of text.
        let column = (rect.width() - 6.0) / MINIMAP_COLUMNS as f32;
        let ink = palette.muted.gamma_multiply(0.45);
        for (i, (indent, end)) in bands.iter().enumerate() {
            if end <= indent {
                continue; // blank
            }
            let top = rect.top() + i as f32 * band_height;
            let bar = egui::Rect::from_min_max(
                egui::pos2(rect.left() + 3.0 + *indent as f32 * column, top),
                // At least a point tall, so single lines stay visible.
                egui::pos2(
                    rect.left() + 3.0 + *end as f32 * column,
                    top + band_height.max(1.0) - 0.5,
                ),
            );
            painter.rect_filled(bar, 0.0, ink);
        }
        // The part of the text on screen, as a box.
        let content = scrolled.content_size.y.max(1.0);
        let view = scrolled.inner_rect.height();
        let box_top = rect.top() + scrolled.state.clamped_offset().y / content * used;
        let box_height = (view / content * used).clamp(8.0, rect.height());
        let window = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 1.0, box_top),
            egui::vec2(rect.width() - 1.0, box_height),
        );
        painter.rect_filled(window, 0.0, palette.accent.gamma_multiply(0.18));
        // A click or a drag: put the middle of the screen at that place.
        let response = ui.interact(
            rect,
            self.widget_id().with("minimap"),
            egui::Sense::click_and_drag(),
        );
        if response.clicked() || response.dragged() {
            if let Some(pos) = response.interact_pointer_pos() {
                let place = ((pos.y - rect.top()) / used).clamp(0.0, 1.0);
                let target = (place * content - view / 2.0).clamp(0.0, (content - view).max(0.0));
                self.minimap_scroll = Some(target);
                ui.ctx().request_repaint();
            }
        }
    }

    fn preview(&mut self, ui: &mut egui::Ui) {
        let base = self
            .doc
            .path()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf);
        let md = match &base {
            Some(dir) => absolutize_image_links(&self.text, dir),
            None => self.text.clone(),
        };
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mode = crate::theme::code_colors();
                crate::code_theme::ensure_markdown_theme(
                    &mut self.md_cache,
                    &mut self.md_theme_key,
                    crate::code_theme::theme_key(mode),
                    mode,
                );
                CommonMarkViewer::new()
                    .syntax_theme_dark(crate::code_theme::DARK_TM)
                    .syntax_theme_light(crate::code_theme::LIGHT_TM)
                    .show(ui, &mut self.md_cache, &md);
            });
    }
}

/// Map a file extension to the token syntect uses to pick a grammar.
pub fn language_for(path: Option<&Path>) -> &'static str {
    let ext = path
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "rs" => "rs",
        "js" | "mjs" | "cjs" => "js",
        "ts" => "ts",
        "py" => "py",
        "md" | "markdown" => "md",
        "toml" => "toml",
        "json" => "json",
        "html" | "htm" => "html",
        "css" => "css",
        "sh" | "bash" => "sh",
        "c" => "c",
        "cpp" | "cc" | "hpp" | "h" => "cpp",
        "yaml" | "yml" => "yaml",
        "xml" | "qml" => "xml",
        _ => "txt",
    }
}

/// The minimap's width in points, the most height one line gets in it,
/// and how many columns of text its width stands for (longer lines are
/// cut there).
const MINIMAP_WIDTH: f32 = 72.0;
const MINIMAP_LINE: f32 = 2.0;
const MINIMAP_COLUMNS: usize = 110;

/// What the minimap draws: for each band, from top to bottom, the column
/// its bar starts at (the indentation) and ends at (the line's length).
/// A band is one line while the file fits the strip at one point per
/// line; a longer file has several lines to a band, drawn as the least
/// indentation and the greatest length among them.
fn minimap_bands(lines: &[&str], height: f32) -> Vec<(usize, usize)> {
    let count = lines.len();
    // No more bands than whole points of height, and none for no room.
    let bands = count.min(height.max(0.0) as usize);
    let mut out = Vec::with_capacity(bands);
    for b in 0..bands {
        // The lines of band `b`: an even share of the file.
        let from = b * count / bands;
        let to = ((b + 1) * count / bands).max(from + 1);
        let (mut indent, mut end) = (usize::MAX, 0);
        for line in &lines[from..to.min(count)] {
            if let Some(columns) = indent_columns(line) {
                indent = indent.min(columns);
                // Bytes, not characters: close enough for a picture, and
                // it costs nothing to ask.
                end = end.max(columns + line.trim().len());
            }
        }
        out.push(if end == 0 {
            (0, 0) // only blank lines
        } else {
            (indent.min(MINIMAP_COLUMNS), end.min(MINIMAP_COLUMNS))
        });
    }
    out
}

/// How many columns a tab takes in the editor (egui lays one out as four
/// spaces).
const TAB_COLUMNS: usize = 4;

/// The indentation of `line` in columns, or `None` for a blank line (which
/// has no indentation of its own: see `guide_levels`).
fn indent_columns(line: &str) -> Option<usize> {
    let mut columns = 0;
    for c in line.chars() {
        match c {
            ' ' => columns += 1,
            '\t' => columns += TAB_COLUMNS,
            '\r' => {}
            _ => return Some(columns),
        }
    }
    None // only white space
}

/// How many columns one level of indentation is in this text: 2 for code
/// indented by two spaces, else 4 (four spaces, or tabs). Found from the
/// least-indented lines near the top, which is where it shows.
fn indent_unit(lines: &[&str]) -> usize {
    let smallest = lines
        .iter()
        .take(400)
        .filter(|l| !l.starts_with('\t'))
        .filter_map(|l| indent_columns(l))
        .filter(|&c| c > 0)
        .min();
    match smallest {
        Some(2) | Some(3) => 2,
        _ => 4,
    }
}

/// For each line, how many indent guides to draw on it: one per level of
/// indentation it sits inside. A blank line takes the smaller count of
/// the lines around it, so a guide runs unbroken through a gap in a block
/// but stops where the block ends.
fn guide_levels(lines: &[&str]) -> Vec<usize> {
    let unit = indent_unit(lines);
    let own: Vec<Option<usize>> = lines
        .iter()
        .map(|l| indent_columns(l).map(|c| c / unit))
        .collect();
    // For blank lines: the level of the nearest line with text below...
    let mut below = vec![0; own.len()];
    let mut next = 0;
    for i in (0..own.len()).rev() {
        if let Some(level) = own[i] {
            next = level;
        }
        below[i] = next;
    }
    // ...and above, taking the smaller of the two.
    let mut levels = Vec::with_capacity(own.len());
    let mut previous = 0;
    for (i, level) in own.iter().enumerate() {
        match level {
            Some(level) => {
                previous = *level;
                levels.push(*level);
            }
            None => levels.push(previous.min(below[i])),
        }
    }
    levels
}

/// The header line's problem count: "2 errors, 1 warning", or `None`
/// when the file has neither.
pub fn problem_summary((errors, warnings): (usize, usize)) -> Option<String> {
    // "1 error" but "2 errors".
    let count = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    match (errors, warnings) {
        (0, 0) => None,
        (e, 0) => Some(count(e, "error")),
        (0, w) => Some(count(w, "warning")),
        (e, w) => Some(format!("{}, {}", count(e, "error"), count(w, "warning"))),
    }
}

/// The words to put in front of a look-up from a file of this kind, so a
/// web search for `retain` in a `.rs` file finds Rust's. Empty for prose
/// and unknown kinds, where the word is searched as it is.
pub fn lookup_prefix(path: Option<&Path>) -> &'static str {
    let ext = path
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "rs" => "rust",
        "py" => "python",
        "js" | "mjs" | "cjs" => "javascript",
        "ts" => "typescript",
        "gd" => "godot gdscript",
        "c" => "c language",
        "cpp" | "cc" | "hpp" | "h" => "c++",
        "sh" | "bash" => "bash",
        "html" | "htm" => "html",
        "css" => "css",
        "toml" => "toml",
        "go" => "golang",
        "java" => "java",
        "lua" => "lua",
        _ => "",
    }
}

/// Rewrite relative image links `![alt](images/cat.png)` into absolute
/// `file://` URIs so the preview finds pictures next to the document rather
/// than next to the executable.
pub fn absolutize_image_links(md: &str, base_dir: &Path) -> String {
    let mut out = String::with_capacity(md.len());
    let mut rest = md;
    while let Some(start) = rest.find("![") {
        // Copy everything up to the image marker.
        out.push_str(&rest[..start]);
        let after_bang = &rest[start..];
        // Find the `](` that separates alt text from the URL, then the `)`.
        let Some(paren) = after_bang.find("](") else {
            out.push_str(after_bang);
            return out;
        };
        let url_start = paren + 2;
        let Some(close_rel) = after_bang[url_start..].find(')') else {
            out.push_str(after_bang);
            return out;
        };
        let url = &after_bang[url_start..url_start + close_rel];
        let is_remote_or_absolute =
            url.contains("://") || url.starts_with('/') || url.starts_with("data:");
        out.push_str(&after_bang[..url_start]);
        if is_remote_or_absolute || url.is_empty() {
            out.push_str(url);
        } else {
            let abs = base_dir.join(url);
            out.push_str(&format!("file://{}", abs.display()));
        }
        out.push(')');
        rest = &after_bang[url_start + close_rel + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_images_become_file_uris() {
        let md = "# Hi\n![cat](img/cat.png) and ![web](https://x/y.png) and ![abs](/tmp/z.png)";
        let out = absolutize_image_links(md, Path::new("/home/me/notes"));
        assert_eq!(
            out,
            "# Hi\n![cat](file:///home/me/notes/img/cat.png) and ![web](https://x/y.png) and ![abs](/tmp/z.png)"
        );
    }

    #[test]
    fn unterminated_link_is_left_alone() {
        let md = "![broken](nope";
        assert_eq!(absolutize_image_links(md, Path::new("/d")), md);
    }
}

#[cfg(test)]
mod op_tests {
    use super::*;

    fn pane(text: &str) -> (EditorPane, egui::Context) {
        let mut p = EditorPane::new();
        p.set_document(Document::from_text(text));
        (p, egui::Context::default())
    }

    #[test]
    fn select_all_and_replace_selection() {
        let (mut p, ctx) = pane("hello world");
        p.select_all(&ctx);
        assert_eq!(p.caret.selection, Some((0, 11)));
        assert_eq!(p.selected_text().as_deref(), Some("hello world"));
        p.replace_selection(&ctx, "bye");
        assert_eq!(p.doc.text(), "bye");
        assert_eq!(p.caret.cursor, 3);
        assert!(p.doc.can_undo(), "replace is one undo step");
    }

    #[test]
    fn lookup_text_is_the_selection_or_the_word_at_the_cursor() {
        let (mut p, ctx) = pane("let total_count = items.len();\n\n");
        // In the middle of a word, and just after one.
        p.set_selection(&ctx, 6, 6);
        assert_eq!(p.lookup_text().as_deref(), Some("total_count"));
        p.set_selection(&ctx, 15, 15);
        assert_eq!(p.lookup_text().as_deref(), Some("total_count"));
        // A short selection wins, so `items.len` can be looked up whole.
        p.set_selection(&ctx, 18, 27);
        assert_eq!(p.lookup_text().as_deref(), Some("items.len"));
        // On blank space there is nothing to look up.
        let end = p.doc.char_len();
        p.set_selection(&ctx, end, end);
        assert_eq!(p.lookup_text(), None);
        assert_eq!(lookup_prefix(Some(Path::new("a/b.rs"))), "rust");
        assert_eq!(lookup_prefix(Some(Path::new("notes.md"))), "");
        assert_eq!(lookup_prefix(None), "");
        // The header's problem count.
        assert_eq!(problem_summary((0, 0)), None);
        assert_eq!(problem_summary((1, 0)).as_deref(), Some("1 error"));
        assert_eq!(problem_summary((0, 3)).as_deref(), Some("3 warnings"));
        assert_eq!(
            problem_summary((2, 1)).as_deref(),
            Some("2 errors, 1 warning")
        );
    }

    #[test]
    fn indent_guides_follow_blocks_through_blank_lines() {
        let code = "fn a() {\n    if x {\n        y();\n\n        z();\n    }\n\n}\n\tw();\n";
        let lines: Vec<&str> = code.split('\n').collect();
        assert_eq!(indent_unit(&lines), 4);
        // fn, if, y, (blank inside the if), z, }, (blank before the last
        // brace: the block has ended), }, a tab-indented line, the end.
        assert_eq!(guide_levels(&lines), [0, 1, 2, 2, 2, 1, 0, 0, 1, 0]);
        // Two-space code has guides every two columns.
        let two: Vec<&str> = "a:\n  b:\n    c: 1\n".split('\n').collect();
        assert_eq!(indent_unit(&two), 2);
        assert_eq!(guide_levels(&two), [0, 1, 2, 0]);
        assert_eq!(indent_columns("  \t x"), Some(7));
        // The minimap: a band per line while there is room...
        let lines = ["fn a() {", "    body();", "", "}"];
        assert_eq!(
            minimap_bands(&lines, 100.0),
            [(0, 8), (4, 11), (0, 0), (0, 1)]
        );
        // ...and several lines to a band when there is not: the least
        // indentation and the greatest length of each pair.
        assert_eq!(minimap_bands(&lines, 2.0), [(0, 11), (0, 1)]);
        assert!(minimap_bands(&lines, 0.0).is_empty());
        assert_eq!(indent_columns("   "), None);
    }

    #[test]
    fn goto_line_lands_on_line_start() {
        let (mut p, ctx) = pane("one\ntwo\nthree\n");
        p.goto_line(&ctx, 2);
        assert_eq!(p.caret.cursor, 4);
        assert_eq!(p.line_of(p.caret.cursor), 2);
        p.goto_line(&ctx, 99);
        assert_eq!(p.caret.cursor, p.doc.char_len(), "past the end clamps");
    }

    #[test]
    fn find_next_wraps_and_respects_case() {
        let (mut p, ctx) = pane("Cat cat CAT dog");
        p.find.query = "cat".into();
        assert!(p.find_next(&ctx, false));
        assert_eq!(p.caret.selection, Some((0, 3)));
        assert!(p.find_next(&ctx, false));
        assert_eq!(p.caret.selection, Some((4, 7)));
        assert!(p.find_next(&ctx, false));
        assert_eq!(p.caret.selection, Some((8, 11)));
        assert!(p.find_next(&ctx, false));
        assert_eq!(p.caret.selection, Some((0, 3)), "wrapped around");
        assert!(p.find_next(&ctx, true));
        assert_eq!(p.caret.selection, Some((8, 11)), "backwards wraps too");

        p.find.case_sensitive = true;
        assert_eq!(p.find_matches(), vec![(4, 7)]);
        p.find.query = "zebra".into();
        assert!(!p.find_next(&ctx, false));
    }
}

/// The editor pane driven as a user would (egui_kittest), with the old
/// editor and the new one: the right-click menu, Go to line's flash.
#[cfg(test)]
mod pane_tests {
    use super::*;
    use egui_kittest::kittest::{NodeT, Queryable};
    use egui_kittest::Harness;

    fn pane(text: &str, new_editor: bool) -> Harness<'static, EditorPane> {
        let mut p = EditorPane::new();
        p.set_document(Document::from_text(text));
        p.new_editor = new_editor;
        let mut h = Harness::builder()
            .with_size(egui::vec2(600.0, 400.0))
            // Kognit's fonts, for the symbols its header line draws.
            .with_context_setup(|ctx| {
                crate::fonts::install_fonts(ctx);
            })
            .build_ui_state(|ui, p: &mut EditorPane| p.ui(ui, false, None), p);
        h.run_steps(3);
        h
    }

    /// Right-click the text area, then pick `item` from the menu.
    fn pick(h: &mut Harness<'_, EditorPane>, item: &str) {
        h.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click_secondary();
        h.run_steps(3);
        h.get_by_label_contains(item).click();
        h.run_steps(3);
    }

    #[test]
    fn the_right_click_menu_works_in_both_editors() {
        for new_editor in [false, true] {
            let mut h = pane("print('hi')\n", new_editor);
            // With nothing selected, what needs a selection is greyed out.
            h.get_by_role(egui::accesskit::Role::MultilineTextInput)
                .click_secondary();
            h.run_steps(3);
            for item in ["Cut", "Copy", "Ask Claude about selection"] {
                assert!(
                    h.get_by_label(item).accesskit_node().is_disabled(),
                    "{item}"
                );
            }
            assert!(!h.get_by_label("Paste").accesskit_node().is_disabled());
            h.key_press(egui::Key::Escape);
            h.run_steps(3);

            pick(&mut h, "Select All");
            assert_eq!(
                h.state().caret.selection,
                Some((0, 12)),
                "new: {new_editor}"
            );
            pick(&mut h, "Ask Claude about selection");
            assert_eq!(
                h.state_mut().ask_claude.take().as_deref(),
                Some("print('hi')\n")
            );
            // Cut takes the selection out of the document. (egui's text box
            // lets its selection go when it loses the keyboard, as it does
            // to the menu, so the old editor's is made again first.)
            pick(&mut h, "Select All");
            pick(&mut h, "Cut");
            assert_eq!(h.state().doc.text(), "", "new: {new_editor}");
            // Nothing left to look up; paste the code back and there is.
            h.get_by_role(egui::accesskit::Role::MultilineTextInput)
                .click_secondary();
            h.run_steps(3);
            assert!(h
                .get_by_label_contains("Look Up in the Web Pane")
                .accesskit_node()
                .is_disabled());
            h.key_press(egui::Key::Escape);
            h.run_steps(3);
            // (A copy of the context first: `state_mut` borrows the harness.)
            let ctx = h.ctx.clone();
            h.state_mut().replace_selection(&ctx, "print('hi')\n");
            h.state_mut().set_selection(&ctx, 2, 2);
            h.run_steps(3);
            pick(&mut h, "Look Up in the Web Pane");
            assert_eq!(h.state_mut().lookup.take(), Some(Lookup::Web));
            pick(&mut h, "Who Uses This?");
            assert_eq!(h.state_mut().lookup.take(), Some(Lookup::WhoUses));
            assert_eq!(h.state().lookup_text().as_deref(), Some("print"));
        }
    }

    /// Every shape painted in the last frame, nested ones too.
    fn painted(h: &Harness<'_, EditorPane>) -> Vec<egui::Shape> {
        fn flatten(shape: &egui::Shape, out: &mut Vec<egui::Shape>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| flatten(s, out)),
                other => out.push(other.clone()),
            }
        }
        let mut out = Vec::new();
        for clipped in &h.output().shapes {
            flatten(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn go_to_line_flashes_the_line_in_both_editors() {
        let text: String = (1..=80).map(|n| format!("line {n}\n")).collect();
        for new_editor in [false, true] {
            let mut h = pane(&text, new_editor);
            let ctx = h.ctx.clone();
            h.state_mut().goto_line(&ctx, 40);
            let accent = crate::theme::palette(&ctx).accent;
            // The flash: a band tinted with the accent, see-through.
            let is_flash = |c: egui::Color32| {
                let f = c.a() as f32 / 255.0;
                c.a() > 0
                    && c.a() < 80
                    && (c.r() as f32 - accent.r() as f32 * f).abs() <= 2.0
                    && (c.b() as f32 - accent.b() as f32 * f).abs() <= 2.0
            };
            // The new editor scrolls there smoothly and takes the keyboard
            // a frame later, so give it some frames.
            let mut band = None;
            for _ in 0..40 {
                h.step();
                band = painted(&h).iter().find_map(|s| match s {
                    egui::Shape::Rect(r) if is_flash(r.fill) => Some(r.rect),
                    _ => None,
                });
                if band.is_some() {
                    break;
                }
            }
            let band = band.unwrap_or_else(|| panic!("no flash (new editor: {new_editor})"));
            if new_editor {
                // On line 40's row: egui-pop draws each line by itself.
                let row = painted(&h)
                    .iter()
                    .find_map(|s| match s {
                        egui::Shape::Text(t) if t.galley.text() == "line 40" => Some(t.pos.y),
                        _ => None,
                    })
                    .expect("line 40 on screen");
                assert!(
                    band.top() <= row && row < band.bottom(),
                    "{band:?} at {row}"
                );
            }
            assert_eq!(h.state().caret.cursor, text.find("line 40").unwrap());
        }
    }

    #[test]
    fn the_right_click_menu_hides_the_new_editors_hover() {
        // egui-pop closes its hover box when the pointer leaves the editor;
        // while the menu is open, a layer over the editor takes the pointer.
        let mut h = pane("print('hi')\n", true);
        let editor = h
            .get_by_role(egui::accesskit::Role::MultilineTextInput)
            .rect();
        let corner = editor.max - egui::vec2(10.0, 10.0);
        let layer_at = |h: &Harness<'_, EditorPane>| h.ctx.layer_id_at(corner).map(|l| l.order);
        assert_eq!(
            layer_at(&h),
            Some(egui::Order::Background),
            "the editor's own"
        );
        h.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click_secondary();
        h.run_steps(3);
        assert_eq!(
            layer_at(&h),
            Some(egui::Order::Middle),
            "covered while the menu is open"
        );
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert_eq!(
            layer_at(&h),
            Some(egui::Order::Background),
            "uncovered after"
        );
    }
}
