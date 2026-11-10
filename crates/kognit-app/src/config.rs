//! User settings, persisted as TOML in the platform config directory
//! (`~/.config/kognit/config.toml` on Linux).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

fn default_max_turns() -> usize {
    64
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)] // missing keys fall back to Default, so old configs keep loading
pub struct Settings {
    /// Stored in plain text. Leave empty to use the ANTHROPIC_API_KEY env var instead.
    pub api_key: String,
    pub model: String,
    pub effort: String,
    pub show_thinking: bool,
    pub refusal_fallback: bool,
    pub max_tokens: u32,
    /// Show a diff and ask before applying the model's edits. Turning this
    /// off applies them immediately (still undoable). Off = "auto-apply".
    pub review_edits: bool,
    /// Answer every approval card (commands, diagnostics, rename, delete)
    /// with Allow automatically. Off by default; the user's explicit choice.
    pub auto_approve_tools: bool,
    /// API backend: how many model calls one request may take (each tool
    /// round is a call). The run stops with a note when it is reached.
    #[serde(default = "default_max_turns")]
    pub max_turns: usize,
    /// API endpoint. Change only for a proxy or a local test server.
    pub base_url: String,
    /// "api" = Kognit's own agent loop over the Claude API; "acp" = an
    /// external agent over the Agent Client Protocol.
    pub backend: String,
    /// Command line that starts the ACP agent (parsed shell-style).
    pub acp_command: String,
    /// Whether the bottom panel (Terminal / Problems / Logs) is shown.
    pub terminal_open: bool,
    /// Whether the Files side bar is shown.
    #[serde(default = "default_true")]
    pub show_files: bool,
    /// Whether the Chat panel is shown.
    #[serde(default = "default_true")]
    pub show_chat: bool,
    /// Window size at last exit (logical points) and whether it was
    /// maximised, so the window comes back as left and never larger than
    /// the screen.
    #[serde(default)]
    pub window_size: Option<[f32; 2]>,
    #[serde(default)]
    pub window_maximized: bool,
    /// The pane arrangement (an `egui_tiles` tree as JSON). Empty means
    /// the "Code first" preset.
    #[serde(default)]
    pub layout_json: String,
    /// The "Connect an assistant" window has been shown once (it opens by
    /// itself on a first start with nothing configured).
    #[serde(default)]
    pub connect_seen: bool,
    /// Shell for new terminal tabs. Empty means `$SHELL`.
    pub terminal_shell: String,
    /// Last opened folder, reopened on launch.
    pub last_workspace: Option<PathBuf>,
    /// Folders opened lately, newest first, for File ▸ Open Recent.
    #[serde(default)]
    pub recent_folders: Vec<PathBuf>,
    /// Files that were open in tabs, reopened with the workspace.
    #[serde(default)]
    pub open_files: Vec<PathBuf>,
    /// Which of them was active.
    #[serde(default)]
    pub active_file: Option<PathBuf>,
    /// The side bar's Open section folded to its title.
    #[serde(default)]
    pub open_list_collapsed: bool,
    /// Draw Kognit's own title bar (menus, title, window buttons) instead
    /// of the system one. Needs a restart to take effect fully.
    #[serde(default = "default_true")]
    pub custom_title_bar: bool,
    /// Listen for egui's inspector on 127.0.0.1:5719 (what `egui-mcp`
    /// connects to), so an agent can read and drive the window. Same as
    /// starting with `EGUI_INSPECTION=1`. Off by default.
    #[serde(default)]
    pub inspection: bool,
    /// Which palette: "auto" (project file, else user file, else built-in),
    /// "builtin", "user", "project", or a shipped palette's name.
    #[serde(default = "default_palette")]
    pub theme_palette: String,
    /// "quiet" (attention-based: bold keywords, accent strings) or "full"
    /// (the usual rainbow, in the palette's colours).
    #[serde(default = "default_code_colors")]
    pub code_colors: String,
    /// Turn on Claude Code's Remote Control at the start of each Claude
    /// Code session, so the user can carry on from the Claude app on their
    /// phone. Off by default.
    #[serde(default)]
    pub remote_control: bool,
    /// The session's name in the Claude app's list. Empty means
    /// "Kognit: <folder name>" (see `remote_control_name`).
    #[serde(default)]
    pub remote_control_name: String,
    /// Stop the computer sleeping while Kognit runs (the screen still
    /// locks), so an agent and Remote Control keep working. Off by default.
    #[serde(default)]
    pub keep_awake: bool,
    /// The agent options the user picked in the chat header (model,
    /// effort, toggles), as `(option id, value id)`. A new session starts
    /// on the agent's own defaults, so Kognit sets these again each time
    /// one starts. A list of pairs, not a table, so it stays a plain key
    /// (see `saved_layouts` for why that matters in TOML).
    #[serde(default)]
    pub agent_options: Vec<(String, String)>,
    /// Pane arrangements the user saved by name (View ▸ Layout), each an
    /// `egui_tiles` tree as JSON, like `layout_json`. Near the end because
    /// TOML writes a list of tables after the plain keys.
    #[serde(default)]
    pub saved_layouts: Vec<SavedLayout>,
    /// The chat last open in each *other* folder, so that File ▸ Open Folder
    /// brings a folder's own chat back. The open folder's chat is
    /// `last_chat`; it moves here when the folder is left, and back out
    /// when the folder is opened again (`stash_folder_chat`,
    /// `take_folder_chat`).
    #[serde(default)]
    pub folder_chats: Vec<LastChat>,
    /// The chat that was open when Kognit last closed, reopened with the
    /// folder at the next start. Last in the struct because TOML writes it
    /// as a table of its own, and tables go after plain keys.
    #[serde(default)]
    pub last_chat: Option<LastChat>,
}

