//! A text document with a path, a dirty flag, and undo/redo.

use std::path::{Path, PathBuf};

use crate::edit::{Edit, EditError};

/// The document the editor is working on.
///
/// The text lives in a plain `String` for now. That is deliberate: egui's
/// built-in text widget needs a contiguous `&str`, and a `String` is the
/// simplest thing that works. When Kognit grows its own text view, this
/// field becomes a rope (see `ARCHITECTURE.md`) and nothing outside this
/// module has to change, because callers only ever go through the methods.
#[derive(Debug, Default)]
pub struct Document {
    path: Option<PathBuf>,
    content: String,
    /// Edits that undo the most recent changes, newest last.
    undo_stack: Vec<Edit>,
    /// Edits that redo changes we just undid, newest last.
    redo_stack: Vec<Edit>,
    /// True when `content` differs from what is on disk.
    dirty: bool,
    /// True while a run of `set_text` calls (i.e. typing) is being merged
    /// into a single undo entry. See `set_text` and `end_edit_group`.
    group_open: bool,
}

impl Document {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_text(text: impl Into<String>) -> Self {
        Self {
            content: text.into(),
            ..Self::default()
        }
    }

    /// An empty document that will be saved to `path`. Used for files that
    /// don't exist yet (nothing is written until `save`).
    pub fn with_path(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
            ..Self::default()
        }
    }

    /// Read a file from disk into a new document.
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = path.as_ref();
        let content = std::fs::read_to_string(path)?;
        Ok(Self {
            path: Some(path.to_path_buf()),
            content,
            ..Self::default()
        })
    }

    /// Change where the document will be saved (e.g. after a rename on disk).
    pub fn set_path(&mut self, path: impl Into<PathBuf>) {
        self.path = Some(path.into());
    }

    /// Write to the document's path. Errors if it has no path yet. Creates
    /// missing parent folders, so a new file in a new folder just works.
    pub fn save(&mut self) -> std::io::Result<()> {
        let path = self.path.clone().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "document has no path")
        })?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        std::fs::write(&path, &self.content)?;
        self.dirty = false;
        Ok(())
    }

    pub fn save_as(&mut self, path: impl Into<PathBuf>) -> std::io::Result<()> {
        self.path = Some(path.into());
        self.save()
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Display name: file name, or "untitled".
    pub fn title(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".to_owned())
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn char_len(&self) -> usize {
        self.content.chars().count()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Apply an edit and record it so it can be undone.
    pub fn apply(&mut self, edit: &Edit) -> Result<(), EditError> {
        self.end_edit_group(); // an explicit edit is its own undo step
        let inverse = edit.apply(&mut self.content)?;
        self.undo_stack.push(inverse);
        self.redo_stack.clear(); // a new edit forks history; old redos are gone
        self.dirty = true;
        Ok(())
    }

    /// Replace the entire text. Used by the GUI text widget, which hands us
    /// the whole buffer after each keystroke.
    ///
    /// Consecutive calls are merged into ONE undo entry until
    /// [`end_edit_group`](Self::end_edit_group) is called (the GUI calls it
    /// when you pause typing or the editor loses focus). Without this, every
    /// keystroke would push a full copy of the document onto the undo stack.
    pub fn set_text(&mut self, new_text: &str) {
        if new_text == self.content {
            return;
        }
        let new_len = new_text.chars().count();
        if self.group_open {
            if let Some(prev) = self.undo_stack.pop() {
                // `prev` restores the text from *before* this typing run began.
                // Keep that original text, but re-target the range to cover
                // the new content, so one undo jumps all the way back.
                self.content = new_text.to_owned();
                self.undo_stack.push(Edit::new(0, new_len, prev.text));
                self.dirty = true;
                return;
            }
        }
        let edit = Edit::replace_all(self.char_len(), new_text);
        // `apply` can only fail on bad indices, and replace_all is always in bounds.
        let inverse = edit
            .apply(&mut self.content)
            .expect("replace_all is always in bounds");
        self.undo_stack.push(inverse);
        self.redo_stack.clear();
        self.dirty = true;
        self.group_open = true;
    }

    /// Close the current typing run so the next `set_text` starts a new undo entry.
    pub fn end_edit_group(&mut self) {
        self.group_open = false;
    }

    /// Mark the current text as the on-disk version (e.g. after loading).
    pub fn mark_clean(&mut self) {
        self.dirty = false;
    }

    /// Mark the document as having unsaved content (e.g. its file vanished).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn undo(&mut self) -> bool {
        self.end_edit_group();
        let Some(inverse) = self.undo_stack.pop() else {
            return false;
        };
        let redo = inverse
            .apply(&mut self.content)
            .expect("undo edits were valid when recorded");
        self.redo_stack.push(redo);
        self.dirty = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(redo) = self.redo_stack.pop() else {
            return false;
        };
        let undo = redo
            .apply(&mut self.content)
            .expect("redo edits were valid when recorded");
        self.undo_stack.push(undo);
        self.dirty = true;
        true
    }

    /// Build an edit that replaces exactly one occurrence of `old` with `new`.
    ///
    /// This is the operation an LLM is best at: "change *this* text to *that*".
    /// Requiring the match to be unique protects against the model changing
    /// the wrong one of several identical lines. Nothing is applied here; the
    /// caller decides whether to [`apply`](Self::apply) the returned edit.
    pub fn find_replace_edit(&self, old: &str, new: &str) -> Result<Edit, EditError> {
        if old.is_empty() {
            return Err(EditError::NotFound);
        }
        let count = self.content.matches(old).count();
        match count {
            0 => Err(EditError::NotFound),
            1 => {
                let byte_start = self.content.find(old).expect("count was 1");
                // Convert the byte offset back into a char offset.
                let start = self.content[..byte_start].chars().count();
                let end = start + old.chars().count();
                Ok(Edit::new(start, end, new))
            }
            n => Err(EditError::Ambiguous { count: n }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_round_trip() {
        let mut doc = Document::from_text("one two three");
        doc.apply(&Edit::new(4, 7, "2")).unwrap();
        assert_eq!(doc.text(), "one 2 three");
        assert!(doc.is_dirty());

        assert!(doc.undo());
        assert_eq!(doc.text(), "one two three");
        assert!(doc.redo());
        assert_eq!(doc.text(), "one 2 three");
        assert!(!doc.redo(), "nothing left to redo");
    }

    #[test]
    fn new_edit_clears_redo() {
        let mut doc = Document::from_text("abc");
        doc.apply(&Edit::insert(3, "d")).unwrap();
        doc.undo();
        assert!(doc.can_redo());
        doc.apply(&Edit::insert(0, "z")).unwrap();
        assert!(!doc.can_redo());
    }

    #[test]
    fn find_replace_requires_unique_match() {
        let doc = Document::from_text("let x = 1;\nlet y = 1;\n");
        assert_eq!(
            doc.find_replace_edit("= 1;", "= 2;"),
            Err(EditError::Ambiguous { count: 2 })
        );
        assert_eq!(doc.find_replace_edit("nope", "x"), Err(EditError::NotFound));
        let e = doc.find_replace_edit("let y", "let z").unwrap();
        assert_eq!(e, Edit::new(11, 16, "let z"));
    }

    #[test]
    fn set_text_is_undoable() {
        let mut doc = Document::from_text("old");
        doc.set_text("new");
        assert_eq!(doc.text(), "new");
        doc.undo();
        assert_eq!(doc.text(), "old");
    }

    #[test]
    fn typing_runs_coalesce_into_one_undo() {
        let mut doc = Document::from_text("");
        doc.set_text("h");
        doc.set_text("he");
        doc.set_text("hey");
        assert!(doc.can_undo());
        doc.undo();
        assert_eq!(doc.text(), "", "one undo reverts the whole run");
        assert!(!doc.can_undo());

        // After the group is closed, a new run is a separate step.
        doc.set_text("a");
        doc.end_edit_group();
        doc.set_text("ab");
        doc.undo();
        assert_eq!(doc.text(), "a");
        doc.undo();
        assert_eq!(doc.text(), "");
    }
}
