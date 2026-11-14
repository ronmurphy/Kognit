//! Agent Client Protocol (ACP) client: run an external coding agent (Claude
//! Code through an adapter, Gemini CLI, the fake agent in `tools/`) as a
//! subprocess and talk to it over JSON-RPC on its stdin/stdout.
//!
//! ```text
//!   GUI thread                      agent thread (own tokio runtime)        child process
//!   ──────────                      ───────────────────────────────         ─────────────
//!   handle.prompt(text) ──prompts──▶ send_request(PromptRequest) ──stdin──▶ agent
//!   poll events ◀──events─────────── notifications / requests  ◀──stdout── agent
//!      │ ReadFile/WriteFile/Interact carry a oneshot the GUI answers
//!      └─▶ reply ──────────────────▶ responder.respond(...)     ──stdin──▶ agent
//! ```
//!
//! Roles: Kognit is the *client*; the agent is the *agent*. The agent asks
//! Kognit to read and write files and to approve tool calls, which is how
//! the diff review and approval card stay in the loop. The agent uses its own
//! model access (e.g. your Claude subscription), not Kognit's API key.
//!
//! The SDK's connection future runs on a dedicated thread with its own
//! current-thread tokio runtime, so nothing here touches egui or the app's
//! main runtime.

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AuthenticateRequest, CancelNotification, ClientCapabilities, ContentBlock,
    CreateTerminalRequest, CreateTerminalResponse, FileSystemCapabilities, HttpHeader,
    ImageContent, InitializeRequest, KillTerminalRequest, KillTerminalResponse,
    ListSessionsRequest, LoadSessionRequest, McpServer, McpServerHttp, NewSessionRequest,
    PermissionOptionKind, PromptRequest, ReadTextFileRequest, ReadTextFileResponse,
    ReleaseTerminalRequest, ReleaseTerminalResponse, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
    SessionConfigId, SessionConfigKind, SessionConfigOption, SessionConfigOptionValue,
    SessionConfigSelectOptions, SessionId, SessionModeId, SessionNotification, SessionUpdate,
    SetSessionConfigOptionRequest, SetSessionModeRequest, SystemPrompt, TerminalExitStatus,
    TerminalOutputRequest, TerminalOutputResponse, TextContent, ToolCallContent,
    WaitForTerminalExitRequest, WaitForTerminalExitResponse, WriteTextFileRequest,
    WriteTextFileResponse,
};
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::{AcpAgent, Agent, Client, ErrorCode};
use kognit_ai::interact::{UserPrompt, UserReply, UserRequest};
use tokio::sync::{mpsc, oneshot};

