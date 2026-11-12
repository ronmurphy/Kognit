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
    /// The ACP agent session this chat ran in, if any (for Claude Code, the
    /// id of its session in `~/.claude`). Lets History show which Claude
    /// Code row is the same conversation. Absent in older chats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_session: Option<String>,
}

/// What the History menu shows for a saved chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMeta {
    pub id: String,
    /// The last thing the user typed, shortened: where the chat left off,
    /// which tells apart chats that began the same way (several resumes of
    /// one conversation).
    pub title: String,
    pub updated: String,
    /// Who it was with: "Claude API", "Claude Code", "Copilot"...
    pub via: String,
    /// How many messages the user sent.
    pub messages: usize,
    /// The first thing the user typed, shortened like the title: what the
    /// chat was started for.
    pub began: String,
    pub acp_session: Option<String>,
}

impl ChatMeta {
    /// Worked out from the whole chat, so chats saved by older Kognits get
    /// the same details as new ones.
    fn of(chat: &SavedChat) -> Self {
        // What the user typed. A resumed Claude Code session replays turns
        // the user did not type (Kognit's note, a compaction summary);
        // those are skipped, as in Claude Code's own list.
        let prompts: Vec<String> = chat
            .entries
            .iter()
            .filter_map(|e| match e {
                Entry::User(t) => crate::claude_sessions::typed_text(t),
                _ => None,
            })
            .collect();
        // The newest reply that recorded its speaker (older chats did not).
        let speaker = chat.entries.iter().rev().find_map(|e| match e {
            Entry::Assistant { speaker, .. } if !speaker.is_empty() => Some(speaker.as_str()),
            _ => None,
        });
        let via = match (chat.backend.as_str(), speaker) {
            ("api", _) => "Claude API".to_owned(),
            // Kognit names Claude Code's replies "Claude".
            (_, Some("Claude")) => "Claude Code".to_owned(),
            (_, Some(name)) => name.to_owned(),
            (_, None) => "ACP agent".to_owned(),
        };
        ChatMeta {
            id: chat.id.clone(),
            // Worked out again rather than trusting the saved title, which
            // older Kognits took from the first user turn of any kind.
            title: prompts
                .last()
                .map(|t| title_from(t))
                .unwrap_or_else(|| chat.title.clone()),
            updated: chat.updated.clone(),
            via,
            messages: prompts.len(),
            began: prompts.first().map(|t| title_from(t)).unwrap_or_default(),
            acp_session: chat.acp_session.clone(),
        }
    }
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

/// A title for the list: the first line of `prompt`, shortened.
pub fn title_from(prompt: &str) -> String {
    let line = prompt.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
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

/// Where a chat's plain-text copy goes: `<id>.txt` beside `<id>.json`.
fn transcript_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.txt"))
}

/// Write a resumed chat's transcript as plain text, for the agent to search
/// when its recap leaves something out. The JSON keeps each message on one
/// line (newlines escaped); real lines give useful `path:line` search hits
/// and line ranges to read. Returns the path the agent should use: relative
/// to the workspace (`.kognit/chats/<id>.txt`) when there is one.
pub fn save_transcript(dir: &Path, id: &str, text: &str) -> Result<String, String> {
    // `dir` is `<root>/.kognit/chats` in a workspace: keep `.kognit/` out
    // of git, as `save` does, and give the path from `<root>`, which is
    // what the agent's tools take.
    let root = dir
        .parent()
        .filter(|p| p.file_name().is_some_and(|n| n == KOGNIT_DIR))
        .and_then(Path::parent);
    if let Some(root) = root {
        ensure_kognit_dir(root)?;
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = transcript_path(dir, id);
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    Ok(match root.and_then(|r| path.strip_prefix(r).ok()) {
        // Forward slashes on every system, like the agent's other paths.
        Some(rel) => rel.to_string_lossy().replace('\\', "/"),
        None => path.display().to_string(),
    })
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
    let mut chat: SavedChat =
        serde_json::from_str(&text).map_err(|e| format!("{id}.json is not a saved chat: {e}"))?;
    fill_speakers(&mut chat);
    Ok(chat)
}

/// Name the speaker of replies saved before replies recorded one. The
/// transcript says which agent was connected ("Connected to Copilot.");
/// replies after that line were that agent's. API chats are Claude's.
fn fill_speakers(chat: &mut SavedChat) {
    let mut current = if chat.backend == "api" {
        "Claude".to_owned()
    } else {
        String::new()
    };
    for entry in &mut chat.entries {
        match entry {
            Entry::Info(text) => {
                // `chat.rs` writes "Connected to {agent}. Offered: ...".
                if let Some(rest) = text.strip_prefix("Connected to ") {
                    let agent = rest.split(". ").next().unwrap_or(rest);
                    current = crate::chat::speaker_name(agent);
                }
            }
            Entry::Assistant { speaker, .. } if speaker.is_empty() => {
                speaker.clone_from(&current);
            }
            _ => {}
        }
    }
}

/// The title of one saved chat (where it left off), as History shows it.
pub fn title(dir: &Path, id: &str) -> Option<String> {
    let chat = load(dir, id).ok()?;
    let title = ChatMeta::of(&chat).title;
    (!title.trim().is_empty()).then_some(title)
}

pub fn delete(dir: &Path, id: &str) -> Result<(), String> {
    // The plain-text copy exists only for chats that were resumed.
    let _ = std::fs::remove_file(transcript_path(dir, id));
    std::fs::remove_file(path_of(dir, id)).map_err(|e| e.to_string())
}

/// Every saved chat in `dir`, most recently used first. Files that do not
/// parse are skipped rather than failing the whole list.
pub fn list(dir: &Path) -> Vec<ChatMeta> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<ChatMeta> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path()).ok()?;
            // The whole chat is parsed for its details, then dropped.
            let mut chat = serde_json::from_str::<SavedChat>(&text).ok()?;
            fill_speakers(&mut chat);
            Some(ChatMeta::of(&chat))
        })
        .collect();
    // `updated` is `YYYY-MM-DD HH:MM`, which sorts as text; ids start with
    // the creation time and break ties.
    out.sort_by(|a, b| b.updated.cmp(&a.updated).then(b.id.cmp(&a.id)));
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
            acp_session: None,
        };
        save(&dir, &chat).unwrap();
        let later = SavedChat {
            id: "20260102-120000-1".into(),
            title: "second".into(),
            entries: vec![Entry::User("second".into())],
            ..chat.clone()
        };
        save(&dir, &later).unwrap();
        // Junk in the folder is ignored.
        std::fs::write(dir.join("notes.json"), "{not json").unwrap();

        let listed = list(&dir);
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].title, "second", "newest first");
        assert_eq!(listed[1].via, "Claude API");
        assert_eq!(listed[1].messages, 1);
        assert_eq!(listed[1].began, "hello");
        let back = load(&dir, &chat.id).unwrap();
        assert_eq!(back.entries, chat.entries);
        assert_eq!(back.history, chat.history);

        // A plain-text copy for the agent; outside a `.kognit` folder its
        // path is given whole. It is not a chat, and goes with its chat.
        let shown = save_transcript(&dir, &chat.id, "You: hello\n").unwrap();
        assert_eq!(shown, transcript_path(&dir, &chat.id).display().to_string());
        assert_eq!(list(&dir).len(), 2, "the .txt is not listed");
        delete(&dir, &chat.id).unwrap();
        assert_eq!(list(&dir).len(), 1);
        assert!(!transcript_path(&dir, &chat.id).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_transcript_in_a_workspace_is_named_from_its_root() {
        let root = std::env::temp_dir().join(format!("kognit-transcript-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = store_dir(Some(&root)).unwrap();
        let shown = save_transcript(&dir, "c1", "You: hi\n").unwrap();
        assert_eq!(shown, ".kognit/chats/c1.txt");
        let text = std::fs::read_to_string(root.join(&shown)).unwrap();
        assert_eq!(text, "You: hi\n");
        let _ = std::fs::remove_dir_all(&root);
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

    #[test]
    fn list_details_title_by_the_last_prompt_and_name_the_agent() {
        let reply = |speaker: &str| Entry::Assistant {
            text: "ok".into(),
            thinking: String::new(),
            speaker: speaker.into(),
        };
        let chat = SavedChat {
            id: "1".into(),
            title: "Fix the parser".into(),
            created: "2026-11-08 20:00".into(),
            updated: "2026-11-08 20:30".into(),
            backend: "acp".into(),
            model: String::new(),
            entries: vec![
                Entry::User("Fix the parser".into()),
                reply("Claude"),
                Entry::User("now add a test\nwith details".into()),
                reply("Claude"),
            ],
            history: vec![],
            acp_session: Some("2c51a067-f155".into()),
        };
        let meta = ChatMeta::of(&chat);
        assert_eq!(meta.via, "Claude Code");
        assert_eq!(meta.messages, 2);
        // Titled by where it left off; what it began with is kept too.
        assert_eq!(meta.title, "now add a test");
        assert_eq!(meta.began, "Fix the parser");
        assert_eq!(meta.acp_session.as_deref(), Some("2c51a067-f155"));

        // Another agent by name; an old chat with no speakers says ACP agent.
        let copilot = SavedChat {
            entries: vec![Entry::User("hi".into()), reply("Copilot")],
            ..chat.clone()
        };
        assert_eq!(ChatMeta::of(&copilot).via, "Copilot");
        let old = SavedChat {
            entries: vec![Entry::User("hi".into()), reply("")],
            ..chat
        };
        assert_eq!(ChatMeta::of(&old).via, "ACP agent");
        // ...unless its transcript says who was connected.
        let mut connected = SavedChat {
            entries: vec![
                Entry::User("hi".into()),
                Entry::Info("Connected to Copilot. Offered: file access.".into()),
                reply(""),
            ],
            ..old.clone()
        };
        fill_speakers(&mut connected);
        assert_eq!(ChatMeta::of(&connected).via, "Copilot");
        assert!(
            matches!(&connected.entries[2], Entry::Assistant { speaker, .. } if speaker == "Copilot")
        );

        // A resumed session's replay starts with turns the user did not
        // type; the title and count skip them.
        let resumed = SavedChat {
            title: "This session is being continued from a previous…".into(),
            entries: vec![
                Entry::User("This session is being continued from a previous conversation".into()),
                Entry::User("<command-name>/model</command-name>".into()),
                Entry::User("Where were we?".into()),
            ],
            ..old
        };
        let meta = ChatMeta::of(&resumed);
        assert_eq!(meta.title, "Where were we?");
        assert_eq!(meta.messages, 1);
    }
}
