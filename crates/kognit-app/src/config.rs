//! User settings, persisted as TOML in the platform config directory
//! (`~/.config/kognit/config.toml` on Linux).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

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
    /// Last opened folder, reopened on launch.
    pub last_workspace: Option<PathBuf>,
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
            last_workspace: None,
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

    /// The key to actually use: settings first, then the environment.
    pub fn effective_api_key(&self) -> Option<String> {
        if !self.api_key.trim().is_empty() {
            return Some(self.api_key.trim().to_owned());
        }
        std::env::var("ANTHROPIC_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())
    }

    pub fn api_key_source(&self) -> &'static str {
        if !self.api_key.trim().is_empty() {
            "config file"
        } else if std::env::var("ANTHROPIC_API_KEY").is_ok() {
            "ANTHROPIC_API_KEY"
        } else {
            "none"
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
        Some(cfg)
    }
}