/// What the agent thread tells the GUI.
#[derive(Debug)]
pub enum AcpEvent {
    /// The agent's name, sent right after `initialize`, before any replay.
    Agent(String),
    /// Connected, initialised, session created (or loaded). `session` is
    /// its id, so the History menu can mark the one open here.
    Ready {
        agent: String,
        session: String,
        /// Where Kognit's guide reached the agent.
        guide: GuidePlace,
    },
    /// The agent's stored sessions for this folder, newest first:
    /// `(id, title, updated)`, `updated` as the agent sent it (RFC 3339,
    /// usually UTC). Sent after connecting when the agent can list and load
    /// sessions (Claude Code can; so can some others).
    Sessions {
        agent: String,
        list: Vec<(String, String, String)>,
    },
    /// A user message Kognit did not send: a past turn, replayed when a
    /// session is loaded, or one typed on another device (the Claude app or
    /// claude.ai with Remote Control on), which starts a turn of its own.
    UserText(String),
    /// The modes the agent offers for this session (Claude Code: ask before
    /// edits, accept edits, plan, ...), with the current one. `(id, name,
    /// description)` per mode. Sent right after `Ready` when the agent has any.
    Modes {
        current: String,
        available: Vec<(String, String, String)>,
    },
    /// The agent switched mode (after our request, or on its own, e.g. when
    /// the user typed a `/mode` command it understands).
    ModeChanged(String),
    /// The agent's session configuration options (model, thinking level,
    /// toggles) with their current values. Sent after the session starts
    /// and again after each change; the chat shows them as dropdowns.
    ConfigOptions(Vec<ConfigOption>),
    Text(String),
    Thought(String),
    ToolCall {
        id: String,
        title: String,
        kind: String,
        status: String,
        detail: String,
    },
    ToolUpdate {
        id: String,
        status: Option<String>,
        title: Option<String>,
        detail: Option<String>,
    },
    Plan(Vec<String>),
    /// The agent wants a file's text, or a window of it: `line` is 1-based,
    /// `limit` a line count. Answer on `reply`.
    ReadFile {
        path: PathBuf,
        line: Option<u32>,
        limit: Option<u32>,
        reply: oneshot::Sender<Result<String, String>>,
    },
    /// The agent wants to write a file. Answer on `reply` once done.
    WriteFile {
        path: PathBuf,
        content: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// A permission request, already shaped as an approval card.
    Interact(UserRequest),
    /// `terminal/create`: run `command args` in a Kognit terminal tab.
    TerminalCreate {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
        cwd: Option<PathBuf>,
        reply: oneshot::Sender<Result<String, String>>,
    },
    /// `terminal/output`: what the command printed so far, and its exit if done.
    TerminalOutput {
        id: String,
        reply: oneshot::Sender<Result<TerminalSnapshot, String>>,
    },
    /// `terminal/wait_for_exit`: answered when the command finishes.
    TerminalWait {
        id: String,
        reply: oneshot::Sender<Result<ExitInfo, String>>,
    },
    TerminalKill {
        id: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    TerminalRelease {
        id: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Output an agent produced for a command it ran *itself*, forwarded via
    /// the `_meta.terminal_output[_delta]` tool-call extension (Claude Code's
    /// adapter does this instead of calling `terminal/create`). Shown in the
    /// terminal panel as a log tab keyed by `id`.
    TerminalText {
        id: String,
        title: Option<String>,
        data: String,
    },
    /// The matching exit, from `_meta.terminal_exit`.
    TerminalExited {
        id: String,
        code: Option<i64>,
    },
    /// The agent is about to touch these files with its *own* tools (seen in
    /// a tool call's locations or a permission request's diff), each with
    /// its text at that moment (`None`: no such file yet). Read here, on the
    /// agent's thread, as the call is announced: while the screen is locked
    /// the window handles nothing until it is unlocked, and by then the
    /// files have changed. Kognit reviews the result after the turn.
    FilesMayChange(Vec<(PathBuf, Option<String>)>),
    /// A message typed on the phone is starting a turn Kognit did not: the
    /// workspace's dirty files as it arrives (`gitwatch`), taken here for
    /// the same reason, so the review can catch what the turn changed with
    /// tools that name no file. Sent just before that message's `UserText`.
    TurnBaseline(crate::gitwatch::Snapshot),
    PromptDone {
        stop_reason: String,
    },
    /// The agent finished a model cycle (its usage report carried the
    /// session's cost, which Claude Code sends only then). A turn Kognit
    /// started ends with `PromptDone`; a turn started from another device
    /// has no prompt of Kognit's to answer, so this marks its end.
    CycleEnded,
    /// The agent's report of its token use: how full the context window
    /// is, the cost so far, a plan limit. Claude Code sends one as the
    /// reply streams, at the end of each cycle, after compacting, and when
    /// a plan limit changes.
    Usage(crate::usage::Usage),
    Error(String),
    /// Something worth a quiet line in the transcript (signing in, say).
    Note(String),
    /// A command the agent runs in its own shell (an `execute` tool call),
    /// as seen from its tool-call notifications: `status` is the ACP tool
    /// status (`pending`, `in_progress`, `completed`, `failed`), `None`
    /// when an update only renames the command. Made by the chat from
    /// `ToolCall`/`ToolUpdate`, for the Tasks pane.
    AgentCommand {
        id: String,
        title: Option<String>,
        status: Option<String>,
    },
    /// Kognit is turning on Claude Code's Remote Control by itself (the
    /// setting is on): this command went to the agent as the session's
    /// first message, before `Ready`. The agent's answer (with the link)
    /// arrives as `Text`, then `RemoteControlDone`.
    RemoteControlSent(String),
    /// The answer to `RemoteControlSent` is complete, or why it failed.
    RemoteControlDone(Result<(), String>),
    /// A loaded session's system prompt lacks Kognit's guide, so Kognit is
    /// sending it as a message of its own, before `Ready` (and before
    /// Remote Control). The agent's short answer streams as `Text`.
    GuideSent,
    /// That message's turn ended (or failed, with why).
    GuideDone(Result<(), String>),
    /// The connection ended (agent exited or we closed it).
    Closed,
}

/// Claude Code's adapter offers Remote Control as this slash command.
const REMOTE_CONTROL: &str = "remote-control";

/// How long to wait for the agent's list of slash commands after a session
/// starts. Claude Code's adapter sends it straight away; an agent with no
/// slash commands never sends one.
/// (`cfg!(test)` is true in test builds, so the test of an agent without
/// commands waits only a second.)
const COMMANDS_WAIT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

/// How long, as an agent is let go, Kognit waits for its answer to
/// `/remote-control off` (see `turn_off_remote_control`).
const RC_OFF_WAIT: Duration = Duration::from_secs(5);

/// Whether `prompt` is a `/remote-control` command, and if so whether it
/// turns Remote Control on (`Some(true)`) or off (`Some(false)`).
fn remote_control_switch(prompt: &str) -> Option<bool> {
    let mut words = prompt.split_whitespace();
    if words.next()? != format!("/{REMOTE_CONTROL}") {
        return None;
    }
    // `/remote-control off` turns it off; anything else (a name, or
    // nothing) turns it on.
    let rest: Vec<&str> = words.collect();
    Some(!(rest.len() == 1 && rest[0].eq_ignore_ascii_case("off")))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExitInfo {
    pub code: Option<u32>,
    pub signal: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct TerminalSnapshot {
    pub output: String,
    pub truncated: bool,
    pub exit: Option<ExitInfo>,
}

fn exit_status(e: &ExitInfo) -> TerminalExitStatus {
    TerminalExitStatus::new()
        .exit_code(e.code)
        .signal(e.signal.clone())
}

/// One of an agent's session options, as the chat header shows it. A
/// boolean option is a two-entry select ("On"/"Off") with `boolean` set,
/// so one dropdown widget covers both kinds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigOption {
    pub id: String,
    pub name: String,
    /// The current value id (for a boolean, "true" or "false").
    pub current: String,
    /// `(value id, name, description)`, groups flattened.
    pub choices: Vec<(String, String, String)>,
    pub boolean: bool,
}

fn config_options_of(opts: &[SessionConfigOption]) -> Vec<ConfigOption> {
    opts.iter()
        // The session mode is a config option too in newer agents (Claude
        // Code lists it with category "mode"); Kognit already has the Mode
        // picker for that, so one copy is enough.
        .filter(|o| {
            !matches!(
                o.category,
                Some(agent_client_protocol::v1::schema::SessionConfigOptionCategory::Mode)
            )
        })
        .map(|o| match &o.kind {
            SessionConfigKind::Select(sel) => {
                let flat: Vec<(String, String, String)> = match &sel.options {
                    SessionConfigSelectOptions::Ungrouped(list) => list
                        .iter()
                        .map(|c| {
                            (
                                c.value.0.to_string(),
                                c.name.clone(),
                                c.description.clone().unwrap_or_default(),
                            )
                        })
                        .collect(),
                    SessionConfigSelectOptions::Grouped(groups) => groups
                        .iter()
                        .flat_map(|g| {
                            g.options.iter().map(move |c| {
                                (
                                    c.value.0.to_string(),
                                    format!("{}: {}", g.name, c.name),
                                    c.description.clone().unwrap_or_default(),
                                )
                            })
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                ConfigOption {
                    id: o.id.0.to_string(),
                    name: o.name.clone(),
                    current: sel.current_value.0.to_string(),
                    choices: flat,
                    boolean: false,
                }
            }
            SessionConfigKind::Boolean(b) => ConfigOption {
                id: o.id.0.to_string(),
                name: o.name.clone(),
                current: b.current_value.to_string(),
                choices: vec![
                    ("true".into(), "On".into(), String::new()),
                    ("false".into(), "Off".into(), String::new()),
                ],
                boolean: true,
            },
            _ => ConfigOption {
                id: o.id.0.to_string(),
                name: o.name.clone(),
                current: String::new(),
                choices: Vec::new(),
                boolean: false,
            },
        })
        .filter(|c| !c.choices.is_empty())
        .collect()
}

/// One user turn for the agent: text plus any screenshots the user
/// attached, as `(path on disk, PNG bytes)`.
#[derive(Debug, Default)]
pub struct Prompt {
    pub text: String,
    pub images: Vec<(PathBuf, Vec<u8>)>,
}

impl Prompt {
    /// Text only, no pictures. The GUI builds its prompts in place; the
    /// tests use this.
    #[cfg(test)]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            images: Vec::new(),
        }
    }
}

/// The GUI's end of a running agent.
pub struct AcpHandle {
    prompts: mpsc::UnboundedSender<Prompt>,
    cancels: mpsc::UnboundedSender<()>,
    modes: mpsc::UnboundedSender<String>,
    /// `(option id, value id, is boolean)`.
    configs: mpsc::UnboundedSender<(String, String, bool)>,
    /// The agent's thread, so `close` can wait for it to finish.
    thread: Option<std::thread::JoinHandle<()>>,
}

impl AcpHandle {
    /// Let the agent go, as dropping the handle does, but wait (at most
    /// `wait`) for its thread to finish: for Kognit's quit, when the
    /// process would otherwise end before the agent has turned Remote
    /// Control off, and Claude Code would leave its claude.ai session in
    /// the list instead of archiving it.
    pub fn close(mut self, wait: Duration) {
        let thread = self.thread.take();
        // Dropping the senders is what tells the thread to wind up.
        drop(self);
        let Some(thread) = thread else { return };
        let deadline = std::time::Instant::now() + wait;
        while !thread.is_finished() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Send a user turn. Returns false if the agent is gone.
    pub fn prompt(&self, prompt: Prompt) -> bool {
        self.prompts.send(prompt).is_ok()
    }

    /// Ask the agent to stop the current turn.
    pub fn cancel(&self) {
        let _ = self.cancels.send(());
    }

    /// Switch the session to one of the modes announced in `AcpEvent::Modes`.
    /// Takes effect between turns.
    pub fn set_mode(&self, id: String) {
        let _ = self.modes.send(id);
    }

    /// Change one of the options announced in `AcpEvent::ConfigOptions`.
    /// Takes effect between turns; the agent answers with the full list.
    pub fn set_config(&self, id: String, value: String, boolean: bool) {
        let _ = self.configs.send((id, value, boolean));
    }
}

/// Extra places to look for an agent binary besides `PATH`. npm's global
/// installs land in one of these depending on how npm was set up, and a
/// desktop launcher's PATH often lacks them.
fn extra_bin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = dirs::home_dir() {
        for rel in [".local/bin", ".npm-global/bin", ".volta/bin", ".bun/bin"] {
            dirs.push(home.join(rel));
        }
        // nvm keeps one bin dir per Node version.
        if let Ok(entries) = std::fs::read_dir(home.join(".nvm/versions/node")) {
            for e in entries.flatten() {
                dirs.push(e.path().join("bin"));
            }
        }
    }
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs
}

/// Is `command` Claude Code's ACP adapter, at any version or path? Only it
/// can resume the sessions stored in `~/.claude/projects`.
pub fn is_claude_code(command: &str) -> bool {
    command.split_whitespace().any(|word| {
        let word = word.trim_matches(|c| c == '\'' || c == '"');
        // The last path segment: `/home/me/.local/bin/claude-agent-acp`
        // and `@agentclientprotocol/claude-agent-acp@0.101.0` both end in
        // the adapter's name (plus a version for npx).
        let name = word.rsplit('/').next().unwrap_or(word);
        name.starts_with("claude-agent-acp") || name.starts_with("claude-code-acp")
    })
}

/// Make sure the program in `command` can be found, searching `PATH` and the
/// usual npm locations, and rewrite it to an absolute path if it was found
/// outside `PATH`. Returns a readable error when it is missing.
pub fn resolve_command(command: &str) -> Result<String, String> {
    let trimmed = command.trim();
    let Some(program) = trimmed.split_whitespace().next() else {
        return Err("the agent command is empty (Settings > Agent command)".into());
    };
    let rest = trimmed[program.len()..].to_owned();

    if program.contains('/') {
        return if Path::new(program).is_file() {
            Ok(trimmed.to_owned())
        } else {
            Err(format!("{program} does not exist"))
        };
    }
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
        .unwrap_or(false);
    if on_path {
        return Ok(trimmed.to_owned());
    }
    if let Some(found) = extra_bin_dirs()
        .into_iter()
        .map(|d| d.join(program))
        .find(|p| p.is_file())
    {
        tracing::info!("agent `{program}` found at {}", found.display());
        return Ok(format!("{}{rest}", found.display()));
    }
    Err(format!(
        "`{program}` was not found on PATH or in ~/.local/bin, ~/.npm-global/bin, \
         /usr/local/bin. Install it (for Claude Code: \
         npm install -g @agentclientprotocol/claude-agent-acp) or put its full \
         path in Settings > Agent command."
    ))
}

/// Spawn `command` (e.g. `claude-agent-acp` or `python3 tools/fake-acp-agent.py`)
/// with `cwd` as the session's working directory. Events arrive on `events`.
/// Dropping the handle closes the prompt channel, which ends the connection
/// and shuts the child down.
/// What a new agent is set up with, besides its command and folder.
/// `..Default::default()` leaves the rest unset (each is an `Option`).
#[derive(Default)]
pub struct Setup {
    /// A stored session to load instead of creating a new one; the agent
    /// replays its history as notifications and then continues with full
    /// context.
    pub resume: Option<String>,
    /// Kognit's MCP server (`mcp.rs`), offered to the agent in the
    /// session's MCP server list.
    pub tools: Option<crate::mcp::Endpoint>,
    /// A session name: Claude Code's Remote Control is turned on with it
    /// before the session is reported ready.
    pub remote_control: Option<String>,
    /// What the agent should know about Kognit (`chat::acp_preamble`). It
    /// goes into the session's system prompt when the agent takes one
    /// (Claude Code's adapter does), so it is there before any message,
    /// one typed on the phone included, and the user's messages stay their
    /// own. Otherwise it goes ahead of the first prompt Kognit sends.
    pub guide: Option<String>,
    /// The session to resume has the guide in its system prompt already:
    /// Kognit started it that way. Claude Code keeps a session's first
    /// system prompt when it is loaded again and ignores a new one, so a
    /// session that began without the guide is sent it as a message of its
    /// own instead (`send_guide`). `claude_sessions::guide_in_system_prompt`
    /// tells.
    pub guide_in_session: bool,
    /// Options the user picked in the chat header in an earlier session,
    /// as `(option id, value id)`: set again before the session counts as
    /// ready, since a session starts on the agent's defaults.
    pub options: Vec<(String, String)>,
}

/// Set the saved options (`Setup::options`) on a session that has just
/// started, and return the agent's list as it is afterwards. An option the
/// agent no longer has, or a value it no longer offers (a retired model),
/// is skipped; one already at the saved value is left alone.
async fn apply_saved_options(
    cx: &ConnectionTo<Agent>,
    sid: &SessionId,
    mut current: Vec<SessionConfigOption>,
    saved: &[(String, String)],
) -> Vec<SessionConfigOption> {
    for (id, value) in saved {
        // What the header would show for this option right now.
        let shown = config_options_of(&current);
        let Some(opt) = shown.iter().find(|o| o.id == *id) else {
            continue;
        };
        if !wants_change(opt, value) {
            continue;
        }
        let v: SessionConfigOptionValue = if opt.boolean {
            SessionConfigOptionValue::from(value == "true")
        } else {
            SessionConfigOptionValue::from(value.as_str())
        };
        let req =
            SetSessionConfigOptionRequest::new(sid.clone(), SessionConfigId::new(id.as_str()), v);
        match cx.send_request(req).block_task().await {
            // The answer is the whole list, with anything that changed
            // along with it (a model with other effort levels, say).
            Ok(resp) => current = resp.config_options,
            Err(e) => tracing::warn!("could not restore option {id}: {e}"),
        }
    }
    current
}

/// Should the saved `value` be sent for `opt`? Only when the agent offers
/// it and it is not what the option holds already.
fn wants_change(opt: &ConfigOption, value: &str) -> bool {
    opt.current != value && opt.choices.iter().any(|(v, _, _)| v == value)
}

/// Where Kognit's guide reached the agent, for the chat to say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuidePlace {
    /// In the session's system prompt.
    SystemPrompt,
    /// Sent as a message of its own after the session loaded.
    OwnMessage,
    /// Kept to go ahead of the first prompt Kognit sends.
    FirstPrompt,
    /// There was no guide to give.
    Nowhere,
}

/// What follows the guide when it is sent as a message of its own. It goes
/// before the guide's closing `---` line, so a replay or History title
/// shows nothing for this message (`claude_sessions::without_kognit_note`).
const GUIDE_ALONE: &str = "(Kognit sent this note as a message of its own as the \
session resumed, because the session's system prompt does not have it. Answer \
in one short line; the user writes next.)";

/// Spawn the agent, set up as `setup` says.
pub fn start(
    command: &str,
    cwd: PathBuf,
    events: mpsc::UnboundedSender<AcpEvent>,
    setup: Setup,
) -> AcpHandle {
    let (prompt_tx, prompt_rx) = mpsc::unbounded_channel();
    let (cancel_tx, cancel_rx) = mpsc::unbounded_channel();
    let (mode_tx, mode_rx) = mpsc::unbounded_channel();
    let (config_tx, config_rx) = mpsc::unbounded_channel();
    let command_owned = command.to_owned();
    let events_for_err = events.clone();
    let thread = std::thread::Builder::new()
        .name("acp-agent".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = events_for_err.send(AcpEvent::Error(format!("runtime: {e}")));
                    return;
                }
            };
            let inbox = Inbox {
                prompts: prompt_rx,
                cancels: cancel_rx,
                modes: mode_rx,
                configs: config_rx,
            };
            if let Err(e) = rt.block_on(run(command_owned, cwd, events.clone(), inbox, setup)) {
                let _ = events.send(AcpEvent::Error(e.to_string()));
            }
            let _ = events.send(AcpEvent::Closed);
        })
        .expect("spawn acp thread");
    AcpHandle {
        prompts: prompt_tx,
        cancels: cancel_tx,
        modes: mode_tx,
        configs: config_tx,
        thread: Some(thread),
    }
}

/// `session/new`, signing in first if the agent asks. An agent from the
/// ACP Registry answers "authentication required" (code -32000) until the
/// client calls `authenticate` with one of the methods it advertised at
/// initialize; the agent then runs its own sign-in (a browser window for
/// Google or GitHub accounts, a stored key) and the session is retried.
async fn new_session(
    cx: &ConnectionTo<Agent>,
    cwd: PathBuf,
    auth_methods: &[agent_client_protocol::v1::schema::AuthMethod],
    agent_name: &str,
    events: &mpsc::UnboundedSender<AcpEvent>,
    mcp_servers: Vec<McpServer>,
    system_prompt: Option<SystemPrompt>,
) -> agent_client_protocol::Result<agent_client_protocol::v1::schema::NewSessionResponse> {
    let request = NewSessionRequest::new(cwd)
        .mcp_servers(mcp_servers)
        .system_prompt(system_prompt);
    // Kept for a second try after signing in (`send_request` takes it).
    let retry = request.clone();
    match cx.send_request(request).block_task().await {
        Ok(s) => Ok(s),
        Err(e) if e.code == ErrorCode::AUTH_REQUIRED => {
            let Some(method) = auth_methods.first() else {
                return Err(e);
            };
            let _ = events.send(AcpEvent::Note(format!(
                "{agent_name} needs you to sign in ({}). Follow the window or terminal it \
                 opens; Kognit continues when it is done.",
                method.name()
            )));
            cx.send_request(AuthenticateRequest::new(method.id().clone()))
                .block_task()
                .await?;
            cx.send_request(retry).block_task().await
        }
        Err(e) => Err(e),
    }
}

/// Kognit's MCP server as ACP describes one: its URL, and the token in the
/// header the agent sends with every request.
fn kognit_tools_server(ep: &crate::mcp::Endpoint) -> McpServer {
    McpServer::Http(
        McpServerHttp::new(crate::mcp::SERVER_NAME, ep.url.clone()).headers(vec![HttpHeader::new(
            "Authorization",
            format!("Bearer {}", ep.token),
        )]),
    )
}

/// Turn on Claude Code's Remote Control for the session just set up, as if
/// the user had typed `/remote-control <name>` first. Only when the agent
/// offers that command: Claude Code's adapter lists its slash commands
/// (`available_commands_update`) right after a session starts or loads, and
/// lists this one when Claude Code is signed in with a claude.ai account.
///
/// It runs here, on the agent's thread, rather than in the window's loop,
/// so it works even while the window is not drawing (a locked screen),
/// which is when a restart asked for from the phone needs it.
async fn turn_on_remote_control(
    cx: &ConnectionTo<Agent>,
    sid: &SessionId,
    agent: &str,
    name: &str,
    commands: &mut mpsc::UnboundedReceiver<Vec<String>>,
    events: &mpsc::UnboundedSender<AcpEvent>,
) -> bool {
    let offered = match tokio::time::timeout(COMMANDS_WAIT, commands.recv()).await {
        Ok(Some(list)) => list.iter().any(|c| c == REMOTE_CONTROL),
        // No list in time (or the agent went away): no command to send.
        _ => false,
    };
    if !offered {
        let _ = events.send(AcpEvent::Note(format!(
            "Remote Control is on in Settings, but {agent} does not offer \
             /{REMOTE_CONTROL} (Claude Code does when signed in with a claude.ai \
             account), so it was not turned on."
        )));
        return false;
    }
    let text = format!("/{REMOTE_CONTROL} {name}");
    let _ = events.send(AcpEvent::RemoteControlSent(text.clone()));
    let blocks = vec![ContentBlock::Text(TextContent::new(text))];
    let result = cx
        .send_request(PromptRequest::new(sid.clone(), blocks))
        .block_task()
        .await;
    let worked = result.is_ok();
    // `map` drops the agent's answer (only its stop reason) and keeps "it
    // worked"; `map_err` turns the error into text for the transcript.
    let _ = events.send(AcpEvent::RemoteControlDone(
        result.map(|_| ()).map_err(|e| e.to_string()),
    ));
    worked
}

/// Turn Remote Control off as the agent is let go (a new chat, another
/// chat reopened, Kognit quitting or restarting). Claude Code archives
/// the claude.ai session when Remote Control is turned off; a process
/// that is simply stopped leaves it in the session list, offline, and
/// every reopened chat adds another (Claude Code's ACP adapter starts a
/// new claude.ai session each time rather than reattaching the old one).
/// Waits at most `RC_OFF_WAIT`; nobody is watching by now, so the answer
/// is not reported.
async fn turn_off_remote_control(cx: &ConnectionTo<Agent>, sid: &SessionId) {
    let text = format!("/{REMOTE_CONTROL} off");
    let blocks = vec![ContentBlock::Text(TextContent::new(text))];
    let request = cx
        .send_request(PromptRequest::new(sid.clone(), blocks))
        .block_task();
    if tokio::time::timeout(RC_OFF_WAIT, request).await.is_err() {
        tracing::warn!("no answer to /{REMOTE_CONTROL} off in time");
    }
}

/// Send Kognit's guide as a message of its own, to a loaded session whose
/// system prompt lacks it (see `Setup::guide_in_session`). Like Remote
/// Control's command, from the agent's thread, so it works while the
/// window is paused.
async fn send_guide(
    cx: &ConnectionTo<Agent>,
    sid: &SessionId,
    guide: &str,
    events: &mpsc::UnboundedSender<AcpEvent>,
) {
    let _ = events.send(AcpEvent::GuideSent);
    let text = format!("{guide}\n\n{GUIDE_ALONE}\n\n---\n");
    let blocks = vec![ContentBlock::Text(TextContent::new(text))];
    let result = cx
        .send_request(PromptRequest::new(sid.clone(), blocks))
        .block_task()
        .await;
    let _ = events.send(AcpEvent::GuideDone(
        result.map(|_| ()).map_err(|e| e.to_string()),
    ));
}

/// A prompt with Kognit's guide in front, for an agent that takes no
/// system prompt. The `---` line ends the guide; `claude_sessions.rs`
/// looks for it to show the user's own words in session titles.
fn with_guide(guide: &str, text: &str) -> String {
    format!("{guide}\n\n---\n{text}")
}

/// A message that is one slash command for the agent, like `/remote-control`
/// or `/compact 20`: a single line whose first word is `/` and a name.
pub fn is_slash_command(prompt: &str) -> bool {
    let p = prompt.trim();
    if p.contains('\n') {
        return false;
    }
    let Some(name) = p
        .split_whitespace()
        .next()
        .and_then(|w| w.strip_prefix('/'))
    else {
        return false;
    };
    // `/home/brad/notes.md` is a path, not a command: a command's name is
    // letters, digits and `-`, `_` or `:` (plugin commands), no more slashes.
    name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
}

/// The content blocks for one user turn. Pictures go first (the model
/// looks, then reads the question). An agent that cannot take images gets
/// a note with the PNG's path, which its own file tools can open.
fn prompt_blocks(prompt: Prompt, takes_images: bool) -> Vec<ContentBlock> {
    let mut blocks = Vec::new();
    let mut text = prompt.text;
    for (path, png) in prompt.images {
        if takes_images {
            // A `let` keeps the encoded image alive while we borrow its parts
            // (a temporary would be dropped at the end of the statement).
            let encoded = kognit_ai::ImageSource::png(&png);
            let (mime, data) = encoded.parts();
            blocks.push(ContentBlock::Image(ImageContent::new(data, mime)));
        } else {
            text.push_str(&format!(
                "\n\n[The user attached a screenshot of Kognit, saved at `{}`; read \
                 that file to see it.]",
                path.display()
            ));
        }
    }
    blocks.push(ContentBlock::Text(TextContent::new(text)));
    blocks
}

fn text_of(block: &ContentBlock) -> String {
    match block {
        ContentBlock::Text(t) => t.text.clone(),
        ContentBlock::Image(_) => "[image]".to_owned(),
        ContentBlock::Audio(_) => "[audio]".to_owned(),
        _ => "[content]".to_owned(),
    }
}

/// Flatten tool-call content into something showable: text as is, diffs as a
/// one-line summary (the full diff is reviewed after the turn).
/// Paths a tool call names: its `locations`, plus any `Diff` content paths.
/// Claude Code reports the file it is about to edit this way even though it
/// writes the file with its own tools rather than through Kognit.
/// `paths` with each file's text now, read from the session's folder `cwd`
/// for a relative path. See `AcpEvent::FilesMayChange`.
fn with_texts(paths: Vec<PathBuf>, cwd: &Path) -> Vec<(PathBuf, Option<String>)> {
    paths
        .into_iter()
        .map(|p| {
            let text = std::fs::read_to_string(cwd.join(&p)).ok();
            (p, text)
        })
        .collect()
}

/// What the notification handler needs to tell a message typed on the
/// phone from a replayed one or Kognit's own prompt, shared with the code
/// that sends the prompts. Atomics, so both can read and set them without a
/// lock; `Ordering::Relaxed` is enough because each flag stands alone.
#[derive(Default)]
struct TurnWatch {
    /// `Ready` was sent: a user message from now on was typed elsewhere.
    ready: AtomicBool,
    /// One of Kognit's prompts is with the agent.
    kognit_turn: AtomicBool,
    /// The phone's turn has its `TurnBaseline` (until the turn ends).
    baseline_taken: AtomicBool,
}

fn touched_paths(
    locations: &[agent_client_protocol::v1::schema::ToolCallLocation],
    content: &[ToolCallContent],
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = locations.iter().map(|l| l.path.clone()).collect();
    for c in content {
        if let ToolCallContent::Diff(d) = c {
            out.push(d.path.clone());
        }
    }
    out.sort();
    out.dedup();
    out
}

fn tool_content_text(items: &[ToolCallContent]) -> String {
    items
        .iter()
        .map(|c| match c {
            ToolCallContent::Content(c) => text_of(&c.content),
            ToolCallContent::Diff(d) => format!(
                "edit {} ({} -> {} chars)",
                d.path.display(),
                d.old_text
                    .as_deref()
                    .map(|s| s.chars().count())
                    .unwrap_or(0),
                d.new_text.chars().count()
            ),
            _ => "[terminal output]".to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The agent's own name for the tool a permission request is about.
/// Claude Code's adapter puts it in the request's `_meta`
/// (`claudeCode.toolName`: "Bash", "mcp__kognit__run_tests"); for an agent
/// that does not, an MCP tool's title is its name.
fn asked_tool_name(
    meta: Option<&serde_json::Map<String, serde_json::Value>>,
    title: &str,
) -> Option<String> {
    let from_meta = meta
        .and_then(|meta| meta.get("claudeCode"))
        .and_then(|claude| claude.get("toolName"))
        .and_then(serde_json::Value::as_str);
    match from_meta {
        Some(name) => Some(name.to_owned()),
        None if title.starts_with("mcp__") => Some(title.to_owned()),
        None => None,
    }
}

/// Whether a permission request is one Kognit answers itself: it is for
/// one of Kognit's own tools (`mcp__kognit__...`) that either asks the
/// user on a card of its own or has nothing to ask about
/// (`mcp::spares_agent_prompt`). `offered` is whether this session was
/// given Kognit's tools at all; without that, a tool of that name is
/// somebody else's.
fn kognit_answers(offered: bool, tool: Option<&str>) -> bool {
    let prefix = format!("mcp__{}__", crate::mcp::SERVER_NAME);
    offered
        && tool
            .and_then(|tool| tool.strip_prefix(&prefix))
            .is_some_and(crate::mcp::spares_agent_prompt)
}

/// The most of a tool's arguments a card shows, in characters.
const MAX_CARD_ARGUMENTS: usize = 2000;

/// What the card for an agent's permission request says: the heading
/// (after "Approval needed: ") and the body, which is drawn in a
/// fixed-width font, wrapped, and scrolls when it is long.
///
/// `title` is the agent's title for the tool call, `input` the arguments
/// it gave the tool, `content` what the request shows of the call (a
/// summary of an edit, say), already as text.
fn permission_card(
    title: &str,
    input: Option<&serde_json::Value>,
    content: &str,
) -> (String, String) {
    // A shell command: the body is the command, whole, as it will be run.
    // (The title is the command too, but the agent may have tidied it,
    // and a heading is no place for a script.) What the agent says the
    // command is for goes in the heading.
    let text_of = |key: &str| {
        input
            .and_then(|input| input.get(key))
            .and_then(serde_json::Value::as_str)
    };
    if let Some(command) = text_of("command") {
        let purpose = text_of("description")
            .map(str::trim)
            .filter(|purpose| !purpose.is_empty());
        let heading = match purpose {
            Some(purpose) => format!("the agent wants to run a command ({purpose})"),
            None => "the agent wants to run a command".to_owned(),
        };
        return (heading, command.to_owned());
    }
    let heading = format!("the agent wants to {title}");
    if !content.is_empty() {
        return (heading, content.to_owned());
    }
    // Nothing to show but the tool's name: add what it is called with.
    let arguments = input
        .and_then(serde_json::Value::as_object)
        .filter(|arguments| !arguments.is_empty())
        .and_then(|arguments| serde_json::to_string_pretty(arguments).ok());
    let body = match arguments {
        Some(arguments) if arguments.chars().count() > MAX_CARD_ARGUMENTS => {
            // `chars().take(n)`, not a byte slice: a cut inside a
            // multi-byte character would panic.
            let shown: String = arguments.chars().take(MAX_CARD_ARGUMENTS).collect();
            format!("{title}\n{shown}\n... (cut short)")
        }
        Some(arguments) => format!("{title}\n{arguments}"),
        None => title.to_owned(),
    };
    (heading, body)
}

/// Apply an ACP read window: `line` is 1-based, `limit` is a line count.
/// Both optional; out-of-range requests return an empty string.
pub fn slice_lines(text: &str, line: Option<u32>, limit: Option<u32>) -> String {
    if line.is_none() && limit.is_none() {
        return text.to_owned();
    }
    let start = line.unwrap_or(1).saturating_sub(1) as usize;
    let count = limit.map(|l| l as usize).unwrap_or(usize::MAX);
    // `split_inclusive` keeps the newlines so the slice joins back exactly.
    text.split_inclusive('\n').skip(start).take(count).collect()
}

fn lower_debug<T: std::fmt::Debug>(v: T) -> String {
    format!("{v:?}").to_lowercase()
}

/// Pull terminal-extension events out of a tool call's `_meta`, if present.
/// Shapes (from the Claude Code adapter):
///   terminal_output[_delta]: { terminal_id, data }
///   terminal_exit:           { terminal_id, exit_code, signal }
fn terminal_meta_events(
    meta: Option<&serde_json::Map<String, serde_json::Value>>,
    title: Option<&str>,
    out: &mut Vec<AcpEvent>,
) {
    let Some(meta) = meta else { return };
    for key in ["terminal_output_delta", "terminal_output"] {
        if let Some(o) = meta.get(key) {
            if let (Some(id), Some(data)) = (o["terminal_id"].as_str(), o["data"].as_str()) {
                if !data.is_empty() {
                    out.push(AcpEvent::TerminalText {
                        id: id.to_owned(),
                        title: title.map(str::to_owned),
                        data: data.to_owned(),
                    });
                }
            }
        }
    }
    if let Some(e) = meta.get("terminal_exit") {
        if let Some(id) = e["terminal_id"].as_str() {
            out.push(AcpEvent::TerminalExited {
                id: id.to_owned(),
                code: e["exit_code"].as_i64(),
            });
        }
    }
}

/// The GUI's requests to the agent thread, one channel per kind.
struct Inbox {
    prompts: mpsc::UnboundedReceiver<Prompt>,
    cancels: mpsc::UnboundedReceiver<()>,
    modes: mpsc::UnboundedReceiver<String>,
    configs: mpsc::UnboundedReceiver<(String, String, bool)>,
}

async fn run(
    command: String,
    cwd: PathBuf,
    events: mpsc::UnboundedSender<AcpEvent>,
    inbox: Inbox,
    setup: Setup,
) -> agent_client_protocol::Result<()> {
    let Inbox {
        mut prompts,
        mut cancels,
        mut modes,
        mut configs,
    } = inbox;
    let Setup {
        resume,
        tools,
        remote_control,
        guide,
        guide_in_session,
        options: saved_options,
    } = setup;
    // Whether this session is given Kognit's own tools: the permission
    // handler below answers for those itself.
    let kognit_tools_offered = tools.is_some();
    let agent = AcpAgent::from_str(&command)?;
    // Each handler closure owns its own sender (closures are `move`).
    let ev_notify = events.clone();
    let ev_perm = events.clone();
    let ev_read = events.clone();
    let ev_write = events.clone();
    let ev_tcreate = events.clone();
    let ev_tout = events.clone();
    let ev_twait = events.clone();
    let ev_tkill = events.clone();
    let ev_trel = events.clone();
    let ev_main = events;
    // Shared by the notification handler and the prompt loop (`Arc`: both
    // closures own a handle to the same flags).
    let watch = std::sync::Arc::new(TurnWatch::default());
    let watch_notify = watch.clone();
    let cwd_notify = cwd.clone();
    let cwd_perm = cwd.clone();
    // The agent's slash commands, each time it lists them, from the
    // notification handler to the code below that turns on Remote Control.
    let (commands_tx, mut commands_rx) = mpsc::unbounded_channel::<Vec<String>>();

    Client
        .v1()
        .name("kognit")
        // Streaming updates from the agent: text, thoughts, tool calls, plans.
        .on_receive_notification(
            async move |n: SessionNotification, _cx| {
                let mut extra = Vec::new();
                let ev = match n.update {
                    SessionUpdate::AgentMessageChunk(c) => AcpEvent::Text(text_of(&c.content)),
                    // A stored session replayed on load, or a message the
                    // user typed on another device (Remote Control).
                    SessionUpdate::UserMessageChunk(c) => {
                        // Typed on the phone: note the dirty files before
                        // the agent can touch any (`TurnBaseline`). `swap`
                        // sets the flag and says whether it was set, so
                        // only a turn's first chunk takes one.
                        let w = &watch_notify;
                        if w.ready.load(Ordering::Relaxed)
                            && !w.kognit_turn.load(Ordering::Relaxed)
                            && !w.baseline_taken.swap(true, Ordering::Relaxed)
                        {
                            if let Some(snapshot) = crate::gitwatch::take(&cwd_notify) {
                                let _ = ev_notify.send(AcpEvent::TurnBaseline(snapshot));
                            }
                        }
                        AcpEvent::UserText(text_of(&c.content))
                    }
                    SessionUpdate::AgentThoughtChunk(c) => AcpEvent::Thought(text_of(&c.content)),
                    SessionUpdate::ToolCall(t) => {
                        terminal_meta_events(t.meta.as_ref(), Some(&t.title), &mut extra);
                        let paths = touched_paths(&t.locations, &t.content);
                        // Not before `Ready`: that is a loaded session's
                        // history being replayed, and a snapshot taken now
                        // would make the next turn's review show the
                        // user's own edits since then as the agent's.
                        if !paths.is_empty() && watch_notify.ready.load(Ordering::Relaxed) {
                            extra.push(AcpEvent::FilesMayChange(with_texts(paths, &cwd_notify)));
                        }
                        AcpEvent::ToolCall {
                            id: t.tool_call_id.0.to_string(),
                            title: t.title,
                            kind: lower_debug(t.kind),
                            status: lower_debug(t.status),
                            detail: tool_content_text(&t.content),
                        }
                    }
                    SessionUpdate::ToolCallUpdate(u) => {
                        terminal_meta_events(
                            u.meta.as_ref(),
                            u.fields.title.as_deref(),
                            &mut extra,
                        );
                        let paths = touched_paths(
                            u.fields.locations.as_deref().unwrap_or(&[]),
                            u.fields.content.as_deref().unwrap_or(&[]),
                        );
                        // As above: none from a replayed history.
                        if !paths.is_empty() && watch_notify.ready.load(Ordering::Relaxed) {
                            extra.push(AcpEvent::FilesMayChange(with_texts(paths, &cwd_notify)));
                        }
                        AcpEvent::ToolUpdate {
                            id: u.tool_call_id.0.to_string(),
                            status: u.fields.status.map(lower_debug),
                            title: u.fields.title,
                            detail: u.fields.content.as_deref().map(tool_content_text),
                        }
                    }
                    SessionUpdate::Plan(p) => {
                        AcpEvent::Plan(p.entries.iter().map(|e| e.content.clone()).collect())
                    }
                    SessionUpdate::CurrentModeUpdate(m) => {
                        AcpEvent::ModeChanged(m.current_mode_id.0.to_string())
                    }
                    // Claude Code's adapter reports usage as the reply
                    // streams, after compacting, when a plan limit changes,
                    // and at the end of each model cycle. Only that last
                    // one carries the cost. For a turn Kognit did not start
                    // (a message from the user's phone) it is the only sign
                    // that the turn is over.
                    SessionUpdate::UsageUpdate(u) => {
                        let cost = u.cost.map(|c| c.amount);
                        if cost.is_some() {
                            extra.push(AcpEvent::CycleEnded);
                            // A phone turn is over; the next takes its own.
                            watch_notify.baseline_taken.store(false, Ordering::Relaxed);
                        }
                        // `_meta` is a JSON object; wrap it as a `Value` to read it.
                        let meta = u.meta.map(serde_json::Value::Object);
                        AcpEvent::Usage(crate::usage::Usage::new(
                            u.used,
                            u.size,
                            cost,
                            meta.as_ref(),
                        ))
                    }
                    // The slash commands the agent understands. Only their
                    // names are kept, to see whether Remote Control is one.
                    SessionUpdate::AvailableCommandsUpdate(u) => {
                        let names = u.available_commands.into_iter().map(|c| c.name).collect();
                        let _ = commands_tx.send(names);
                        return Ok(());
                    }
                    _ => return Ok(()),
                };
                let _ = ev_notify.send(ev);
                for e in extra {
                    let _ = ev_notify.send(e);
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        // The agent asks before a risky tool call. We show the usual card and
        // answer with the agent's own "allow once" / "reject once" option.
        .on_receive_request(
            async move |req: RequestPermissionRequest, responder, cx| {
                // Snapshot the files this call will touch *before* answering,
                // so the agent cannot write them first.
                let paths = touched_paths(
                    req.tool_call.fields.locations.as_deref().unwrap_or(&[]),
                    req.tool_call.fields.content.as_deref().unwrap_or(&[]),
                );
                if !paths.is_empty() {
                    let _ = ev_perm.send(AcpEvent::FilesMayChange(with_texts(paths, &cwd_perm)));
                }
                let title = req
                    .tool_call
                    .fields
                    .title
                    .clone()
                    .unwrap_or_else(|| "Tool call".into());
                // One of Kognit's own tools, which asks on a card of its
                // own when there is something to ask: say yes here, so the
                // user is asked once, by the card that says what for.
                let tool = asked_tool_name(req.tool_call.meta.as_ref(), &title);
                if kognit_answers(kognit_tools_offered, tool.as_deref()) {
                    // "Allow once", never "always": the agent asks again
                    // next time and gets the same answer from here.
                    let once = req
                        .options
                        .iter()
                        .find(|o| o.kind == PermissionOptionKind::AllowOnce);
                    if let Some(once) = once {
                        return responder.respond(RequestPermissionResponse::new(
                            RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                                once.option_id.clone(),
                            )),
                        ));
                    }
                    // No such option on offer: go on to the card.
                }
                // What the request shows of the call, as text. A terminal
                // is left out: it has nothing in it before the command
                // has run.
                let shown: Vec<ToolCallContent> = req
                    .tool_call
                    .fields
                    .content
                    .iter()
                    .flatten()
                    .filter(|item| !matches!(item, ToolCallContent::Terminal(_)))
                    .cloned()
                    .collect();
                let (action, detail) = permission_card(
                    &title,
                    req.tool_call.fields.raw_input.as_ref(),
                    &tool_content_text(&shown),
                );
                let (request, rx) = UserRequest::new(UserPrompt::Approve {
                    action,
                    detail,
                    remember_key: format!("acp:{title}"),
                });
                let _ = ev_perm.send(AcpEvent::Interact(request));
                crate::notify::waiting();
                // Wait for the click in a task of its own. This callback
                // holds the connection's message loop until it returns, so
                // waiting here would stop every update from the agent while
                // the card is open, including the one that says the question
                // has been answered on another device.
                let cancellation = responder.cancellation();
                cx.spawn(async move {
                    // Whichever comes first: the user's click, or the agent
                    // withdrawing the request (`$/cancel_request`), which it
                    // does when the user answered on their phone (Remote
                    // Control) or the turn was cancelled.
                    let reply = tokio::select! {
                        reply = rx => reply.ok(),
                        () = cancellation.cancelled() => None,
                    };
                    // `rx` is gone now either way. When the agent withdrew
                    // the request, that is what tells the card to close.
                    let Some(reply) = reply else {
                        return responder.respond(RequestPermissionResponse::new(
                            RequestPermissionOutcome::Cancelled,
                        ));
                    };
                    let allowed = matches!(reply, UserReply::Approved(true));
                    let (first, second) = if allowed {
                        (
                            PermissionOptionKind::AllowOnce,
                            PermissionOptionKind::AllowAlways,
                        )
                    } else {
                        (
                            PermissionOptionKind::RejectOnce,
                            PermissionOptionKind::RejectAlways,
                        )
                    };
                    let pick = req
                        .options
                        .iter()
                        .find(|o| o.kind == first)
                        .or_else(|| req.options.iter().find(|o| o.kind == second));
                    match pick {
                        Some(o) => responder.respond(RequestPermissionResponse::new(
                            RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                                o.option_id.clone(),
                            )),
                        )),
                        None => responder.respond(RequestPermissionResponse::new(
                            RequestPermissionOutcome::Cancelled,
                        )),
                    }
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: ReadTextFileRequest, responder, _cx| {
                let (tx, rx) = oneshot::channel();
                let _ = ev_read.send(AcpEvent::ReadFile {
                    path: req.path,
                    line: req.line,
                    limit: req.limit,
                    reply: tx,
                });
                match rx.await {
                    Ok(Ok(text)) => responder.respond(ReadTextFileResponse::new(text)),
                    Ok(Err(e)) => responder.respond_with_internal_error(e),
                    Err(_) => responder.respond_with_internal_error("Kognit closed"),
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: WriteTextFileRequest, responder, _cx| {
                let (tx, rx) = oneshot::channel();
                let _ = ev_write.send(AcpEvent::WriteFile {
                    path: req.path,
                    content: req.content,
                    reply: tx,
                });
                match rx.await {
                    Ok(Ok(())) => responder.respond(WriteTextFileResponse::new()),
                    Ok(Err(e)) => responder.respond_with_internal_error(e),
                    Err(_) => responder.respond_with_internal_error("Kognit closed"),
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        // Terminal capability: the agent's commands run in Kognit's terminal
        // panel, visible to the user, with the output served back on request.
        .on_receive_request(
            async move |req: CreateTerminalRequest, responder, _cx| {
                let (tx, rx) = oneshot::channel();
                let _ = ev_tcreate.send(AcpEvent::TerminalCreate {
                    command: req.command,
                    args: req.args,
                    env: req.env.into_iter().map(|e| (e.name, e.value)).collect(),
                    cwd: req.cwd,
                    reply: tx,
                });
                match rx.await {
                    Ok(Ok(id)) => responder.respond(CreateTerminalResponse::new(id)),
                    Ok(Err(e)) => responder.respond_with_internal_error(e),
                    Err(_) => responder.respond_with_internal_error("Kognit closed"),
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: TerminalOutputRequest, responder, _cx| {
                let (tx, rx) = oneshot::channel();
                let _ = ev_tout.send(AcpEvent::TerminalOutput {
                    id: req.terminal_id.0.to_string(),
                    reply: tx,
                });
                match rx.await {
                    Ok(Ok(snap)) => responder.respond(
                        TerminalOutputResponse::new(snap.output, snap.truncated)
                            .exit_status(snap.exit.as_ref().map(exit_status)),
                    ),
                    Ok(Err(e)) => responder.respond_with_internal_error(e),
                    Err(_) => responder.respond_with_internal_error("Kognit closed"),
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: WaitForTerminalExitRequest, responder, _cx| {
                let (tx, rx) = oneshot::channel();
                let _ = ev_twait.send(AcpEvent::TerminalWait {
                    id: req.terminal_id.0.to_string(),
                    reply: tx,
                });
                match rx.await {
                    Ok(Ok(info)) => {
                        responder.respond(WaitForTerminalExitResponse::new(exit_status(&info)))
                    }
                    Ok(Err(e)) => responder.respond_with_internal_error(e),
                    Err(_) => responder.respond_with_internal_error("Kognit closed"),
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: KillTerminalRequest, responder, _cx| {
                let (tx, rx) = oneshot::channel();
                let _ = ev_tkill.send(AcpEvent::TerminalKill {
                    id: req.terminal_id.0.to_string(),
                    reply: tx,
                });
                match rx.await {
                    Ok(Ok(())) => responder.respond(KillTerminalResponse::new()),
                    Ok(Err(e)) => responder.respond_with_internal_error(e),
                    Err(_) => responder.respond_with_internal_error("Kognit closed"),
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: ReleaseTerminalRequest, responder, _cx| {
                let (tx, rx) = oneshot::channel();
                let _ = ev_trel.send(AcpEvent::TerminalRelease {
                    id: req.terminal_id.0.to_string(),
                    reply: tx,
                });
                match rx.await {
                    Ok(Ok(())) => responder.respond(ReleaseTerminalResponse::new()),
                    Ok(Err(e)) => responder.respond_with_internal_error(e),
                    Err(_) => responder.respond_with_internal_error("Kognit closed"),
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, |cx: ConnectionTo<Agent>| async move {
            let init = cx
                .send_request(
                    InitializeRequest::new(ProtocolVersion::V1).client_capabilities(
                        ClientCapabilities::new()
                            .fs(FileSystemCapabilities::new()
                                .read_text_file(true)
                                .write_text_file(true))
                            .terminal(true)
                            // Claude Code's adapter runs commands itself and,
                            // with this flag, streams their output in tool-call
                            // metadata, which Kognit shows in the terminal panel.
                            .meta({
                                let mut m = serde_json::Map::new();
                                m.insert(
                                    "terminal_output_delta".into(),
                                    serde_json::Value::Bool(true),
                                );
                                m
                            }),
                    ),
                )
                .block_task()
                .await?;
            let name = init
                .agent_info
                .map(|i| i.name)
                .unwrap_or_else(|| "agent".into());
            // Say who it is straight away: loading a session replays its old
            // replies before `Ready`, and the transcript labels them with
            // this name.
            let _ = ev_main.send(AcpEvent::Agent(name.clone()));
            let can_load = init.agent_capabilities.load_session;
            let auth_methods = init.auth_methods.clone();
            // Whether `session/prompt` may carry image blocks. Claude Code
            // says yes; an agent that says no gets the file path instead.
            let takes_images = init.agent_capabilities.prompt_capabilities.image;
            // Where Kognit's guide goes. A new session gets it as its system
            // prompt when the agent advertises `sessionCapabilities.
            // systemPrompt` (an unstable part of ACP that Claude Code's
            // adapter has), else ahead of the first prompt. A loaded session
            // keeps the system prompt it began with, so it is sent the guide
            // as a message of its own unless it began with it.
            let loading = resume.is_some() && can_load;
            let takes_system_prompt = init
                .agent_capabilities
                .session_capabilities
                .system_prompt
                .is_some();
            let mut system_prompt = None;
            let mut guide_alone = None;
            let mut first_prompt_guide = None;
            let place = match guide {
                None => GuidePlace::Nowhere,
                Some(_) if loading && guide_in_session => GuidePlace::SystemPrompt,
                Some(text) if loading => {
                    guide_alone = Some(text);
                    GuidePlace::OwnMessage
                }
                Some(text) if takes_system_prompt => {
                    system_prompt = Some(SystemPrompt::new(vec![ContentBlock::Text(
                        TextContent::new(text),
                    )]));
                    GuidePlace::SystemPrompt
                }
                Some(text) => {
                    first_prompt_guide = Some(text);
                    GuidePlace::FirstPrompt
                }
            };
            // Kognit's own tools, if the agent can reach an MCP server over
            // HTTP. (Every agent must take a server it starts itself over
            // stdin, but Kognit's runs inside Kognit, so HTTP it is.)
            let mcp_servers = match tools {
                Some(ep) if init.agent_capabilities.mcp_capabilities.http => {
                    vec![kognit_tools_server(&ep)]
                }
                Some(_) => {
                    let _ = ev_main.send(AcpEvent::Note(format!(
                        "{name} cannot connect to MCP servers over HTTP, so Kognit's own \
                         tools (run_command with a Tasks row, get_diagnostics...) are not \
                         offered to it."
                    )));
                    Vec::new()
                }
                None => Vec::new(),
            };
            // Stored sessions for this folder, so the History menu can
            // offer them. Claude Code lists what `claude --resume` would.
            if can_load {
                match cx
                    .send_request(ListSessionsRequest::new().cwd(cwd.clone()))
                    .block_task()
                    .await
                {
                    Ok(list) => {
                        let sessions = list
                            .sessions
                            .iter()
                            .map(|s| {
                                (
                                    s.session_id.0.to_string(),
                                    s.title.clone().unwrap_or_default(),
                                    // Kept whole; the menu shows it in local time.
                                    s.updated_at.clone().unwrap_or_default(),
                                )
                            })
                            .collect();
                        let _ = ev_main.send(AcpEvent::Sessions {
                            agent: name.clone(),
                            list: sessions,
                        });
                    }
                    Err(e) => tracing::warn!("session/list: {e}"),
                }
            }
            // Resume a stored session when asked (and the agent can), else
            // start fresh. A load replays the history as notifications
            // before it answers, so the transcript fills in first.
            let (sid, session_modes, config_options) = match resume {
                Some(id) if can_load => {
                    let loaded = cx
                        .send_request(
                            LoadSessionRequest::new(SessionId::new(id.as_str()), cwd)
                                .mcp_servers(mcp_servers),
                        )
                        .block_task()
                        .await?;
                    (
                        SessionId::new(id.as_str()),
                        loaded.modes,
                        loaded.config_options,
                    )
                }
                Some(_) => {
                    let _ = ev_main.send(AcpEvent::Error(
                        "This agent cannot load stored sessions; starting a new one.".into(),
                    ));
                    let session = new_session(
                        &cx,
                        cwd,
                        &auth_methods,
                        &name,
                        &ev_main,
                        mcp_servers,
                        system_prompt,
                    )
                    .await?;
                    (session.session_id, session.modes, session.config_options)
                }
                None => {
                    let session = new_session(
                        &cx,
                        cwd,
                        &auth_methods,
                        &name,
                        &ev_main,
                        mcp_servers,
                        system_prompt,
                    )
                    .await?;
                    (session.session_id, session.modes, session.config_options)
                }
            };
            // The user's saved model and other options first, so the guide,
            // Remote Control's phone session and the first prompt all run
            // on them.
            let config_options = match config_options {
                Some(opts) if !saved_options.is_empty() => {
                    Some(apply_saved_options(&cx, &sid, opts, &saved_options).await)
                }
                other => other,
            };
            // The guide, then Remote Control, before the session counts as
            // ready, so no prompt of the user's can get in ahead of them.
            if let Some(text) = guide_alone {
                send_guide(&cx, &sid, &text, &ev_main).await;
            }
            // Whether Remote Control is on, so it can be turned off when
            // the agent is let go (`turn_off_remote_control`).
            let mut remote_control_on = false;
            if let Some(rc_name) = &remote_control {
                remote_control_on =
                    turn_on_remote_control(&cx, &sid, &name, rc_name, &mut commands_rx, &ev_main)
                        .await;
            }
            watch.ready.store(true, Ordering::Relaxed);
            let _ = ev_main.send(AcpEvent::Ready {
                agent: name,
                session: sid.0.to_string(),
                guide: place,
            });
            if let Some(opts) = &config_options {
                let list = config_options_of(opts);
                if !list.is_empty() {
                    let _ = ev_main.send(AcpEvent::ConfigOptions(list));
                }
            }
            if let Some(m) = session_modes {
                let _ = ev_main.send(AcpEvent::Modes {
                    current: m.current_mode_id.0.to_string(),
                    available: m
                        .available_modes
                        .iter()
                        .map(|mode| {
                            (
                                mode.id.0.to_string(),
                                mode.name.clone(),
                                mode.description.clone().unwrap_or_default(),
                            )
                        })
                        .collect(),
                });
            }

            // One prompt at a time, for as long as the GUI keeps the handle.
            // Between prompts, mode changes are forwarded to the agent.
            loop {
                let prompt = tokio::select! {
                    Some(p) = prompts.recv() => p,
                    Some(id) = modes.recv() => {
                        let req = SetSessionModeRequest::new(
                            sid.clone(),
                            SessionModeId::new(id.as_str()),
                        );
                        match cx.send_request(req).block_task().await {
                            Ok(_) => {
                                let _ = ev_main.send(AcpEvent::ModeChanged(id));
                            }
                            Err(e) => {
                                let _ = ev_main.send(AcpEvent::Error(format!(
                                    "could not change mode: {e}"
                                )));
                            }
                        }
                        continue;
                    }
                    Some((id, value, boolean)) = configs.recv() => {
                        let v: SessionConfigOptionValue = if boolean {
                            SessionConfigOptionValue::from(value == "true")
                        } else {
                            SessionConfigOptionValue::from(value.as_str())
                        };
                        let req = SetSessionConfigOptionRequest::new(
                            sid.clone(),
                            SessionConfigId::new(id.as_str()),
                            v,
                        );
                        match cx.send_request(req).block_task().await {
                            Ok(resp) => {
                                let _ = ev_main.send(AcpEvent::ConfigOptions(
                                    config_options_of(&resp.config_options),
                                ));
                            }
                            Err(e) => {
                                let _ = ev_main.send(AcpEvent::Error(format!(
                                    "could not change {id}: {e}"
                                )));
                            }
                        }
                        continue;
                    }
                    // All channels closed: the GUI dropped the handle.
                    else => break,
                };
                // The palette's and the user's own `/remote-control`
                // commands switch it too.
                if let Some(on) = remote_control_switch(&prompt.text) {
                    remote_control_on = on;
                }
                // An agent without a system prompt gets the guide ahead of
                // the first prompt. Not ahead of a slash command, which the
                // agent only recognises as the whole message; the guide
                // waits for the next prompt then.
                let mut prompt = prompt;
                if !is_slash_command(&prompt.text) {
                    if let Some(guide) = first_prompt_guide.take() {
                        prompt.text = with_guide(&guide, &prompt.text);
                    }
                }
                watch.kognit_turn.store(true, Ordering::Relaxed);
                let fut = cx
                    .send_request(PromptRequest::new(
                        sid.clone(),
                        prompt_blocks(prompt, takes_images),
                    ))
                    .block_task();
                tokio::pin!(fut);
                // Wait for the turn to finish, forwarding any cancel request
                // meanwhile. The agent then ends the turn with `cancelled`.
                let resp = loop {
                    tokio::select! {
                        r = &mut fut => break r,
                        Some(()) = cancels.recv() => {
                            cx.send_notification(CancelNotification::new(sid.clone()))?;
                        }
                    }
                };
                watch.kognit_turn.store(false, Ordering::Relaxed);
                watch.baseline_taken.store(false, Ordering::Relaxed);
                let ev = match resp {
                    Ok(r) => AcpEvent::PromptDone {
                        stop_reason: lower_debug(r.stop_reason),
                    },
                    Err(e) => AcpEvent::Error(e.to_string()),
                };
                let _ = ev_main.send(ev);
                // The turn the user started is over: tell them, if they
                // are looking elsewhere.
                crate::notify::turn_ended();
            }
            // The GUI let the agent go. Turn Remote Control off first, so
            // its claude.ai session is archived rather than left behind.
            if remote_control_on {
                turn_off_remote_control(&cx, &sid).await;
            }
            Ok(())
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Kognit answers the agent's question about Kognit's own tools, and
    /// only those, and only the ones that ask for themselves or only read.
    #[test]
    fn kognit_answers_for_its_own_tools_that_need_no_second_card() {
        let meta = json!({ "claudeCode": { "toolName": "mcp__kognit__run_tests" } });
        let named = asked_tool_name(meta.as_object(), "Run the tests");
        assert_eq!(named.as_deref(), Some("mcp__kognit__run_tests"));
        // Without the adapter's note, an MCP tool's title is its name.
        let titled = asked_tool_name(None, "mcp__kognit__code_map");
        assert_eq!(titled.as_deref(), Some("mcp__kognit__code_map"));
        assert_eq!(asked_tool_name(None, "cargo build"), None);

        assert!(kognit_answers(true, Some("mcp__kognit__run_tests")));
        assert!(kognit_answers(true, Some("mcp__kognit__code_map")));
        // It changes something and has no card of Kognit's: the agent's
        // question is the only one, so it is shown.
        assert!(!kognit_answers(true, Some("mcp__kognit__restart_kognit")));
        // Other servers' tools, the agent's own, and a tool Kognit does
        // not have.
        assert!(!kognit_answers(true, Some("mcp__other__run_tests")));
        assert!(!kognit_answers(true, Some("Bash")));
        assert!(!kognit_answers(true, Some("mcp__kognit__format_disk")));
        assert!(!kognit_answers(true, None));
        // A session that was not given Kognit's tools: not ours.
        assert!(!kognit_answers(false, Some("mcp__kognit__run_tests")));
    }

    /// A command's card shows the whole command; a tool with nothing to
    /// show gets its arguments; a summary the agent sent is kept.
    #[test]
    fn a_permission_card_says_what_is_asked() {
        let input = json!({
            "command": "cd /tmp && ls -la | head",
            "description": "List the folder"
        });
        let (heading, body) = permission_card("ls -la | head", Some(&input), "");
        assert_eq!(
            heading,
            "the agent wants to run a command (List the folder)"
        );
        assert_eq!(body, "cd /tmp && ls -la | head");

        let input = json!({ "command": "make" });
        let (heading, body) = permission_card("make", Some(&input), "");
        assert_eq!(heading, "the agent wants to run a command");
        assert_eq!(body, "make");

        let input = json!({ "name": "old-tool" });
        let (heading, body) = permission_card("mcp__kognit__remove_project_tool", Some(&input), "");
        assert_eq!(
            heading,
            "the agent wants to mcp__kognit__remove_project_tool"
        );
        assert!(
            body.starts_with("mcp__kognit__remove_project_tool\n"),
            "{body}"
        );
        assert!(body.contains("\"name\": \"old-tool\""), "{body}");

        // What the agent sent to show is kept as it is.
        let input = json!({ "file_path": "a.rs" });
        let (_, body) = permission_card("Edit a.rs", Some(&input), "edit a.rs (10 -> 12 chars)");
        assert_eq!(body, "edit a.rs (10 -> 12 chars)");

        let (_, body) = permission_card("Fetch a page", None, "");
        assert_eq!(body, "Fetch a page");

        // Long arguments are cut, on a character boundary.
        let input = json!({ "text": "é".repeat(5000) });
        let (_, body) = permission_card("mcp__x__y", Some(&input), "");
        assert!(body.ends_with("... (cut short)"));
        assert!(body.chars().count() < MAX_CARD_ARGUMENTS + 100);
    }

    /// A saved option is sent only when the agent offers that value and
    /// the option is not on it already.
    #[test]
    fn a_saved_option_is_set_only_when_offered_and_different() {
        let opt = ConfigOption {
            id: "model".into(),
            name: "Model".into(),
            current: "opus".into(),
            choices: vec![
                ("opus".into(), "Opus".into(), String::new()),
                ("fable".into(), "Fable".into(), String::new()),
            ],
            boolean: false,
        };
        assert!(wants_change(&opt, "fable"));
        assert!(!wants_change(&opt, "opus"), "already on it");
        assert!(!wants_change(&opt, "retired-model"), "no longer offered");
    }

    #[test]
    fn claude_code_is_recognised_however_it_is_started() {
        assert!(is_claude_code("claude-agent-acp"));
        assert!(is_claude_code("/home/me/.local/bin/claude-agent-acp"));
        assert!(is_claude_code(
            "npx -y @agentclientprotocol/claude-agent-acp@0.101.0"
        ));
        assert!(is_claude_code("npx -y '@zed-industries/claude-code-acp'"));
        assert!(!is_claude_code("npx -y @github/copilot@1.0.107 --acp"));
        assert!(!is_claude_code("python3 tools/fake-acp-agent.py"));
    }

    #[test]
    fn screenshots_become_image_blocks_or_a_path_note() {
        let shot = (
            PathBuf::from("/ws/.kognit/screenshots/shot-1.png"),
            b"\x89PNG".to_vec(),
        );
        let prompt = Prompt {
            text: "what is wrong here?".into(),
            images: vec![shot.clone()],
        };
        // An agent that takes images gets the picture first, then the text.
        let blocks = prompt_blocks(prompt, true);
        assert_eq!(blocks.len(), 2);
        match &blocks[0] {
            ContentBlock::Image(img) => {
                assert_eq!(img.mime_type, "image/png");
                assert_eq!(img.data, "iVBORw==");
            }
            other => panic!("expected an image, got {other:?}"),
        }
        assert_eq!(text_of(&blocks[1]), "what is wrong here?");

        // One that does not gets a note with the file to read.
        let prompt = Prompt {
            text: "what is wrong here?".into(),
            images: vec![shot],
        };
        let blocks = prompt_blocks(prompt, false);
        assert_eq!(blocks.len(), 1);
        let text = text_of(&blocks[0]);
        assert!(text.starts_with("what is wrong here?"), "{text}");
        assert!(text.contains("shot-1.png"), "{text}");

        // No pictures: just the text, as before.
        assert_eq!(prompt_blocks(Prompt::text("hi"), true).len(), 1);
    }

    #[test]
    fn resolves_commands_with_a_helpful_error() {
        assert!(resolve_command("").is_err());
        assert!(resolve_command("/definitely/not/here --flag").is_err());
        // `sh` is on PATH everywhere we build.
        assert_eq!(resolve_command("sh -c true").unwrap(), "sh -c true");
        let err = resolve_command("no-such-agent-binary-xyz").unwrap_err();
        assert!(
            err.contains("not found on PATH") && err.contains("Settings"),
            "{err}"
        );
    }

    #[test]
    fn terminal_meta_is_parsed() {
        let meta: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "terminal_info": {"terminal_id": "t1"},
                "terminal_output_delta": {"terminal_id": "t1", "data": "hello\n"},
                "terminal_exit": {"terminal_id": "t1", "exit_code": 2, "signal": null}
            }))
            .unwrap();
        let mut out = Vec::new();
        terminal_meta_events(Some(&meta), Some("cargo check"), &mut out);
        assert_eq!(out.len(), 2);
        assert!(
            matches!(&out[0], AcpEvent::TerminalText { id, data, title: Some(t) } if id == "t1" && data == "hello\n" && t == "cargo check")
        );
        assert!(matches!(&out[1], AcpEvent::TerminalExited { id, code: Some(2) } if id == "t1"));
    }

    #[test]
    fn read_windows() {
        let t = "a\nb\nc\nd\n";
        assert_eq!(slice_lines(t, None, None), t);
        assert_eq!(slice_lines(t, Some(2), Some(2)), "b\nc\n");
        assert_eq!(slice_lines(t, Some(4), None), "d\n");
        assert_eq!(slice_lines(t, None, Some(1)), "a\n");
        assert_eq!(slice_lines(t, Some(9), Some(3)), "");
    }

    /// A turn typed on the user's phone (Remote Control), as the fake agent
    /// plays it: the user's message, a permission request that the phone
    /// answers (so the agent withdraws it from Kognit), and the usage report
    /// that ends the turn. The card's request must see the withdrawal while
    /// it waits, which only works if waiting does not block the connection.
    #[test]
    fn a_phone_turn_withdraws_the_permission_it_asked_for() {
        if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("python3 not found; skipping");
            return;
        }
        let ws = std::env::temp_dir().join(format!("kognit-acp-phone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        // A git repository with one committed file, which the phone's turn
        // edits, so the turn's "before" can be checked.
        std::fs::write(ws.join("notes.md"), "# Notes\n").unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&ws)
                .output()
                .is_ok_and(|o| o.status.success())
        };
        let have_git = git(&["init", "-q"])
            && git(&["add", "notes.md"])
            && git(&[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "start",
            ]);
        let script =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/fake-acp-agent.py");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let handle = start(
            &format!("python3 {}", script.display()),
            ws.clone(),
            tx,
            Setup::default(),
        );
        assert!(handle.prompt(Prompt::text("/remote-control")));

        let mut seen = Vec::new();
        // The card's request, kept unanswered, as an away user would leave it.
        let mut card: Option<UserRequest> = None;
        let mut baseline = None;
        let mut notes_before = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            let Ok(ev) = rx.try_recv() else {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            };
            match ev {
                AcpEvent::Text(t) if t.contains("Remote Control is active") => {
                    seen.push("link".to_owned());
                }
                AcpEvent::PromptDone { .. } => seen.push("prompt done".into()),
                AcpEvent::UserText(t) => seen.push(format!("user: {t}")),
                AcpEvent::TurnBaseline(b) => {
                    seen.push("baseline".into());
                    baseline = Some(b);
                }
                AcpEvent::FilesMayChange(files) => {
                    for (path, text) in files {
                        if path.ends_with("notes.md") {
                            notes_before.get_or_insert(text);
                        }
                    }
                }
                AcpEvent::Interact(req) => {
                    assert!(!req.is_withdrawn(), "fresh card");
                    seen.push("card".into());
                    card = Some(req);
                }
                AcpEvent::CycleEnded => {
                    seen.push("cycle ended".into());
                    break;
                }
                _ => {}
            }
        }
        // Without git there is no baseline; everything else is the same.
        let mut expected = vec!["link", "prompt done"];
        if have_git {
            expected.push("baseline");
        }
        expected.extend(["user: hello from the phone", "card", "cycle ended"]);
        assert_eq!(seen, expected);
        // The edited file's text was read as the call was announced, before
        // the agent wrote it: what the review needs, however late the
        // window gets to it (a locked screen).
        assert_eq!(notes_before, Some(Some("# Notes\n".to_owned())));
        if let Some(baseline) = baseline {
            // The baseline finds both edits, the one no tool call named too.
            let mut changed: Vec<(String, String)> = crate::gitwatch::changes_since(&ws, &baseline)
                .into_iter()
                .map(|c| {
                    let name = c.path.file_name().unwrap().to_string_lossy().into_owned();
                    (name, c.before)
                })
                .collect();
            changed.sort();
            assert_eq!(
                changed,
                [
                    ("notes.md".to_owned(), "# Notes\n".to_owned()),
                    ("shell-edit.txt".to_owned(), String::new())
                ]
            );
        }
        let card = card.expect("a card was shown");
        assert!(
            card.is_withdrawn(),
            "answered on the phone, so the card knows it can close"
        );
        drop(handle);
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// With Remote Control on in Settings, `/remote-control <name>` is the
    /// session's first message, sent from the agent's thread after a loaded
    /// session's replay and before `Ready` (so it works while the window is
    /// not drawing). An agent that does not offer the command gets a note.
    #[test]
    fn remote_control_is_turned_on_before_the_session_is_ready() {
        if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("python3 not found; skipping");
            return;
        }
        let ws = std::env::temp_dir().join(format!("kognit-acp-rc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let script =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/fake-acp-agent.py");
        // Load a stored session with the fake agent started with `flags`,
        // and list what happens up to `Ready`.
        let run = |flags: &str| -> Vec<String> {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let _handle = start(
                &format!("python3 {} {flags}", script.display()),
                ws.clone(),
                tx,
                Setup {
                    resume: Some("sess_old".into()),
                    remote_control: Some("Test laptop".into()),
                    ..Default::default()
                },
            );
            let mut seen = Vec::new();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while std::time::Instant::now() < deadline {
                let Ok(ev) = rx.try_recv() else {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    continue;
                };
                match ev {
                    AcpEvent::UserText(t) => seen.push(format!("replay: {t}")),
                    AcpEvent::RemoteControlSent(t) => seen.push(format!("sent: {t}")),
                    AcpEvent::Text(t) if t.contains("Remote Control is active") => {
                        seen.push("link".into());
                    }
                    AcpEvent::RemoteControlDone(r) => seen.push(format!("done: {r:?}")),
                    AcpEvent::Note(n) if n.contains("Remote Control") => seen.push("note".into()),
                    AcpEvent::Ready { .. } => {
                        seen.push("ready".into());
                        break;
                    }
                    _ => {}
                }
            }
            seen
        };
        assert_eq!(
            run(""),
            [
                "replay: earlier question",
                "sent: /remote-control Test laptop",
                "link",
                "done: Ok(())",
                "ready"
            ]
        );
        assert_eq!(
            run("--no-commands"),
            ["replay: earlier question", "note", "ready"]
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// Which prompts switch Remote Control, and which way.
    #[test]
    fn remote_control_commands_are_told_apart() {
        assert_eq!(remote_control_switch("/remote-control Kognit:Tumbles"), Some(true));
        assert_eq!(remote_control_switch("/remote-control"), Some(true));
        assert_eq!(remote_control_switch("  /remote-control OFF "), Some(false));
        // A name that only starts with "off" is a name.
        assert_eq!(remote_control_switch("/remote-control off duty"), Some(true));
        assert_eq!(remote_control_switch("/remote-controls"), None);
        assert_eq!(remote_control_switch("turn on /remote-control"), None);
    }

    /// When Kognit lets an agent go with Remote Control on, the agent is
    /// told `/remote-control off` first, so Claude Code archives the
    /// claude.ai session rather than leaving it in the list. With Remote
    /// Control off in Settings, nothing is sent.
    #[test]
    fn remote_control_is_turned_off_when_the_agent_is_let_go() {
        if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("python3 not found; skipping");
            return;
        }
        let ws = std::env::temp_dir().join(format!("kognit-acp-rc-off-{}", std::process::id()));
        let script =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/fake-acp-agent.py");
        let marker = ws.join("remote-control-off.txt");
        // Start the fake agent, wait until it is ready, close it, and say
        // what it was told to turn off.
        let run = |remote_control: Option<&str>| -> String {
            let _ = std::fs::remove_dir_all(&ws);
            std::fs::create_dir_all(&ws).unwrap();
            let (tx, mut rx) = mpsc::unbounded_channel();
            let handle = start(
                &format!("python3 {}", script.display()),
                ws.clone(),
                tx,
                Setup {
                    remote_control: remote_control.map(str::to_owned),
                    ..Default::default()
                },
            );
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while std::time::Instant::now() < deadline {
                match rx.try_recv() {
                    Ok(AcpEvent::Ready { .. }) => break,
                    _ => std::thread::sleep(std::time::Duration::from_millis(20)),
                }
            }
            handle.close(std::time::Duration::from_secs(10));
            std::fs::read_to_string(&marker).unwrap_or_default()
        };
        assert_eq!(run(Some("Test laptop")), "off\n");
        assert_eq!(run(None), "");
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// Kognit's guide goes into a new session's system prompt when the agent
    /// takes one, so the user's prompts go as they are. An agent that does
    /// not gets it ahead of the first prompt, once, and not ahead of a
    /// slash command (which must be the whole message). A loaded session
    /// that began without it is sent it as a message of its own.
    #[test]
    fn the_guide_goes_in_the_system_prompt_when_the_agent_takes_one() {
        if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("python3 not found; skipping");
            return;
        }
        let ws = std::env::temp_dir().join(format!("kognit-acp-guide-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let script =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/fake-acp-agent.py");
        // Start the fake agent with `flags` and `setup` (plus a guide), send
        // `prompts` one turn at a time, and return where `Ready` said the
        // guide went and the agent's replies. The answer to a guide sent
        // alone is a reply too, marked "alone: ".
        let run = |flags: &str, setup: Setup, prompts: &[&str]| -> (GuidePlace, Vec<String>) {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let handle = start(
                &format!("python3 {} {flags}", script.display()),
                ws.clone(),
                tx,
                Setup {
                    guide: Some("[Note from Kognit, the editor you are running in.]".into()),
                    ..setup
                },
            );
            let mut place = None;
            let mut replies = Vec::new();
            let mut reply = String::new();
            let mut next = prompts.iter();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while std::time::Instant::now() < deadline {
                let Ok(ev) = rx.try_recv() else {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    continue;
                };
                // `Ready`, then each turn's end, sends the next prompt.
                let send_next = match ev {
                    AcpEvent::Ready { guide, .. } => {
                        place = Some(guide);
                        reply.clear(); // the end of a loaded session's replay
                        true
                    }
                    // A loaded session's replay comes before; not a reply.
                    AcpEvent::GuideSent => {
                        reply.clear();
                        false
                    }
                    AcpEvent::GuideDone(_) => {
                        replies.push(format!("alone: {}", std::mem::take(&mut reply)));
                        false
                    }
                    AcpEvent::Text(t) => {
                        reply.push_str(&t);
                        false
                    }
                    AcpEvent::PromptDone { .. } => {
                        replies.push(std::mem::take(&mut reply));
                        true
                    }
                    _ => false,
                };
                if send_next {
                    match next.next() {
                        Some(p) => assert!(handle.prompt(Prompt::text(*p))),
                        None => break,
                    }
                }
            }
            (place.expect("the agent got ready"), replies)
        };
        // A new session, with an agent that takes a system prompt.
        assert_eq!(
            run("", Setup::default(), &["guide"]),
            (
                GuidePlace::SystemPrompt,
                vec![
                    "guide in system prompt: True; guide in prompt: False; sent alone: False"
                        .to_owned()
                ]
            )
        );
        // With one that does not: the first prompt that is not a command.
        let (place, replies) = run(
            "--no-system-prompt",
            Setup::default(),
            &["/remote-control off", "guide", "guide"],
        );
        assert_eq!(place, GuidePlace::FirstPrompt);
        assert!(replies[0].contains("Remote Control is off"), "{replies:?}");
        assert_eq!(
            replies[1..],
            [
                "guide in system prompt: False; guide in prompt: True; sent alone: False",
                "guide in system prompt: False; guide in prompt: False; sent alone: False"
            ]
        );
        // A loaded session that began without the guide: sent alone, first.
        let loaded = |guide_in_session| Setup {
            resume: Some("sess_old".into()),
            guide_in_session,
            ..Default::default()
        };
        assert_eq!(
            run("", loaded(false), &["guide"]),
            (
                GuidePlace::OwnMessage,
                vec![
                    "alone: Noted.".to_owned(),
                    "guide in system prompt: False; guide in prompt: False; sent alone: True"
                        .to_owned()
                ]
            )
        );
        // One that began with it keeps it: nothing to send.
        assert_eq!(
            run("", loaded(true), &["guide"]),
            (
                GuidePlace::SystemPrompt,
                vec![
                    "guide in system prompt: False; guide in prompt: False; sent alone: False"
                        .to_owned()
                ]
            )
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// Kognit's MCP server is offered in `session/new`, and the agent can
    /// call a tool on it: the fake agent, asked `mcp recall`, connects with
    /// the token Kognit gave it and repeats the project memory back.
    #[test]
    fn kognits_tools_reach_the_agent_over_mcp() {
        if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("python3 not found; skipping");
            return;
        }
        let ws = std::env::temp_dir().join(format!("kognit-acp-mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(ws.join(".kognit")).unwrap();
        std::fs::write(
            ws.join(".kognit/memory.md"),
            "# Project memory\n\n- 2026-11-08 The build is cargo.\n",
        )
        .unwrap();
        let server = crate::mcp::Server::start(Default::default()).unwrap();
        let (interact, _approvals) = kognit_ai::interact::channel();
        server.set_context(crate::mcp::ToolContext {
            root: Some(ws.clone()),
            doc_path: None,
            doc_text: String::new(),
            caret: Default::default(),
            interact,
            output_log: None,
            tasks: None,
            problems: None,
            egui: egui::Context::default(),
            open_buffers: Vec::new(),
            edits: None,
        });
        let script =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/fake-acp-agent.py");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let handle = start(
            &format!("python3 {}", script.display()),
            ws.clone(),
            tx,
            Setup {
                tools: Some(server.endpoint().clone()),
                ..Default::default()
            },
        );
        assert!(handle.prompt(Prompt::text("mcp recall")));
        let mut text = String::new();
        let mut tool_title = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            match rx.try_recv() {
                Ok(AcpEvent::Text(t)) => text.push_str(&t),
                Ok(AcpEvent::ToolCall { title, .. }) => tool_title = Some(title),
                Ok(AcpEvent::PromptDone { .. }) => break,
                Ok(AcpEvent::Error(e)) => panic!("agent error: {e}"),
                Ok(_) => {}
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
        assert_eq!(tool_title.as_deref(), Some("mcp__kognit__recall"));
        assert!(text.contains("Kognit's tool said:"), "{text}");
        assert!(text.contains("The build is cargo"), "{text}");
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// Drive the fake agent end to end, answering its requests like the GUI
    /// would. Skipped when python3 is not on PATH.
    #[test]
    fn fake_agent_round_trip() {
        if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("python3 not found; skipping");
            return;
        }
        let ws = std::env::temp_dir().join(format!("kognit-acp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("notes.md"), "# Notes\n").unwrap();
        let script =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/fake-acp-agent.py");

        let (tx, mut rx) = mpsc::unbounded_channel();
        let handle = start(
            &format!("python3 {}", script.display()),
            ws.clone(),
            tx,
            Setup::default(),
        );
        assert!(handle.prompt(Prompt::text("add a line")));

        let mut saw_text = false;
        let mut saw_permission = false;
        let mut saw_terminal = false;
        let mut modes: Option<(String, usize)> = None;
        let mut config_rounds = 0;
        let mut mode_changed: Option<String> = None;
        let mut stop = None;
        let mut terms: std::collections::HashMap<String, crate::terminal::TermSession> =
            std::collections::HashMap::new();
        let mut waiters: Vec<(String, oneshot::Sender<Result<ExitInfo, String>>)> = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            // Resolve exit waiters as commands finish.
            for t in terms.values_mut() {
                t.poll_exit();
            }
            let mut still = Vec::new();
            for (id, reply) in waiters.drain(..) {
                match terms.get(&id) {
                    Some(t) if t.exit_code.is_some() => {
                        let _ = reply.send(Ok(ExitInfo {
                            code: t.exit_code,
                            signal: t.exit_signal.clone(),
                        }));
                    }
                    Some(_) => still.push((id, reply)),
                    None => {
                        let _ = reply.send(Err("no such terminal".into()));
                    }
                }
            }
            waiters = still;
            let Ok(ev) = rx.try_recv() else {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            };
            match ev {
                AcpEvent::TerminalCreate {
                    command,
                    args,
                    env,
                    cwd,
                    reply,
                } => {
                    saw_terminal = true;
                    let mut argv = vec![command];
                    argv.extend(args);
                    let cwd = cwd.unwrap_or_else(|| ws.clone());
                    let id = format!("t{}", terms.len() + 1);
                    match crate::terminal::TermSession::command(&argv, Some(&cwd), &env, None) {
                        Ok(s) => {
                            terms.insert(id.clone(), s);
                            let _ = reply.send(Ok(id));
                        }
                        Err(e) => {
                            let _ = reply.send(Err(e.to_string()));
                        }
                    }
                }
                AcpEvent::TerminalOutput { id, reply } => {
                    let _ = reply.send(match terms.get(&id) {
                        Some(t) => {
                            let (output, truncated) = t.agent_output();
                            Ok(TerminalSnapshot {
                                output,
                                truncated,
                                exit: t.exit_code.map(|c| ExitInfo {
                                    code: Some(c),
                                    signal: t.exit_signal.clone(),
                                }),
                            })
                        }
                        None => Err("no such terminal".into()),
                    });
                }
                AcpEvent::TerminalWait { id, reply } => waiters.push((id, reply)),
                AcpEvent::TerminalKill { id, reply } => {
                    if let Some(t) = terms.get_mut(&id) {
                        t.kill();
                    }
                    let _ = reply.send(Ok(()));
                }
                AcpEvent::TerminalRelease { id, reply } => {
                    terms.remove(&id);
                    let _ = reply.send(Ok(()));
                }
                AcpEvent::Text(_) => saw_text = true,
                AcpEvent::Modes { current, available } => {
                    modes = Some((current, available.len()));
                    // Ask for the other mode; the fake agent confirms it with
                    // a current_mode_update, which arrives as ModeChanged.
                    // (The request is served between turns, i.e. after this
                    // prompt finishes, so we check it after PromptDone.)
                    handle.set_mode("accept".into());
                }
                AcpEvent::ModeChanged(id) => mode_changed = Some(id),
                AcpEvent::ConfigOptions(list) => {
                    // First sighting: model + thinking; ask for the other
                    // model and expect the list back with it current.
                    if config_rounds == 0 {
                        assert_eq!(list.len(), 2, "{list:?}");
                        assert_eq!(list[0].current, "sonnet");
                        assert!(list[1].boolean);
                        handle.set_config("model".into(), "opus".into(), false);
                    } else {
                        assert_eq!(list[0].current, "opus", "{list:?}");
                    }
                    config_rounds += 1;
                }
                AcpEvent::ReadFile { path, reply, .. } => {
                    let _ = reply.send(std::fs::read_to_string(path).map_err(|e| e.to_string()));
                }
                AcpEvent::WriteFile {
                    path,
                    content,
                    reply,
                } => {
                    let _ = reply.send(std::fs::write(path, content).map_err(|e| e.to_string()));
                }
                AcpEvent::Interact(req) => {
                    saw_permission = true;
                    req.reply(UserReply::Approved(true));
                }
                AcpEvent::PromptDone { stop_reason } => {
                    stop = Some(stop_reason);
                    break;
                }
                AcpEvent::Error(e) => panic!("agent error: {e}"),
                _ => {}
            }
        }
        drop(handle);
        assert!(
            saw_text && saw_permission && saw_terminal,
            "text={saw_text} permission={saw_permission} terminal={saw_terminal}"
        );
        assert_eq!(stop.as_deref(), Some("endturn"));
        assert_eq!(modes, Some(("ask".to_owned(), 2)));
        // The mode change is handled once the turn is over.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while mode_changed.is_none() && std::time::Instant::now() < deadline {
            match rx.try_recv() {
                Ok(AcpEvent::ModeChanged(id)) => mode_changed = Some(id),
                Ok(AcpEvent::Error(e)) => panic!("agent error: {e}"),
                Ok(_) => {}
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
        assert_eq!(mode_changed.as_deref(), Some("accept"));

        // Resume (a second agent): the fake agent lists one stored session
        // and replays it before answering the load.
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        let _handle2 = start(
            &format!("python3 {}", script.display()),
            ws.clone(),
            tx2,
            Setup {
                resume: Some("sess_old".into()),
                ..Default::default()
            },
        );
        let mut listed = None;
        let mut replayed_user = None;
        let mut ready = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !(ready && listed.is_some() && replayed_user.is_some())
            && std::time::Instant::now() < deadline
        {
            match rx2.try_recv() {
                Ok(AcpEvent::Sessions { list, .. }) => listed = Some(list),
                Ok(AcpEvent::UserText(t)) => replayed_user = Some(t),
                Ok(AcpEvent::Ready { .. }) => ready = true,
                Ok(AcpEvent::Error(e)) => panic!("agent error: {e}"),
                Ok(_) => {}
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
        let listed = listed.expect("session list");
        assert_eq!(listed[0].0, "sess_old");
        assert_eq!(listed[0].1, "Earlier fake chat");
        assert_eq!(replayed_user.as_deref(), Some("earlier question"));
        assert!(ready);
        let after = std::fs::read_to_string(ws.join("notes.md")).unwrap();
        assert!(after.contains("fake ACP agent"), "{after}");
        assert!(
            after.contains("exit 3") && after.contains("from-acp-terminal"),
            "the agent should have recorded the terminal result in the file: {after}"
        );
        let _ = std::fs::remove_dir_all(&ws);
    }
}
