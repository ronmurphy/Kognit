//! Several open documents, one active.
//!
//! A tab *is* an `EditorPane`: it already owns a `Document` (text, undo
//! stack, path, dirty flag), the caret, the find bar state and the view
//! mode, so nothing new has to be invented per tab. `Tabs` is the list plus
//! which one is active.
//!
//! `Tabs` dereferences to the active pane. That is deliberate: almost all
//! of the app ("save", "what is the cursor on", "lock the text while the
//! agent works") only ever means the active document, so `app.editor.doc`
//! keeps reading naturally. The few places that must look at *every* tab
//! (a file the agent wrote that is open in a background tab, a rename, a
//! quit with unsaved work) use the explicit methods below.

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};

use kognit_core::Document;

use crate::editor::EditorPane;

pub struct Tabs {
    panes: Vec<EditorPane>,
    active: usize,
}

impl Default for Tabs {
    fn default() -> Self {
        Self::new()
    }
}

impl Tabs {
    /// One empty untitled document, like a fresh editor.
    pub fn new() -> Self {
        Self {
            panes: vec![EditorPane::new()],
            active: 0,
        }
    }

    #[allow(dead_code)] // tests today; the title bar's "3 open" later
    pub fn len(&self) -> usize {
        self.panes.len()
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn set_active(&mut self, i: usize) {
        if i < self.panes.len() {
            self.active = i;
        }
    }

    pub fn panes(&self) -> impl Iterator<Item = &EditorPane> {
        self.panes.iter()
    }

    pub fn pane_mut(&mut self, i: usize) -> Option<&mut EditorPane> {
        self.panes.get_mut(i)
    }

    /// Index of the tab showing `path`, if any. Paths are compared as
    /// given; callers canonicalise before opening so this is exact.
    pub fn find(&self, path: &Path) -> Option<usize> {
        self.panes.iter().position(|p| p.doc.path() == Some(path))
    }

    pub fn with_path_mut(&mut self, path: &Path) -> Option<&mut EditorPane> {
        let i = self.find(path)?;
        self.panes.get_mut(i)
    }

    /// Is the active tab a blank, never-touched untitled document? Opening
    /// a file then replaces it instead of leaving an empty tab behind.
    fn active_is_blank(&self) -> bool {
        let p = &self.panes[self.active];
        p.doc.path().is_none() && !p.doc.is_dirty() && p.doc.char_len() == 0
    }

    /// Show `path`: focus its tab if it is open, otherwise load it into a
    /// new tab (an empty document when the file does not exist yet, for a
    /// file the agent is about to create). Returns whether it was already
    /// open.
    pub fn open(&mut self, path: &Path) -> Result<bool, String> {
        if let Some(i) = self.find(path) {
            self.active = i;
            return Ok(true);
        }
        let doc = if path.exists() {
            Document::open(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?
        } else {
            Document::with_path(path)
        };
        self.open_doc(doc);
        Ok(false)
    }

    /// Put a ready document in a new tab (or in the blank one) and focus it.
    pub fn open_doc(&mut self, doc: Document) {
        if self.active_is_blank() {
            self.panes[self.active].set_document(doc);
            return;
        }
        let mut pane = EditorPane::new();
        pane.set_document(doc);
        self.panes.insert(self.active + 1, pane);
        self.active += 1;
    }

    pub fn new_untitled(&mut self) {
        self.open_doc(Document::new());
    }

    /// Remove tab `i` (the caller has dealt with unsaved changes). There is
    /// always at least one tab: closing the last one leaves a blank document.
    pub fn close(&mut self, i: usize) {
        if i >= self.panes.len() {
            return;
        }
        self.panes.remove(i);
        if self.panes.is_empty() {
            self.panes.push(EditorPane::new());
            self.active = 0;
        } else if self.active > i || self.active >= self.panes.len() {
            self.active = self.active.saturating_sub(1);
        }
    }

    pub fn next(&mut self) {
        self.active = (self.active + 1) % self.panes.len();
    }

    pub fn prev(&mut self) {
        self.active = (self.active + self.panes.len() - 1) % self.panes.len();
    }

    /// Indices of tabs with unsaved changes.
    pub fn dirty(&self) -> Vec<usize> {
        self.panes
            .iter()
            .enumerate()
            .filter(|(_, p)| p.doc.is_dirty())
            .map(|(i, _)| i)
            .collect()
    }

    /// Save every dirty tab that has a path. Returns the first error.
    pub fn save_all(&mut self) -> Result<(), String> {
        let mut first_err = None;
        for p in &mut self.panes {
            if p.doc.is_dirty() && p.doc.path().is_some() {
                if let Err(e) = p.doc.save() {
                    first_err.get_or_insert(e.to_string());
                }
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    /// Paths of the open tabs, for restoring the session next time.
    pub fn open_paths(&self) -> Vec<PathBuf> {
        self.panes
            .iter()
            .filter_map(|p| p.doc.path().map(Path::to_path_buf))
            .collect()
    }

    /// `(path, text)` of every tab with a path except the active one, so the
    /// agent's tools see unsaved text in background tabs.
    pub fn background_buffers(&self) -> Vec<(PathBuf, String)> {
        self.panes
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != self.active)
            .filter_map(|(_, p)| Some((p.doc.path()?.to_path_buf(), p.doc.text().to_owned())))
            .collect()
    }
}

impl Deref for Tabs {
    type Target = EditorPane;
    fn deref(&self) -> &EditorPane {
        &self.panes[self.active]
    }
}

impl DerefMut for Tabs {
    fn deref_mut(&mut self) -> &mut EditorPane {
        &mut self.panes[self.active]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kognit-tabs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn opening_replaces_a_blank_tab_then_adds_tabs_and_focuses_existing() {
        let a = temp_file("a.txt", "a");
        let b = temp_file("b.txt", "b");
        let mut t = Tabs::new();
        assert_eq!(t.len(), 1);
        assert!(!t.open(&a).unwrap());
        assert_eq!(t.len(), 1, "the blank tab was reused");
        assert_eq!(t.doc.text(), "a");
        assert!(!t.open(&b).unwrap());
        assert_eq!((t.len(), t.active_index()), (2, 1));
        assert!(t.open(&a).unwrap(), "already open: focused, not duplicated");
        assert_eq!((t.len(), t.active_index()), (2, 0));
        // A missing file opens as an empty document with that path.
        let c = a.with_file_name("new.txt");
        let _ = std::fs::remove_file(&c);
        t.open(&c).unwrap();
        assert_eq!(t.doc.path(), Some(c.as_path()));
        assert_eq!(t.doc.char_len(), 0);
        assert_eq!(t.open_paths().len(), 3);
    }

    #[test]
    fn closing_keeps_one_tab_and_a_sane_active_index() {
        let a = temp_file("c1.txt", "1");
        let b = temp_file("c2.txt", "2");
        let mut t = Tabs::new();
        t.open(&a).unwrap();
        t.open(&b).unwrap();
        t.new_untitled();
        assert_eq!((t.len(), t.active_index()), (3, 2));
        t.close(0); // closing a tab before the active one shifts it
        assert_eq!((t.len(), t.active_index()), (2, 1));
        t.close(1); // closing the active last tab moves to the previous
        assert_eq!((t.len(), t.active_index()), (1, 0));
        assert_eq!(t.doc.text(), "2");
        t.close(0);
        assert_eq!(t.len(), 1, "never zero tabs");
        assert!(t.doc.path().is_none());
    }

    #[test]
    fn dirty_tracking_background_buffers_and_cycling() {
        let a = temp_file("d1.txt", "x");
        let mut t = Tabs::new();
        t.open(&a).unwrap();
        t.new_untitled();
        t.doc.set_text("typed");
        assert_eq!(t.dirty(), vec![1]);
        // Background buffers: tabs with a path other than the active one.
        let bg = t.background_buffers();
        assert_eq!(bg.len(), 1);
        assert_eq!(bg[0].1, "x");
        t.next();
        assert_eq!(t.active_index(), 0);
        t.prev();
        assert_eq!(t.active_index(), 1);
        assert!(t.with_path_mut(&a).is_some());
    }
}