/// How many folders File ▸ Open Recent lists.
const MAX_RECENT_FOLDERS: usize = 10;

/// Put `folder` at the top of the recent list, once.
pub fn remember_folder(list: &mut Vec<PathBuf>, folder: &Path) {
    list.retain(|f| f != folder);
    list.insert(0, folder.to_path_buf());
    list.truncate(MAX_RECENT_FOLDERS);
}

/// How many folders' chats are remembered; the oldest is dropped first.
const MAX_FOLDER_CHATS: usize = 40;

/// Remember `chat` as its folder's chat, replacing what was kept for that
/// folder before. Called when a folder is left.
pub fn stash_folder_chat(list: &mut Vec<LastChat>, chat: LastChat) {
    // `retain` keeps the items the closure says yes to.
    list.retain(|c| c.workspace != chat.workspace);
    list.push(chat);
    if list.len() > MAX_FOLDER_CHATS {
        list.remove(0); // the one stashed longest ago
    }
}

/// Take the chat remembered for `workspace` out of the list, if there is
/// one. Called when that folder is opened: its chat becomes `last_chat`.
pub fn take_folder_chat(list: &mut Vec<LastChat>, workspace: &Path) -> Option<LastChat> {
    // `?` returns `None` from here when no item matches.
    let i = list.iter().position(|c| c.workspace == workspace)?;
    Some(list.remove(i))
}

/// One arrangement saved by name in View ▸ Layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedLayout {
    pub name: String,
    /// The `egui_tiles` tree as JSON.
    pub json: String,
}

/// Which chat to reopen at the next start, and in which folder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastChat {
    /// The folder it belongs to: it is reopened only with that folder.
    pub workspace: PathBuf,
    /// Its file in `.kognit/chats`, once it has been saved.
    #[serde(default)]
    pub chat_id: Option<String>,
    /// The agent session it ran in (ACP), which an agent that can load
    /// sessions, like Claude Code, picks up with its full memory.
    #[serde(default)]
    pub acp_session: Option<String>,
}

/// Note that the user set agent option `id` to `value`: replace the pair
/// for that option, or add one.
pub fn remember_option(options: &mut Vec<(String, String)>, id: String, value: String) {
    match options.iter_mut().find(|(k, _)| *k == id) {
        Some(pair) => pair.1 = value,
        None => options.push((id, value)),
    }
}

fn default_code_colors() -> String {
    "quiet".to_owned()
}

fn default_palette() -> String {
    "auto".to_owned()
}

fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            model: kognit_ai::anthropic::DEFAULT_MODEL.to_owned(),
            effort: "high".to_owned(),
            show_thinking: true,
            refusal_fallback: true,
            max_tokens: 64_000,
            review_edits: true,
            auto_approve_tools: false,
            max_turns: default_max_turns(),
            base_url: kognit_ai::anthropic::DEFAULT_BASE_URL.to_owned(),
            backend: "api".to_owned(),
            acp_command: "claude-agent-acp".to_owned(),
            terminal_open: false,
            show_files: true,
            show_chat: true,
            window_size: None,
            window_maximized: false,
            layout_json: String::new(),
            connect_seen: false,
            terminal_shell: String::new(),
            last_workspace: None,
            recent_folders: Vec::new(),
            open_files: Vec::new(),
            active_file: None,
            open_list_collapsed: false,
            custom_title_bar: true,
            inspection: false,
            theme_palette: "auto".to_owned(),
            code_colors: "quiet".to_owned(),
            remote_control: false,
            remote_control_name: String::new(),
            keep_awake: false,
            agent_options: Vec::new(),
            saved_layouts: Vec::new(),
            folder_chats: Vec::new(),
            last_chat: None,
        }
    }
}

