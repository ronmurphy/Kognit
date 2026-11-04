//! The editor pane: a syntax-highlighted text area, or a Markdown preview.

use std::path::Path;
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

/// Stable widget id so we can read the text widget's state back each frame.
const EDITOR_ID: &str = "kognit_main_editor";

pub struct EditorPane {
    pub doc: Document,
    /// Mirror of `doc.text()` that egui's TextEdit can mutate directly.
    /// After each frame we push changes back into `doc`.
    text: String,
    pub mode: ViewMode,
    last_change: Option<Instant>,
    md_cache: CommonMarkCache,
    pub status: String,
    /// Cursor and selection as of the last frame.
    pub caret: Caret,
}

impl EditorPane {
    pub fn new() -> Self {
        Self {
            doc: Document::new(),
            text: String::new(),
            mode: ViewMode::Edit,
            last_change: None,
            md_cache: CommonMarkCache::default(),
            status: String::new(),
            caret: Caret::default(),
        }
    }

    /// The highlighted text, if any.
    pub fn selected_text(&self) -> Option<String> {
        let (a, b) = self.caret.selection?;
        Some(self.doc.text().chars().skip(a).take(b - a).collect())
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

    pub fn save(&mut self) {
        match self.doc.save() {
            Ok(()) => self.status = format!("Saved {}", self.doc.title()),
            Err(e) => self.status = format!("Save failed: {e}"),
        }
    }

    /// Draw the pane. `read_only` locks the text while the agent is editing.
    pub fn ui(&mut self, ui: &mut egui::Ui, read_only: bool) {
        self.toolbar(ui, read_only);
        ui.separator();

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

    fn toolbar(&mut self, ui: &mut egui::Ui, read_only: bool) {
        ui.horizontal(|ui| {
            let dirty = if self.doc.is_dirty() { " ●" } else { "" };
            ui.strong(format!("{}{dirty}", self.doc.title()));
            if read_only {
                ui.spinner();
                ui.weak("Claude is editing…");
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.is_markdown() {
                    ui.selectable_value(&mut self.mode, ViewMode::Preview, "Preview");
                    ui.selectable_value(&mut self.mode, ViewMode::Edit, "Edit");
                    ui.separator();
                }
                if ui
                    .add_enabled(self.doc.can_redo() && !read_only, egui::Button::new("Redo"))
                    .clicked()
                {
                    self.doc.redo();
                    self.sync_from_doc();
                }
                if ui
                    .add_enabled(self.doc.can_undo() && !read_only, egui::Button::new("Undo"))
                    .on_hover_text("Undo the last edit group (Ctrl+Z inside the text also works)")
                    .clicked()
                {
                    self.doc.undo();
                    self.sync_from_doc();
                }
                if ui
                    .add_enabled(self.doc.is_dirty() && !read_only, egui::Button::new("Save"))
                    .clicked()
                {
                    self.save();
                }
            });
        });
    }

    fn text_edit(&mut self, ui: &mut egui::Ui, read_only: bool) {
        let language = language_for(self.doc.path()).to_owned();
        let theme = egui_extras::syntax_highlighting::CodeTheme::from_memory(ui.ctx(), ui.style());

        // A "layouter" tells TextEdit how to turn text into coloured glyphs.
        // We hand the job to egui_extras, which uses syntect under the hood.
        let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
            let mut job = egui_extras::syntax_highlighting::highlight(
                ui.ctx(),
                ui.style(),
                &theme,
                buf.as_str(),
                &language,
            );
            job.wrap.max_width = wrap_width;
            ui.fonts_mut(|f| f.layout_job(job))
        };

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // One fixed id for the whole app (there is only one editor).
                let id = egui::Id::unique(EDITOR_ID);
                let response = ui.add_sized(
                    ui.available_size(),
                    egui::TextEdit::multiline(&mut self.text)
                        .id(id)
                        .code_editor()
                        .interactive(!read_only)
                        .desired_width(f32::INFINITY)
                        .layouter(&mut layouter),
                );

                if response.changed() {
                    self.doc.set_text(&self.text);
                    self.last_change = Some(Instant::now());
                }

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
            });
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
                CommonMarkViewer::new().show(ui, &mut self.md_cache, &md);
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
