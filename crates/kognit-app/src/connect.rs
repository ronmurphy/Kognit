//! "Connect an assistant": the one place to pick what Kognit talks to.
//!
//! Two kinds of assistant exist. Claude through the API needs a key.
//! Everything else is a coding agent that speaks the Agent Client
//! Protocol, started as a subprocess. The list of those comes from the
//! ACP Registry (<https://agentclientprotocol.com>), a curated index that
//! checks each agent supports signing in and tracks its latest version.
//! A snapshot of it is compiled in, so the dialog works offline and on a
//! first start; the live index is fetched in the background and cached
//! next to the config file.
//!
//! Most registry agents are distributed as npm packages run with `npx`,
//! which exists wherever Node.js does, Windows included; those get a
//! "Use" button that writes the agent command into Settings. Agents only
//! shipped as platform binaries get a link to their website for now.

use std::path::PathBuf;
use std::sync::mpsc;

use serde::Deserialize;

use crate::theme::Palette;

/// The published index.
pub const REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
/// Compiled-in copy (icons stripped), for a first start without a network.
const SNAPSHOT: &str = include_str!("../../../assets/acp-registry.json");
/// Where the fetched index is kept between runs.
const CACHE_FILE: &str = "acp-registry.json";

#[derive(Debug, Clone, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub agents: Vec<AgentEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AgentEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub website: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub distribution: Distribution,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Distribution {
    #[serde(default)]
    pub npx: Option<NpxDist>,
    /// Present when the agent ships platform binaries; the contents (per
    /// platform archive urls) are not used yet.
    #[serde(default)]
    pub binary: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NpxDist {
    pub package: String,
    #[serde(default)]
    pub args: Vec<String>,
}

impl AgentEntry {
    /// The command Kognit runs for this agent, if it has an npm
    /// distribution: `npx -y <package> <args>`. `-y` skips npx's "install
    /// this package?" question, which has no terminal to answer it here.
    pub fn npx_command(&self) -> Option<String> {
        let d = self.distribution.npx.as_ref()?;
        let mut parts = vec!["npx".to_owned(), "-y".to_owned(), shell_word(&d.package)];
        parts.extend(d.args.iter().map(|a| shell_word(a)));
        Some(parts.join(" "))
    }

    /// Is `command` (Settings ▸ Agent command) this agent, at any version?
    pub fn matches_command(&self, command: &str) -> bool {
        let Some(d) = self.distribution.npx.as_ref() else {
            return false;
        };
        let name = package_name(&d.package);
        command
            .split_whitespace()
            .any(|w| package_name(w.trim_matches('\'')) == name && w.contains(name))
    }

    pub fn link(&self) -> Option<&str> {
        self.website.as_deref().or(self.repository.as_deref())
    }
}

/// `@scope/name@1.2.3` -> `@scope/name`; `name@1.2.3` -> `name`.
fn package_name(spec: &str) -> &str {
    match spec.rfind('@') {
        Some(0) | None => spec,
        Some(i) => &spec[..i],
    }
}

/// Quote a word for Kognit's shell-style command parser when it needs it.
fn shell_word(w: &str) -> String {
    if w.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '@' | '/' | '.' | '-' | '_' | '=' | ':' | '+')
    }) {
        w.to_owned()
    } else {
        format!("'{}'", w.replace('\'', "'\\''"))
    }
}

pub fn parse(text: &str) -> Result<Registry, String> {
    serde_json::from_str::<Registry>(text).map_err(|e| e.to_string())
}

fn cache_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("kognit").join(CACHE_FILE))
}

/// The command that starts Claude Code's ACP adapter: the installed one when
/// it can be found (it is Kognit's default agent), else the registry's npx
/// command, which downloads it on first use. Used when the user resumes a
/// Claude Code session while another agent is set.
pub fn claude_code_command() -> String {
    const INSTALLED: &str = "claude-agent-acp";
    if crate::acp::resolve_command(INSTALLED).is_ok() {
        return INSTALLED.to_owned();
    }
    load_offline()
        .agents
        .iter()
        .find(|a| a.id == "claude-acp")
        .and_then(AgentEntry::npx_command)
        .unwrap_or_else(|| "npx -y @agentclientprotocol/claude-agent-acp".to_owned())
}

/// The best list available without the network: the cached fetch if there
/// is one and it parses, else the compiled-in snapshot.
fn load_offline() -> Registry {
    if let Some(p) = cache_path() {
        if let Ok(text) = std::fs::read_to_string(&p) {
            if let Ok(r) = parse(&text) {
                return r;
            }
        }
    }
    parse(SNAPSHOT).unwrap_or(Registry { agents: Vec::new() })
}

/// What the user chose.
pub enum Action {
    /// Use the Claude API with this key.
    UseApiKey(String),
    /// Use an ACP agent: the command to run and its display name.
    UseAgent { command: String, name: String },
}

pub struct ConnectDialog {
    pub open: bool,
    registry: Registry,
    /// Where the current list came from, for the small print.
    source: &'static str,
    fetch: Option<mpsc::Receiver<Result<String, String>>>,
    fetched_once: bool,
    key_draft: String,
    filter: String,
    /// `npx` found on this machine (checked when the dialog opens).
    npx: Option<Result<String, String>>,
}