impl Settings {
    pub fn path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("kognit").join("config.toml"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("bad config at {}: {e}; using defaults", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::path().ok_or_else(|| anyhow::anyhow!("no config dir on this OS"))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    /// The key to actually use, and where it came from. Checked in order:
    /// 1. the Settings window (this config file)
    /// 2. the `ANTHROPIC_API_KEY` environment variable
    /// 3. `key.txt` in the current working directory
    /// 4. `key.txt` next to this config file (`~/.config/kognit/key.txt`)
    ///
    /// The key files hold just the key, on one line. They are listed in the
    /// repo's `.gitignore` so they can't be committed by accident.
    pub fn resolve_api_key(&self) -> Option<(String, &'static str)> {
        if !self.api_key.trim().is_empty() {
            return Some((self.api_key.trim().to_owned(), "Settings"));
        }
        if let Some(k) = std::env::var("ANTHROPIC_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())
        {
            return Some((k.trim().to_owned(), "ANTHROPIC_API_KEY"));
        }
        for (path, label) in Self::key_file_candidates() {
            if let Some(k) = read_key_file(&path) {
                return Some((k, label));
            }
        }
        None
    }

    pub fn effective_api_key(&self) -> Option<String> {
        self.resolve_api_key().map(|(k, _)| k)
    }

    pub fn api_key_source(&self) -> &'static str {
        self.resolve_api_key().map(|(_, s)| s).unwrap_or("none")
    }

    fn key_file_candidates() -> Vec<(PathBuf, &'static str)> {
        let mut out = Vec::new();
        if let Ok(cwd) = std::env::current_dir() {
            out.push((cwd.join("key.txt"), "./key.txt"));
        }
        if let Some(cfg) = Self::path().and_then(|p| p.parent().map(Path::to_path_buf)) {
            out.push((cfg.join("key.txt"), "~/.config/kognit/key.txt"));
        }
        out
    }

    /// The name Remote Control gives the session on the user's phone: the
    /// one set in Settings, or "Kognit: <folder>". Never "off", which
    /// `/remote-control` would take as "turn it off".
    pub fn remote_control_name(&self, workspace: Option<&Path>) -> String {
        // `split_whitespace` + `join` folds the name onto one line.
        let set = self
            .remote_control_name
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !set.is_empty() && !set.eq_ignore_ascii_case("off") {
            return set;
        }
        match workspace.and_then(Path::file_name) {
            Some(folder) => format!("Kognit: {}", folder.to_string_lossy()),
            None => "Kognit".to_owned(),
        }
    }

    pub fn anthropic_config(&self) -> Option<kognit_ai::AnthropicConfig> {
        let key = self.effective_api_key()?;
        let mut cfg = kognit_ai::AnthropicConfig::new(key);
        cfg.model = self.model.clone();
        cfg.effort = self.effort.clone();
        cfg.show_thinking = self.show_thinking;
        cfg.refusal_fallback = self.refusal_fallback;
        cfg.max_tokens = self.max_tokens;
        if !self.base_url.trim().is_empty() {
            cfg.base_url = self.base_url.trim().to_owned();
        }
        Some(cfg)
    }
}

/// Read a key file: first non-empty line, trimmed. Tolerates a trailing
/// newline, Windows line endings, and an `export ANTHROPIC_API_KEY=` prefix
/// in case the file was pasted from a shell snippet.
fn read_key_file(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))?;
    let line = line
        .strip_prefix("export ")
        .unwrap_or(line)
        .strip_prefix("ANTHROPIC_API_KEY=")
        .unwrap_or(line)
        .trim_matches(|c| c == '"' || c == '\'');
    if line.is_empty() {
        None
    } else {
        Some(line.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str, contents: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("kognit-test-{}-{name}", std::process::id()));
        std::fs::write(&p, contents).unwrap();
        p
    }

    #[test]
    fn reads_plain_key_with_trailing_newline() {
        let p = tmp("plain", "sk-ant-abc123\n");
        assert_eq!(read_key_file(&p).as_deref(), Some("sk-ant-abc123"));
    }

