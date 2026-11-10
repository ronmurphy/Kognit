//! What was open in a folder: its tabs and its chat.
//!
//! Kept in the folder itself, as `.kognit/session.toml`, rather than in the
//! settings file. Two things follow from that:
//!
//! - Each folder gets its own tabs and its own chat back, whichever folder
//!   was open before it.
//! - Two Kognit windows on two folders never write the same file, so one
//!   cannot undo what the other noted. (The settings file, which holds the
//!   user's preferences, is still shared: see `config.rs`.)
//!
//! The app holds the open folder's [`FolderSession`] in memory, brings it
//! up to date as tabs and the chat change, and saves it when it differs.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::Settings;

/// The file's name inside the folder's `.kognit/`.
const FILE: &str = "session.toml";

/// One folder's tabs and chat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderSession {
    /// Files that were open in tabs, in order.
    #[serde(default)]
    pub open_files: Vec<PathBuf>,
    /// Which of them was in front.
    #[serde(default)]
    pub active_file: Option<PathBuf>,
    /// The open chat's file in `.kognit/chats`, once it has been saved.
    #[serde(default)]
    pub chat_id: Option<String>,
    /// The agent session the chat ran in (ACP), which an agent that can
    /// load sessions, like Claude Code, picks up with its full memory.
    #[serde(default)]
    pub acp_session: Option<String>,
}

impl FolderSession {
    fn path(root: &Path) -> PathBuf {
        root.join(".kognit").join(FILE)
    }

    /// The session kept in `root`. A folder that has none yet (it was last
    /// open in a Kognit that kept this in the settings file) gets what the
    /// settings say about it, so nothing is lost by the move.
    pub fn load(root: &Path, settings: &Settings) -> Self {
        match std::fs::read_to_string(Self::path(root)) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("bad session file in {}: {e}", root.display());
                Self::default()
            }),
            Err(_) => {
                let session = Self::from_settings(root, settings);
                // Written at once: the settings file drops its copy the
                // next time it is saved.
                if session != Self::default() {
                    if let Err(e) = session.save(root) {
                        tracing::warn!("could not save the session: {e}");
                    }
                }
                session
            }
        }
    }

    /// What an older Kognit noted about `root` in the settings file: the
    /// tabs, if it was the last folder open, and the chat.
    fn from_settings(root: &Path, settings: &Settings) -> Self {
        let mut session = Self::default();
        if settings.last_workspace.as_deref() == Some(root) {
            session.open_files = settings.open_files.clone();
            session.active_file = settings.active_file.clone();
        }
        // `chain` runs through the last chat and then the other folders'.
        let chat = settings
            .last_chat
            .iter()
            .chain(settings.folder_chats.iter())
            .find(|c| c.workspace == root);
        if let Some(chat) = chat {
            session.chat_id = chat.chat_id.clone();
            session.acp_session = chat.acp_session.clone();
        }
        session
    }

    /// Write the session into `root`'s `.kognit/`.
    pub fn save(&self, root: &Path) -> anyhow::Result<()> {
        let path = Self::path(root);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::LastChat;

    fn temp_root(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("kognit-session-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_folders_session_is_kept_in_the_folder() {
        let root = temp_root("kept");
        let session = FolderSession {
            open_files: vec![root.join("a.rs"), root.join("b.rs")],
            active_file: Some(root.join("b.rs")),
            chat_id: Some("20261110-1".into()),
            acp_session: Some("abc".into()),
        };
        session.save(&root).unwrap();
        assert!(root.join(".kognit/session.toml").is_file());
        // The settings are not asked once the folder has its own file.
        let settings = Settings {
            last_workspace: Some(root.clone()),
            open_files: vec![root.join("old.rs")],
            ..Settings::default()
        };
        assert_eq!(FolderSession::load(&root, &settings), session);
        // A chat not saved yet has only its agent session; no tabs at all.
        let bare = FolderSession {
            acp_session: Some("abc".into()),
            ..FolderSession::default()
        };
        bare.save(&root).unwrap();
        assert_eq!(FolderSession::load(&root, &settings), bare);
    }

    #[test]
    fn a_folder_without_one_takes_what_the_settings_noted() {
        let here = temp_root("here");
        let other = temp_root("other");
        let chat = |dir: &Path, session: &str| LastChat {
            workspace: dir.to_path_buf(),
            chat_id: None,
            acp_session: Some(session.into()),
        };
        let settings = Settings {
            last_workspace: Some(here.clone()),
            open_files: vec![here.join("a.rs")],
            active_file: Some(here.join("a.rs")),
            last_chat: Some(chat(&here, "mine")),
            folder_chats: vec![chat(&other, "theirs")],
            ..Settings::default()
        };
        // The last folder open: its tabs and its chat.
        let s = FolderSession::load(&here, &settings);
        assert_eq!(s.open_files, [here.join("a.rs")]);
        assert_eq!(s.acp_session.as_deref(), Some("mine"));
        // Another folder: its chat, but the tabs were not its own.
        let s = FolderSession::load(&other, &settings);
        assert!(s.open_files.is_empty());
        assert_eq!(s.acp_session.as_deref(), Some("theirs"));
        // A folder the settings never saw: empty.
        let new = temp_root("new");
        assert_eq!(
            FolderSession::load(&new, &settings),
            FolderSession::default()
        );
    }
}
