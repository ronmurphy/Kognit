//! Bookmarked conversations.
//!
//! The History menu can list many sessions that look alike (copies of one
//! conversation, tries that went nowhere). A bookmark marks the one to come
//! back to: bookmarked rows are listed first, under "★ Bookmarked".
//!
//! Bookmarks are kept per workspace in `.kognit/bookmarks.json`, next to
//! the `chats/` folder (or in Kognit's config folder when no folder is
//! open). Claude Code's sessions live in `~/.claude`, which is Claude
//! Code's to write, so their bookmarks are kept here too, by session id.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::workspace::{ensure_kognit_dir, KOGNIT_DIR};

const FILE: &str = "bookmarks.json";

/// Which list a bookmarked id belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A Claude Code session (`~/.claude/projects/...`), by session id.
    ClaudeCode,
    /// A Kognit saved chat (`.kognit/chats/<id>.json`), by chat id.
    Kognit,
}

/// The bookmarked ids, oldest bookmark first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmarks {
    #[serde(default)]
    pub claude_code: Vec<String>,
    #[serde(default)]
    pub kognit: Vec<String>,
}

/// `chats_dir` is where saved chats go (`chats::store_dir`); the bookmarks
/// file sits beside that folder.
pub fn path_for(chats_dir: &Path) -> Option<PathBuf> {
    chats_dir.parent().map(|p| p.join(FILE))
}

impl Bookmarks {
    /// The bookmarks at `path`; none if the file is missing or unreadable.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let dir = path.parent().ok_or("bookmarks path has no folder")?;
        // In a workspace (`<root>/.kognit/bookmarks.json`), make sure
        // `.kognit/` stays out of git, as the chats do.
        if dir.file_name().is_some_and(|n| n == KOGNIT_DIR) {
            if let Some(root) = dir.parent() {
                ensure_kognit_dir(root)?;
            }
        }
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        // Write beside it, then rename over it: never a half-written file.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    fn ids(&self, kind: Kind) -> &Vec<String> {
        match kind {
            Kind::ClaudeCode => &self.claude_code,
            Kind::Kognit => &self.kognit,
        }
    }

    fn ids_mut(&mut self, kind: Kind) -> &mut Vec<String> {
        match kind {
            Kind::ClaudeCode => &mut self.claude_code,
            Kind::Kognit => &mut self.kognit,
        }
    }

    pub fn contains(&self, kind: Kind, id: &str) -> bool {
        self.ids(kind).iter().any(|b| b == id)
    }

    /// Bookmark `id`, or remove its bookmark if it has one. Returns whether
    /// it is bookmarked now.
    pub fn toggle(&mut self, kind: Kind, id: &str) -> bool {
        let ids = self.ids_mut(kind);
        if let Some(i) = ids.iter().position(|b| b == id) {
            ids.remove(i);
            false
        } else {
            ids.push(id.to_owned());
            true
        }
    }

    /// Forget `id` (its chat was deleted).
    pub fn remove(&mut self, kind: Kind, id: &str) {
        self.ids_mut(kind).retain(|b| b != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_save_and_load() {
        let dir = std::env::temp_dir().join(format!("kognit-bookmarks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = path_for(&dir.join("chats")).unwrap();
        assert_eq!(path, dir.join("bookmarks.json"));
        assert_eq!(
            Bookmarks::load(&path),
            Bookmarks::default(),
            "missing file: none"
        );

        let mut b = Bookmarks::default();
        assert!(b.toggle(Kind::ClaudeCode, "2c51a067"));
        assert!(b.toggle(Kind::Kognit, "202611080202-9954"));
        assert!(b.contains(Kind::ClaudeCode, "2c51a067"));
        assert!(!b.contains(Kind::Kognit, "2c51a067"), "kinds are separate");
        b.save(&path).unwrap();
        assert_eq!(Bookmarks::load(&path), b);

        assert!(
            !b.toggle(Kind::ClaudeCode, "2c51a067"),
            "second toggle removes"
        );
        b.remove(Kind::Kognit, "202611080202-9954");
        assert_eq!(b, Bookmarks::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