    #[test]
    fn tolerates_export_line_and_comments() {
        let p = tmp(
            "export",
            "# my key\r\nexport ANTHROPIC_API_KEY=\"sk-ant-xyz\"\r\n",
        );
        assert_eq!(read_key_file(&p).as_deref(), Some("sk-ant-xyz"));
    }

    #[test]
    fn empty_file_is_none() {
        let p = tmp("empty", "\n\n");
        assert_eq!(read_key_file(&p), None);
        assert_eq!(read_key_file(Path::new("/definitely/not/here.txt")), None);
    }

    #[test]
    fn the_last_chat_survives_a_save_and_load() {
        let mut settings = Settings {
            last_workspace: Some(PathBuf::from("/home/me/proj")),
            last_chat: Some(LastChat {
                workspace: PathBuf::from("/home/me/proj"),
                chat_id: Some("20261109-1".into()),
                acp_session: Some("abc-123".into()),
            }),
            ..Settings::default()
        };
        // Saved layouts too: both are tables, which TOML writes last.
        settings.saved_layouts = vec![SavedLayout {
            name: "Wide chat".into(),
            json: r#"{"root":1,"tiles":{}}"#.into(),
        }];
        let text = toml::to_string_pretty(&settings).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.last_chat, settings.last_chat);
        assert_eq!(back.saved_layouts, settings.saved_layouts);
        // The agent options picked in the header: a new pick replaces the
        // old one for that option, and the pairs survive the file.
        remember_option(&mut settings.agent_options, "model".into(), "opus".into());
        remember_option(&mut settings.agent_options, "effort".into(), "high".into());
        remember_option(&mut settings.agent_options, "model".into(), "fable".into());
        assert_eq!(
            settings.agent_options,
            [
                ("model".to_owned(), "fable".to_owned()),
                ("effort".to_owned(), "high".to_owned())
            ]
        );
        let back: Settings = toml::from_str(&toml::to_string_pretty(&settings).unwrap()).unwrap();
        assert_eq!(back.agent_options, settings.agent_options);
        // A chat not saved yet has no file name, only its agent session.
        settings.last_chat.as_mut().unwrap().chat_id = None;
        let back: Settings = toml::from_str(&toml::to_string_pretty(&settings).unwrap()).unwrap();
        assert_eq!(back.last_chat, settings.last_chat);
        // Each other folder keeps its own chat: one per folder, the newest
        // winning, and taking one out leaves the rest.
        let chat = |dir: &str, session: &str| LastChat {
            workspace: PathBuf::from(dir),
            chat_id: None,
            acp_session: Some(session.into()),
        };
        stash_folder_chat(&mut settings.folder_chats, chat("/a", "one"));
        stash_folder_chat(&mut settings.folder_chats, chat("/b", "two"));
        stash_folder_chat(&mut settings.folder_chats, chat("/a", "three"));
        let back: Settings = toml::from_str(&toml::to_string_pretty(&settings).unwrap()).unwrap();
        assert_eq!(back.folder_chats, settings.folder_chats);
        assert_eq!(back.last_chat, settings.last_chat);
        let mut list = back.folder_chats;
        assert_eq!(
            take_folder_chat(&mut list, Path::new("/a")),
            Some(chat("/a", "three"))
        );
        assert_eq!(take_folder_chat(&mut list, Path::new("/a")), None);
        assert_eq!(list, [chat("/b", "two")]);
        // Recent folders: newest first, each once.
        let mut recent = Vec::new();
        remember_folder(&mut recent, Path::new("/a"));
        remember_folder(&mut recent, Path::new("/b"));
        remember_folder(&mut recent, Path::new("/a"));
        assert_eq!(recent, [PathBuf::from("/a"), PathBuf::from("/b")]);
        // An older config, without the new keys, still loads.
        let old: Settings = toml::from_str("model = \"x\"\n").unwrap();
        assert_eq!(old.last_chat, None);
        assert!(old.folder_chats.is_empty());
        assert!(!old.remote_control && !old.keep_awake);
    }

    #[test]
    fn remote_control_names_the_session_after_the_folder_unless_told() {
        let mut s = Settings::default();
        let folder = Path::new("/home/me/Kognit");
        assert_eq!(s.remote_control_name(Some(folder)), "Kognit: Kognit");
        assert_eq!(s.remote_control_name(None), "Kognit");
        s.remote_control_name = "  Brad's\nlaptop ".into();
        assert_eq!(s.remote_control_name(Some(folder)), "Brad's laptop");
        // "off" would turn Remote Control off instead of naming it.
        s.remote_control_name = "Off".into();
        assert_eq!(s.remote_control_name(Some(folder)), "Kognit: Kognit");
    }
}
