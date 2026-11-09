//! Saved conversations.
//!
//! Every chat is written to `.kognit/chats/<id>.json` in the workspace (or
//! under the config directory when no folder is open) after each completed
//! turn, so closing Kognit loses nothing. The History menu in the chat header
//! lists them and loads one back.
//!
//! What is saved is both views of a conversation: the `entries` the user saw
//! (so the transcript renders again exactly as it was) and, for the API
//! backend, the wire-format `history` (so the model continues with its full
//! memory of the conversation). ACP agents keep their own history inside the
//! agent process, which is gone once the agent is; a resumed ACP chat gets a
//! recap of the transcript in its next prompt instead.

use std::path::{Path, PathBuf};

use kognit_ai::Message;
use serde::{Deserialize, Serialize};

use crate::chat::Entry;
use crate::workspace::{ensure_kognit_dir, now_utc, KOGNIT_DIR};

/// Where chats live, relative to the workspace root.
pub const CHATS_DIR: &str = ".kognit/chats";
/// Titles are the first line of the first prompt, cut to this many chars.
const TITLE_CHARS: usize = 60;

/// One conversation on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedChat {
    pub id: String,
    pub title: String,
    /// UTC, `YYYY-MM-DD HH:MM`. Text rather than a timestamp so the file is
    /// readable as is.
    pub created: String,
    pub updated: String,
    /// "api" or "acp": which backend produced it.
    pub backend: String,
    pub model: String,
    pub entries: Vec<Entry>,
    /// The API conversation. Empty for ACP chats.
    #[serde(default)]
    pub history: Vec<Message>,
}

/// Just enough of a saved chat to list it.
#[derive(Debug, Clone, Deserialize)]
pub struct ChatMeta {
    pub id: String,
    pub title: String,
    pub updated: String,
    #[serde(default)]
    pub backend: String,
}

/// The folder chats are saved in for this workspace (or the global fallback
/// when no folder is open). `None` only if there is no config dir either.
pub fn store_dir(workspace: Option<&Path>) -> Option<PathBuf> {
    match workspace {
        Some(root) => Some(root.join(CHATS_DIR)),
        None => dirs::config_dir().map(|d| d.join("kognit").join("chats")),
    }
}

/// A new id: the time, plus the process id so two Kognits started in the
/// same minute cannot collide. Sorting ids sorts by time.
pub fn new_id() -> String {
    let stamp = now_utc().replace([' ', ':', '-'], "");
    format!("{stamp}-{}", std::process::id() % 10_000)
}

/// A title for the list: the first line of `first_prompt`, shortened.
pub fn title_from(first_prompt: &str) -> String {
    let line = first_prompt
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let line = line.trim();
    if line.chars().count() <= TITLE_CHARS {
        return line.to_owned();
    }
    let cut: String = line.chars().take(TITLE_CHARS - 1).collect();
    format!("{cut}…")
}

fn path_of(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

pub fn save(dir: &Path, chat: &SavedChat) -> Result<(), String> {
    // `dir` is `<root>/.kognit/chats`; when it is, keep `.kognit/` out of
    // the workspace's git history too.
    if let Some(root) = dir
        .parent()
        .filter(|p| p.file_name().is_some_and(|n| n == KOGNIT_DIR))
        .and_then(Path::parent)
    {
        ensure_kognit_dir(root)?;
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(chat).map_err(|e| e.to_string())?;
    // Write to a temporary name first and rename over the old file, so a
    // crash mid-write cannot leave a half-written (unreadable) chat behind.
    let final_path = path_of(dir, &chat.id);
    let tmp = dir.join(format!("{}.json.tmp", chat.id));
    std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &final_path).map_err(|e| e.to_string())
}

pub fn load(dir: &Path, id: &str) -> Result<SavedChat, String> {
    let text = std::fs::read_to_string(path_of(dir, id)).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("{id}.json is not a saved chat: {e}"))
}

pub fn delete(dir: &Path, id: &str) -> Result<(), String> {
    std::fs::remove_file(path_of(dir, id)).map_err(|e| e.to_string())
}

/// Every saved chat in `dir`, newest first. Files that do not parse are
/// skipped rather than failing the whole list.
pub fn list(dir: &Path) -> Vec<ChatMeta> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<ChatMeta> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path()).ok()?;
            // serde ignores the fields `ChatMeta` does not declare, so this
            // parses the whole file but only keeps the header.
            serde_json::from_str::<ChatMeta>(&text).ok()
        })
        .collect();
    // Ids start with the time, so this is newest first.
    out.sort_by(|a, b| b.id.cmp(&a.id));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_list_load_delete_round_trip() {
        let dir = std::env::temp_dir().join(format!("kognit-chats-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let chat = SavedChat {
            id: "20260101-120000-1".into(),
            title: "hello".into(),
            created: "2026-01-01 12:00".into(),
            updated: "2026-01-01 12:01".into(),
            backend: "api".into(),
            model: "m".into(),
            entries: vec![
                Entry::User("hello".into()),
                Entry::Assistant {
                    text: "hi".into(),
                    thinking: String::new(),
                    speaker: "Claude".into(),
                },
            ],
            history: vec![Message::user_text("hello")],
        };
        save(&dir, &chat).unwrap();
        let later = SavedChat {
            id: "20260102-120000-1".into(),
            title: "second".into(),
            ..chat.clone()
        };
        save(&dir, &later).unwrap();
        // Junk in the folder is ignored.
        std::fs::write(dir.join("notes.json"), "{not json").unwrap();

        let listed = list(&dir);
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].title, "second", "newest first");
        let back = load(&dir, &chat.id).unwrap();
        assert_eq!(back.entries, chat.entries);
        assert_eq!(back.history, chat.history);

        delete(&dir, &chat.id).unwrap();
        assert_eq!(list(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn titles_are_first_line_and_short() {
        assert_eq!(title_from("\n\n  Fix the bug\nmore"), "Fix the bug");
        let long = "x".repeat(100);
        let t = title_from(&long);
        assert_eq!(t.chars().count(), TITLE_CHARS);
        assert!(t.ends_with('…'));
        assert!(new_id().len() > 12);
    }

    #[test]
    fn replies_saved_before_speaker_names_still_load() {
        // A chat saved by an older Kognit has no `speaker` on its replies;
        // it loads with an empty one, and the panel shows the current name.
        let e: Entry =
            serde_json::from_str(r#"{"Assistant":{"text":"hi","thinking":""}}"#).unwrap();
        assert_eq!(
            e,
            Entry::Assistant {
                text: "hi".into(),
                thinking: String::new(),
                speaker: String::new(),
            }
        );
    }
}