impl Default for ConnectDialog {
    fn default() -> Self {
        Self {
            open: false,
            registry: load_offline(),
            source: "built-in list",
            fetch: None,
            fetched_once: false,
            key_draft: String::new(),
            filter: String::new(),
            npx: None,
        }
    }
}

impl ConnectDialog {
    /// Show the dialog, checking for Node and refreshing the list once per
    /// run. `rt` runs the fetch so the GUI never waits on the network.
    pub fn show(&mut self, rt: &tokio::runtime::Runtime) {
        self.open = true;
        self.npx = Some(crate::acp::resolve_command("npx"));
        if !self.fetched_once {
            self.refresh(rt);
        }
    }

    fn refresh(&mut self, rt: &tokio::runtime::Runtime) {
        self.fetched_once = true;
        let (tx, rx) = mpsc::channel();
        self.fetch = Some(rx);
        rt.spawn(async move {
            let result = async {
                let resp = reqwest::get(REGISTRY_URL)
                    .await
                    .map_err(|e| e.to_string())?;
                let resp = resp.error_for_status().map_err(|e| e.to_string())?;
                resp.text().await.map_err(|e| e.to_string())
            }
            .await;
            let _ = tx.send(result);
        });
    }

    fn poll_fetch(&mut self) {
        let Some(rx) = &self.fetch else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(text)) => {
                self.fetch = None;
                match parse(&text) {
                    Ok(r) => {
                        self.registry = r;
                        self.source = "live list";
                        if let Some(p) = cache_path() {
                            let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
                            let _ = std::fs::write(p, text);
                        }
                    }
                    Err(e) => tracing::warn!("ACP registry: {e}"),
                }
            }
            Ok(Err(e)) => {
                self.fetch = None;
                tracing::info!("ACP registry not fetched ({e}); using the {}", self.source);
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => self.fetch = None,
        }
    }

    /// Draw the window. `current_command` is Settings ▸ Agent command, to
    /// mark the agent in use; `has_key` whether a Claude key is set.
    pub fn ui(
        &mut self,
        ctx: &egui::Context,
        p: &Palette,
        rt: &tokio::runtime::Runtime,
        current_command: &str,
        has_key: bool,
    ) -> Option<Action> {
        if !self.open {
            return None;
        }
        self.poll_fetch();
        let mut action = None;
        let mut open = self.open;
        let screen = ctx.content_rect();
        egui::Window::new("Connect an assistant")
            .id(egui::Id::unique("connect_dialog"))
            .open(&mut open)
            .collapsible(false)
            .default_size(egui::vec2(620.0, (screen.height() * 0.8).min(640.0)))
            .show(ctx, |ui| {
                ui.label(
                    "Kognit works with Claude through the API, or with any coding agent \
                     that speaks the Agent Client Protocol. Pick one; you can change it \
                     any time from the chat header or here.",
                );
                ui.add_space(6.0);

                // --- Claude API ---
                crate::theme::pane_title(ui, p, "Claude (API)");
                ui.horizontal(|ui| {
                    let edit = egui::TextEdit::singleline(&mut self.key_draft)
                        .password(true)
                        .hint_text(if has_key { "a key is set; paste to replace" } else { "sk-ant-…" })
                        .desired_width(300.0);
                    ui.add(edit);
                    if ui
                        .add_enabled(!self.key_draft.trim().is_empty(), egui::Button::new("Use key"))
                        .clicked()
                    {
                        action = Some(Action::UseApiKey(self.key_draft.trim().to_owned()));
                        self.key_draft.clear();
                    }
                });
                ui.label(
                    egui::RichText::new(
                        "Paid per use, billed by Anthropic. Stored in Kognit's config file; \
                         the ANTHROPIC_API_KEY variable or a key.txt file works too.",
                    )
                    .small()
                    .color(p.muted),
                );
                ui.add_space(10.0);

                // --- ACP agents ---
                ui.horizontal(|ui| {
                    crate::theme::pane_title(ui, p, "Agents (ACP)");
                    ui.label(
                        egui::RichText::new(format!(
                            "{} from the ACP Registry, {}",
                            self.registry.agents.len(),
                            self.source
                        ))
                        .small()
                        .color(p.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.fetch.is_some() {
                            ui.spinner();
                        } else if ui.small_button("Refresh").clicked() {
                            self.refresh(rt);
                        }
                    });
                });
                match &self.npx {
                    Some(Ok(_)) => {
                        ui.label(
                            egui::RichText::new(
                                "Node.js found. The first start of an agent downloads it \
                                 (npx), which can take a minute; after that it is quick.",
                            )
                            .small()
                            .color(p.muted),
                        );
                    }
                    _ => {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(
                                p.warn,
                                "Node.js was not found. These agents run through its npx \
                                 command; install Node.js, then reopen this window.",
                            );
                            if ui.link("nodejs.org").clicked() {
                                ctx.open_url(egui::OpenUrl::new_tab("https://nodejs.org/en/download"));
                            }
                        });
                    }
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("filter by name")
                        .desired_width(240.0),
                );
                ui.add_space(4.0);
                let needle = self.filter.to_lowercase();
                let node_ok = matches!(self.npx, Some(Ok(_)));
                let mut agents: Vec<&AgentEntry> = self
                    .registry
                    .agents
                    .iter()
                    .filter(|a| needle.is_empty() || a.name.to_lowercase().contains(&needle) || a.description.to_lowercase().contains(&needle))
                    .collect();
                // The two most people start with first, then the rest by name.
                agents.sort_by_key(|a| (featured_rank(&a.id), a.name.to_lowercase()));
                // Bounded, or the window grows past the bottom of the screen
                // to fit all forty-odd rows.
                egui::ScrollArea::vertical()
                    .id_salt("connect_agents")
                    .auto_shrink([false, false])
                    .max_height((screen.height() * 0.45).max(200.0))
                    .show(ui, |ui| {
                        for a in agents {
                            let current = a.matches_command(current_command);
                            egui::Frame::NONE
                                .fill(if current { p.raised } else { egui::Color32::TRANSPARENT })
                                .inner_margin(egui::Margin::symmetric(6, 4))
                                .corner_radius(4.0)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(egui::RichText::new(&a.name).strong());
                                        ui.label(egui::RichText::new(&a.version).small().color(p.muted));
                                        if current {
                                            ui.label(egui::RichText::new("in use").small().color(p.accent));
                                        }
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if let Some(cmd) = a.npx_command() {
                                                if ui
                                                    .add_enabled(node_ok && !current, egui::Button::new("Use"))
                                                    .on_hover_text(&cmd)
                                                    .on_disabled_hover_text(if current { "This is the current agent" } else { "Needs Node.js" })
                                                    .clicked()
                                                {
                                                    action = Some(Action::UseAgent { command: cmd, name: a.name.clone() });
                                                }
                                            } else if let Some(url) = a.link() {
                                                if a.distribution.binary.is_some() {
                                                    ui.label(
                                                        egui::RichText::new("download")
                                                            .small()
                                                            .color(p.muted),
                                                    );
                                                }
                                                if ui
                                                    .small_button("Website")
                                                    .on_hover_text("Shipped as a download; install it from its site, then put its command in Settings ▸ Agent command")
                                                    .clicked()
                                                {
                                                    ctx.open_url(egui::OpenUrl::new_tab(url));
                                                }
                                            }
                                        });
                                    });
                                    if !a.description.is_empty() {
                                        ui.label(egui::RichText::new(&a.description).small().color(p.muted));
                                    }
                                });
                        }
                    });
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(
                        "Each agent signs you in its own way on first use (a browser window \
                         or a key); Kognit asks it to when it says so. Gemini CLI and \
                         Antigravity need a Google account; Claude Agent uses your Claude \
                         Code login.",
                    )
                    .small()
                    .color(p.muted),
                );
            });
        self.open = open;
        if action.is_some() {
            self.open = false;
        }
        action
    }
}

