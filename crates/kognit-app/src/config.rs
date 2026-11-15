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
    /// Show the minimap at the right of the editor (View ▸ Minimap). Off
    /// by default: it takes width from the text.
    #[serde(default)]
    pub minimap: bool,
    /// Edit code with the new editor (View ▸ New code editor):
    /// egui-pop's, with folding (`pop_editor.rs`). On by default since
    /// 2026-11-14; unticked, the old `TextEdit` editor is the fallback.
    /// `default_true` (not plain `default`, which gives `false` for a
    /// bool) so a config file without the line gets the new editor.
    #[serde(default = "default_true")]
    pub new_code_editor: bool,
    /// Start a project's language server when one of its files is opened
    /// (Settings ▸ Advanced; `auto_lsp.rs`). Off by default. Each
    /// project's server is asked about once, then remembered in
    /// `approved_language_servers`.
    #[serde(default)]
    pub auto_language_servers: bool,
    /// The language servers allowed to start by themselves: the project
    /// folder, the server's name, and its command line as approved. Kept
    /// here, in the user's own settings, not in the project, so a cloned
    /// project cannot come approved; a changed command asks again.
    #[serde(default)]
    pub approved_language_servers: Vec<ApprovedServer>,
    /// Draw indent guides in code (View ▸ Indent guides).
    #[serde(default = "default_true")]
    pub indent_guides: bool,
    /// Format a document when it is saved (Edit ▸ Format on Save). Off by
    /// default: a formatter rewrites the file, which should be asked for.
    #[serde(default)]
    pub format_on_save: bool,
    /// Whether the Open pane (the list of open documents) is shown.
    #[serde(default = "default_true")]
    pub show_open: bool,
    /// A tab strip above the editor, one tab per open file (View ▸ Editor
    /// tabs). Off by default: the Open pane lists the same files.
    #[serde(default)]
    pub editor_tabs: bool,
    /// Kognit's own notes in the chat (what it did, a review's results,
    /// an agent starting): shown in a card of their own, or hidden (View ▸
    /// Kognit's notes in chat). They are never sent to the agent.
    #[serde(default = "default_true")]
    pub show_kognit_notes: bool,
    /// Open on the Welcome pane with no project, instead of the last
    /// project (Settings ▸ Appearance, or the pane's own tick box).
    #[serde(default)]
    pub show_welcome: bool,
    /// Where New Project and Clone Repository last put a project.
    #[serde(default)]
    pub new_project_parent: Option<PathBuf>,
    /// New Project's "No attribution" box, as it was last left.
    #[serde(default)]
    pub new_project_no_attribution: bool,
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
    /// Where the tabs used to be kept. They are per folder now
    /// (`session.rs`, `.kognit/session.toml`). These two are no longer
    /// changed, only kept as an older Kognit left them, so that a folder
    /// opened for the first time since starts its session from them.
    #[serde(default)]
    pub open_files: Vec<PathBuf>,
    #[serde(default)]
    pub active_file: Option<PathBuf>,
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
    /// A desktop notification when the agent finishes or waits for an
    /// answer while Kognit is not the window in front (`notify.rs`).
    #[serde(default = "default_true")]
    pub notify: bool,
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
    /// Where the chats used to be kept: the last one open, and one for
    /// each other folder. Per folder now, like the tabs above, and like
    /// them kept unchanged for folders not opened since. (They stay at
    /// the end: TOML writes tables after the plain keys.)
    #[serde(default)]
    pub folder_chats: Vec<LastChat>,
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

/// One arrangement saved by name in View ▸ Layout.
/// A language server the user allowed to start by itself: which project,
/// which server (`[language_servers.<name>]`), and the command line it
/// was then (`lsp::FileServer::command_line`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ApprovedServer {
    pub root: String,
    pub name: String,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedLayout {
    pub name: String,
    /// The `egui_tiles` tree as JSON.
    pub json: String,
}

/// A chat as an older settings file noted it: which one, and in which
/// folder. `session.rs` reads these once for a folder with no session yet.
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
            minimap: false,
            new_code_editor: true,
            auto_language_servers: false,
            approved_language_servers: Vec::new(),
            indent_guides: true,
            format_on_save: false,
            show_open: true,
            editor_tabs: false,
            show_kognit_notes: true,
            show_welcome: false,
            new_project_parent: None,
            new_project_no_attribution: false,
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
            custom_title_bar: true,
            inspection: false,
            theme_palette: "auto".to_owned(),
            code_colors: "quiet".to_owned(),
            remote_control: false,
            remote_control_name: String::new(),
            keep_awake: false,
            notify: true,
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
    fn the_new_code_editor_is_the_default() {
        // A fresh install, and an old config file written before the
        // setting existed: both get the new editor.
        assert!(Settings::default().new_code_editor);
        let old: Settings = toml::from_str("show_welcome = false\n").unwrap();
        assert!(old.new_code_editor);
        // Someone who unticked it keeps the old editor.
        let chose: Settings = toml::from_str("new_code_editor = false\n").unwrap();
        assert!(!chose.new_code_editor);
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
    fn settings_survive_a_save_and_load() {
        let mut settings = Settings {
            last_workspace: Some(PathBuf::from("/home/me/proj")),
            ..Settings::default()
        };
        // Saved layouts are tables, which TOML writes last.
        settings.saved_layouts = vec![SavedLayout {
            name: "Wide chat".into(),
            json: r#"{"root":1,"tiles":{}}"#.into(),
        }];
        let text = toml::to_string_pretty(&settings).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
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
        // What an older Kognit kept here (tabs and chats) is read and
        // written back unchanged: `session.rs` starts a folder's session
        // from it the first time that folder is opened.
        let old: Settings = toml::from_str(
            "last_workspace = \"/p\"\nopen_files = [\"/p/a.rs\"]\n\n\
             [[folder_chats]]\nworkspace = \"/q\"\nacp_session = \"two\"\n\n\
             [last_chat]\nworkspace = \"/p\"\nacp_session = \"one\"\n",
        )
        .unwrap();
        let back: Settings = toml::from_str(&toml::to_string_pretty(&old).unwrap()).unwrap();
        assert_eq!(back.open_files, [PathBuf::from("/p/a.rs")]);
        assert_eq!(
            back.last_chat.as_ref().unwrap().acp_session.as_deref(),
            Some("one")
        );
        assert_eq!(back.folder_chats, old.folder_chats);
        // Recent folders: newest first, each once.
        let mut recent = Vec::new();
        remember_folder(&mut recent, Path::new("/a"));
        remember_folder(&mut recent, Path::new("/b"));
        remember_folder(&mut recent, Path::new("/a"));
        assert_eq!(recent, [PathBuf::from("/a"), PathBuf::from("/b")]);
        // An older config, without the new keys, still loads.
        let old: Settings = toml::from_str("model = \"x\"\n").unwrap();
        assert_eq!(old.last_chat, None);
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
