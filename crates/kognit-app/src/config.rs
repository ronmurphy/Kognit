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
            open_files: Vec::new(),
            active_file: None,
            open_list_collapsed: false,
            custom_title_bar: true,
            inspection: false,
            theme_palette: "auto".to_owned(),
            code_colors: "quiet".to_owned(),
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
}
