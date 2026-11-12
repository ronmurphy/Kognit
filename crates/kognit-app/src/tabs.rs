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

    /// The text of the tab that has this file open with unsaved changes,
    /// whether it is the one on screen or one behind it. `None` when no
    /// tab has it, or its tab has nothing unsaved: then the disk has the
    /// same text, or a newer one (a command or the agent's own shell may
    /// have written the file since the tab last read it).
    pub fn unsaved_text_for_path(&self, path: &Path) -> Option<&str> {
        self.panes
            .iter()
            .find(|pane| pane.doc.path() == Some(path) && pane.doc.is_dirty())
            .map(|pane| pane.doc.text())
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
            // Asking for the file outright (a review, the agent, a double
            // click) makes a previewed tab permanent.
            self.active = i;
            self.panes[i].preview = false;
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
            self.panes[self.active].preview = false;
            return;
        }
        let mut pane = EditorPane::new();
        pane.set_document(doc);
        self.panes.insert(self.active + 1, pane);
        self.active += 1;
    }

    /// Show `path` as a *preview*: if it is already open, focus it; otherwise
    /// reuse the existing preview tab (there is at most one) or add one.
    /// A single click in the tree opens files this way, so looking around
    /// does not pile up tabs.
    pub fn open_preview(&mut self, path: &Path) -> Result<(), String> {
        if let Some(i) = self.find(path) {
            self.active = i;
            return Ok(());
        }
        let doc = if path.exists() {
            Document::open(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?
        } else {
            Document::with_path(path)
        };
        if let Some(i) = self
            .panes
            .iter()
            .position(|p| p.preview && !p.doc.is_dirty())
        {
            self.panes[i].set_document(doc);
            self.active = i;
        } else {
            self.open_doc(doc);
            self.panes[self.active].preview = true;
        }
        Ok(())
    }

    /// Make tab `i` permanent.
    pub fn pin(&mut self, i: usize) {
        if let Some(p) = self.panes.get_mut(i) {
            p.preview = false;
        }
    }

    /// A preview tab that gets edited or saved becomes a real tab. Called
    /// once per frame.
    pub fn pin_if_touched(&mut self) {
        for p in &mut self.panes {
            if p.preview && p.doc.is_dirty() {
                p.preview = false;
            }
        }
    }

    /// Close every tab except `keep` that has no unsaved changes. Returns how
    /// many were closed.
    pub fn close_others(&mut self, keep: usize) -> usize {
        let before = self.panes.len();
        let mut index = 0;
        // The kept tab's new position is the number of surviving tabs before it.
        let mut kept_position = 0;
        self.panes.retain(|p| {
            let this = index;
            index += 1;
            let survives = this == keep || p.doc.is_dirty();
            if survives && this < keep {
                kept_position += 1;
            }
            survives
        });
        if self.panes.is_empty() {
            self.panes.push(EditorPane::new());
        }
        self.active = kept_position.min(self.panes.len() - 1);
        before - self.panes.len()
    }

    /// Close every tab without unsaved changes, keeping the active one.
    pub fn close_saved(&mut self) -> usize {
        let active = self.active;
        self.close_others(active)
    }

    /// Close every tab without unsaved changes, the active one too (the
    /// folder is being left). Tabs with unsaved changes stay.
    pub fn close_all_saved(&mut self) {
        self.panes.retain(|p| p.doc.is_dirty());
        if self.panes.is_empty() {
            // There is always at least one tab: a blank document.
            self.panes.push(EditorPane::new());
        }
        self.active = 0;
    }

    /// Close every tab, unsaved ones too (the caller has asked about
    /// them), leaving one blank document.
    pub fn close_all(&mut self) {
        self.panes = vec![EditorPane::new()];
        self.active = 0;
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

    /// Save every dirty tab that has a path, as `save_all` does, but first
    /// give each one's text to `format`, which may hand back a formatted
    /// version (Format on save). Returns the first error.
    pub fn save_all_with(
        &mut self,
        format: impl Fn(&Path, &str) -> Option<String>,
    ) -> Result<(), String> {
        for p in &mut self.panes {
            let Some(path) = p.doc.path().map(Path::to_path_buf) else {
                continue;
            };
            if !p.doc.is_dirty() {
                continue;
            }
            if let Some(formatted) = format(&path, p.doc.text()) {
                // No `ctx`: the cursor of a tab is put right when it is
                // next drawn.
                p.replace_text(None, &formatted);
            }
        }
        self.save_all()
    }

    /// Paths of the pinned tabs, for restoring the session next time. A
    /// preview is not worth bringing back.
    pub fn open_paths(&self) -> Vec<PathBuf> {
        self.panes
            .iter()
            .filter(|p| !p.preview)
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
    fn preview_tabs_are_reused_until_pinned_and_pruning_keeps_dirty_tabs() {
        let a = temp_file("p1.txt", "1");
        let b = temp_file("p2.txt", "2");
        let c = temp_file("p3.txt", "3");
        let mut t = Tabs::new();
        t.open_preview(&a).unwrap();
        assert_eq!(t.len(), 1);
        assert!(t.preview);
        // The next preview replaces the first; the list does not grow.
        t.open_preview(&b).unwrap();
        assert_eq!(t.len(), 1);
        assert_eq!(t.doc.text(), "2");
        // Editing pins it; the next preview then gets its own tab.
        t.doc.set_text("2!");
        t.pin_if_touched();
        assert!(!t.preview);
        t.open_preview(&c).unwrap();
        assert_eq!(t.len(), 2);
        assert!(t.preview);
        // A pinned open of the previewed file keeps the tab, now pinned.
        t.open(&c).unwrap();
        t.pin(t.active_index());
        assert!(!t.preview);
        assert_eq!(t.open_paths().len(), 2);
        // Close others keeps the dirty tab and the kept one.
        t.open(&a).unwrap();
        assert_eq!(t.len(), 3);
        let closed = t.close_others(t.active_index());
        assert_eq!(closed, 1, "only the clean p3 tab goes");
        assert_eq!(t.doc.text(), "1");
        assert!(
            t.panes().any(|p| p.doc.text() == "2!"),
            "dirty tab survives"
        );
        // Previews are not restored next time.
        t.open_preview(&c).unwrap();
        assert_eq!(t.open_paths().len(), 2);
    }

    #[test]
    fn leaving_a_folder_closes_saved_tabs_and_keeps_unsaved_ones() {
        let a = temp_file("leave-a.txt", "a");
        let b = temp_file("leave-b.txt", "b");
        let mut t = Tabs::new();
        t.open(&a).unwrap();
        t.open(&b).unwrap();
        // `b` is active and gets an unsaved change.
        t.doc.set_text("b, edited");
        t.close_all_saved();
        assert_eq!(t.open_paths(), [b], "only the unsaved tab is left");
        // With nothing unsaved, one blank tab remains.
        t.save();
        t.close_all_saved();
        assert_eq!(t.len(), 1);
        assert_eq!(t.doc.path(), None);
    }

    #[test]
    fn close_all_closes_unsaved_tabs_too() {
        let a = temp_file("all-a.txt", "a");
        let b = temp_file("all-b.txt", "b");
        let mut t = Tabs::new();
        t.open(&a).unwrap();
        t.open(&b).unwrap();
        t.doc.set_text("b, edited");
        t.close_all();
        assert_eq!(t.len(), 1, "one blank tab is left");
        assert_eq!((t.doc.path(), t.active_index()), (None, 0));
        assert!(t.dirty().is_empty());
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

    #[test]
    fn unsaved_text_is_found_in_the_tab_on_screen_and_in_those_behind_it() {
        let a = temp_file("read-active.txt", "disk a");
        let b = temp_file("read-background.txt", "disk b");
        let c = temp_file("read-clean.txt", "disk c");
        let mut tabs = Tabs::new();
        tabs.open(&a).unwrap();
        tabs.doc.set_text("unsaved a");
        tabs.open(&b).unwrap();
        tabs.doc.set_text("unsaved b");
        tabs.open(&c).unwrap();

        // `a` and `b` are behind `c` now; both still answer.
        assert_eq!(tabs.unsaved_text_for_path(&a), Some("unsaved a"));
        assert_eq!(tabs.unsaved_text_for_path(&b), Some("unsaved b"));
        // Nothing unsaved in `c`: the disk is the one to read.
        assert_eq!(tabs.unsaved_text_for_path(&c), None);
        assert_eq!(tabs.unsaved_text_for_path(Path::new("not-open.txt")), None);
    }
}