/// Sort key: the usual first choices at the top, everything else after.
fn featured_rank(id: &str) -> u8 {
    match id {
        "claude-acp" => 0,
        "gemini" => 1,
        "antigravity-acp" => 2,
        "codex-acp" => 3,
        "github-copilot-cli" => 4,
        _ => 9,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_parses_and_builds_npx_commands() {
        let r = parse(SNAPSHOT).unwrap();
        assert!(r.agents.len() > 20, "{}", r.agents.len());
        let gemini = r.agents.iter().find(|a| a.id == "gemini").unwrap();
        let cmd = gemini.npx_command().unwrap();
        assert!(cmd.starts_with("npx -y @google/gemini-cli@"), "{cmd}");
        assert!(cmd.ends_with(" --acp"), "{cmd}");
        assert!(gemini.matches_command(&cmd));
        assert!(
            gemini.matches_command("npx -y @google/gemini-cli@0.1.0 --acp"),
            "any version"
        );
        assert!(!gemini.matches_command("claude-agent-acp"));
        let claude = r.agents.iter().find(|a| a.id == "claude-acp").unwrap();
        assert!(claude
            .npx_command()
            .unwrap()
            .contains("@agentclientprotocol/claude-agent-acp@"));
        // Binary-only agents have no npx command but a link.
        let bin = r
            .agents
            .iter()
            .find(|a| a.distribution.npx.is_none())
            .unwrap();
        assert!(bin.npx_command().is_none());
        assert!(bin.link().is_some(), "{}", bin.id);
    }

    #[test]
    fn package_names_and_quoting() {
        assert_eq!(
            package_name("@google/gemini-cli@0.67.0"),
            "@google/gemini-cli"
        );
        assert_eq!(package_name("cline@3.0.74"), "cline");
        assert_eq!(package_name("@scope/plain"), "@scope/plain");
        assert_eq!(shell_word("--acp"), "--acp");
        assert_eq!(shell_word("has space"), "'has space'");
    }
}
