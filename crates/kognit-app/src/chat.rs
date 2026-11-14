//! The chat panel: conversation with Claude, streaming replies, tool activity.
//!
//! Threading model:
//! - egui runs on the main thread and redraws many times a second.
//! - The agent loop runs on a tokio runtime in the background.
//! - They talk through a channel. The background task sends [`UiEvent`]s; each
//!   frame, `poll_events` drains whatever has arrived (`try_recv` never blocks).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use kognit_ai::interact::{self, InteractReceiver, UserPrompt, UserReply, UserRequest};
use kognit_ai::{AgentConfig, AgentEvent, ImageSource, Message, ModelInfo, Provider, StreamEvent};
use tokio::sync::{mpsc, oneshot};

use crate::acp::{self, AcpEvent, AcpHandle};

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bookmarks::{self, Kind as BookmarkKind};
use crate::chats::{self, ChatMeta, SavedChat};

use crate::doc_tools::{CaretInfo, DocKey, FileChange, FsEvent, WorkspaceTools};

/// Everything the background task can tell the UI.
pub enum UiEvent {
    Agent(AgentEvent),
    /// The task is completely finished (success or not). `changes` lists
    /// every document the model altered, for review; `active` is the document
    /// the editor should show afterwards.
    Finished {
        changes: Vec<FileChange>,
        active: DocKey,
        fs_events: Vec<FsEvent>,
    },
}

/// Which engine answers the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backend {
    /// Kognit's own agent loop over the Claude API (needs an API key).
    #[default]
    Api,
    /// An external agent over the Agent Client Protocol (e.g. Claude Code).
    Acp,
}

impl Backend {
    pub fn from_setting(s: &str) -> Self {
        if s.eq_ignore_ascii_case("acp") {
            Backend::Acp
        } else {
            Backend::Api
        }
    }
    pub fn as_setting(self) -> &'static str {
        match self {
            Backend::Api => "api",
            Backend::Acp => "acp",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Backend::Api => "Claude API",
            Backend::Acp => "ACP agent",
        }
    }
}

/// Choices offered in the chat header.
pub struct HeaderOptions<'a> {
    pub models: &'a [ModelInfo],
    pub current_model: &'a str,
    pub current_effort: &'a str,
    pub backend: Backend,
}

/// What the user picked in the header this frame, if anything.
#[derive(Default)]
pub struct HeaderAction {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub backend: Option<Backend>,
    /// The user clicked "no API key": open Connect an assistant.
    pub open_connect: bool,
    /// Resuming a Claude Code session switched the agent to Claude Code;
    /// the app saves this as the agent command.
    pub acp_command: Option<String>,
}

/// What was clicked in the History menu, acted on once the menu is drawn.
enum HistoryPick {
    /// Resume an agent session (Claude Code's, or the running agent's own).
    Resume(String, ResumeFrom),
    /// Load a saved Kognit chat.
    Load(String),
    /// Delete a saved Kognit chat.
    Delete(String),
    /// Add or remove a bookmark.
    Star(BookmarkKind, String),
}

/// Which History list a pick came from, which decides the agent that
/// resumes it: Claude Code's sessions need Claude Code, the running agent's
/// own sessions need that agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResumeFrom {
    ClaudeCode,
    Agent,
}

/// A file read the ACP agent asked for (path, 1-based start line, line
/// count); the app answers on `reply`.
pub type AcpRead = (
    PathBuf,
    Option<u32>,
    Option<u32>,
    oneshot::Sender<Result<String, String>>,
);
/// A file write the ACP agent asked for.
pub type AcpWrite = (PathBuf, String, oneshot::Sender<Result<(), String>>);

pub const EFFORT_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// A first guess at how wide History, New chat and Stop are together,
/// before they have been drawn once and measured.
const HEADER_BUTTONS_WIDTH: f32 = 230.0;

/// A resumed conversation up to this long goes to the fresh agent whole.
const RECAP_CHARS: usize = 8000;
/// A longer one sends this much of its end, plus the user's last few
/// requests, and leaves the rest in a file the agent can search.
const RECAP_TAIL_CHARS: usize = 6000;
const RECAP_REQUESTS: usize = 5;
/// Each of those requests is cut to this many characters.
const RECAP_REQUEST_CHARS: usize = 300;

/// In a wrapping row, start a new line unless `width` more points (plus the
/// gap before them) fit on this one. For widgets placed inside a scope of
/// their own, which egui cannot move to the next line as a whole.
fn wrap_for(ui: &mut egui::Ui, width: f32) {
    let needed = width + ui.spacing().item_spacing.x;
    // `cursor().left() > max_rect().left()`: not already at a line's start,
    // where a new line would only leave this one empty.
    if ui.available_size_before_wrap().x < needed && ui.cursor().left() > ui.max_rect().left() {
        ui.end_row();
    }
}

/// What the agent needs to know about the editor when a prompt is sent.
#[derive(Clone, Default)]
pub struct AgentContext {
    pub workspace_root: Option<PathBuf>,
    pub doc_path: DocKey,
    pub doc_text: String,
    pub doc_title: String,
    /// `(path, text)` of the other open tabs, so tools see unsaved text
    /// there too.
    pub open_buffers: Vec<(PathBuf, String)>,
    pub show_thinking: bool,
    /// Cursor and selection in the editor at send time.
    pub caret: CaretInfo,
    /// `(file name, text)` of KOGNIT.md / CLAUDE.md in the workspace, if any.
    pub instructions: Option<(String, String)>,
    /// Contents of .kognit/memory.md, if any.
    pub memory: Option<String>,
    /// The open items of TASKLIST.md (the To do pane), if any.
    pub todo: Option<String>,
    /// The inspector port (egui-mcp), if it is open this session.
    pub inspection: Option<u16>,
    /// Where tools mirror command output (the terminal panel).
    pub output_log: Option<mpsc::UnboundedSender<String>>,
    /// The Tasks pane's registry, so commands the tools run are listed
    /// there and can be stopped from there.
    pub tasks: Option<crate::tasks::Tasks>,
    /// Where tools send diagnostics (the Problems tab).
    pub problems: Option<mpsc::UnboundedSender<(String, Vec<crate::shell::Diagnostic>)>>,
    /// Where an ACP agent's `insert_at_cursor` (over MCP) sends its edit,
    /// for the review at the end of the turn.
    pub agent_edits: Option<mpsc::UnboundedSender<FileChange>>,
}

// This `From` impl is what lets `run_agent` send straight into our channel.
impl From<AgentEvent> for UiEvent {
    fn from(ev: AgentEvent) -> Self {
        UiEvent::Agent(ev)
    }
}

/// One visible item in the transcript. Serialised as-is into saved chats.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) enum Entry {
    User(String),
    Assistant {
        text: String,
        thinking: String,
        /// Who wrote it ("Claude", "Copilot"...), fixed when it arrives so
        /// switching agents or backends later does not relabel old replies.
        /// Empty in chats saved before this existed; those show the
        /// current speaker. (`serde(default)` lets them load.)
        #[serde(default)]
        speaker: String,
    },
    Tool {
        name: String,
        summary: String,
        result: Option<(String, bool)>,
        /// A picture the tool produced (the `screenshot` tool), as a file.
        /// `serde(default)` so chats saved before this field existed load.
        #[serde(default)]
        image: Option<PathBuf>,
        /// How long the tool ran, once it has finished.
        #[serde(default)]
        elapsed_ms: Option<u64>,
    },
    /// A screenshot the user attached to their message, as a file.
    Screenshot(PathBuf),
    Info(String),
    Error(String),
}

/// What the chat asks the rest of the app to do after polling.
#[derive(Default)]
pub struct ChatActions {
    /// Documents the model changed, to put in front of the user for review.
    pub changes: Vec<FileChange>,
    /// `Some` when a run finished: the document the editor should show.
    pub active: Option<DocKey>,
    /// Renames, deletes and commands the run performed on disk.
    pub fs_events: Vec<FsEvent>,
    /// ACP backend: file requests from the agent, to answer this frame.
    pub acp_reads: Vec<AcpRead>,
    pub acp_writes: Vec<AcpWrite>,
    /// The user clicked a `path:line` link in a reply: open the editor there.
    pub open_at: Option<(PathBuf, usize)>,
    /// ACP backend: a prompt just went to the agent; note the workspace
    /// state so edits made with any tool can be found afterwards.
    pub acp_turn_started: bool,
    /// With `acp_turn_started` for a turn from the phone: the workspace as
    /// it was when the phone's message arrived (`AcpEvent::TurnBaseline`),
    /// to use instead of noting it now, which may be long after (a locked
    /// screen pauses the window until it is unlocked).
    pub acp_baseline: Option<crate::gitwatch::Snapshot>,
    /// The user picked an agent option in the header (`(option id, value
    /// id)`): the app saves it, to set it again when a session starts.
    pub acp_option_picked: Option<(String, String)>,
    /// ACP backend: the agent finished a turn; time to review what it wrote.
    pub acp_turn_done: bool,
    /// With `acp_turn_done`: the next turn from the phone was already
    /// waiting behind this one (its message arrived while a locked screen
    /// kept the window from drawing). The app holds this turn's review and
    /// folds it into that turn's, so a file both turns touched is shown
    /// once, from before the first turn to after the last.
    pub acp_turn_queued: bool,
    /// ACP backend: terminal requests (create/output/wait/kill/release).
    pub acp_terminal: Vec<AcpEvent>,
}

pub struct ChatPanel {
    entries: Vec<Entry>,
    /// The wire-format conversation, replayed to the API on every turn.
    history: Vec<Message>,
    input: String,
    busy: bool,
    streaming_text: String,
    streaming_thinking: String,
    rx: Option<mpsc::UnboundedReceiver<UiEvent>>,
    md_cache: CommonMarkCache,
    /// Which theme generation the Markdown cache's code theme matches.
    md_theme_key: u64,
    last_usage: Option<(u64, u64)>,
    show_thinking: bool,
    /// Whether Kognit's own notes (`Entry::Info`) are shown: View ▸ Kognit's
    /// notes in chat. Set by the app from the settings each frame.
    pub show_notes: bool,
    /// Something the model needs to know before the next turn, e.g. that the
    /// user rejected some of its edits. Prepended to the next prompt.
    pending_note: Option<String>,
    /// Send the editor selection along with the prompt (when there is one).
    attach_selection: bool,
    /// Screenshots taken with the camera button, waiting to go with the
    /// next message.
    pending_shots: Vec<PathBuf>,
    /// A screenshot the user asked for, not yet delivered by eframe.
    shot_rx: Option<tokio::sync::oneshot::Receiver<Arc<egui::ColorImage>>>,
    /// Approvals and questions arriving from tools during a run.
    interact_rx: Option<InteractReceiver>,
    /// The request currently shown as a card, waiting for a click.
    pending_request: Option<UserRequest>,
    /// Exact commands the user chose to always allow this session.
    always_allow: HashSet<String>,
    /// Draft for a free-text answer to an `ask_user` question.
    answer_draft: String,
    /// State of the "always allow" checkbox on the current card.
    remember_choice: bool,
    /// Mirror of the `auto_approve_tools` setting, refreshed each frame.
    auto_approve: bool,
    /// Which engine to use for the next prompt (mirrored from settings).
    backend: Backend,
    /// Command that starts the ACP agent (mirrored from settings).
    acp_command: String,
    /// The running ACP agent, if any, and its event stream.
    acp: Option<AcpHandle>,
    acp_rx: Option<mpsc::UnboundedReceiver<AcpEvent>>,
    acp_agent_name: Option<String>,
    acp_ready: bool,
    /// Modes the agent offers, `(id, name, description)`, and the current id.
    acp_modes: Vec<(String, String, String)>,
    acp_mode: Option<String>,
    /// The agent's session options (model, thinking level...), if it has any.
    acp_configs: Vec<acp::ConfigOption>,
    /// Claude Code's sessions for this folder, read from `~/.claude` each
    /// time the History menu opens.
    cc_sessions: Vec<crate::claude_sessions::Session>,
    /// The running agent's own stored sessions (`session/list`), with the
    /// agent's name and the command that started it, so the list is only
    /// offered while that same agent is the one set. Not used for Claude
    /// Code, whose sessions `cc_sessions` lists in more detail.
    agent_sessions: Vec<(String, String, String)>,
    agent_sessions_from: (String, String),
    /// Session id to load when the agent next starts.
    acp_resume: Option<String>,
    /// A session the user picked in the History menu; handled in `ui`,
    /// where the agent context is available.
    pending_resume: Option<(String, ResumeFrom)>,
    /// The agent session open in this chat, and every one this Kognit has
    /// had open, so History can tell "open here" from "open somewhere else".
    acp_session_id: Option<String>,
    own_sessions: Vec<String>,
    /// Set when a resume switched the agent to Claude Code; passed to the
    /// app in `HeaderAction` so it lands in the settings.
    switched_command: Option<String>,
    /// How wide the header's buttons were last frame, to decide whether
    /// they fit at the end of the pickers' last line.
    header_buttons_width: f32,
    /// The Stop button's width when last shown (a guess until then).
    stop_button_width: f32,
    /// The open workspace, for Claude Code's per-folder session store.
    workspace: Option<PathBuf>,
    /// A prompt sent before the agent finished starting up.
    acp_queued_prompt: Option<acp::Prompt>,
    /// Set by `submit_acp`, read once by `poll_events`.
    acp_turn_started: bool,
    /// The turn running now was started from another device: the user
    /// typed a message on their phone (the Claude app, with Claude Code's
    /// Remote Control on). Kognit sent no prompt for it, so it ends when
    /// the agent reports the cycle over (`AcpEvent::CycleEnded`).
    phone_turn: bool,
    /// The user pressed Stop during a phone turn: end it here even if the
    /// agent never reports the cycle over.
    phone_turn_stopped: bool,
    /// The workspace as the phone's latest message found it, until the
    /// turn it starts takes it (see `ChatActions::acp_baseline`).
    phone_baseline: Option<crate::gitwatch::Snapshot>,
    /// An event read while looking one past a turn's end for the next
    /// turn's snapshot (see `poll_acp`). A channel can't give an event
    /// back, so it is kept here and handled first on the next poll.
    held_event: Option<AcpEvent>,
    /// Mirror of the `agent_options` setting, handed to each new session.
    saved_options: Vec<(String, String)>,
    /// A header option the user just changed, for the app to save.
    option_picked: Option<(String, String)>,
    /// New chat with Remote Control on: the app should start the agent now
    /// (see `take_agent_request`).
    agent_wanted: bool,
    /// The window, so events from the agent can wake it. A message from the
    /// phone arrives while Kognit is idle, when nothing else redraws.
    wake: Option<egui::Context>,
    /// The user's words in the last prompt Kognit sent, to tell an agent
    /// that echoes the prompt back from a message typed on the phone.
    acp_last_shown: String,
    /// The session name for Claude Code's Remote Control while the setting
    /// is on: each agent started from then gets `/remote-control <name>` as
    /// its first message (see `acp::start`). `None` while it is off.
    remote_control: Option<String>,
    /// The agent's latest usage report for this session (context, cost),
    /// for the status bar. Cleared with the session.
    acp_usage: Option<crate::usage::Usage>,
    /// Remote Control's link while it is on for the running agent, as read
    /// from the agent's answers to `/remote-control`. `None` while off.
    remote_control_link: Option<String>,
    /// The newest report of each plan limit (claude.ai subscriptions).
    /// They belong to the account, so they outlive the session.
    plan_limits: Vec<crate::usage::PlanLimit>,
    /// When each still-running tool row started, by entry index.
    tool_started: HashMap<usize, Instant>,
    /// Per assistant entry: the reply with `path:line` mentions turned into
    /// links, and what each link opens. Built once per entry, since it
    /// checks the disk; cleared with the transcript.
    linkified: HashMap<usize, Linkified>,
    /// A link click waiting for the app to act on it.
    pending_open: Option<(PathBuf, usize)>,
    /// A picture the user clicked, shown full size in a floating viewer.
    viewing: Option<PathBuf>,
    /// The viewer shows the picture at its own size (scroll to see it all)
    /// rather than fitted to the window.
    viewer_actual_size: bool,
    /// What the viewer's last button did ("Copied"), or why it failed.
    viewer_note: Option<String>,
    /// Kept for copying pictures (see `desktop::Clipboard`).
    clipboard: crate::desktop::Clipboard,
    /// API backend: model calls one request may take.
    max_turns: usize,
    /// ACP tool-call id -> index into `entries`, so updates find their row.
    acp_tools: HashMap<String, usize>,
    /// Tool-call ids of kind `execute`, whose updates the Tasks pane wants.
    acp_execs: HashSet<String>,
    /// Sender that feeds ACP permission requests into `interact_rx`.
    acp_interact_tx: Option<kognit_ai::InteractSender>,
    /// Kognit's tools served over MCP to ACP agents (`mcp.rs`). Started
    /// with the first agent and kept for the rest of the session.
    mcp: Option<crate::mcp::Server>,
    /// What that server has done, for the MCP pane. Exists before the
    /// server does, so the pane has something to show from the start.
    mcp_activity: crate::mcp::Activity,
    /// Give the input box keyboard focus on the next frame.
    focus_input: bool,
    /// Whether a turn was running when the input box was last drawn, to
    /// notice the frame a turn ends on.
    was_busy: bool,
    /// How many of the newest entries are drawn (older ones on request), so
    /// a month-long replayed session does not stall every frame.
    visible: usize,
    /// Where chats are saved (set by the app each frame from the workspace).
    store_dir: Option<PathBuf>,
    /// Id of the chat on screen once it has been saved at least once.
    chat_id: Option<String>,
    chat_created: Option<String>,
    /// Model name to record in the saved chat (mirrored from the header).
    model_label: String,
    /// Cached listing for the History menu, refreshed when it opens.
    saved_chats: Vec<ChatMeta>,
    /// Bookmarked sessions and chats for this folder, read when History
    /// opens and written on each change.
    bookmarks: crate::bookmarks::Bookmarks,
    /// The agent session this chat runs in, kept with the chat when it is
    /// saved (unlike `acp_session_id`, it outlives the agent process).
    chat_acp_session: Option<String>,
    history_menu_open: bool,
}

impl ChatPanel {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            history: Vec::new(),
            input: String::new(),
            busy: false,
            streaming_text: String::new(),
            streaming_thinking: String::new(),
            rx: None,
            md_cache: CommonMarkCache::default(),
            md_theme_key: u64::MAX,
            last_usage: None,
            show_thinking: true,
            show_notes: true,
            pending_note: None,
            attach_selection: true,
            pending_shots: Vec::new(),
            shot_rx: None,
            interact_rx: None,
            pending_request: None,
            always_allow: HashSet::new(),
            answer_draft: String::new(),
            remember_choice: false,
            auto_approve: false,
            backend: Backend::Api,
            acp_command: String::new(),
            acp: None,
            acp_rx: None,
            acp_agent_name: None,
            acp_ready: false,
            acp_modes: Vec::new(),
            acp_mode: None,
            acp_configs: Vec::new(),
            cc_sessions: Vec::new(),
            agent_sessions: Vec::new(),
            agent_sessions_from: (String::new(), String::new()),
            acp_session_id: None,
            own_sessions: Vec::new(),
            switched_command: None,
            header_buttons_width: HEADER_BUTTONS_WIDTH,
            stop_button_width: 50.0,
            acp_resume: None,
            pending_resume: None,
            workspace: None,
            acp_queued_prompt: None,
            acp_turn_started: false,
            phone_turn: false,
            phone_turn_stopped: false,
            phone_baseline: None,
            held_event: None,
            saved_options: Vec::new(),
            option_picked: None,
            agent_wanted: false,
            wake: None,
            acp_last_shown: String::new(),
            remote_control: None,
            acp_usage: None,
            remote_control_link: None,
            plan_limits: Vec::new(),
            tool_started: HashMap::new(),
            linkified: HashMap::new(),
            pending_open: None,
            viewing: None,
            viewer_actual_size: false,
            viewer_note: None,
            clipboard: crate::desktop::Clipboard::default(),
            max_turns: 64,
            acp_tools: HashMap::new(),
            acp_execs: HashSet::new(),
            acp_interact_tx: None,
            mcp: None,
            mcp_activity: crate::mcp::Activity::default(),
            focus_input: false,
            was_busy: false,
            visible: 300,
            store_dir: None,
            chat_id: None,
            chat_created: None,
            model_label: String::new(),
            saved_chats: Vec::new(),
            bookmarks: Default::default(),
            chat_acp_session: None,
            history_menu_open: false,
        }
    }

    /// Put text in the input box and focus it (e.g. from "Ask Claude about
    /// selection"). The selection itself travels via the attach toggle.
    pub fn prefill(&mut self, text: &str) {
        self.input = text.to_owned();
        self.attach_selection = true;
        self.focus_input = true;
    }

    /// Put text in the input box and focus it, for the user to read and
    /// send (e.g. the Git pane's "Ask the agent" about a conflict).
    pub fn draft(&mut self, text: &str) {
        self.input = text.to_owned();
        self.focus_input = true;
    }

    /// Called by the app each frame so the panel knows the current setting.
    pub fn set_auto_approve(&mut self, on: bool) {
        self.auto_approve = on;
    }

    /// The agent options saved in Settings, for the next session to start.
    pub fn set_saved_options(&mut self, options: &[(String, String)]) {
        if self.saved_options != options {
            self.saved_options = options.to_vec();
        }
    }

    pub fn set_max_turns(&mut self, n: usize) {
        self.max_turns = n.max(1);
    }

    /// Who answers: the ACP agent's name once it has said it, else Claude.
    /// Agents often report a package-like name; keep the readable part.
    pub fn speaker(&self) -> String {
        match &self.acp_agent_name {
            Some(name) if self.backend == Backend::Acp => speaker_name(name),
            _ => "Claude".into(),
        }
    }

    /// A line from Kognit itself in the transcript (not sent to the model).
    pub fn note(&mut self, text: &str) {
        self.entries.push(Entry::Info(text.to_owned()));
    }

    /// Called by the app each frame. Switching away from ACP stops the agent.
    pub fn set_backend(&mut self, backend: Backend, acp_command: &str) {
        if backend != Backend::Acp && self.acp.is_some() {
            self.stop_acp("Agent stopped (backend switched).");
        }
        if self.acp.is_some() && self.acp_command != acp_command {
            self.stop_acp("Agent stopped (command changed).");
        }
        self.backend = backend;
        self.acp_command = acp_command.to_owned();
    }

    /// Let events from an ACP agent wake the window (see `wake`). Called
    /// once, when the app starts.
    pub fn set_wake(&mut self, ctx: egui::Context) {
        self.wake = Some(ctx);
    }

    /// A turn started on the user's phone is running (see `phone_turn`).
    /// Remote Control for the agents started from now on: the session
    /// name, or `None` for off. The app passes the setting every frame.
    pub fn set_remote_control(&mut self, name: Option<String>) {
        self.remote_control = name;
    }

    /// The chat on screen, to reopen at the next start: the id of its saved
    /// file and its agent session. Either may not exist yet (the file is
    /// written after the first reply, the session when the agent starts).
    pub fn open_chat(&self) -> (Option<String>, Option<String>) {
        (self.chat_id.clone(), self.chat_acp_session.clone())
    }

    /// Reopen the chat that was open when Kognit last closed (at start-up,
    /// once the folder is open). A chat that ran in an agent session is
    /// resumed in it, so the agent has its full memory (Claude Code loads
    /// its stored session); any other is loaded from its saved file, as
    /// History does. This starts the agent straight away, outside the
    /// window's loop, so it works even while the screen is locked.
    pub fn reopen(
        &mut self,
        chat_id: Option<String>,
        acp_session: Option<String>,
        agent: &AgentContext,
    ) {
        match (self.backend, acp_session) {
            (Backend::Acp, Some(session)) => {
                let from = if acp::is_claude_code(&self.acp_command) {
                    ResumeFrom::ClaudeCode
                } else {
                    ResumeFrom::Agent
                };
                self.resume_session(session.clone(), from, agent);
                // Keep both ids at once rather than when the agent is ready:
                // they are what the next start reopens, and a restart while
                // the window is not drawing never sees `Ready`. Keeping the
                // chat's id also means its file is written over, instead of
                // History gaining a copy at every restart.
                self.chat_acp_session = Some(session);
                if let (Some(id), Some(dir)) = (chat_id, &self.store_dir) {
                    self.chat_created = chats::load(dir, &id).ok().map(|c| c.created);
                    self.chat_id = Some(id);
                }
            }
            _ => {
                if let Some(id) = chat_id {
                    self.load_saved(&id);
                }
            }
        }
    }

    /// Remote Control's link while it is on, for the status bar's phone.
    pub fn remote_control_link(&self) -> Option<&str> {
        self.remote_control_link.as_deref()
    }

    /// Turn Claude Code's Remote Control on (under `name`) or off, as if the
    /// user had typed the command, so the answer shows in the chat. When no
    /// agent runs and the setting is on, starting one is enough: it sends
    /// the command itself. An error says why nothing was sent.
    pub fn switch_remote_control(
        &mut self,
        ctx: &egui::Context,
        agent: &AgentContext,
        on: bool,
        name: &str,
    ) -> Result<(), String> {
        if self.backend != Backend::Acp {
            return Err("Remote Control needs Claude Code as the agent (Settings ▸ \
                        Backend ▸ ACP agent)."
                .into());
        }
        if self.busy {
            return Err("Remote Control can be switched when the current turn ends.".into());
        }
        if on && self.acp.is_none() && self.remote_control.is_some() {
            // A new session, which turns Remote Control on as it starts.
            self.ensure_acp_started(agent);
            self.set_tool_context(ctx, agent);
            return Ok(());
        }
        let command = if on {
            format!("/remote-control {name}")
        } else {
            "/remote-control off".to_owned()
        };
        self.submit_acp(ctx, agent, command.clone(), command);
        Ok(())
    }

    /// Start the agent without a prompt (at launch, with the Remote Control
    /// setting on and no chat to reopen), so it can turn Remote Control on
    /// and the user can reach it from their phone.
    pub fn start_agent(&mut self, ctx: &egui::Context, agent: &AgentContext) {
        if self.backend != Backend::Acp || self.acp.is_some() {
            return;
        }
        if self.ensure_acp_started(agent) {
            self.set_tool_context(ctx, agent);
        }
    }

    /// Read the agent's answer to `/remote-control` (the last reply in the
    /// transcript): whether Remote Control is on now, and its link.
    fn note_remote_control_answer(&mut self) {
        let answer = self.entries.iter().rev().find_map(|e| match e {
            Entry::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        });
        match answer.and_then(read_remote_control_answer) {
            Some(RemoteControl::On(link)) => self.remote_control_link = Some(link),
            Some(RemoteControl::Off) => self.remote_control_link = None,
            None => {}
        }
    }

    /// The running agent's latest usage report, and the plan limits seen.
    pub fn usage(&self) -> (Option<&crate::usage::Usage>, &[crate::usage::PlanLimit]) {
        (self.acp_usage.as_ref(), &self.plan_limits)
    }

    pub fn in_phone_turn(&self) -> bool {
        self.phone_turn
    }

    pub fn acp_agent_name(&self) -> Option<&str> {
        self.acp_agent_name.as_deref()
    }

    fn stop_acp(&mut self, note: &str) {
        // Dropping the handle closes the prompt channel; the agent thread
        // then ends the connection and the child process is shut down.
        self.acp = None;
        self.acp_rx = None;
        self.held_event = None; // from the agent that is gone
        self.acp_ready = false;
        self.acp_session_id = None;
        self.acp_usage = None;
        self.remote_control_link = None;
        self.acp_modes.clear();
        self.acp_configs.clear();
        self.acp_mode = None;
        self.acp_agent_name = None;
        self.acp_queued_prompt = None;
        self.acp_tools.clear();
        self.acp_interact_tx = None;
        self.interact_rx = None;
        self.pending_request = None;
        if self.busy {
            self.busy = false;
        }
        self.phone_turn = false;
        self.phone_turn_stopped = false;
        if let Some(server) = &self.mcp {
            server.set_away(false);
        }
        self.entries.push(Entry::Info(note.to_owned()));
    }

    /// Move any streamed-but-unfinished assistant text into a transcript
    /// entry, so tool rows appear after the text that introduced them.
    fn flush_streaming(&mut self) {
        if !self.streaming_text.trim().is_empty() || !self.streaming_thinking.trim().is_empty() {
            self.entries.push(Entry::Assistant {
                text: std::mem::take(&mut self.streaming_text),
                thinking: std::mem::take(&mut self.streaming_thinking),
                speaker: self.speaker(),
            });
        }
        self.streaming_text.clear();
    }

    /// A message from the user's phone started a turn while Kognit was idle.
    /// Run it like one of Kognit's own: the chat shows the reply as it comes
    /// and locks as usual, the Tasks pane and the end-of-turn review work.
    fn start_phone_turn(&mut self, actions: &mut ChatActions) {
        self.busy = true;
        self.phone_turn = true;
        self.phone_turn_stopped = false;
        // The app snapshots the workspace so it can show what this turn
        // changed (or uses the snapshot taken as the message arrived), and
        // gives Kognit's tools the editor's current state.
        actions.acp_turn_started = true;
        actions.acp_baseline = self.phone_baseline.take();
        if let Some(server) = &self.mcp {
            // Kognit's approval cards cannot be answered from the phone, so
            // the tools that would show one say so instead of waiting. With
            // auto-approve on there is no card, and they run as usual.
            server.set_away(!self.auto_approve);
        }
        self.entries.push(Entry::Info(
            "From your phone (Remote Control). Kognit's tools that need an approval \
             card are paused for this turn; Claude Code's own prompts go to your phone."
                .into(),
        ));
    }

    /// The phone turn is over: what `PromptDone` does for Kognit's own.
    /// `note` is a line for the transcript (why it ended, if not normally).
    fn end_phone_turn(&mut self, actions: &mut ChatActions, note: Option<&str>) {
        self.flush_streaming();
        if let Some(note) = note {
            self.entries.push(Entry::Info(note.to_owned()));
        }
        self.phone_turn = false;
        self.phone_turn_stopped = false;
        if let Some(server) = &self.mcp {
            server.set_away(false);
        }
        self.busy = false;
        actions.acp_turn_done = true;
        self.autosave();
    }

    /// Ask for another frame straight away (events are still waiting).
    fn wake_soon(&self) {
        if let Some(ctx) = &self.wake {
            ctx.request_repaint();
        }
    }

    /// Drain events from a running ACP agent, up to the end of a turn.
    fn poll_acp(&mut self, actions: &mut ChatActions) {
        // Stop during a phone turn: the agent was asked to cancel, but no
        // prompt of Kognit's will come back to say the turn is over.
        if self.phone_turn && self.phone_turn_stopped {
            self.end_phone_turn(actions, Some("Stopped the turn from your phone."));
        }
        // One turn's end per frame (see below): this one has it already.
        if actions.acp_turn_done {
            self.wake_soon();
            return;
        }
        let Some(mut rx) = self.acp_rx.take() else {
            return;
        };
        let mut keep = true;
        loop {
            // An event held back last frame (see the end of this function)
            // comes before anything new in the channel.
            let ev = match self.held_event.take() {
                Some(ev) => ev,
                None => match rx.try_recv() {
                    Ok(ev) => ev,
                    Err(_) => break, // nothing waiting (or the agent is gone)
                },
            };
            match ev {
                AcpEvent::Agent(name) => self.acp_agent_name = Some(name),
                AcpEvent::Ready {
                    agent,
                    session,
                    guide,
                } => {
                    // A loaded session's history is replayed before `Ready`,
                    // and its last reply is still in the streaming buffer,
                    // which is only drawn during a turn. Fold it into the
                    // transcript now, or it shows up only after the user's
                    // next message.
                    self.flush_streaming();
                    if !self.own_sessions.contains(&session) {
                        self.own_sessions.push(session.clone());
                    }
                    self.chat_acp_session = Some(session.clone());
                    self.acp_session_id = Some(session);
                    let guide = match guide {
                        acp::GuidePlace::SystemPrompt => {
                            "Kognit's guide for it is in its system prompt."
                        }
                        acp::GuidePlace::OwnMessage => "Kognit's guide went to it above.",
                        acp::GuidePlace::FirstPrompt => {
                            "Kognit's guide for it goes ahead of your first message."
                        }
                        acp::GuidePlace::Nowhere => "",
                    };
                    self.entries.push(Entry::Info(format!(
                        "Connected to {agent}. Offered: file access, terminal, command \
                         output mirroring. Whether the agent uses them is up to it; edits \
                         it makes with its own tools are still reviewed after each turn. \
                         {guide}"
                    )));
                    self.acp_agent_name = Some(agent);
                    self.acp_ready = true;
                    if let (Some(p), Some(h)) = (self.acp_queued_prompt.take(), &self.acp) {
                        h.prompt(p);
                    }
                }
                AcpEvent::Modes { current, available } => {
                    let name = available
                        .iter()
                        .find(|(id, _, _)| *id == current)
                        .map(|(_, n, _)| n.clone())
                        .unwrap_or_else(|| current.clone());
                    self.entries.push(Entry::Info(format!(
                        "Agent mode: {name}. Change it with the Mode dropdown in the header."
                    )));
                    self.acp_modes = available;
                    self.acp_mode = Some(current);
                }
                AcpEvent::Sessions { agent, list } => {
                    self.agent_sessions = list;
                    self.agent_sessions_from = (agent, self.acp_command.clone());
                }
                AcpEvent::ConfigOptions(list) => {
                    if self.acp_configs.is_empty() && !list.is_empty() {
                        let names: Vec<&str> = list.iter().map(|o| o.name.as_str()).collect();
                        self.entries.push(Entry::Info(format!(
                            "Agent options in the header: {}.",
                            names.join(", ")
                        )));
                    }
                    self.acp_configs = list;
                }
                AcpEvent::UserText(t) => {
                    self.flush_streaming();
                    // Some agents repeat the prompt Kognit just sent; that
                    // is already in the transcript. (Claude Code does not.)
                    let echo = self.busy
                        && !self.phone_turn
                        && !self.acp_last_shown.is_empty()
                        && t.trim().ends_with(&self.acp_last_shown);
                    if echo {
                        // Nothing to add.
                    } else if self.acp_ready {
                        // The session is up, so this is not a replay: the
                        // user typed it on another device (Remote Control).
                        self.entries
                            .push(Entry::User(format!("{PHONE} {}", t.trim())));
                        if !self.busy {
                            self.start_phone_turn(actions);
                        }
                    } else {
                        // A replayed turn from a loaded session. A session
                        // Kognit started has Kognit's note at the front of
                        // its first prompt; show only what the user typed.
                        let t = crate::claude_sessions::without_kognit_note(&t).trim();
                        if !t.is_empty() {
                            self.entries.push(Entry::User(t.to_owned()));
                        }
                    }
                }
                AcpEvent::Usage(mut usage) => {
                    // `mem::take` moves the list out, leaving an empty one.
                    for limit in std::mem::take(&mut usage.limits) {
                        crate::usage::note_limit(&mut self.plan_limits, limit);
                    }
                    // The cost comes only at the end of a cycle; keep the
                    // last one through the reports sent while it streams.
                    if usage.cost.is_none() {
                        usage.cost = self.acp_usage.as_ref().and_then(|u| u.cost);
                    }
                    self.acp_usage = Some(usage);
                }
                AcpEvent::CycleEnded => {
                    // Kognit's own turns end with `PromptDone`, which comes
                    // after this; only a phone turn ends here.
                    if self.phone_turn {
                        self.end_phone_turn(actions, None);
                    }
                }
                AcpEvent::ModeChanged(id) => {
                    if self.acp_mode.as_deref() != Some(id.as_str()) {
                        let name = self
                            .acp_modes
                            .iter()
                            .find(|(mid, _, _)| *mid == id)
                            .map(|(_, n, _)| n.clone())
                            .unwrap_or_else(|| id.clone());
                        self.entries
                            .push(Entry::Info(format!("Agent mode: {name}.")));
                    }
                    self.acp_mode = Some(id);
                }
                AcpEvent::TurnBaseline(snapshot) => self.phone_baseline = Some(snapshot),
                AcpEvent::Text(t) => self.streaming_text.push_str(&t),
                AcpEvent::Thought(t) => self.streaming_thinking.push_str(&t),
                AcpEvent::ToolCall {
                    id,
                    title,
                    kind,
                    status,
                    detail,
                } => {
                    self.flush_streaming();
                    let result = match status.as_str() {
                        "completed" => Some((detail, false)),
                        "failed" => Some((detail, true)),
                        _ => None,
                    };
                    let running = result.is_none();
                    self.entries.push(Entry::Tool {
                        // One line per tool row: a long command would
                        // otherwise widen the whole panel.
                        name: truncate(&pretty_tool_name(&title), 90),
                        summary: format!("[{kind}]"),
                        result,
                        image: None,
                        elapsed_ms: None,
                    });
                    let idx = self.entries.len() - 1;
                    if running {
                        self.tool_started.insert(idx, Instant::now());
                    }
                    if kind == "execute" {
                        // The Tasks pane times the command from here.
                        self.acp_execs.insert(id.clone());
                        actions.acp_terminal.push(AcpEvent::AgentCommand {
                            id: id.clone(),
                            title: Some(title),
                            status: Some(status),
                        });
                    }
                    self.acp_tools.insert(id, idx);
                }
                AcpEvent::ToolUpdate {
                    id,
                    status,
                    title,
                    detail,
                } => {
                    // Claude Code announces a command as soon as it starts
                    // writing it, titled "Terminal", and sends the command
                    // itself in a later update that changes nothing else.
                    // So a new title alone is worth passing on: it is
                    // what the Tasks pane shows.
                    if self.acp_execs.contains(&id) && (status.is_some() || title.is_some()) {
                        actions.acp_terminal.push(AcpEvent::AgentCommand {
                            id: id.clone(),
                            title: title.clone(),
                            status: status.clone(),
                        });
                    }
                    if let Some(&idx) = self.acp_tools.get(&id) {
                        let elapsed = self.tool_started.get(&idx).map(|t| t.elapsed());
                        if let Some(Entry::Tool {
                            name,
                            result,
                            elapsed_ms,
                            ..
                        }) = self.entries.get_mut(idx)
                        {
                            if let Some(t) = title {
                                *name = truncate(&pretty_tool_name(&t), 90);
                            }
                            let done = match status.as_deref() {
                                Some("completed") => {
                                    *result = Some((detail.unwrap_or_default(), false));
                                    true
                                }
                                Some("failed") => {
                                    *result =
                                        Some((detail.unwrap_or_else(|| "failed".into()), true));
                                    true
                                }
                                _ => false,
                            };
                            if done {
                                *elapsed_ms = elapsed.map(|d| d.as_millis() as u64);
                                self.tool_started.remove(&idx);
                            }
                        }
                    }
                }
                AcpEvent::Plan(items) => {
                    let text = items
                        .iter()
                        .map(|i| format!("- {i}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    // The agent's own list of steps: its words, so shown as
                    // its message and not as one of Kognit's notes.
                    self.flush_streaming();
                    self.entries.push(Entry::Assistant {
                        text: format!("**Plan**\n\n{text}"),
                        thinking: String::new(),
                        speaker: self.speaker(),
                    });
                }
                AcpEvent::ReadFile {
                    path,
                    line,
                    limit,
                    reply,
                } => actions.acp_reads.push((path, line, limit, reply)),
                AcpEvent::WriteFile {
                    path,
                    content,
                    reply,
                } => actions.acp_writes.push((path, content, reply)),
                AcpEvent::Interact(req) => {
                    if let Some(tx) = &self.acp_interact_tx {
                        let _ = tx.send(req);
                    }
                }
                ev @ (AcpEvent::TerminalCreate { .. }
                | AcpEvent::TerminalOutput { .. }
                | AcpEvent::TerminalWait { .. }
                | AcpEvent::TerminalKill { .. }
                | AcpEvent::TerminalRelease { .. }
                | AcpEvent::TerminalText { .. }
                | AcpEvent::TerminalExited { .. }
                | AcpEvent::FilesMayChange(_)
                | AcpEvent::AgentCommand { .. }) => actions.acp_terminal.push(ev),
                AcpEvent::PromptDone { stop_reason } => {
                    self.flush_streaming();
                    // The user sent `/remote-control` themselves (or from
                    // the palette): the answer says whether it is on now.
                    if self.acp_last_shown.starts_with("/remote-control") {
                        self.note_remote_control_answer();
                    }
                    if stop_reason != "endturn" {
                        self.entries
                            .push(Entry::Info(format!("Turn ended: {stop_reason}.")));
                    }
                    self.busy = false;
                    self.pending_request = None;
                    actions.acp_turn_done = true;
                    self.autosave();
                }
                AcpEvent::Note(text) => {
                    self.flush_streaming();
                    self.entries.push(Entry::Info(text));
                }
                AcpEvent::GuideSent => {
                    // Before `Ready`, like Remote Control's command: the
                    // replay ends here. An info line, not the whole guide.
                    self.flush_streaming();
                    self.entries.push(Entry::Info(
                        "This session began without Kognit's guide in its system \
                         prompt, so Kognit sent the guide as a message of its own."
                            .into(),
                    ));
                }
                AcpEvent::GuideDone(result) => {
                    self.flush_streaming();
                    if let Err(e) = result {
                        self.entries.push(Entry::Error(format!(
                            "Kognit's guide did not reach the agent: {e}"
                        )));
                    }
                }
                AcpEvent::RemoteControlSent(command) => {
                    // This comes before `Ready`: what streamed so far was a
                    // loaded session's replay, which ends here.
                    self.flush_streaming();
                    // An info line rather than a user message: the user did
                    // not type it, and History titles chats by what they typed.
                    self.entries.push(Entry::Info(format!(
                        "Remote Control is on in Settings, so Kognit sent: {command}"
                    )));
                }
                AcpEvent::RemoteControlDone(result) => {
                    // The answer, with the link for the phone.
                    self.flush_streaming();
                    if result.is_ok() {
                        self.note_remote_control_answer();
                    }
                    if let Err(e) = result {
                        self.entries.push(Entry::Error(format!(
                            "Remote Control was not turned on: {e}"
                        )));
                    }
                }
                AcpEvent::Error(e) => {
                    self.flush_streaming();
                    self.entries.push(Entry::Error(e));
                    self.busy = false;
                    actions.acp_turn_done = true;
                    self.autosave();
                }
                AcpEvent::Closed => {
                    self.flush_streaming();
                    keep = false;
                    actions.acp_turn_done = true;
                    break;
                }
            }
            // A turn has ended: leave whatever came after it (the next
            // turn) in the channel for the next frame. While the screen is
            // locked the window draws no frames, so several phone turns
            // can be waiting here at once. Handled in one frame, the next
            // turn's start would replace this turn's snapshot before the
            // app compared against it, and changes made by shell commands
            // would be missing from the review.
            if actions.acp_turn_done {
                self.wake_soon();
                break;
            }
        }
        // Look one event past the turn's end. The next phone turn's
        // snapshot there means its message arrived while this turn ran
        // unseen (the screen was locked), and the disk already holds that
        // turn's edits too: reviewing this turn alone would show them as
        // this turn's, and rejecting them would bring back text this turn
        // replaced on purpose. So the app is told to review both as one.
        // Anything else read here is held for the next frame.
        if actions.acp_turn_done && keep {
            match rx.try_recv() {
                Ok(AcpEvent::TurnBaseline(snapshot)) => {
                    self.phone_baseline = Some(snapshot);
                    actions.acp_turn_queued = true;
                }
                Ok(other) => self.held_event = Some(other),
                Err(_) => {}
            }
        }
        if keep {
            self.acp_rx = Some(rx);
        } else {
            self.stop_acp("Agent exited.");
        }
    }

    /// Send a prompt to the ACP agent, starting it on first use.
    /// Pick up a stored Claude Code session. Over ACP the agent loads it
    /// (replaying the history, then continuing with full context). On the
    /// API backend the transcript is shown and the next message carries a
    /// recap, like a saved ACP chat.
    fn resume_session(&mut self, id: String, from: ResumeFrom, agent: &AgentContext) {
        self.clear();
        match self.backend {
            Backend::Acp => {
                // Only Claude Code can open Claude Code's sessions. Another
                // agent would answer "session not found", so switch first
                // and say so; Connect an assistant switches back.
                if from == ResumeFrom::ClaudeCode && !acp::is_claude_code(&self.acp_command) {
                    let command = crate::connect::claude_code_command();
                    self.entries.push(Entry::Info(format!(
                        "This is a Claude Code session, so the agent is now Claude Code \
                         ({command}). Connect an assistant… switches back."
                    )));
                    self.acp_command = command.clone();
                    self.switched_command = Some(command);
                }
                self.acp_resume = Some(id.clone());
                let whose = match from {
                    ResumeFrom::ClaudeCode => "Claude Code".to_owned(),
                    // Not known yet when the chat is reopened at start-up.
                    ResumeFrom::Agent if self.agent_sessions_from.0.is_empty() => {
                        "the agent's".to_owned()
                    }
                    ResumeFrom::Agent => self.agent_sessions_from.0.clone(),
                };
                self.entries.push(Entry::Info(format!(
                    "Resuming {whose} session {}…",
                    short_id(&id)
                )));
                // Start the agent now, with no prompt; the replay fills the
                // transcript and the user carries on from there.
                self.ensure_acp_started(agent);
            }
            Backend::Api => {
                let Some(root) = agent.workspace_root.as_deref() else {
                    return;
                };
                match crate::claude_sessions::transcript(root, &id, 300) {
                    Ok(items) => {
                        for item in items {
                            self.entries.push(match item {
                                crate::claude_sessions::Item::User(t) => Entry::User(t),
                                crate::claude_sessions::Item::Assistant { text, thinking } => {
                                    // A Claude Code session: Claude wrote it.
                                    Entry::Assistant {
                                        text,
                                        thinking,
                                        speaker: "Claude".into(),
                                    }
                                }
                                crate::claude_sessions::Item::Tool { name, summary } => {
                                    Entry::Tool {
                                        name,
                                        summary,
                                        result: Some((String::new(), false)),
                                        image: None,
                                        elapsed_ms: None,
                                    }
                                }
                            });
                        }
                        self.pending_note =
                            Some(self.recap("This conversation continues a Claude Code session"));
                        self.entries.push(Entry::Info(
                            "Claude Code session shown. The API backend cannot resume the \
                             agent itself; your next message carries a recap. Switch to the \
                             ACP backend to continue it with full context."
                                .into(),
                        ));
                    }
                    Err(e) => self
                        .entries
                        .push(Entry::Error(format!("Could not read session: {e}"))),
                }
            }
        }
        self.focus_input = true;
    }

    /// Spawn the ACP agent if it is not running. Returns false when it could
    /// not be started (the error is already in the transcript).
    fn ensure_acp_started(&mut self, agent: &AgentContext) -> bool {
        if self.acp.is_some() {
            return true;
        }
        if self.acp_command.trim().is_empty() {
            self.entries
                .push(Entry::Error("No ACP agent command set (Settings).".into()));
            return false;
        }
        let command = match acp::resolve_command(&self.acp_command) {
            Ok(c) => c,
            Err(e) => {
                self.entries.push(Entry::Error(e));
                return false;
            }
        };
        let cwd = agent
            .workspace_root
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let (tx, rx) = mpsc::unbounded_channel();
        // Pass the agent's events on through a small thread that wakes the
        // window for each one. During a turn the chat redraws often anyway,
        // but a message typed on the user's phone arrives while Kognit is
        // idle, and egui only redraws on input or when asked to.
        let rx = match self.wake.clone() {
            Some(wake) => {
                let (to_chat, from_thread) = mpsc::unbounded_channel();
                let mut from_agent = rx;
                std::thread::spawn(move || {
                    // Ends when the agent's side closes or the chat drops
                    // its receiver (the agent was stopped).
                    while let Some(ev) = from_agent.blocking_recv() {
                        if to_chat.send(ev).is_err() {
                            break;
                        }
                        wake.request_repaint();
                    }
                });
                from_thread
            }
            None => rx,
        };
        // Started before the guide is written, so it can say whether
        // Kognit's tools are offered to the agent.
        self.ensure_mcp_started();
        let resume = self.acp_resume.take();
        // A Claude Code session Kognit started has the guide in its system
        // prompt for good; any other is sent it again as it loads.
        let guide_in_session = resume.as_deref().is_some_and(|id| {
            acp::is_claude_code(&self.acp_command)
                && crate::claude_sessions::guide_in_system_prompt(&cwd, id)
        });
        let setup = acp::Setup {
            resume,
            tools: self.mcp.as_ref().map(|m| m.endpoint().clone()),
            remote_control: self.remote_control.clone(),
            guide: Some(acp_preamble(agent, self.mcp.is_some())),
            guide_in_session,
            options: self.saved_options.clone(),
        };
        self.acp = Some(acp::start(&command, cwd, tx, setup));
        self.acp_rx = Some(rx);
        self.acp_ready = false;
        let (itx, irx) = interact::channel();
        self.acp_interact_tx = Some(itx);
        self.interact_rx = Some(irx);
        self.entries
            .push(Entry::Info(format!("Starting agent: {command}")));
        true
    }

    fn submit_acp(
        &mut self,
        ctx: &egui::Context,
        agent: &AgentContext,
        prompt: String,
        shown: String,
    ) {
        self.show_thinking = agent.show_thinking;
        // Anything still in the streaming buffer came before this message.
        self.flush_streaming();
        self.acp_last_shown = shown.trim().to_owned();
        self.entries.push(Entry::User(shown));
        // This turn is Kognit's; the app notes the workspace as it starts.
        self.phone_baseline = None;
        // Kognit's guide reached the agent as it started (`ensure_acp_started`
        // and `acp::Setup::guide`), so the prompt is the user's words alone.
        let prompt = acp::Prompt {
            text: prompt,
            images: self.take_shots(),
        };
        if !self.ensure_acp_started(agent) {
            return;
        }
        self.set_tool_context(ctx, agent);
        self.busy = true;
        self.acp_turn_started = true;
        if self.acp_ready {
            if let Some(h) = &self.acp {
                if !h.prompt(prompt) {
                    self.stop_acp("Agent is not running.");
                }
            }
        } else {
            self.acp_queued_prompt = Some(prompt);
        }
    }

    /// Close the card if nobody waits for its answer any more: the agent
    /// withdrew the question, most often because the user answered it on
    /// their phone (Remote Control shows Claude Code's prompts there too).
    fn close_withdrawn_card(&mut self) {
        if self
            .pending_request
            .as_ref()
            .is_some_and(UserRequest::is_withdrawn)
        {
            if let Some(req) = self.pending_request.take() {
                self.flush_streaming();
                self.entries.push(Entry::Info(withdrawn_note(&req.prompt)));
            }
        }
    }

    /// Start Kognit's MCP server (`mcp.rs`) if it is not running, so the
    /// next agent can be offered Kognit's tools. A failure is noted in the
    /// transcript and tried again with the next agent.
    fn ensure_mcp_started(&mut self) {
        if self.mcp.is_some() {
            return;
        }
        match crate::mcp::Server::start(self.mcp_activity.clone()) {
            Ok(server) => self.mcp = Some(server),
            Err(e) => self.entries.push(Entry::Info(format!(
                "Kognit's own tools could not be offered to the agent: {e}"
            ))),
        }
    }

    /// The MCP server's record, for the MCP pane.
    pub fn mcp_activity(&self) -> crate::mcp::Activity {
        self.mcp_activity.clone()
    }

    /// Hand the MCP tools this turn's state: the workspace, the editor's
    /// caret, and the channels to the approval cards, terminal, Tasks pane
    /// and Problems tab.
    pub fn set_tool_context(&self, ctx: &egui::Context, agent: &AgentContext) {
        let (Some(server), Some(interact)) = (&self.mcp, &self.acp_interact_tx) else {
            return;
        };
        server.set_context(crate::mcp::ToolContext {
            root: agent.workspace_root.clone(),
            doc_path: agent.doc_path.clone(),
            doc_text: agent.doc_text.clone(),
            caret: agent.caret.clone(),
            interact: interact.clone(),
            output_log: agent.output_log.clone(),
            tasks: agent.tasks.clone(),
            problems: agent.problems.clone(),
            egui: ctx.clone(),
            open_buffers: agent.open_buffers.clone(),
            edits: agent.agent_edits.clone(),
        });
    }

    /// Ask the ACP agent to stop its current turn.
    pub fn cancel_acp(&self) {
        if let Some(h) = &self.acp {
            h.cancel();
        }
    }

    /// Pull the next tool question off the channel, auto-answering approvals
    /// the user has already said "always" to.
    fn poll_requests(&mut self) {
        self.close_withdrawn_card();
        if self.pending_request.is_some() {
            return;
        }
        let Some(rx) = &mut self.interact_rx else {
            return;
        };
        while let Ok(req) = rx.try_recv() {
            if req.is_withdrawn() {
                continue;
            }
            if let UserPrompt::Approve {
                remember_key,
                detail,
                ..
            } = &req.prompt
            {
                if self.always_allow.contains(remember_key) {
                    req.reply(UserReply::Approved(true));
                    continue;
                }
                if self.auto_approve {
                    // The user opted in via Settings. Still leave a trace.
                    // One line of it: the body may be a whole script.
                    self.entries.push(Entry::Info(format!(
                        "auto-approved {}",
                        pretty_tool_name(&card_note(detail, 1))
                    )));
                    req.reply(UserReply::Approved(true));
                    continue;
                }
            }
            self.remember_choice = false;
            self.answer_draft.clear();
            self.pending_request = Some(req);
            break;
        }
    }

    /// The card shown above the input box while a tool waits on the user.
    /// Its body is at most `CARD_BODY_HEIGHT` tall and scrolls past that.
    fn request_card(&mut self, ui: &mut egui::Ui) {
        let Some(req) = &self.pending_request else {
            return;
        };
        let mut reply: Option<UserReply> = None;
        let mut remember: Option<String> = None;

        egui::Frame::group(ui.style())
            .fill(ui.visuals().faint_bg_color)
            .stroke(egui::Stroke::new(1.5, ui.visuals().warn_fg_color))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                match &req.prompt {
                    UserPrompt::Approve {
                        action,
                        detail,
                        remember_key,
                    } => {
                        // `action` names the actor: "Run command" (Claude via
                        // the API) or "Agent: Edit notes.md" (an ACP agent).
                        ui.strong(format!("Approval needed: {action}"));
                        // The body can be a whole script. Left to its own
                        // height, a long one pushes the buttons below it
                        // and the input box out of the panel; so it gets
                        // a limit and scrolls past that.
                        egui::ScrollArea::vertical()
                            .id_salt("approval card body")
                            .max_height(CARD_BODY_HEIGHT)
                            // Shrink to a short body's height, but keep
                            // the card's full width for the text.
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(detail).monospace())
                                        .wrap(),
                                );
                            });
                        ui.checkbox(
                            &mut self.remember_choice,
                            "Always allow this exact command this session",
                        );
                        ui.horizontal(|ui| {
                            if ui.button("Allow").clicked() {
                                reply = Some(UserReply::Approved(true));
                                if self.remember_choice {
                                    remember = Some(remember_key.clone());
                                }
                            }
                            if ui.button("Deny").clicked() {
                                reply = Some(UserReply::Approved(false));
                            }
                        });
                    }
                    UserPrompt::Ask { question, options } => {
                        ui.strong("Claude asks:");
                        ui.label(question);
                        ui.horizontal_wrapped(|ui| {
                            for opt in options {
                                if ui.button(opt).clicked() {
                                    reply = Some(UserReply::Answer(opt.clone()));
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            let r = ui.add(
                                egui::TextEdit::singleline(&mut self.answer_draft)
                                    .hint_text("or type an answer")
                                    .desired_width(ui.available_width() - 80.0),
                            );
                            let enter =
                                r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if (ui.button("Answer").clicked() || enter)
                                && !self.answer_draft.trim().is_empty()
                            {
                                reply =
                                    Some(UserReply::Answer(self.answer_draft.trim().to_owned()));
                            }
                        });
                    }
                }
            });

        if let Some(reply) = reply {
            if let Some(key) = remember {
                self.always_allow.insert(key);
            }
            let note = match (&req.prompt, &reply) {
                (UserPrompt::Approve { detail, .. }, UserReply::Approved(true)) => {
                    format!("Allowed: {}", card_note(detail, NOTE_LINES))
                }
                (UserPrompt::Approve { detail, .. }, _) => {
                    format!("Denied: {}", card_note(detail, NOTE_LINES))
                }
                (UserPrompt::Ask { .. }, UserReply::Answer(a)) => format!("You answered: {a}"),
                _ => String::new(),
            };
            if let Some(req) = self.pending_request.take() {
                req.reply(reply);
            }
            self.entries.push(Entry::Info(note));
        }
    }

    /// Add a grey informational line to the transcript.
    pub fn info(&mut self, text: impl Into<String>) {
        self.entries.push(Entry::Info(text.into()));
    }

    /// Tell the model, on its next turn, how its changes to one file were
    /// received. Its tool results said "applied", so without this it would
    /// believe reverted edits are in the file. `rejected` names each change
    /// the user turned down (`Hunk::summary`), so the agent need not run a
    /// diff to learn which. Nothing is said when all were kept.
    pub fn note_review_outcome(&mut self, file: &str, accepted: usize, rejected: &[String]) {
        if rejected.is_empty() {
            return;
        }
        let note = review_note(file, accepted, rejected, self.backend);
        // A review of several files ends once per file, and a recap may be
        // waiting too: add to the note rather than replace it.
        match &mut self.pending_note {
            Some(earlier) => {
                earlier.push_str("\n\n");
                earlier.push_str(&note);
            }
            None => self.pending_note = Some(note),
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// Whether an approval card or a question is waiting for an answer.
    pub fn has_card(&self) -> bool {
        self.pending_request.is_some()
    }

    pub fn last_usage(&self) -> Option<(u64, u64)> {
        self.last_usage
    }

    /// New chat (the button, the palette). With Remote Control on, the new
    /// session's agent starts at once rather than with the first message,
    /// so the phone can reach the chat before anything is typed here. The
    /// app starts it (`take_agent_request`), since that needs its context.
    pub fn new_chat(&mut self) {
        self.clear();
        self.agent_wanted = self.backend == Backend::Acp && self.remote_control.is_some();
    }

    /// `/exit` (or `/quit`) typed in the chat, as terminal users do: save
    /// the chat, stop its agent and leave the panel empty. Unlike New
    /// chat, no new agent is started, even with Remote Control on: the
    /// user asked to stop. The folder and its tabs stay as they are; the
    /// chat is in History.
    fn exit_chat(&mut self) {
        // Whether anything was said: `clear` saves a chat only then.
        let saved = self.entries.iter().any(|e| matches!(e, Entry::User(_)));
        self.clear();
        self.entries.push(Entry::Info(if saved {
            "Chat closed and its agent stopped. It is saved: History brings it back. \
             Type a message to start a new one."
                .into()
        } else {
            "Chat closed and its agent stopped. Type a message to start a new one.".into()
        }));
    }

    /// The app, each frame: whether New chat asked for the agent to start.
    /// Reading it clears it (`mem::take` leaves `false` behind).
    pub fn take_agent_request(&mut self) -> bool {
        std::mem::take(&mut self.agent_wanted)
    }

    pub fn clear(&mut self) {
        self.visible = 300;
        self.linkified.clear();
        self.md_cache.link_hooks_clear();
        self.autosave();
        self.chat_id = None;
        self.chat_created = None;
        self.chat_acp_session = None;
        self.acp_usage = None;
        self.remote_control_link = None;
        if self.acp.is_some() {
            // A new chat means a fresh agent session too.
            self.acp = None;
            self.acp_rx = None;
            self.held_event = None; // from the agent that is gone
            self.acp_ready = false;
            self.acp_session_id = None;
            self.acp_modes.clear();
            self.acp_configs.clear();
            self.acp_mode = None;
            self.acp_agent_name = None;
            self.acp_queued_prompt = None;
            self.acp_tools.clear();
            self.acp_interact_tx = None;
            self.interact_rx = None;
            self.pending_request = None;
            self.busy = false;
        }
        self.entries.clear();
        self.history.clear();
        self.streaming_text.clear();
        self.streaming_thinking.clear();
        self.pending_note = None;
        self.pending_shots.clear();
    }

    /// Camera button and the palette command: photograph the window on the
    /// next frame and attach the picture to the next message.
    pub fn request_screenshot(&mut self, ctx: &egui::Context) {
        if self.shot_rx.is_none() {
            self.shot_rx = Some(crate::screenshot::capture(ctx));
        }
    }

    /// Collect a screenshot once eframe has delivered it. Called each frame.
    fn poll_screenshot(&mut self, ctx: &egui::Context) {
        let Some(rx) = &mut self.shot_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(image) => {
                self.shot_rx = None;
                let dir = crate::screenshot::dir_for(self.workspace.as_deref());
                let saved = crate::screenshot::encode_png(&image, crate::screenshot::MAX_EDGE)
                    .and_then(|(png, _)| crate::screenshot::save(&dir, &png));
                match saved {
                    Ok(path) => self.pending_shots.push(path),
                    Err(e) => self.entries.push(Entry::Error(format!("screenshot: {e}"))),
                }
                // The input panel keeps last frame's height; one more frame
                // lets it grow around the new thumbnail row.
                ctx.request_repaint();
            }
            // Not yet: make sure another frame comes so we can check again.
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => ctx.request_repaint(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                self.shot_rx = None;
                self.entries
                    .push(Entry::Error("screenshot: the window drew no frame.".into()));
            }
        }
    }

    /// Save an imported picture next to the screenshots and queue it for
    /// the next message. `what` names the source for error messages.
    fn attach_png(
        &mut self,
        ctx: &egui::Context,
        what: &str,
        result: Result<(Vec<u8>, (u32, u32)), String>,
    ) {
        let dir = crate::screenshot::dir_for(self.workspace.as_deref());
        match result.and_then(|(png, _)| crate::screenshot::save(&dir, &png)) {
            Ok(path) => self.pending_shots.push(path),
            Err(e) => self.entries.push(Entry::Error(format!("{what}: {e}"))),
        }
        ctx.request_repaint();
    }

    /// Attach an image file (a Spectacle shot, a photo, a mock-up).
    pub fn attach_image_file(&mut self, ctx: &egui::Context, path: &Path) {
        let result = std::fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                crate::screenshot::import_file_bytes(&bytes, crate::screenshot::MAX_EDGE)
            });
        self.attach_png(ctx, &path.display().to_string(), result);
    }

    /// The paperclip button and the palette command: pick an image file.
    pub fn pick_image_file(&mut self, ctx: &egui::Context) {
        let picked = rfd::FileDialog::new()
            .add_filter("Images", &["png", "jpg", "jpeg", "gif", "webp", "bmp"])
            .pick_file();
        if let Some(path) = picked {
            self.attach_image_file(ctx, &path);
        }
    }

    /// Ctrl+V with a picture on the clipboard (Spectacle's default is to
    /// copy there). Returns whether there was one.
    fn attach_clipboard_image(&mut self, ctx: &egui::Context) -> bool {
        let image = arboard::Clipboard::new().and_then(|mut c| c.get_image());
        let Ok(image) = image else {
            return false; // no image on the clipboard (text pastes as usual)
        };
        let result = crate::screenshot::import_rgba(
            image.width as u32,
            image.height as u32,
            image.bytes.into_owned(),
            crate::screenshot::MAX_EDGE,
        );
        self.attach_png(ctx, "clipboard image", result);
        true
    }

    /// Files dragged from a file manager onto the window: images attach.
    fn poll_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            let path = file.path().to_path_buf();
            if crate::screenshot::is_image_file(&path) {
                self.attach_image_file(ctx, &path);
            }
        }
    }

    /// Take the attached screenshots out of the panel, noting each in the
    /// transcript, and return them as `(path, PNG bytes)`.
    fn take_shots(&mut self) -> Vec<(PathBuf, Vec<u8>)> {
        let shots = std::mem::take(&mut self.pending_shots);
        let mut out = Vec::new();
        for path in shots {
            match std::fs::read(&path) {
                Ok(bytes) => {
                    self.entries.push(Entry::Screenshot(path.clone()));
                    out.push((path, bytes));
                }
                Err(e) => self
                    .entries
                    .push(Entry::Error(format!("screenshot {}: {e}", path.display()))),
            }
        }
        out
    }

    /// Make sure the Markdown cache carries the current palette's code
    /// theme. Called before anything is rendered each frame.
    fn refresh_code_theme(&mut self) {
        let mode = crate::theme::code_colors();
        crate::code_theme::ensure_markdown_theme(
            &mut self.md_cache,
            &mut self.md_theme_key,
            crate::code_theme::theme_key(mode),
            mode,
        );
    }

    /// Tell the panel where to save chats (the workspace's `.kognit/chats`).
    pub fn set_store_dir(&mut self, dir: Option<PathBuf>) {
        if dir != self.store_dir {
            self.store_dir = dir;
            self.saved_chats.clear();
        }
    }

    pub fn set_workspace(&mut self, root: Option<PathBuf>) {
        if root != self.workspace {
            self.workspace = root;
            self.cc_sessions.clear();
            self.agent_sessions.clear();
        }
    }

    /// Write the conversation on screen to disk, if there is anything in it.
    /// Called after every completed turn, on New chat, and on exit, so the
    /// file on disk is never more than one turn behind.
    fn autosave(&mut self) {
        let Some(dir) = self.store_dir.clone() else {
            return;
        };
        let Some(first) = self.entries.iter().find_map(|e| match e {
            Entry::User(t) => Some(t.as_str()),
            _ => None,
        }) else {
            return; // nothing said yet; nothing worth a file
        };
        let now = crate::workspace::now_utc();
        let id = self.chat_id.get_or_insert_with(chats::new_id).clone();
        let created = self.chat_created.get_or_insert_with(|| now.clone()).clone();
        // The title is the last thing the user typed (History lists chats by
        // where they left off), skipping replayed turns they did not type
        // (a compaction summary).
        let title = self
            .entries
            .iter()
            .rev()
            .find_map(|e| match e {
                Entry::User(t) => crate::claude_sessions::typed_text(t),
                _ => None,
            })
            .unwrap_or_else(|| first.to_owned());
        let chat = SavedChat {
            id,
            title: chats::title_from(&title),
            created,
            updated: now,
            backend: match self.backend {
                Backend::Api => "api".to_owned(),
                Backend::Acp => "acp".to_owned(),
            },
            model: self.model_label.clone(),
            entries: self.entries.clone(),
            history: self.history.clone(),
            acp_session: self.chat_acp_session.clone(),
        };
        if let Err(e) = chats::save(&dir, &chat) {
            tracing::warn!("could not save chat: {e}");
        }
        self.saved_chats.clear(); // the listing is stale now
    }

    /// Let the agent go on the way out (the app's exit hook, after
    /// `save_now`), waiting a few seconds for it to turn Remote Control
    /// off: dropping the handle alone would not do, because the process
    /// ends straight after and the agent with it.
    pub fn close_agent(&mut self) {
        if let Some(handle) = self.acp.take() {
            handle.close(std::time::Duration::from_secs(6));
        }
    }

    /// Save on the way out (called from the app's exit hook).
    pub fn save_now(&mut self) {
        self.autosave();
    }

    /// Replace the conversation on screen with a saved one. The API backend
    /// gets its full message history back; an ACP agent cannot be resumed,
    /// so the next prompt carries a recap of the transcript instead.
    fn load_saved(&mut self, id: &str) {
        if self.busy {
            return;
        }
        let Some(dir) = self.store_dir.clone() else {
            return;
        };
        let saved = match chats::load(&dir, id) {
            Ok(s) => s,
            Err(e) => {
                self.entries
                    .push(Entry::Error(format!("Could not load chat: {e}")));
                return;
            }
        };
        self.clear(); // saves the current chat and stops any ACP agent
        self.chat_id = Some(saved.id);
        self.chat_created = Some(saved.created);
        self.chat_acp_session = saved.acp_session;
        self.entries = saved.entries;
        self.history = saved.history;
        // A chat whose API history is missing (it was an ACP chat), or any
        // chat resumed under ACP, has to be re-told to the model.
        let needs_recap = self.backend == Backend::Acp || self.history.is_empty();
        if needs_recap {
            self.pending_note =
                Some(self.recap("This conversation was resumed from a saved transcript"));
            self.history.clear();
            self.entries.push(Entry::Info(
                "Resumed. The agent starts fresh, so your next message carries a recap \
                 of this chat. A long chat's recap is your latest requests and how it \
                 ended, with the whole transcript saved for the agent to search."
                    .into(),
            ));
        } else {
            self.entries.push(Entry::Info(
                "Resumed with the full conversation history.".into(),
            ));
        }
        self.focus_input = true;
    }

    /// The note that goes with the next message when a conversation is
    /// picked up by an agent that does not remember it. `opening` says
    /// where the conversation came from.
    ///
    /// Everything in the note is sent again with every later message, so a
    /// long conversation is not sent whole: the agent gets the user's last
    /// few requests (what they were after), the end of the conversation
    /// (where it stands), and a plain-text copy of the rest to search when
    /// it needs something older. That costs a few thousand tokens however
    /// long the chat was. Full memory is the other choice: the Claude Code
    /// row in History loads the agent's own session, which re-sends all of
    /// it but leaves nothing out.
    fn recap(&mut self, opening: &str) -> String {
        let transcript = self.transcript_text();
        if transcript.chars().count() <= RECAP_CHARS {
            return format!(
                "{opening}; you do not have its earlier turns in memory. Here they are \
                 (most recent at the end):\n-----\n{transcript}\n-----\nContinue from here."
            );
        }
        let mut out = format!("{opening}; you do not have its earlier turns in memory.\n\n");

        // The user's last few requests, newest found first, then put back
        // in order. `split_whitespace` + `join` folds each onto one line.
        let mut requests: Vec<String> = self
            .entries
            .iter()
            .rev()
            .filter_map(|e| match e {
                Entry::User(t) => crate::claude_sessions::typed_text(t),
                _ => None,
            })
            .take(RECAP_REQUESTS)
            .map(|t| {
                let flat = t.split_whitespace().collect::<Vec<_>>().join(" ");
                truncate(&flat, RECAP_REQUEST_CHARS)
            })
            .collect();
        requests.reverse();
        if !requests.is_empty() {
            out.push_str("The user's latest requests, oldest first:\n");
            for r in &requests {
                out.push_str(&format!("- {r}\n"));
            }
            out.push('\n');
        }

        out.push_str(&format!(
            "How the conversation ended (most recent at the end):\n-----\n{}\n-----\n",
            tail_chars(&transcript, RECAP_TAIL_CHARS)
        ));

        // The whole thing as a file. A chat resumed from Claude Code has no
        // id yet; giving it one now means the chat is saved under it too.
        let saved = match self.store_dir.clone() {
            Some(dir) => {
                let id = self.chat_id.get_or_insert_with(chats::new_id).clone();
                chats::save_transcript(&dir, &id, &transcript)
                    .map_err(|e| tracing::warn!("could not save the transcript: {e}"))
                    .ok()
            }
            None => None,
        };
        if let Some(path) = saved {
            let lines = transcript.lines().count();
            out.push_str(&format!(
                "The whole conversation is saved as plain text in `{path}` ({lines} lines). \
                 If you need something from earlier that is not above, search that file \
                 for it first, then read only the lines around what you find; do not \
                 read it whole.\n"
            ));
        }
        out.push_str("Continue from here.");
        out
    }

    /// The History menu: what this folder can go back to, most recently used
    /// first. Bookmarked rows come first, under "★ Bookmarked"; then the
    /// running agent's own sessions (when it is not Claude Code), Claude
    /// Code's sessions from `~/.claude`, and Kognit's saved chats. Every row
    /// shows a local time and enough detail (short id, who it was with, the
    /// last thing said) to tell look-alikes apart.
    fn history_menu(&mut self, ui: &mut egui::Ui) {
        if !self.history_menu_open {
            // Read the folders when the menu opens, not every frame: fresh
            // each time it opens, free while it stays open.
            if let Some(dir) = &self.store_dir {
                self.saved_chats = chats::list(dir);
                self.bookmarks = bookmarks::path_for(dir)
                    .map(|p| bookmarks::Bookmarks::load(&p))
                    .unwrap_or_default();
            }
            self.cc_sessions = self
                .workspace
                .as_deref()
                .map(crate::claude_sessions::list)
                .unwrap_or_default();
            self.history_menu_open = true;
        }
        ui.set_min_width(460.0);
        // Rows only report what was clicked; it is acted on at the end,
        // once nothing is borrowing the lists any more.
        let mut pick: Option<HistoryPick> = None;

        // Bookmarked rows of both kinds, each tagged with its kind.
        let marked_cc: Vec<&crate::claude_sessions::Session> = self
            .cc_sessions
            .iter()
            .filter(|s| self.bookmarks.contains(BookmarkKind::ClaudeCode, &s.id))
            .collect();
        let marked_chats: Vec<&ChatMeta> = self
            .saved_chats
            .iter()
            .filter(|m| self.bookmarks.contains(BookmarkKind::Kognit, &m.id))
            .collect();
        if !marked_cc.is_empty() || !marked_chats.is_empty() {
            section_title(ui, "★ Bookmarked");
            egui::ScrollArea::vertical()
                .id_salt("bookmarked")
                .max_height(240.0)
                .show(ui, |ui| {
                    for s in &marked_cc {
                        pick = self.cc_row(ui, s, true).or(pick.take());
                    }
                    for m in &marked_chats {
                        pick = self.chat_row(ui, m, true).or(pick.take());
                    }
                });
            ui.separator();
        }

        // The running agent's own sessions. Listed only while the agent
        // that sent them is still the one set, and not for Claude Code,
        // whose sessions the next list shows with more detail.
        let (agent_name, from_command) = &self.agent_sessions_from;
        if self.backend == Backend::Acp
            && !acp::is_claude_code(&self.acp_command)
            && *from_command == self.acp_command
            && !self.agent_sessions.is_empty()
        {
            section_title(ui, &format!("{agent_name} sessions"));
            egui::ScrollArea::vertical()
                .id_salt("agent_sessions")
                .max_height(180.0)
                .show(ui, |ui| {
                    for (id, title, updated) in self.agent_sessions.iter().take(40) {
                        let here = self.acp_session_id.as_deref() == Some(id.as_str());
                        let mut meta = format!(
                            "{} · {}",
                            crate::timefmt::from_utc_text(updated),
                            short_id(id)
                        );
                        if here {
                            meta.push_str(" · open here");
                        }
                        let row = session_row(ui, here, title, &meta)
                            .on_hover_text(format!("Session {id}\nResumes with {agent_name}."));
                        if row.clicked() && !here {
                            pick = Some(HistoryPick::Resume(id.clone(), ResumeFrom::Agent));
                        }
                    }
                });
            ui.separator();
        }

        let rest_cc: Vec<&crate::claude_sessions::Session> = self
            .cc_sessions
            .iter()
            .filter(|s| !self.bookmarks.contains(BookmarkKind::ClaudeCode, &s.id))
            .take(40)
            .collect();
        if !rest_cc.is_empty() {
            section_title(ui, "Claude Code sessions in this folder");
            egui::ScrollArea::vertical()
                .id_salt("cc_sessions")
                .max_height(280.0)
                .show(ui, |ui| {
                    for s in &rest_cc {
                        pick = self.cc_row(ui, s, false).or(pick.take());
                    }
                });
            ui.separator();
        }

        let rest_chats: Vec<&ChatMeta> = self
            .saved_chats
            .iter()
            .filter(|m| !self.bookmarks.contains(BookmarkKind::Kognit, &m.id))
            .collect();
        if self.saved_chats.is_empty() {
            ui.label("No saved Kognit chats for this folder yet.");
            ui.small("Chats are saved after each reply.");
        } else if !rest_chats.is_empty() {
            section_title(ui, "Kognit chats");
            egui::ScrollArea::vertical()
                .id_salt("kognit_chats")
                .max_height(320.0)
                .show(ui, |ui| {
                    for m in &rest_chats {
                        pick = self.chat_row(ui, m, false).or(pick.take());
                    }
                });
        }

        match pick {
            None => {}
            Some(HistoryPick::Resume(id, from)) => {
                ui.close();
                self.pending_resume = Some((id, from));
            }
            Some(HistoryPick::Load(id)) => {
                ui.close();
                self.load_saved(&id);
            }
            Some(HistoryPick::Star(kind, id)) => {
                // The row moves between sections; the menu stays open.
                self.bookmarks.toggle(kind, &id);
                self.save_bookmarks();
            }
            Some(HistoryPick::Delete(id)) => {
                if let Some(dir) = self.store_dir.clone() {
                    if let Err(e) = chats::delete(&dir, &id) {
                        tracing::warn!("could not delete chat: {e}");
                    }
                    if self.chat_id.as_deref() == Some(id.as_str()) {
                        // Deleted the chat on screen: keep showing it, but
                        // as a new, unsaved one.
                        self.chat_id = None;
                        self.chat_created = None;
                    }
                    self.saved_chats.retain(|m| m.id != id);
                    if self.bookmarks.contains(BookmarkKind::Kognit, &id) {
                        self.bookmarks.remove(BookmarkKind::Kognit, &id);
                        self.save_bookmarks();
                    }
                }
            }
        }
    }

    /// One Claude Code session in History: a bookmark star, then the row.
    /// `tagged` adds "Claude Code" to the details, for the mixed
    /// Bookmarked section.
    fn cc_row(
        &self,
        ui: &mut egui::Ui,
        s: &crate::claude_sessions::Session,
        tagged: bool,
    ) -> Option<HistoryPick> {
        let mut pick = None;
        let hint = match self.backend {
            Backend::Api => "Shows the transcript; switch to the ACP backend to resume it.",
            Backend::Acp if acp::is_claude_code(&self.acp_command) => "Resumes with full context.",
            Backend::Acp => {
                "Resumes with full context. Your agent is not Claude Code, so Kognit \
                 switches to Claude Code first."
            }
        };
        ui.horizontal(|ui| {
            let starred = self.bookmarks.contains(BookmarkKind::ClaudeCode, &s.id);
            if star_button(ui, starred).clicked() {
                pick = Some(HistoryPick::Star(BookmarkKind::ClaudeCode, s.id.clone()));
            }
            let here = self.acp_session_id.as_deref() == Some(s.id.as_str());
            // Written to in the last two minutes, and not by Kognit: most
            // likely open in a terminal or another window right now.
            let elsewhere = !here
                && !self.own_sessions.contains(&s.id)
                && crate::timefmt::unix_now().saturating_sub(s.modified) < 120;
            let mut meta = String::new();
            if tagged {
                meta.push_str("Claude Code · ");
            }
            meta.push_str(&format!(
                "{} · {}",
                crate::timefmt::from_unix(s.modified),
                short_id(&s.id)
            ));
            if here {
                meta.push_str(" · open here");
            } else if elsewhere {
                meta.push_str(" · ⚠ open elsewhere?");
            }
            if !s.last_prompt.is_empty() && s.last_prompt != s.title {
                meta.push_str(&format!("\nLast: {}", s.last_prompt));
            }
            let mut tip = format!("Claude Code session {}\n{hint}", s.id);
            if elsewhere {
                tip.push_str(
                    "\n\nThis session was written to in the last two minutes, so it may \
                     be open in a terminal or another window. Resuming it here starts a \
                     second copy, and the two will not see each other's messages. Close \
                     the other one first.",
                );
            }
            let row = session_row(ui, here, &s.title, &meta).on_hover_text(tip);
            if row.clicked() && !here {
                pick = Some(HistoryPick::Resume(s.id.clone(), ResumeFrom::ClaudeCode));
            }
        });
        pick
    }

    /// One saved Kognit chat in History: a bookmark star, a delete button,
    /// then the row. `tagged` adds "Kognit chat" to the details.
    fn chat_row(&self, ui: &mut egui::Ui, m: &ChatMeta, tagged: bool) -> Option<HistoryPick> {
        let mut pick = None;
        ui.horizontal(|ui| {
            let starred = self.bookmarks.contains(BookmarkKind::Kognit, &m.id);
            if star_button(ui, starred).clicked() {
                pick = Some(HistoryPick::Star(BookmarkKind::Kognit, m.id.clone()));
            }
            if ui
                .small_button("✕")
                .on_hover_text("Delete this saved chat")
                .clicked()
            {
                pick = Some(HistoryPick::Delete(m.id.clone()));
            }
            let current = self.chat_id.as_deref() == Some(m.id.as_str());
            let mut meta = String::new();
            if tagged {
                meta.push_str("Kognit chat · ");
            }
            let plural = if m.messages == 1 { "" } else { "s" };
            meta.push_str(&format!(
                "{} · {} · {} message{plural}",
                crate::timefmt::from_utc_text(&m.updated),
                m.via,
                m.messages
            ));
            if let Some(sid) = &m.acp_session {
                meta.push_str(&format!(" · session {}", short_id(sid)));
            }
            if current {
                meta.push_str(" · open here");
            }
            if !m.began.is_empty() && m.began != m.title {
                meta.push_str(&format!("\nBegan: {}", m.began));
            }
            // What clicking does, which depends on the chat and the backend.
            let full = self.backend == Backend::Api && m.via == "Claude API";
            let mut tip = format!(
                "Kognit chat {}\n{}",
                m.id,
                if full {
                    "Reloads the conversation with its full history."
                } else {
                    "Reloads the transcript. The agent starts fresh, and your next \
                     message carries a recap: the whole chat if it is short, else your \
                     latest requests and how it ended, with the rest saved for the \
                     agent to search. Quick and cheap, however long the chat was."
                }
            );
            // The same conversation is also a Claude Code session: say which
            // row resumes it with the agent's own memory.
            let sid = m.acp_session.as_deref();
            if let Some(sid) = sid.filter(|sid| self.cc_sessions.iter().any(|s| s.id == *sid)) {
                tip.push_str(&format!(
                    "\n\nThis chat ran in Claude Code session {}. The Claude Code row \
                     with that id resumes it with the agent's full memory, which sends \
                     the whole conversation again: slower, and more tokens, when it \
                     is long.",
                    short_id(sid)
                ));
            }
            let row = session_row(ui, current, &m.title, &meta).on_hover_text(tip);
            if row.clicked() && !current {
                pick = Some(HistoryPick::Load(m.id.clone()));
            }
        });
        pick
    }

    /// Write the bookmarks beside the saved chats.
    fn save_bookmarks(&self) {
        let Some(path) = self.store_dir.as_deref().and_then(bookmarks::path_for) else {
            return;
        };
        if let Err(e) = self.bookmarks.save(&path) {
            tracing::warn!("could not save bookmarks: {e}");
        }
    }

    /// Drain events from the background task. Call once per frame.
    pub fn poll_events(&mut self) -> ChatActions {
        let mut actions = ChatActions {
            acp_turn_started: std::mem::take(&mut self.acp_turn_started),
            acp_option_picked: self.option_picked.take(),
            open_at: self.pending_open.take(),
            ..Default::default()
        };
        // Before the agent's news, so the note about a card answered on the
        // phone lands where it happened, ahead of what the agent did next.
        self.close_withdrawn_card();
        // Temporarily take the receiver out of `self` so we can call other
        // `&mut self` methods inside the loop without a double borrow.
        self.poll_acp(&mut actions);
        self.poll_requests();
        let Some(mut rx) = self.rx.take() else {
            return actions;
        };
        let mut finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                UiEvent::Agent(ev) => self.handle_agent_event(ev),
                UiEvent::Finished {
                    changes,
                    active,
                    fs_events,
                } => {
                    actions.changes = changes;
                    actions.active = Some(active);
                    actions.fs_events = fs_events;
                    self.busy = false;
                    self.interact_rx = None;
                    self.pending_request = None;
                    finished = true;
                    break;
                }
            }
        }
        if !finished {
            self.rx = Some(rx);
        }
        actions
    }

    fn handle_agent_event(&mut self, ev: AgentEvent) {
        match ev {
            AgentEvent::Stream(StreamEvent::TextDelta(t)) => self.streaming_text.push_str(&t),
            AgentEvent::Stream(StreamEvent::ThinkingDelta(t)) => {
                self.streaming_thinking.push_str(&t)
            }
            AgentEvent::Stream(StreamEvent::Usage {
                input_tokens,
                output_tokens,
            }) => {
                self.last_usage = Some((input_tokens, output_tokens));
            }
            AgentEvent::Stream(_) => {}
            AgentEvent::AssistantMessage(msg) => {
                let text = msg.text();
                if !text.trim().is_empty() || !self.streaming_thinking.is_empty() {
                    self.entries.push(Entry::Assistant {
                        text,
                        thinking: std::mem::take(&mut self.streaming_thinking),
                        speaker: "Claude".into(),
                    });
                }
                self.streaming_text.clear();
            }
            AgentEvent::ToolCall { name, input, .. } => {
                self.entries.push(Entry::Tool {
                    summary: summarize_tool_input(&name, &input),
                    name,
                    result: None,
                    image: None,
                    elapsed_ms: None,
                });
                self.tool_started
                    .insert(self.entries.len() - 1, Instant::now());
            }
            AgentEvent::ToolResult {
                output,
                is_error,
                image: picture,
                ..
            } => {
                // Attach to the most recent tool entry still waiting for a result.
                if let Some(idx) = self
                    .entries
                    .iter()
                    .rposition(|e| matches!(e, Entry::Tool { result: None, .. }))
                {
                    let elapsed = self.tool_started.remove(&idx).map(|t| t.elapsed());
                    if let Some(Entry::Tool {
                        result,
                        image,
                        elapsed_ms,
                        ..
                    }) = self.entries.get_mut(idx)
                    {
                        *result = Some((output, is_error));
                        *image = picture;
                        *elapsed_ms = elapsed.map(|d| d.as_millis() as u64);
                    }
                }
            }
            AgentEvent::Done { history, .. } => {
                self.history = history;
                self.autosave();
            }
            AgentEvent::Failed { error, history } => {
                self.entries.push(Entry::Error(error));
                self.history = history;
                // A conversation that ends with an unanswered tool call is
                // invalid to send again, so roll back to the last thing you typed.
                truncate_to_last_user_text(&mut self.history);
                self.streaming_text.clear();
                self.streaming_thinking.clear();
                self.autosave();
            }
        }
    }

    /// Send whatever is in the input box.
    fn send(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Runtime,
        provider: Option<Arc<dyn Provider>>,
        agent: &AgentContext,
    ) {
        let prompt = std::mem::take(&mut self.input);
        self.submit(ctx, rt, provider, agent, prompt);
    }

    /// Kick off a request for `prompt`. `provider` is `None` when no API key
    /// is configured. Public so the app can submit a prompt programmatically
    /// (see `KOGNIT_DEV_PROMPT` in `app.rs`).
    pub fn submit(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Runtime,
        provider: Option<Arc<dyn Provider>>,
        agent: &AgentContext,
        prompt: String,
    ) {
        let prompt = prompt.trim().to_owned();
        if prompt.is_empty() || self.busy {
            return;
        }
        // `/exit` ends the session in a terminal; here it ends the chat.
        // Kognit answers it itself, whichever assistant is connected.
        if is_exit_command(&prompt) {
            self.exit_chat();
            return;
        }
        if self.backend == Backend::Acp {
            // A slash command (`/remote-control`, `/compact`...) is for the
            // agent itself, which only recognises it when it is the whole
            // message: send it bare, with nothing in front.
            if acp::is_slash_command(&prompt) {
                self.submit_acp(ctx, agent, prompt.clone(), prompt);
                return;
            }
            // Same extras as the API path: review note and selection.
            let mut full = String::new();
            if let Some(note) = self.pending_note.take() {
                full.push_str(&note);
                full.push_str("\n\n");
            }
            if self.attach_selection {
                if let Some(sel) = &agent.caret.selection {
                    full.push_str(&format!(
                        "[Selected text in `{}`, lines {}-{}:]\n```\n{}\n```\n\n",
                        agent.doc_title, sel.start_line, sel.end_line, sel.text
                    ));
                }
            }
            full.push_str(&prompt);
            self.submit_acp(ctx, agent, full, prompt);
            return;
        }
        let Some(provider) = provider else {
            self.entries.push(Entry::Error(
                "No API key. Set ANTHROPIC_API_KEY or add one in Settings.".into(),
            ));
            return;
        };
        self.show_thinking = agent.show_thinking;
        self.entries.push(Entry::User(prompt.clone()));
        // Extra context goes only into the API message, not the transcript:
        // the pending note (if any) and the selection (if attached).
        let mut api_prompt = String::new();
        if let Some(note) = self.pending_note.take() {
            api_prompt.push_str(&note);
            api_prompt.push_str("\n\n");
        }
        if self.attach_selection {
            if let Some(sel) = &agent.caret.selection {
                api_prompt.push_str(&format!(
                    "[Selected text in `{}`, lines {}-{}:]\n```\n{}\n```\n\n",
                    agent.doc_title, sel.start_line, sel.end_line, sel.text
                ));
                self.entries.push(Entry::Info(format!(
                    "Attached selection: {} lines {}-{}.",
                    agent.doc_title, sel.start_line, sel.end_line
                )));
            }
        }
        api_prompt.push_str(&prompt);
        // Older pictures become notes before this turn goes out: the whole
        // history is re-sent every call, and each picture costs ~1,500
        // tokens each time.
        let pruned = prune_old_images(&mut self.history);
        if pruned > 0 {
            self.entries.push(Entry::Info(format!(
                "{pruned} older image(s) no longer sent to the model, to save tokens \
                 (the files stay on disk)."
            )));
        }
        let shots = self.take_shots();
        for (path, _) in &shots {
            // The path outlives the picture in the history (see above), so
            // the model can still ask for the file by name.
            api_prompt.push_str(&format!("\n\n[Attached image: {}]", path.display()));
        }
        let images: Vec<ImageSource> = shots.iter().map(|(_, png)| ImageSource::png(png)).collect();
        self.history.push(if images.is_empty() {
            Message::user_text(api_prompt)
        } else {
            Message::user_with_images(api_prompt, images)
        });
        self.busy = true;

        let (tx, rx) = mpsc::unbounded_channel::<UiEvent>();
        self.rx = Some(rx);
        let (interact_tx, interact_rx) = interact::channel();
        self.interact_rx = Some(interact_rx);

        let config = AgentConfig {
            system: Some(system_prompt(agent)),
            max_turns: self.max_turns,
        };
        let history = self.history.clone();
        let mut executor = WorkspaceTools::new(
            agent.workspace_root.clone(),
            agent.doc_path.clone(),
            &agent.doc_text,
            agent.caret.clone(),
        )
        .with_interact(interact_tx)
        .with_egui(ctx.clone())
        .with_open_buffers(agent.open_buffers.clone());
        if let Some(tx) = &agent.output_log {
            executor = executor.with_output_log(tx.clone());
        }
        if let Some(tasks) = &agent.tasks {
            executor = executor.with_tasks(tasks.clone());
        }
        if let Some(tx) = &agent.problems {
            executor = executor.with_problems(tx.clone());
        }
        let ctx = ctx.clone();

        // The whole agent run happens inside this task. `move` hands ownership
        // of everything it needs to the background thread.
        rt.spawn(async move {
            let result =
                kognit_ai::run_agent(provider, config, history, &mut executor, tx.clone()).await;
            if let Err(e) = &result {
                tracing::warn!("agent run failed: {e}");
            }
            let outcome = executor.into_outcome();
            let _ = tx.send(UiEvent::Finished {
                changes: outcome.changes,
                active: outcome.active,
                fs_events: outcome.fs_events,
            });
            // Wake the UI so it redraws even if the mouse is still.
            ctx.request_repaint();
            // And tell the user, if they are looking elsewhere.
            crate::notify::turn_ended();
        });
    }

    /// History, New chat and Stop. `reversed` for a right-to-left row, so
    /// New chat ends up at the far right either way.
    fn header_buttons(&mut self, ui: &mut egui::Ui, reversed: bool) {
        let new_chat = |ui: &mut egui::Ui, this: &mut Self| {
            if ui
                .add_enabled(!this.busy, egui::Button::new("New chat"))
                .clicked()
            {
                this.new_chat();
            }
        };
        if reversed {
            new_chat(ui, self);
        }
        // A menu normally closes on any click inside it. History stays open
        // for clicks on its stars and delete buttons, and closes itself
        // (`ui.close()`) when a row is opened.
        let config = egui::containers::menu::MenuConfig::new()
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let menu = ui.add_enabled_ui(!self.busy, |ui| {
            egui::containers::menu::MenuButton::new("History")
                .config(config)
                .ui(ui, |ui| self.history_menu(ui))
        });
        // The menu's contents are `None` whenever it is closed; use that to
        // re-read the folder next time it opens.
        if menu.inner.1.is_none() {
            self.history_menu_open = false;
        }
        if self.busy && self.backend == Backend::Acp {
            let stop = ui
                .button("Stop")
                .on_hover_text("Cancel the agent's current turn");
            // Remembered so the header can keep room for it between turns.
            self.stop_button_width = stop.rect.width();
            if stop.clicked() {
                self.cancel_acp();
                if self.phone_turn {
                    self.phone_turn_stopped = true;
                }
            }
        }
        if !reversed {
            new_chat(ui, self);
        }
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Runtime,
        provider: Option<Arc<dyn Provider>>,
        agent: &AgentContext,
        header: HeaderOptions<'_>,
    ) -> HeaderAction {
        let mut action = HeaderAction::default();
        self.model_label = header.current_model.to_owned();
        if let Some((id, from)) = self.pending_resume.take() {
            if !self.busy {
                self.resume_session(id, from, agent);
            }
        }
        action.acp_command = self.switched_command.take();
        // The header: the pickers, then History / New chat / Stop. The row
        // wraps: a dropdown that does not fit goes to the next line, and the
        // buttons sit at the right of the last line when there is room, else
        // on a line of their own. Nothing may poke past the pane's edge,
        // because in egui one over-wide row widens everything under it too
        // (the transcript would then run off the edge as well).
        ui.horizontal_wrapped(|ui| {
            // The model picker takes what room there is, within reason.
            let model_width = (ui.available_width() - 40.0).clamp(120.0, 200.0);
            // The pickers are disabled during a turn (changes go between
            // turns). Each sits in its own enabled/disabled scope, and
            // `wrap_for` moves to a new line first when it would not fit:
            // a scope is a box of its own, so it cannot wrap as a unit.
            let enabled = !self.busy;
            {
                if header.backend == Backend::Api {
                    // Model picker: the live list from the API, or just the
                    // configured model while the list is loading/unavailable.
                    let mut model = header.current_model.to_owned();
                    let label = header
                        .models
                        .iter()
                        .find(|m| m.id == model)
                        .map(display_label)
                        .unwrap_or_else(|| model.clone());
                    wrap_for(ui, model_width);
                    ui.add_enabled_ui(enabled, |ui| {
                        egui::ComboBox::from_id_salt("model_pick")
                            .selected_text(label)
                            .width(model_width)
                            .show_ui(ui, |ui| {
                                if header.models.is_empty() {
                                    let current = model.clone();
                                    ui.selectable_value(&mut model, current.clone(), current);
                                    ui.weak("(model list not loaded)");
                                }
                                for m in header.models {
                                    ui.selectable_value(&mut model, m.id.clone(), display_label(m));
                                }
                            });
                    });
                    if model != header.current_model {
                        action.model = Some(model);
                    }
                    // Effort picker.
                    let mut effort = header.current_effort.to_owned();
                    wrap_for(ui, 70.0);
                    ui.add_enabled_ui(enabled, |ui| {
                        egui::ComboBox::from_id_salt("effort_pick")
                            .selected_text(&effort)
                            .width(70.0)
                            .show_ui(ui, |ui| {
                                for e in EFFORT_LEVELS {
                                    ui.selectable_value(&mut effort, e.to_owned(), e);
                                }
                            });
                    });
                    if effort != header.current_effort {
                        action.effort = Some(effort);
                    }
                } else if !self.acp_modes.is_empty() {
                    // Mode picker: Claude Code offers "ask before edits",
                    // "accept edits", "plan" and so on. Shown once the
                    // agent has told us its modes. The change is sent
                    // between turns, hence the busy guard above. (The
                    // agent's name is in the status bar.)
                    let current = self.acp_mode.clone().unwrap_or_default();
                    let mut picked = current.clone();
                    let label = self
                        .acp_modes
                        .iter()
                        .find(|(id, _, _)| *id == current)
                        .map(|(_, n, _)| n.as_str())
                        .unwrap_or("mode");
                    wrap_for(ui, 120.0);
                    ui.add_enabled_ui(enabled, |ui| {
                        egui::ComboBox::from_id_salt("acp_mode_pick")
                            .selected_text(label)
                            .width(120.0)
                            .show_ui(ui, |ui| {
                                for (id, name, desc) in &self.acp_modes {
                                    let r = ui.selectable_value(&mut picked, id.clone(), name);
                                    if !desc.is_empty() {
                                        r.on_hover_text(desc);
                                    }
                                }
                            })
                            .response
                            .on_hover_text("Mode: how much the agent asks before acting");
                    });
                    if picked != current {
                        if let Some(h) = &self.acp {
                            h.set_mode(picked);
                        }
                    }
                    if self.auto_approve {
                        // The mode decides what the agent asks; Kognit's
                        // auto-approve then answers every question with
                        // yes, so an asking mode is not really asking.
                        ui.label(
                            egui::RichText::new("auto")
                                .small()
                                .color(ui.visuals().warn_fg_color),
                        )
                        .on_hover_text(
                            "Auto-approve is on (Settings): whatever this mode asks, \
                                 Kognit answers Allow. Turn it off for the mode to matter.",
                        );
                    }
                }
                // The agent's own options: model, thinking level, toggles.
                // Each is a dropdown named after the option; a change is
                // sent between turns and the agent confirms the new list.
                let mut change: Option<(String, String, bool)> = None;
                for opt in &self.acp_configs {
                    let value_name = opt
                        .choices
                        .iter()
                        .find(|(v, _, _)| *v == opt.current)
                        .map(|(_, n, _)| n.as_str())
                        .unwrap_or(opt.name.as_str());
                    // "Opus 5.5" says what it is; "Off" does not, so
                    // toggles carry their name.
                    let label = if opt.boolean {
                        format!("{}: {value_name}", opt.name)
                    } else {
                        value_name.to_owned()
                    };
                    let mut picked = opt.current.clone();
                    wrap_for(ui, 130.0);
                    ui.add_enabled_ui(enabled, |ui| {
                        egui::ComboBox::from_id_salt(("acp_cfg", &opt.id))
                            .selected_text(label)
                            .width(130.0)
                            .show_ui(ui, |ui| {
                                ui.label(egui::RichText::new(&opt.name).weak().small());
                                for (value, name, desc) in &opt.choices {
                                    let r = ui.selectable_value(&mut picked, value.clone(), name);
                                    if !desc.is_empty() {
                                        r.on_hover_text(desc);
                                    }
                                }
                            })
                            .response
                            .on_hover_text(&opt.name);
                    });
                    if picked != opt.current {
                        change = Some((opt.id.clone(), picked, opt.boolean));
                    }
                }
                if let (Some((id, value, boolean)), Some(h)) = (change, &self.acp) {
                    // Remembered for the next session too (see `poll_events`).
                    self.option_picked = Some((id.clone(), value.clone()));
                    h.set_config(id, value, boolean);
                }
                // Backend picker.
                let mut backend = header.backend;
                wrap_for(ui, 110.0);
                ui.add_enabled_ui(enabled, |ui| {
                    egui::ComboBox::from_id_salt("backend_pick")
                        .selected_text(backend.label())
                        .width(110.0)
                        .show_ui(ui, |ui| {
                            for b in [Backend::Api, Backend::Acp] {
                                ui.selectable_value(&mut backend, b, b.label());
                            }
                        })
                        .response
                        .on_hover_text("Backend: the Claude API, or an agent over ACP");
                });
                if backend != header.backend {
                    action.backend = Some(backend);
                }
            }
            if provider.is_none()
                && header.backend == Backend::Api
                && ui
                    .add(
                        egui::Label::new(
                            egui::RichText::new("no API key").color(ui.visuals().warn_fg_color),
                        )
                        .sense(egui::Sense::click()),
                    )
                    .on_hover_text("Connect an assistant…")
                    .clicked()
            {
                action.open_connect = true;
            }
            // Room left on this line (`before_wrap`: up to the edge, not
            // counting the lines a wrapping layout could still add), against
            // the buttons' width as last drawn. Stop shows only during an
            // agent's turn; room is kept for it between turns too, so the
            // header does not gain or lose a line each time a turn starts.
            let gap = ui.spacing().item_spacing.x;
            let stop_room = if self.backend == Backend::Acp && !self.busy {
                self.stop_button_width + gap
            } else {
                0.0
            };
            let needed = self.header_buttons_width + stop_room + gap;
            let drawn = if ui.available_size_before_wrap().x >= needed {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.header_buttons(ui, true);
                })
            } else {
                ui.end_row();
                ui.horizontal(|ui| self.header_buttons(ui, false))
            };
            // The child's rect covers just the buttons, so this is their
            // real width for the next frame's decision.
            self.header_buttons_width = drawn.response.rect.width().max(1.0);
        });
        ui.separator();

        // Input box at the bottom; transcript fills the rest.
        egui::Panel::bottom("chat_input")
            .resizable(false)
            .show(ui, |ui| {
                ui.add_space(4.0);
                self.request_card(ui);
                self.poll_screenshot(ui.ctx());
                self.poll_dropped_files(ui.ctx());
                if ui.ctx().input(|i| !i.raw.hovered_files.is_empty()) {
                    ui.colored_label(
                        crate::theme::palette(ui.ctx()).accent,
                        "Drop an image here to attach it",
                    );
                }
                if !self.pending_shots.is_empty() {
                    // Thumbnails of what goes with the next message.
                    let mut remove = None;
                    ui.horizontal_wrapped(|ui| {
                        for (i, path) in self.pending_shots.iter().enumerate() {
                            let uri = format!("file://{}", path.display());
                            // Start from the picture's own size, then cap
                            // the height; the width follows (a fraction fit
                            // would squeeze into the row's height instead).
                            ui.add(
                                egui::Image::new(uri)
                                    .fit_to_original_size(1.0)
                                    .max_height(72.0)
                                    .corner_radius(4.0),
                            )
                            .on_hover_text(path.display().to_string());
                            if ui.small_button("×").on_hover_text("Remove").clicked() {
                                remove = Some(i);
                            }
                        }
                    });
                    if let Some(i) = remove {
                        self.pending_shots.remove(i);
                    }
                }
                // Computed before the text box borrows `self.input`.
                let hint = format!(
                    "Ask {} about this document… (Ctrl+Enter to send)",
                    self.speaker()
                );
                let edit = egui::TextEdit::multiline(&mut self.input)
                    .hint_text(hint)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .interactive(!self.busy);
                let response = ui.add(edit);
                // The box takes no typing while a turn runs, and egui takes
                // the keyboard away from a box that cannot be typed in. So
                // when the turn ends, give it back: the next message can be
                // typed straight away. Not if something else has the
                // keyboard by then (the user clicked into the editor while
                // waiting): that was their choice.
                let turn_ended = self.was_busy && !self.busy;
                self.was_busy = self.busy;
                if turn_ended && ui.memory(|m| m.focused().is_none()) {
                    self.focus_input = true;
                }
                if self.focus_input {
                    response.request_focus();
                    self.focus_input = false;
                }
                let ctrl_enter = response.has_focus()
                    && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter));
                // Ctrl+V with a picture on the clipboard attaches it; text
                // pastes as usual. Plain Ctrl+V never reaches us as a key:
                // egui's window layer turns it into a Paste event (text) or
                // a PasteImage event (no text, an image), so listen for the
                // latter. Ctrl+Shift+V is not a clipboard shortcut to egui
                // and arrives as a key, so read the clipboard ourselves then.
                if response.has_focus() && !self.busy {
                    let pasted = ui.input(|i| {
                        i.events.iter().find_map(|e| match e {
                            egui::Event::PasteImage(img) => Some(img.clone()),
                            _ => None,
                        })
                    });
                    let ctx = ui.ctx().clone();
                    if let Some(img) = pasted {
                        let result =
                            crate::screenshot::encode_png(&img, crate::screenshot::MAX_EDGE);
                        self.attach_png(&ctx, "pasted image", result);
                    } else if ui.input(|i| {
                        i.modifiers.command && i.modifiers.shift && i.key_pressed(egui::Key::V)
                    }) {
                        self.attach_clipboard_image(&ctx);
                    }
                }
                ui.horizontal(|ui| {
                    let send = ui
                        .add_enabled(
                            !self.busy && !self.input.trim().is_empty(),
                            egui::Button::new("Send"),
                        )
                        .clicked();
                    // Nerd Font camera glyph: photograph the window, attach it.
                    if ui
                        .add_enabled(
                            !self.busy && self.shot_rx.is_none(),
                            egui::Button::new("\u{f030}"),
                        )
                        .on_hover_text(
                            "Attach a screenshot of the Kognit window to your next message",
                        )
                        .clicked()
                    {
                        let ctx = ui.ctx().clone();
                        self.request_screenshot(&ctx);
                    }
                    // Nerd Font paperclip: an image file from anywhere.
                    if ui
                        .add_enabled(!self.busy, egui::Button::new("\u{f0c6}"))
                        .on_hover_text(
                            "Attach an image file (or drop one on the window, or Ctrl+V a \
                             picture from the clipboard)",
                        )
                        .clicked()
                    {
                        let ctx = ui.ctx().clone();
                        self.pick_image_file(&ctx);
                    }
                    if let Some(sel) = &agent.caret.selection {
                        ui.checkbox(
                            &mut self.attach_selection,
                            format!(
                                "Attach selection (lines {}-{})",
                                sel.start_line, sel.end_line
                            ),
                        )
                        .on_hover_text("Send the highlighted text along with your message.");
                    }
                    if self.busy {
                        ui.spinner();
                        ui.weak("working…");
                    }
                    if self.auto_approve {
                        ui.colored_label(ui.visuals().warn_fg_color, "auto-approve on")
                            .on_hover_text(
                                "Commands and file operations run without asking (Settings).",
                            );
                    }
                    if send || ctrl_enter {
                        let ctx = ui.ctx().clone();
                        self.send(&ctx, rt, provider.clone(), agent);
                    }
                });
                ui.add_space(4.0);
            });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    self.transcript(ui);
                });
        });

        if self.busy {
            // Keep frames coming so streamed text shows up promptly.
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
        self.picture_viewer(ui.ctx());
        action
    }

    /// The floating viewer for a clicked picture: as large as the window
    /// allows, scrollable beyond that, with buttons for passing it on
    /// (copy, save, open elsewhere). Esc or the close button dismisses it.
    fn picture_viewer(&mut self, ctx: &egui::Context) {
        let Some(path) = self.viewing.clone() else {
            return;
        };
        let mut open = true;
        let screen = ctx.content_rect();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "picture".into());
        egui::Window::new(&name)
            .id(egui::Id::unique("picture_viewer"))
            .open(&mut open)
            .collapsible(false)
            .default_size(screen.size() * 0.8)
            .max_size(screen.size() * 0.95)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    // Each button's outcome, shown at the end of the row.
                    let mut done: Option<Result<String, String>> = None;
                    if ui
                        .button("\u{f0c5}  Copy picture")
                        .on_hover_text("Put the picture on the clipboard, to paste anywhere")
                        .clicked()
                    {
                        done = Some(self.clipboard.copy_image(&path).map(|_| "Copied".into()));
                    }
                    if ui
                        .button("\u{f0c7}  Save as…")
                        .on_hover_text("Save a copy of the picture somewhere else")
                        .clicked()
                    {
                        done = save_picture_as(&path, &name);
                    }
                    if ui
                        .button("\u{f08e}  Open")
                        .on_hover_text("Open it in the desktop's picture viewer")
                        .clicked()
                    {
                        done =
                            Some(crate::desktop::open_with_default(&path).map(|_| String::new()));
                    }
                    if ui
                        .button("\u{f07c}  Show in folder")
                        .on_hover_text("Show it in the file manager")
                        .clicked()
                    {
                        done = Some(
                            crate::desktop::show_in_file_manager(&path).map(|_| String::new()),
                        );
                    }
                    if ui
                        .button("Copy path")
                        .on_hover_text(path.display().to_string())
                        .clicked()
                    {
                        ui.ctx().copy_text(path.display().to_string());
                        done = Some(Ok("Path copied".into()));
                    }
                    ui.separator();
                    let fit = if self.viewer_actual_size {
                        "Fit"
                    } else {
                        "100%"
                    };
                    let tip = if self.viewer_actual_size {
                        "Fit the picture to the window"
                    } else {
                        "Show the picture at its own size"
                    };
                    if ui.button(fit).on_hover_text(tip).clicked() {
                        self.viewer_actual_size = !self.viewer_actual_size;
                    }
                    match done {
                        Some(Ok(note)) => self.viewer_note = Some(note),
                        Some(Err(e)) => self.viewer_note = Some(format!("Failed: {e}")),
                        None => {}
                    }
                    if let Some(note) = self.viewer_note.as_deref().filter(|n| !n.is_empty()) {
                        ui.weak(note);
                    }
                });
                egui::ScrollArea::both()
                    .auto_shrink([true, true])
                    .show(ui, |ui| {
                        let image = egui::Image::new(format!("file://{}", path.display()))
                            .fit_to_original_size(1.0);
                        if self.viewer_actual_size {
                            ui.add(image);
                        } else {
                            // Fit the window; a picture smaller than that
                            // keeps its own size rather than being blown up.
                            ui.add(image.max_size(ui.available_size()));
                        }
                    });
            });
        if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.viewing = None;
            self.viewer_note = None;
        }
    }

    /// The whole conversation as plain text, for copying.
    pub fn transcript_text(&self) -> String {
        transcript_text_of(&self.entries)
    }

    /// A run of Kognit's own notes, in a card of their own so they are not
    /// taken for the agent's words: a stripe in the accent colour down the
    /// left, a faint tint, and "Kognit" at the top. They are never sent to
    /// the agent, so they cost no tokens; the header's hover says so. Each
    /// line keeps its own right-click Copy.
    fn notes_card(
        ui: &mut egui::Ui,
        lines: &[&str],
        whole: &dyn Fn() -> String,
        copied: &mut Option<String>,
    ) {
        let p = crate::theme::palette(ui.ctx());
        let frame = egui::Frame::new()
            // The accent, faint: a tint that works on dark and light themes.
            .fill(p.accent.gamma_multiply(0.07))
            .corner_radius(4.0)
            .inner_margin(egui::Margin {
                left: 10,
                right: 6,
                top: 4,
                bottom: 4,
            });
        let shown = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.label(egui::RichText::new("Kognit").strong().small().color(p.accent))
                .on_hover_text(
                    "A note from Kognit, the editor: not from the agent. Notes are \
                     never sent to the agent, so they use no tokens. Hide them with \
                     View ▸ Kognit's notes in chat.",
                );
            for line in lines {
                let r = ui.label(egui::RichText::new(*line).color(p.muted));
                Self::copy_menu(&r, line, whole, copied);
            }
        });
        // The stripe, painted over the frame's left edge.
        let rect = shown.response.rect;
        let stripe = egui::Rect::from_min_max(rect.min, egui::pos2(rect.min.x + 3.0, rect.max.y));
        ui.painter().rect_filled(
            stripe,
            egui::CornerRadius {
                nw: 4,
                sw: 4,
                ne: 0,
                se: 0,
            },
            p.accent.gamma_multiply(0.8),
        );
    }

    /// Right-click menu offered on every transcript entry.
    fn copy_menu(
        response: &egui::Response,
        this_text: &str,
        whole: &dyn Fn() -> String,
        copied: &mut Option<String>,
    ) {
        response.interact(egui::Sense::click()).context_menu(|ui| {
            if ui.button("Copy message").clicked() {
                *copied = Some(this_text.to_owned());
                ui.close();
            }
            if ui.button("Copy whole chat").clicked() {
                *copied = Some(whole());
                ui.close();
            }
        });
    }

    fn transcript(&mut self, ui: &mut egui::Ui) {
        self.refresh_code_theme();
        let show_thinking = self.show_thinking;
        // Nothing in the transcript may widen the panel: a long code line or
        // URL overflows and is clipped instead of pushing the panel past the
        // window edge.
        ui.set_max_width(ui.available_width());
        // The whole-chat text is only built if a copy menu asks for it; with
        // thousands of turns, building it every frame was most of the frame.
        let entries = &self.entries;
        let whole = || transcript_text_of(entries);
        let mut copied: Option<String> = None;
        // A very long transcript (a month of Claude Code) is windowed: the
        // last `visible` turns are drawn, with a button for the rest.
        let start = self.entries.len().saturating_sub(self.visible);
        if start > 0 {
            ui.vertical_centered(|ui| {
                if ui
                    .small_button(format!("Show {} earlier messages", start.min(300)))
                    .clicked()
                {
                    self.visible += 300;
                }
            });
        }
        let speaker = self.speaker();
        let speaker = speaker.as_str();
        let show_notes = self.show_notes;
        // Kognit's notes in a row are gathered and drawn as one card when
        // something else (or the end) comes.
        let mut notes: Vec<&str> = Vec::new();
        for (i, entry) in self.entries.iter().enumerate().skip(start) {
            if let Entry::Info(text) = entry {
                if show_notes {
                    notes.push(text);
                }
                continue;
            }
            if !notes.is_empty() {
                Self::notes_card(ui, &notes, &whole, &mut copied);
                notes.clear();
                ui.add_space(6.0);
            }
            match entry {
                Entry::User(text) => {
                    let r = egui::Frame::group(ui.style())
                        .fill(ui.visuals().faint_bg_color)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(egui::RichText::new("You").strong().small());
                            ui.label(text);
                        })
                        .response;
                    Self::copy_menu(&r, text, &whole, &mut copied);
                }
                Entry::Assistant {
                    text,
                    thinking,
                    speaker: who,
                } => {
                    let who = if who.is_empty() {
                        speaker
                    } else {
                        who.as_str()
                    };
                    let r = ui
                        .scope(|ui| {
                            // Tool-call turns often carry no prose, just reasoning;
                            // don't print an empty "Claude" heading for those.
                            if !text.trim().is_empty() {
                                ui.label(egui::RichText::new(who).strong().small());
                            }
                            if show_thinking && !thinking.trim().is_empty() {
                                egui::CollapsingHeader::new(
                                    egui::RichText::new("thinking").weak().small(),
                                )
                                .id_salt(("thinking", i))
                                .show(ui, |ui| ui.weak(thinking));
                            }
                            // `path:line` mentions become links that open the
                            // editor there. The link targets are registered as
                            // commonmark "hooks" so a click reaches us instead
                            // of the browser; hook state lasts one `show`.
                            let root = self.workspace.clone();
                            let linked = self
                                .linkified
                                .entry(i)
                                .or_insert_with(|| linkify_paths(text, i, root.as_deref()));
                            for (url, _, _) in &linked.targets {
                                if self.md_cache.get_link_hook(url).is_none() {
                                    self.md_cache.add_link_hook(url.clone());
                                }
                            }
                            themed_viewer().show(ui, &mut self.md_cache, &linked.markdown);
                            for (url, path, line) in &linked.targets {
                                if self.md_cache.get_link_hook(url) == Some(true) {
                                    self.pending_open = Some((path.clone(), *line));
                                }
                            }
                            // Pictures the reply names (a rendered preview,
                            // a probe screenshot) are shown under it, so
                            // the user need not open them by hand.
                            for path in image_paths_in(text, self.workspace.as_deref()) {
                                if picture(ui, &path).clicked() {
                                    self.viewing = Some(path.clone());
                                }
                            }
                        })
                        .response;
                    Self::copy_menu(&r, text, &whole, &mut copied);
                }
                Entry::Tool {
                    name,
                    summary,
                    result,
                    image,
                    elapsed_ms,
                } => {
                    // A duration on the row when it is worth knowing: a
                    // five-minute test run should read differently from
                    // a grep. Live for a running tool, final once done.
                    let duration = match (result, elapsed_ms, self.tool_started.get(&i)) {
                        (None, _, Some(t)) => {
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_millis(500));
                            Some(t.elapsed().as_secs_f64())
                        }
                        (Some(_), Some(ms), _) => Some(*ms as f64 / 1000.0),
                        _ => None,
                    }
                    .filter(|s| *s >= 2.0)
                    .map(|s| {
                        if s >= 60.0 {
                            format!("  {}m{:02}s", (s / 60.0) as u64, (s % 60.0) as u64)
                        } else {
                            format!("  {s:.0}s")
                        }
                    })
                    .unwrap_or_default();
                    let (icon, color) = match result {
                        None => ("⏳", ui.visuals().weak_text_color()),
                        Some((_, false)) => ("✓", crate::theme::palette(ui.ctx()).ok),
                        Some((_, true)) => ("✗", ui.visuals().error_fg_color),
                    };
                    let tool_text = match result {
                        Some((r, _)) => format!("[{name} {summary}]\n{r}"),
                        None => format!("[{name} {summary}]"),
                    };
                    // One line, cut with "…" to fit the pane. A header is
                    // laid out at any width it likes (egui uses
                    // `TextWrapMode::Extend` for it), and one long command
                    // made the whole transcript that wide, so text ran off
                    // the pane's right edge. A galley laid out here is used
                    // as it is. The full text is on hover and in the copy menu.
                    let width = ui.available_width()
                        - ui.spacing().indent
                        - ui.spacing().button_padding.x * 2.0;
                    let galley = egui::WidgetText::from(
                        egui::RichText::new(format!("{icon} {name} {summary}{duration}"))
                            .color(color)
                            .small(),
                    )
                    .into_galley(
                        ui,
                        Some(egui::TextWrapMode::Truncate),
                        width,
                        egui::TextStyle::Button,
                    );
                    let cut = galley.elided;
                    let header = egui::CollapsingHeader::new(galley)
                        .id_salt(("tool", i))
                        .show(ui, |ui| {
                            if let Some((out, _)) = result {
                                let max = if matches!(
                                    name.as_str(),
                                    "run_command"
                                        | "get_diagnostics"
                                        | "run_tests"
                                        | "start_command"
                                        | "read_command_output"
                                ) {
                                    8000
                                } else {
                                    2000
                                };
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(truncate(out, max)).monospace().small(),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                    Self::copy_menu(&header.header_response, &tool_text, &whole, &mut copied);
                    if cut {
                        header
                            .header_response
                            .on_hover_text(format!("{name} {summary}"));
                    }
                    if let Some(path) = image {
                        if picture(ui, path).clicked() {
                            self.viewing = Some(path.clone());
                        }
                    }
                }
                Entry::Screenshot(path) => {
                    ui.label(
                        egui::RichText::new("You attached a screenshot")
                            .weak()
                            .small(),
                    );
                    if picture(ui, path).clicked() {
                        self.viewing = Some(path.clone());
                    }
                }
                // Gathered into a card above.
                Entry::Info(_) => {}
                Entry::Error(text) => {
                    let r = ui.colored_label(ui.visuals().error_fg_color, format!("Error: {text}"));
                    Self::copy_menu(&r, text, &whole, &mut copied);
                }
            }
            ui.add_space(6.0);
        }
        if !notes.is_empty() {
            Self::notes_card(ui, &notes, &whole, &mut copied);
            ui.add_space(6.0);
        }
        if let Some(text) = copied {
            ui.ctx().copy_text(text);
        }

        if self.busy {
            if show_thinking
                && !self.streaming_thinking.is_empty()
                && self.streaming_text.is_empty()
            {
                ui.weak(
                    egui::RichText::new(truncate(&self.streaming_thinking, 600))
                        .small()
                        .italics(),
                );
            }
            if !self.streaming_text.is_empty() {
                ui.label(egui::RichText::new(speaker).strong().small());
                themed_viewer().show(ui, &mut self.md_cache, &self.streaming_text);
            }
        }
    }
}

/// The assistant's guide to Kognit, compiled in. Edit the Markdown file to
/// change what the model is told; see its header for the section markers.
const AGENT_GUIDE: &str = include_str!("../../../docs/AGENT-GUIDE.md");

/// One `<!-- section: name -->` block of the guide, up to the next marker
/// (or the end), trimmed.
fn guide_section(name: &str) -> String {
    let marker = format!("<!-- section: {name} -->");
    let Some(start) = AGENT_GUIDE.find(&marker) else {
        return String::new();
    };
    let body = &AGENT_GUIDE[start + marker.len()..];
    let end = body.find("<!-- section:").unwrap_or(body.len());
    body[..end].trim().to_owned()
}

/// What an ACP agent is told about Kognit: in its session's system prompt
/// when it takes one, else at the top of its first prompt (see
/// `acp::Setup::guide`). `tools` says whether Kognit's MCP server is
/// running to be offered to it.
fn acp_preamble(agent: &AgentContext, tools: bool) -> String {
    // Facts about this session, so the agent need not guess: an agent
    // reading "memory is shown to you" wonders whether it was dropped when
    // there is none, and "if you have the egui server" is a question only
    // Kognit can half-answer (the port side).
    let workspace = match &agent.workspace_root {
        Some(r) => r.display().to_string(),
        None => "none open".into(),
    };
    let memory = match &agent.memory {
        Some(m) if !m.trim().is_empty() => format!("{} lines, below", m.lines().count()),
        _ => "none yet".into(),
    };
    let inspector = match agent.inspection {
        Some(port) => format!(
            "open on 127.0.0.1:{port} (attach with the egui MCP server if you have it at user scope)"
        ),
        None => "closed (Settings ▸ Inspection turns it on)".to_owned(),
    };
    let tools = if tools {
        "offered as the MCP server `kognit` (in Claude Code: `mcp__kognit__run_command` \
         and the rest), if this agent connects to HTTP MCP servers"
    } else {
        "not offered this session (the MCP server did not start)"
    };
    // The project's own programs (the Tools menu), by name: the agent
    // should start "the game" the way the project says to.
    let project_tools = match agent
        .workspace_root
        .as_deref()
        .map(crate::project_tools::load)
    {
        Some(list) if !list.is_empty() => {
            let names: Vec<&str> = list.iter().map(|t| t.name.as_str()).collect();
            format!(
                "{} (`project_tools` shows their commands, `run_project_tool` starts one)",
                names.join(", ")
            )
        }
        _ => "none yet (`add_project_tool` adds one)".to_owned(),
    };
    let memory_text = match &agent.memory {
        Some(m) if !m.trim().is_empty() => {
            format!("\n\n## Project memory (.kognit/memory.md)\n\n{m}")
        }
        _ => String::new(),
    };
    let (todo, todo_text) = match &agent.todo {
        Some(t) => (
            format!(
                "{} open items, below",
                t.lines().filter(|l| l.starts_with("- ")).count()
            ),
            format!(
                "\n\n## To do ({}, open items)\n\n{t}",
                crate::todo::TODO_FILE
            ),
        ),
        None => ("nothing open".to_owned(), String::new()),
    };
    let attribution = no_attribution_note(agent);
    format!(
        "[Note from Kognit, the editor you are running in.]\n\n{}\n\n{}\n\n\
         ## This session\n\n- Workspace: `{workspace}`\n\
         - Project memory: {memory}\n- To do ({todo_file}): {todo}\n\
         - Kognit's tools: {tools}\n\
         - Project tools (the user's Tools menu): {project_tools}\n\
         - Kognit's inspector port: {inspector}\n\
         - Build and test with the commands this project's own CLAUDE.md or KOGNIT.md \
         names; `cargo` is right only for a Rust project.{attribution}{memory_text}{todo_text}",
        guide_section("common"),
        guide_section("acp"),
        todo_file = crate::todo::TODO_FILE,
    )
}

/// The project's "no attribution" rule as a block for the agent's
/// opening note or system prompt, or nothing when the project has none.
fn no_attribution_note(agent: &AgentContext) -> String {
    let asks = agent
        .workspace_root
        .as_deref()
        .is_some_and(|root| crate::workspace::load_project_config(root).no_attribution());
    if asks {
        format!("\n\n## Attribution\n\n{}", crate::workspace::NO_ATTRIBUTION_RULE)
    } else {
        String::new()
    }
}

fn system_prompt(agent: &AgentContext) -> String {
    let workspace = match &agent.workspace_root {
        Some(r) => format!("The workspace folder is `{}`.", r.display()),
        None => {
            "No workspace folder is open, so only the current document is available.".to_owned()
        }
    };
    format!(
        "You are the assistant inside Kognit, a desktop text and code editor. \
         {workspace} The document open in the editor is `{title}`; it is the \
         active document.\n\n{common}\n\n{api}\n\n\
         Use remember to save durable facts about the project (conventions, \
         decisions) for future conversations; they are shown below when present.\
         {attribution}{instructions}{memory}{todo}",
        attribution = no_attribution_note(agent),
        title = agent.doc_title,
        common = guide_section("common"),
        api = guide_section("api"),
        instructions = match &agent.instructions {
            Some((name, text)) => format!("\n\n## Project instructions (from {name})\n\n{text}"),
            None => String::new(),
        },
        memory = match &agent.memory {
            Some(text) => format!("\n\n## Project memory (.kognit/memory.md)\n\n{text}"),
            None => String::new(),
        },
        todo = match &agent.todo {
            Some(text) => format!(
                "\n\n## To do ({}, open items)\n\n{text}",
                crate::todo::TODO_FILE
            ),
            None => String::new(),
        },
    )
}

/// Ask where to save a copy of the picture at `path`, then copy it there.
/// `None` when the user cancels the dialog.
fn save_picture_as(path: &Path, name: &str) -> Option<Result<String, String>> {
    let mut dialog = rfd::FileDialog::new().set_file_name(name);
    if let Some(pictures) = dirs::picture_dir() {
        dialog = dialog.set_directory(pictures);
    }
    let dest = dialog.save_file()?;
    Some(
        std::fs::copy(path, &dest)
            .map(|_| format!("Saved to {}", dest.display()))
            .map_err(|e| e.to_string()),
    )
}

/// A Markdown viewer whose code blocks use the palette's code colours
/// (registered with the cache by `refresh_code_theme`).
fn themed_viewer() -> CommonMarkViewer<'static> {
    CommonMarkViewer::new()
        .syntax_theme_dark(crate::code_theme::DARK_TM)
        .syntax_theme_light(crate::code_theme::LIGHT_TM)
}

/// A reply with its `path:line` mentions turned into Markdown links.
pub(crate) struct Linkified {
    pub markdown: String,
    /// `(link url, file, 1-based line)` per link, in order of appearance.
    pub targets: Vec<(String, PathBuf, usize)>,
}

/// Turn `src/main.rs:12` (and `:12:4`) mentions of files that exist into
/// links, outside fenced code blocks. Inline-code mentions keep their
/// backticks inside the link text. `entry` makes the urls unique per
/// transcript entry, since the hooks are shared by the whole cache.
pub(crate) fn linkify_paths(text: &str, entry: usize, root: Option<&Path>) -> Linkified {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    // A path-looking word with an extension, a colon, a line, optionally a
    // column. `[^\s`...]` keeps punctuation and quotes out of the path.
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"(?P<path>[A-Za-z0-9_~./\-]+\.[A-Za-z0-9]+):(?P<line>\d+)(?::\d+)?")
            .expect("valid regex")
    });
    let mut out = String::with_capacity(text.len() + 64);
    let mut targets: Vec<(String, PathBuf, usize)> = Vec::new();
    let mut in_fence = false;
    for (li, line_text) in text.split_inclusive('\n').enumerate() {
        if line_text.trim_start().starts_with("```") {
            in_fence = !in_fence;
            out.push_str(line_text);
            continue;
        }
        if in_fence {
            out.push_str(line_text);
            continue;
        }
        let mut last = 0;
        for m in re.find_iter(line_text) {
            let caps = re.captures(m.as_str()).expect("matched");
            let path_str = &caps["path"];
            let line: usize = caps["line"].parse().unwrap_or(1);
            let candidate = Path::new(path_str);
            let resolved = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else if let Some(root) = root {
                root.join(candidate)
            } else {
                continue;
            };
            if !resolved.is_file() {
                continue;
            }
            // Inline code around the match: `src/a.rs:12` -> [`src/a.rs:12`](url)
            let before = &line_text[..m.start()];
            let after = &line_text[m.end()..];
            let ticked = before.ends_with('`') && after.starts_with('`');
            // Already a link's text or url? Leave it alone.
            if before.ends_with('[')
                || before.ends_with('(')
                || before.contains("](")
                    && !before.ends_with(' ')
                    && before
                        .rfind("](")
                        .is_some_and(|p| !before[p..].contains(')'))
            {
                continue;
            }
            let (start, end) = if ticked {
                (m.start() - 1, m.end() + 1)
            } else {
                (m.start(), m.end())
            };
            let start = start.max(last);
            out.push_str(&line_text[last..start]);
            let url = format!("kognit://open/{entry}/{li}/{}", targets.len());
            let label = &line_text[start..end];
            out.push_str(&format!("[{label}]({url})"));
            targets.push((url, resolved, line.max(1)));
            last = end;
        }
        out.push_str(&line_text[last..]);
    }
    Linkified {
        markdown: out,
        targets,
    }
}

/// Existing image files named in a reply, in order, at most four. A word
/// ending in an image extension is tried as a path, relative to the
/// workspace or absolute; a word that is not a file is ignored.
pub(crate) fn image_paths_in(text: &str, root: Option<&Path>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for word in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '`' | '(' | ')' | '"' | '\'' | ',' | ';' | '<' | '>' | '[' | ']'
            )
    }) {
        let word = word.trim_end_matches(['.', ':', '!', '?']);
        if !crate::screenshot::is_image_file(Path::new(word)) {
            continue;
        }
        let candidate = Path::new(word);
        let path = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else if let Some(root) = root {
            root.join(candidate)
        } else {
            continue;
        };
        if path.is_file() && !out.contains(&path) {
            out.push(path);
            if out.len() == 4 {
                break;
            }
        }
    }
    out
}

/// What an old picture turns into in the history.
const PRUNED_IMAGE_NOTE: &str = "[image removed from the conversation to save tokens; the file \
                                 is still on disk under .kognit/screenshots/ (see the note beside \
                                 it), and you can take a new screenshot if you need to look again]";

/// Replace pictures older than the previous user prompt with a short note.
/// A picture is sent with the turn it belongs to and the one after (so
/// "no, the other button" still works), then it becomes text. Tool results
/// count too (the `screenshot` tool). Returns how many were replaced.
pub(crate) fn prune_old_images(history: &mut [Message]) -> usize {
    // The most recent user *prompt*: a user message that is not a bundle
    // of tool results (those are user-role too, by the API's rules).
    let last_prompt = history.iter().rposition(|m| {
        m.role == kognit_ai::Role::User
            && !m
                .content
                .iter()
                .any(|b| matches!(b, kognit_ai::ContentBlock::ToolResult { .. }))
    });
    let Some(keep_from) = last_prompt else {
        return 0;
    };
    history[..keep_from]
        .iter_mut()
        .flat_map(|m| m.content.iter_mut())
        .map(prune_image_block)
        .sum()
}

fn prune_image_block(block: &mut kognit_ai::ContentBlock) -> usize {
    use kognit_ai::{ContentBlock, ToolResultContent};
    match block {
        ContentBlock::Image { .. } => {
            *block = ContentBlock::Text {
                text: PRUNED_IMAGE_NOTE.into(),
            };
            1
        }
        ContentBlock::ToolResult {
            content: ToolResultContent::Blocks(blocks),
            ..
        } => blocks.iter_mut().map(prune_image_block).sum(),
        _ => 0,
    }
}

/// Draw a picture as a thumbnail in the transcript (click to view it full
/// size), or say where it went if the file is gone. Returns the response
/// so the caller can act on the click.
fn picture(ui: &mut egui::Ui, path: &Path) -> egui::Response {
    if !path.exists() {
        return ui.weak(format!(
            "(screenshot no longer on disk: {})",
            path.display()
        ));
    }
    // egui's file loader reads the PNG once and caches it by URI.
    let uri = format!("file://{}", path.display());
    ui.add(
        egui::Image::new(uri)
            .fit_to_original_size(1.0)
            .max_size(egui::vec2(ui.available_width().min(280.0), 160.0))
            .corner_radius(4.0)
            .sense(egui::Sense::click()),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .on_hover_text(format!("{}\nClick to view full size", path.display()))
}

/// Plain text of a transcript, for copying and for recaps.
pub(crate) fn transcript_text_of(entries: &[Entry]) -> String {
    let mut out = String::new();
    for e in entries {
        match e {
            Entry::User(t) => {
                // Older Kognits saved Kognit's note with a session's first
                // prompt; it is not part of the conversation.
                let t = crate::claude_sessions::without_kognit_note(t).trim();
                out.push_str(&format!("You: {t}\n\n"))
            }
            Entry::Assistant { text, speaker, .. } if !text.trim().is_empty() => {
                // Replies saved before speakers were recorded have none.
                let who = if speaker.is_empty() {
                    "Claude"
                } else {
                    speaker
                };
                out.push_str(&format!("{who}: {text}\n\n"))
            }
            Entry::Assistant { .. } => {}
            Entry::Screenshot(p) => out.push_str(&format!("[screenshot {}]\n\n", p.display())),
            Entry::Tool {
                name,
                summary,
                result,
                ..
            } => {
                let status = match result {
                    None => "pending".to_owned(),
                    Some((_, false)) => "ok".to_owned(),
                    Some((_, true)) => "error".to_owned(),
                };
                out.push_str(&format!("[tool {name} {summary} -> {status}]\n"));
                if let Some((r, _)) = result {
                    out.push_str(&format!("{}\n", truncate(r, 4000)));
                }
                out.push('\n');
            }
            Entry::Info(t) => out.push_str(&format!("({t})\n\n")),
            Entry::Error(t) => out.push_str(&format!("Error: {t}\n\n")),
        }
    }
    out
}

fn display_label(m: &ModelInfo) -> String {
    if m.display_name.is_empty() {
        m.id.clone()
    } else {
        m.display_name.clone()
    }
}

fn summarize_tool_input(name: &str, input: &serde_json::Value) -> String {
    match name {
        "edit_document" => {
            let old = input["old_text"].as_str().unwrap_or("");
            let new = input["new_text"].as_str().unwrap_or("");
            format!(
                "({} chars -> {} chars)",
                old.chars().count(),
                new.chars().count()
            )
        }
        "write_document" => {
            let n = input["content"]
                .as_str()
                .map(|s| s.lines().count())
                .unwrap_or(0);
            format!("({n} lines)")
        }
        "open_file" | "read_file" => input["path"].as_str().unwrap_or("").to_owned(),
        "search_files" => format!("/{}/", input["pattern"].as_str().unwrap_or("")),
        "run_command" => {
            let c = input["command"].as_str().unwrap_or("");
            truncate(c, 60)
        }
        "run_tests" => input["filter"].as_str().unwrap_or("").to_owned(),
        "start_command" => format!(
            "{}: {}",
            input["name"].as_str().unwrap_or(""),
            truncate(input["command"].as_str().unwrap_or(""), 50)
        ),
        "read_command_output" | "stop_command" => {
            input["name"].as_str().unwrap_or("(list)").to_owned()
        }
        "ask_user" => truncate(input["question"].as_str().unwrap_or(""), 60),
        "remember" => truncate(input["note"].as_str().unwrap_or(""), 60),
        "rename_file" => format!(
            "{} -> {}",
            input["from"].as_str().unwrap_or(""),
            input["to"].as_str().unwrap_or("")
        ),
        "delete_file" | "git_diff" | "git_log" => input["path"].as_str().unwrap_or("").to_owned(),
        "git_commit" => truncate(input["message"].as_str().unwrap_or(""), 60),
        "fetch_url" => truncate(input["url"].as_str().unwrap_or(""), 60),
        "web_search" => truncate(input["query"].as_str().unwrap_or(""), 60),
        "git_show" => input["rev"].as_str().unwrap_or("HEAD").to_owned(),
        "git_blame" => format!(
            "{}:{}",
            input["path"].as_str().unwrap_or(""),
            input["start_line"].as_u64().unwrap_or(1)
        ),
        "read_log" => format!(
            "{} {}",
            input["name"].as_str().unwrap_or("(list)"),
            input["filter"].as_str().unwrap_or("")
        )
        .trim()
        .to_owned(),
        "insert_at_cursor" => {
            let n = input["text"]
                .as_str()
                .map(|s| s.chars().count())
                .unwrap_or(0);
            format!("({n} chars)")
        }
        "list_files" => input["directory"].as_str().unwrap_or("").to_owned(),
        "format_document" => input["path"].as_str().unwrap_or("").to_owned(),
        _ => String::new(),
    }
}

/// The most height, in points, the body of an approval card takes (about
/// twelve lines); a longer one scrolls. The heading, the checkbox and the
/// buttons are outside it, so they are always in view.
const CARD_BODY_HEIGHT: f32 = 200.0;

/// How many lines of a card's body the chat keeps in its "Allowed: ..."
/// note once the card is answered.
const NOTE_LINES: usize = 6;

/// A card's body as the chat notes it afterwards: its first `lines` lines,
/// none longer than 300 characters, and how many lines were left out. A
/// card can hold a whole script; the note is a reminder of what was
/// decided, and the script is in the tool call's own row.
fn card_note(detail: &str, lines: usize) -> String {
    let all: Vec<&str> = detail.lines().collect();
    let kept: Vec<String> = all
        .iter()
        .take(lines)
        .map(|line| truncate(line, 300))
        .collect();
    let mut note = kept.join("\n");
    // `saturating_sub`: a subtraction that stops at zero, so a short body
    // leaves 0 here and not an overflow.
    let left_out = all.len().saturating_sub(lines);
    if left_out > 0 && lines > 1 {
        note.push_str(&format!("\n… ({left_out} more lines)"));
    } else if left_out > 0 {
        note.push_str(" …");
    }
    note
}

/// MCP tools reach the agent as `mcp__<server>__<tool>`; the row reads
/// better as `server: tool`. Anything else is left as it is.
fn pretty_tool_name(title: &str) -> String {
    match title.strip_prefix("mcp__") {
        Some(rest) => match rest.split_once("__") {
            Some((server, tool)) => format!("{server}: {tool}"),
            None => rest.to_owned(),
        },
        None => title.to_owned(),
    }
}

/// Marks a message the user typed on their phone (Remote Control). Font
/// Awesome's "mobile" icon from the embedded Nerd Font; the 📱 emoji is in
/// none of Kognit's fonts and would show as a box.
pub const PHONE: &str = "\u{f10b}";

/// What an answer to `/remote-control` says.
#[derive(Debug, PartialEq)]
enum RemoteControl {
    /// On, with the link to open on the phone (empty if none was given).
    On(String),
    Off,
}

/// Read Claude Code's answer to `/remote-control`: "Remote Control is
/// active. Continue this session from ...:\n\n<link>\n\n..." or "Remote
/// Control is off. ...". `None` for any other text (an error, say).
fn read_remote_control_answer(text: &str) -> Option<RemoteControl> {
    if text.contains("Remote Control is active") {
        let link = text
            .split_whitespace()
            .find(|w| w.starts_with("https://"))
            // A sentence's full stop or a bracket is not part of the link.
            .map(|w| w.trim_end_matches(['.', ',', ')']).to_owned())
            .unwrap_or_default();
        Some(RemoteControl::On(link))
    } else if text.contains("Remote Control is off") {
        Some(RemoteControl::Off)
    } else {
        None
    }
}

/// The transcript line left when a card closes because its question was
/// withdrawn rather than answered here.
fn withdrawn_note(prompt: &UserPrompt) -> String {
    match prompt {
        UserPrompt::Approve { detail, .. } => format!(
            "Answered on another device, or no longer needed: {}",
            truncate(detail, 160)
        ),
        UserPrompt::Ask { question, .. } => format!(
            "No longer waiting for an answer: {}",
            truncate(question, 160)
        ),
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let cut: String = s.chars().take(max_chars).collect();
        format!("{cut}…")
    }
}

/// The last `max` chars of `text` (whole, so a resumed chat's recap keeps
/// the most recent turns when the transcript is long).
fn tail_chars(text: &str, max: usize) -> String {
    let n = text.chars().count();
    if n <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().skip(n - max).collect();
    format!("[... {} earlier characters omitted]\n{cut}", n - max)
}

/// Drop trailing messages until the history ends with a plain user text
/// message, which is always a valid place to resume from.
fn truncate_to_last_user_text(history: &mut Vec<Message>) {
    while let Some(last) = history.last() {
        let is_user_text = last.role == kognit_ai::Role::User
            && last
                .content
                .iter()
                .all(|b| matches!(b, kognit_ai::ContentBlock::Text { .. }));
        if is_user_text {
            break;
        }
        history.pop();
    }
}

/// How an ACP agent's name is shown above its replies: "copilot" is
/// "Copilot", "@scope/foo-acp" is "Foo", and Claude Code's adapter
/// ("@agentclientprotocol/claude-agent-acp") is "Claude".
pub fn speaker_name(agent: &str) -> String {
    if acp::is_claude_code(agent) {
        return "Claude".into();
    }
    let short = agent.rsplit('/').next().unwrap_or(agent);
    let short = short.strip_suffix("-acp").unwrap_or(short);
    let mut chars = short.chars();
    match chars.next() {
        // Upper-casing one character can give several (ß -> SS), hence
        // `collect` into a String.
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Agent".into(),
    }
}

/// A small bold heading over one of History's lists.
fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).small().strong());
}

/// The ☆ before a History row; ★ in the accent colour when bookmarked.
fn star_button(ui: &mut egui::Ui, starred: bool) -> egui::Response {
    let (glyph, color, tip) = if starred {
        (
            "★",
            crate::theme::palette(ui.ctx()).accent,
            "Bookmarked. Click to remove the bookmark.",
        )
    } else {
        (
            "☆",
            ui.visuals().weak_text_color(),
            "Bookmark this, to list it first in History",
        )
    };
    ui.add(egui::Button::new(egui::RichText::new(glyph).color(color)).frame(false))
        .on_hover_text(tip)
}

/// The first eight characters of a session id: enough to tell sessions
/// apart at a glance, and what Claude Code's own `--resume` list shows.
fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

/// One History row: the title, then a smaller, dimmer line (or two) of
/// details. Built as one `LayoutJob` (a piece of text with several styles)
/// so the whole row is a single clickable label.
fn session_row(ui: &mut egui::Ui, selected: bool, title: &str, details: &str) -> egui::Response {
    use egui::text::{LayoutJob, TextFormat};
    let title = if title.trim().is_empty() {
        "(untitled)"
    } else {
        title
    };
    let style = ui.style().clone();
    let mut job = LayoutJob::default();
    job.append(
        title,
        0.0,
        TextFormat {
            font_id: egui::TextStyle::Body.resolve(&style),
            color: style.visuals.text_color(),
            ..Default::default()
        },
    );
    job.append(
        &format!("\n{details}"),
        0.0,
        TextFormat {
            font_id: egui::TextStyle::Small.resolve(&style),
            color: style.visuals.weak_text_color(),
            ..Default::default()
        },
    );
    ui.selectable_label(selected, job)
}

/// Whether `prompt` is the terminal's way to leave: `/exit` or `/quit`,
/// alone on the line, in any case.
fn is_exit_command(prompt: &str) -> bool {
    let word = prompt.trim().to_ascii_lowercase();
    word == "/exit" || word == "/quit"
}

/// The text of `note_review_outcome`. An ACP agent has its own file tools,
/// so it is told to re-read the file; `read_document` is the built-in
/// assistant's tool.
fn review_note(file: &str, accepted: usize, rejected: &[String], backend: Backend) -> String {
    let mut note = format!(
        "[Editor note: in `{file}` the user kept {accepted} of your {} change(s) and \
         rejected {}. Rejected (line numbers are of your version):\n",
        accepted + rejected.len(),
        rejected.len()
    );
    for r in rejected {
        note.push_str(&format!("- {r}\n"));
    }
    note.push_str(match backend {
        Backend::Acp => {
            "Those lines are back as they were before your edit, so the file differs \
             from what you wrote: re-read it before editing it again.]"
        }
        Backend::Api => {
            "Those lines are back as they were before your edit, so the document \
             differs from what you expect: call read_document before editing again.]"
        }
    });
    note
}

#[cfg(test)]
mod tests {
    use super::*;
    use kognit_ai::{ContentBlock, StopReason};

    #[test]
    fn exit_closes_the_chat_without_starting_another_agent() {
        assert!(is_exit_command("/exit") && is_exit_command(" /QUIT "));
        assert!(!is_exit_command("/exit now") && !is_exit_command("exit"));
        let mut panel = ChatPanel::new();
        panel.set_backend(Backend::Acp, "claude-agent-acp");
        // Remote Control on: New chat would start an agent at once.
        panel.set_remote_control(Some("Test".into()));
        panel.entries.push(Entry::User("hello".into()));
        panel.chat_acp_session = Some("sess".into());
        panel.exit_chat();
        // Nothing to reopen, no agent asked for, and one line saying so.
        assert_eq!(panel.open_chat(), (None, None));
        assert!(!panel.take_agent_request());
        assert!(matches!(panel.entries.as_slice(), [Entry::Info(t)] if t.contains("History")));
    }

    #[test]
    fn the_review_note_names_what_was_rejected_and_adds_up_over_files() {
        let mut panel = ChatPanel::new();
        panel.set_backend(Backend::Acp, "claude-agent-acp");
        // All kept: nothing to tell.
        panel.note_review_outcome("a.rs", 2, &[]);
        assert_eq!(panel.pending_note, None);
        panel.note_review_outcome("src/a.rs", 1, &["line 4, starting \"+ x\"".into()]);
        panel.note_review_outcome("b.md", 0, &["lines 2-3, starting \"+ y\"".into()]);
        let note = panel.pending_note.clone().unwrap();
        // Both files are there, each with its rejected change.
        assert!(
            note.contains("in `src/a.rs` the user kept 1 of your 2"),
            "{note}"
        );
        assert!(note.contains("- line 4, starting \"+ x\""), "{note}");
        assert!(
            note.contains("in `b.md`") && note.contains("- lines 2-3"),
            "{note}"
        );
        // An ACP agent has no read_document: it is told to re-read.
        assert!(note.contains("re-read it") && !note.contains("read_document"));
        let api = review_note("a.rs", 0, &["line 1".into()], Backend::Api);
        assert!(api.contains("read_document"), "{api}");
    }

    #[test]
    fn a_project_without_attribution_tells_every_agent() {
        let root = std::env::temp_dir().join(format!("kognit-noattr-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let agent = AgentContext {
            workspace_root: Some(root.clone()),
            ..AgentContext::default()
        };
        assert!(!acp_preamble(&agent, true).contains("## Attribution"));
        std::fs::write(root.join("kognit.toml"), "attribution = false\n").unwrap();
        let pre = acp_preamble(&agent, true);
        assert!(pre.contains("## Attribution") && pre.contains("No attribution"), "{pre}");
        assert!(system_prompt(&agent).contains("No attribution"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn guide_sections_reach_the_right_backend() {
        let common = guide_section("common");
        let api = guide_section("api");
        let acp = guide_section("acp");
        assert!(common.contains(".kognit/memory.md"), "{common}");
        assert!(!common.contains("<!-- section"), "markers stripped");
        // Every tool the executor advertises is described in the api section.
        for tool in [
            "read_document",
            "edit_document",
            "write_document",
            "open_file",
            "list_files",
            "read_file",
            "search_files",
            "get_selection",
            "insert_at_cursor",
            "run_command",
            "read_log",
            "start_command",
            "read_command_output",
            "stop_command",
            "get_diagnostics",
            "run_tests",
            "git_status",
            "git_diff",
            "git_log",
            "git_show",
            "git_blame",
            "git_commit",
            "git_fetch",
            "git_push",
            "code_map",
            "project_tools",
            "add_project_tool",
            "remove_project_tool",
            "run_project_tool",
            "fetch_url",
            "web_search",
            "rename_file",
            "delete_file",
            "format_document",
            "ask_user",
            "remember",
            "forget",
            "recall",
        ] {
            assert!(
                api.contains(&format!("`{tool}")),
                "api section lacks {tool}"
            );
        }
        assert!(acp.contains("Mode dropdown"), "{acp}");
        assert!(
            !acp.contains("`read_document`"),
            "acp section is not the api tool list"
        );
        assert_eq!(guide_section("nope"), "");
        let pre = acp_preamble(&AgentContext::default(), false);
        assert!(
            pre.starts_with("[Note from Kognit") && !pre.contains("\n---\n"),
            "{pre}"
        );
        // The session block says what is and is not there.
        assert!(pre.contains("## This session"), "{pre}");
        assert!(pre.contains("Project memory: none yet"), "{pre}");
        assert!(pre.contains("To do (TASKLIST.md): nothing open"), "{pre}");
        assert!(pre.contains("inspector port: closed"), "{pre}");
        assert!(pre.contains("Kognit's tools: not offered"), "{pre}");
        let with = AgentContext {
            memory: Some("- 2026-11-07: use tabs\n".into()),
            todo: Some("Git:\n- [ ] Add git2\n- [ ] Show the branch\n".into()),
            inspection: Some(5719),
            ..Default::default()
        };
        let pre = acp_preamble(&with, true);
        assert!(pre.contains("Project memory: 1 lines, below"), "{pre}");
        assert!(pre.contains("use tabs"), "memory text is included");
        assert!(
            pre.contains("To do (TASKLIST.md): 2 open items, below"),
            "{pre}"
        );
        assert!(pre.contains("- [ ] Add git2"), "open items are included");
        assert!(system_prompt(&with).contains("## To do (TASKLIST.md, open items)"));
        assert!(pre.contains("inspector port: open"), "{pre}");
        assert!(pre.contains("MCP server `kognit`"), "{pre}");
    }

    /// Feed a scripted sequence of events through `poll_events`, exactly as
    /// the background task would, and check what the panel does with them.
    #[test]
    fn poll_events_builds_transcript_and_returns_edits() {
        let mut panel = ChatPanel::new();
        let (tx, rx) = mpsc::unbounded_channel::<UiEvent>();
        panel.rx = Some(rx);
        panel.busy = true;

        let assistant = Message::assistant(vec![
            ContentBlock::Text {
                text: "Adding it.".into(),
            },
            ContentBlock::ToolUse {
                id: "t1".into(),
                name: "edit_document".into(),
                input: serde_json::json!({"old_text": "a", "new_text": "ab"}),
            },
        ]);
        for ev in [
            AgentEvent::Stream(StreamEvent::TextDelta("Adding".into())),
            AgentEvent::Stream(StreamEvent::TextDelta(" it.".into())),
            AgentEvent::AssistantMessage(assistant.clone()),
            AgentEvent::ToolCall {
                id: "t1".into(),
                name: "edit_document".into(),
                input: serde_json::json!({"old_text": "a", "new_text": "ab"}),
            },
            AgentEvent::ToolResult {
                id: "t1".into(),
                name: "edit_document".into(),
                output: "Replaced 1 chars with 2 chars.".into(),
                is_error: false,
                image: None,
            },
            AgentEvent::Done {
                history: vec![Message::user_text("go"), assistant],
                stop_reason: StopReason::EndTurn,
            },
        ] {
            tx.send(UiEvent::Agent(ev)).unwrap();
        }
        tx.send(UiEvent::Finished {
            changes: vec![FileChange {
                path: None,
                before: "a".into(),
                after: "ab".into(),
                applied: false,
            }],
            active: None,
            fs_events: vec![],
        })
        .unwrap();

        let actions = panel.poll_events();

        assert_eq!(actions.changes.len(), 1);
        assert_eq!(actions.changes[0].after, "ab");
        assert_eq!(actions.active, Some(None));
        assert!(!panel.busy);
        assert!(panel.rx.is_none(), "receiver is dropped once finished");
        assert_eq!(panel.history.len(), 2);
        assert!(
            panel.streaming_text.is_empty(),
            "streamed text was folded into an entry"
        );

        let kinds: Vec<&str> = panel
            .entries
            .iter()
            .map(|e| match e {
                Entry::User(_) => "user",
                Entry::Assistant { .. } => "assistant",
                Entry::Tool {
                    result: Some((_, false)),
                    ..
                } => "tool_ok",
                Entry::Tool { .. } => "tool_pending",
                Entry::Screenshot(_) => "screenshot",
                Entry::Info(_) => "info",
                Entry::Error(_) => "error",
            })
            .collect();
        assert_eq!(kinds, vec!["assistant", "tool_ok"]);
    }

    #[test]
    fn failure_rolls_history_back_to_last_user_text() {
        let mut panel = ChatPanel::new();
        let (tx, rx) = mpsc::unbounded_channel::<UiEvent>();
        panel.rx = Some(rx);
        panel.busy = true;

        let dangling = vec![
            Message::user_text("first"),
            Message::assistant(vec![ContentBlock::ToolUse {
                id: "t1".into(),
                name: "read_document".into(),
                input: serde_json::json!({}),
            }]),
        ];
        tx.send(UiEvent::Agent(AgentEvent::Failed {
            error: "boom".into(),
            history: dangling,
        }))
        .unwrap();
        tx.send(UiEvent::Finished {
            changes: vec![],
            active: None,
            fs_events: vec![],
        })
        .unwrap();

        panel.poll_events();

        assert_eq!(panel.history, vec![Message::user_text("first")]);
        assert!(matches!(panel.entries.last(), Some(Entry::Error(e)) if e == "boom"));
    }

    #[test]
    fn old_images_become_notes_but_the_previous_turn_keeps_its_picture() {
        use kognit_ai::{ContentBlock, ImageSource, Role, ToolResultContent};
        let img = || ImageSource::png(b"png");
        let mut history = vec![
            Message::user_with_images("turn 1", vec![img()]),
            Message::assistant(vec![ContentBlock::ToolUse {
                id: "t".into(),
                name: "screenshot".into(),
                input: serde_json::json!({}),
            }]),
            Message {
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: "t".into(),
                    content: ToolResultContent::Blocks(vec![
                        ContentBlock::Text {
                            text: "shot".into(),
                        },
                        ContentBlock::Image { source: img() },
                    ]),
                    is_error: false,
                }],
            },
            Message::assistant(vec![ContentBlock::Text { text: "ok".into() }]),
            Message::user_with_images("turn 2", vec![img()]),
            Message::assistant(vec![ContentBlock::Text { text: "ok".into() }]),
        ];
        // Sending turn 3: turn 1's two pictures go, turn 2's stays.
        assert_eq!(prune_old_images(&mut history), 2);
        assert!(matches!(history[0].content[0], ContentBlock::Text { .. }));
        let ContentBlock::ToolResult { content, .. } = &history[2].content[0] else {
            panic!()
        };
        assert!(content.text().contains("removed"), "{}", content.text());
        assert!(matches!(history[4].content[0], ContentBlock::Image { .. }));
        // Nothing older left: a second pass changes nothing.
        assert_eq!(prune_old_images(&mut history), 0);
        // After turn 3 is sent, turn 2's picture is the old one.
        history.push(Message::user_text("turn 3"));
        assert_eq!(prune_old_images(&mut history), 1);
        assert_eq!(prune_old_images(&mut Vec::new()), 0);
    }

    #[test]
    fn path_line_mentions_of_real_files_become_links() {
        let dir = std::env::temp_dir().join(format!("kognit-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "x").unwrap();
        let text = "See src/a.rs:12 and `src/a.rs:3:4`, not missing.rs:1.\n```\nsrc/a.rs:5\n```\n";
        let l = linkify_paths(text, 7, Some(&dir));
        assert_eq!(l.targets.len(), 2, "{}", l.markdown);
        assert_eq!(l.targets[0].1, dir.join("src/a.rs"));
        assert_eq!((l.targets[0].2, l.targets[1].2), (12, 3));
        assert!(
            l.markdown.contains("[src/a.rs:12](kognit://open/7/0/0)"),
            "{}",
            l.markdown
        );
        assert!(
            l.markdown.contains("[`src/a.rs:3:4`](kognit://open/7/0/1)"),
            "{}",
            l.markdown
        );
        assert!(l.markdown.contains("not missing.rs:1."));
        assert!(
            l.markdown.contains("```\nsrc/a.rs:5\n```"),
            "fenced code untouched"
        );
        // No workspace: relative paths cannot be checked, nothing is linked.
        assert!(linkify_paths(text, 0, None).targets.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_tool_names_read_as_server_and_tool() {
        assert_eq!(pretty_tool_name("mcp__egui__attach"), "egui: attach");
        assert_eq!(
            pretty_tool_name("mcp__egui__widget_tree"),
            "egui: widget_tree"
        );
        assert_eq!(pretty_tool_name("Read notes.md"), "Read notes.md");
        assert_eq!(pretty_tool_name("mcp__odd"), "odd");
    }

    /// The note left in the chat for an answered card is its first lines,
    /// with the rest counted, so a long script is not copied into the chat.
    #[test]
    fn a_long_cards_note_is_its_first_lines() {
        assert_eq!(card_note("cargo build", NOTE_LINES), "cargo build");
        let script = (1..=40)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let note = card_note(&script, 3);
        assert_eq!(note, "line 1\nline 2\nline 3\n… (37 more lines)");
        // One line, for the "auto-approved ..." trace.
        assert_eq!(card_note(&script, 1), "line 1 …");
        assert_eq!(
            pretty_tool_name(&card_note("mcp__kognit__forget\n{\n  \"id\": 3\n}", 1)),
            "kognit: forget …"
        );
        // A very long line is cut too.
        let long = "x".repeat(1000);
        assert!(card_note(&long, NOTE_LINES).chars().count() < 310);
    }

    #[test]
    fn replies_that_name_image_files_get_them_drawn() {
        let dir = std::env::temp_dir().join(format!("kognit-imgpaths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("scratch")).unwrap();
        std::fs::write(dir.join("scratch/preview.png"), b"x").unwrap();
        let text = format!(
            "Rendered it to `scratch/preview.png` (and {}/scratch/preview.png again). \
             missing.png is not there, notes.md is not an image.",
            dir.display()
        );
        let found = image_paths_in(&text, Some(&dir));
        assert_eq!(found, vec![dir.join("scratch/preview.png")]);
        assert!(
            image_paths_in(&text, None).len() == 1,
            "absolute path still found"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_long_resumed_chat_is_recapped_with_its_requests_and_a_file_to_search() {
        let root = std::env::temp_dir().join(format!("kognit-recap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut panel = ChatPanel::new();
        panel.store_dir = chats::store_dir(Some(&root));

        // A short chat goes over whole, with no file.
        panel.entries = vec![Entry::User("hello".into())];
        let note = panel.recap("Resumed");
        assert!(note.contains("You: hello"), "{note}");
        assert!(!note.contains(".kognit/chats"), "{note}");

        // A long one: the last five requests, the end, and the file.
        panel.entries = (0..40)
            .flat_map(|i| {
                [
                    Entry::User(format!("request {i}")),
                    Entry::Assistant {
                        text: "x".repeat(500),
                        thinking: String::new(),
                        speaker: "Copilot".into(),
                    },
                ]
            })
            .collect();
        let note = panel.recap("Resumed");
        assert!(
            note.contains("- request 35\n- request 36\n- request 37\n- request 38\n- request 39\n"),
            "{note}"
        );
        assert!(!note.contains("- request 34\n"), "only the last five");
        assert!(note.contains("Copilot: xxx"), "replies under their speaker");
        assert!(
            note.chars().count() < RECAP_CHARS,
            "{} chars",
            note.chars().count()
        );
        let path = format!(".kognit/chats/{}.txt", panel.chat_id.clone().unwrap());
        assert!(note.contains(&format!("`{path}`")), "{note}");
        let saved = std::fs::read_to_string(root.join(&path)).unwrap();
        assert!(
            saved.starts_with("You: request 0\n"),
            "the whole chat is in the file"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_command_named_after_it_starts_is_renamed_for_the_tasks_pane() {
        // What Claude Code sends for a Bash call: the tool call first,
        // titled "Terminal" because the command is still being written,
        // then an update with only the command as its title, then the end.
        let mut panel = ChatPanel::new();
        let (tx, rx) = mpsc::unbounded_channel::<AcpEvent>();
        panel.acp_rx = Some(rx);
        for ev in [
            AcpEvent::ToolCall {
                id: "t1".into(),
                title: "Terminal".into(),
                kind: "execute".into(),
                status: "pending".into(),
                detail: String::new(),
            },
            AcpEvent::ToolUpdate {
                id: "t1".into(),
                status: None,
                title: Some("cargo test -p kognit-app".into()),
                detail: None,
            },
            AcpEvent::ToolUpdate {
                id: "t1".into(),
                status: Some("completed".into()),
                title: None,
                detail: None,
            },
        ] {
            tx.send(ev).unwrap();
        }
        let actions = panel.poll_events();
        let seen: Vec<(Option<&str>, Option<&str>)> = actions
            .acp_terminal
            .iter()
            .map(|e| match e {
                AcpEvent::AgentCommand { title, status, .. } => {
                    (title.as_deref(), status.as_deref())
                }
                _ => (None, None),
            })
            .collect();
        assert_eq!(
            seen,
            [
                (Some("Terminal"), Some("pending")),
                (Some("cargo test -p kognit-app"), None),
                (None, Some("completed")),
            ]
        );
    }

    #[test]
    fn a_loaded_sessions_last_reply_shows_before_the_user_types() {
        // Resuming replays the history as events, then `Ready`. The last
        // replayed reply must land in the transcript at `Ready`, not wait
        // in the streaming buffer (drawn only during a turn) until the
        // user's next message flushes it.
        let mut panel = ChatPanel::new();
        let (tx, rx) = mpsc::unbounded_channel::<AcpEvent>();
        panel.acp_rx = Some(rx);
        for ev in [
            AcpEvent::Agent("claude-agent-acp".into()),
            AcpEvent::UserText("earlier question".into()),
            AcpEvent::Text("earlier answer".into()),
            AcpEvent::Ready {
                agent: "claude-agent-acp".into(),
                session: "s1".into(),
                guide: acp::GuidePlace::SystemPrompt,
            },
        ] {
            tx.send(ev).unwrap();
        }
        panel.poll_events();
        assert!(panel.streaming_text.is_empty());
        let texts: Vec<&str> = panel
            .entries
            .iter()
            .map(|e| match e {
                Entry::User(t) => t.as_str(),
                Entry::Assistant { text, .. } => text.as_str(),
                Entry::Info(_) => "(info)",
                _ => "(other)",
            })
            .collect();
        assert_eq!(texts, ["earlier question", "earlier answer", "(info)"]);
        assert_eq!(panel.acp_session_id.as_deref(), Some("s1"));
    }

    /// While the screen is locked the window draws no frames, so two phone
    /// turns' events can be waiting at once. Each turn must reach the app
    /// in a frame of its own, with its own snapshot: in one frame the
    /// second turn's snapshot replaced the first's before the app compared
    /// against it, and a file a shell command changed in the first turn
    /// was missing from the review.
    #[test]
    fn turns_that_piled_up_while_locked_end_one_frame_at_a_time() {
        use crate::gitwatch::Snapshot;
        let mut panel = ChatPanel::new();
        panel.acp_ready = true; // the session is up: user text is the phone's
        let (tx, rx) = mpsc::unbounded_channel::<AcpEvent>();
        panel.acp_rx = Some(rx);
        for ev in [
            AcpEvent::TurnBaseline(Snapshot::of(&["one.md"])),
            AcpEvent::UserText("first".into()),
            AcpEvent::Text("done one".into()),
            AcpEvent::CycleEnded,
            AcpEvent::TurnBaseline(Snapshot::of(&["two.md"])),
            AcpEvent::UserText("second".into()),
            AcpEvent::Text("done two".into()),
            AcpEvent::CycleEnded,
        ] {
            tx.send(ev).unwrap();
        }
        let first = panel.poll_events();
        assert!(first.acp_turn_started && first.acp_turn_done);
        let base = first.acp_baseline.expect("the first turn's snapshot");
        assert_eq!(base.paths(), [std::path::PathBuf::from("one.md")]);
        // The second turn's snapshot was right behind: the app is told to
        // hold this turn's review and fold it into the next.
        assert!(first.acp_turn_queued);

        let second = panel.poll_events();
        assert!(second.acp_turn_started && second.acp_turn_done);
        let base = second.acp_baseline.expect("the second turn's snapshot");
        assert_eq!(base.paths(), [std::path::PathBuf::from("two.md")]);
        assert!(
            !second.acp_turn_queued,
            "nothing waits behind the last turn"
        );

        let after = panel.poll_events();
        assert!(!after.acp_turn_started && !after.acp_turn_done);
        // Both turns are in the transcript, in order.
        let users: Vec<&str> = panel
            .entries
            .iter()
            .filter_map(|e| match e {
                Entry::User(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(users.len(), 2);
        assert!(users[0].ends_with("first") && users[1].ends_with("second"));
    }

    /// Looking past a turn's end may read an event that is not the next
    /// turn's snapshot. It must not be lost: it is held and handled first
    /// on the next poll, and the turn after it is not taken as queued.
    #[test]
    fn an_event_read_past_a_turns_end_is_kept_for_the_next_frame() {
        use crate::gitwatch::Snapshot;
        let mut panel = ChatPanel::new();
        panel.acp_ready = true;
        let (tx, rx) = mpsc::unbounded_channel::<AcpEvent>();
        panel.acp_rx = Some(rx);
        for ev in [
            AcpEvent::TurnBaseline(Snapshot::of(&["one.md"])),
            AcpEvent::UserText("first".into()),
            AcpEvent::CycleEnded,
            AcpEvent::Note("between turns".into()),
            AcpEvent::TurnBaseline(Snapshot::of(&["two.md"])),
            AcpEvent::UserText("second".into()),
            AcpEvent::CycleEnded,
        ] {
            tx.send(ev).unwrap();
        }
        let has_note = |panel: &ChatPanel| {
            panel
                .entries
                .iter()
                .any(|e| matches!(e, Entry::Info(t) if t == "between turns"))
        };
        let first = panel.poll_events();
        assert!(first.acp_turn_done);
        assert!(!first.acp_turn_queued, "a note, not a snapshot, came next");
        assert!(!has_note(&panel), "the note is held, not shown yet");

        let second = panel.poll_events();
        assert!(has_note(&panel), "the held note comes first");
        assert!(second.acp_turn_started && second.acp_turn_done);
        let base = second.acp_baseline.expect("the second turn's snapshot");
        assert_eq!(base.paths(), [std::path::PathBuf::from("two.md")]);
    }

    /// New chat starts the agent at once only with Remote Control on and an
    /// ACP agent as the backend; asking clears the request.
    #[test]
    fn new_chat_asks_for_the_agent_only_with_remote_control_on() {
        let mut panel = ChatPanel::new();
        panel.backend = Backend::Acp;
        panel.new_chat();
        assert!(!panel.take_agent_request(), "Remote Control is off");
        panel.set_remote_control(Some("Kognit:Tumbles".into()));
        panel.new_chat();
        assert!(panel.take_agent_request());
        assert!(!panel.take_agent_request(), "taking it clears it");
        panel.backend = Backend::Api;
        panel.new_chat();
        assert!(!panel.take_agent_request(), "the API backend has no agent");
    }

    #[test]
    fn remote_control_answers_are_read() {
        assert_eq!(
            read_remote_control_answer(
                "Remote Control is active. Continue this session from claude.ai/code or the \
                 Claude mobile app:\n\nhttps://claude.ai/code/session_x\n\nRun \
                 /remote-control off to disconnect."
            ),
            Some(RemoteControl::On("https://claude.ai/code/session_x".into()))
        );
        assert_eq!(
            read_remote_control_answer("Remote Control is off. Run /remote-control to reconnect."),
            Some(RemoteControl::Off)
        );
        assert_eq!(read_remote_control_answer("Something else."), None);
    }

    #[test]
    fn remote_control_turned_on_at_start_shows_after_the_replay() {
        // What a reopened chat gets with the setting on: the replay, then
        // the command Kognit sent and the agent's answer, then `Ready`.
        let mut panel = ChatPanel::new();
        let (tx, rx) = mpsc::unbounded_channel::<AcpEvent>();
        panel.acp_rx = Some(rx);
        for ev in [
            AcpEvent::UserText("earlier question".into()),
            AcpEvent::Text("earlier answer".into()),
            AcpEvent::RemoteControlSent("/remote-control Kognit: Kognit".into()),
            AcpEvent::Text("Remote Control is active: https://claude.ai/code/x".into()),
            AcpEvent::RemoteControlDone(Ok(())),
            AcpEvent::Ready {
                agent: "claude-agent-acp".into(),
                session: "s1".into(),
                guide: acp::GuidePlace::SystemPrompt,
            },
        ] {
            tx.send(ev).unwrap();
        }
        let actions = panel.poll_events();
        let texts: Vec<String> = panel
            .entries
            .iter()
            .map(|e| match e {
                Entry::User(t) => format!("user: {t}"),
                Entry::Assistant { text, .. } => format!("reply: {text}"),
                Entry::Info(t) if t.contains("Kognit sent") => format!("info: {t}"),
                Entry::Info(_) => "(info)".into(),
                _ => "(other)".into(),
            })
            .collect();
        assert_eq!(
            texts,
            [
                "user: earlier question",
                "reply: earlier answer",
                "info: Remote Control is on in Settings, so Kognit sent: /remote-control Kognit: Kognit",
                "reply: Remote Control is active: https://claude.ai/code/x",
                "(info)",
            ]
        );
        // Kognit's own command is no turn of the user's, and no phone turn.
        assert!(!panel.is_busy() && !panel.in_phone_turn());
        assert!(!actions.acp_turn_started && !actions.acp_turn_done);
        assert_eq!(panel.open_chat(), (None, Some("s1".into())));
        assert_eq!(
            panel.remote_control_link(),
            Some("https://claude.ai/code/x")
        );
    }

    #[test]
    fn a_message_from_the_phone_runs_as_a_turn_until_the_cycle_ends() {
        // What Claude Code's adapter sends when the user types on their
        // phone with Remote Control on: the message, the reply, and the
        // usage report that ends the model cycle. Kognit sent no prompt.
        let mut panel = ChatPanel::new();
        let (tx, rx) = mpsc::unbounded_channel::<AcpEvent>();
        panel.acp_rx = Some(rx);
        panel.acp_ready = true;
        tx.send(AcpEvent::UserText("what's in TASKLIST.md?".into()))
            .unwrap();
        tx.send(AcpEvent::Text("Five open items.".into())).unwrap();
        let actions = panel.poll_events();
        assert!(actions.acp_turn_started, "the app snapshots the workspace");
        assert!(!actions.acp_turn_done);
        assert!(panel.is_busy() && panel.in_phone_turn());
        assert!(
            matches!(&panel.entries[0], Entry::User(t) if *t == format!("{PHONE} what's in TASKLIST.md?")),
            "the message is marked as typed on the phone"
        );
        // The reply streams like one to Kognit's own prompt.
        assert_eq!(panel.streaming_text, "Five open items.");

        // A usage report sent while the reply streams (no cost yet), with
        // a plan limit, does not end it; it fills the status bar's meter.
        tx.send(AcpEvent::Usage(crate::usage::Usage::new(
            900,
            200_000,
            None,
            Some(&serde_json::json!({ "_claude/rateLimit": {
                "status": "allowed_warning", "rateLimitType": "five_hour" }})),
        )))
        .unwrap();
        let actions = panel.poll_events();
        assert!(!actions.acp_turn_done && panel.in_phone_turn());
        let (usage, limits) = panel.usage();
        assert_eq!(usage.and_then(|u| u.context_percent()), Some(0));
        assert_eq!(limits.len(), 1);

        tx.send(AcpEvent::CycleEnded).unwrap();
        let actions = panel.poll_events();
        assert!(actions.acp_turn_done, "the end-of-turn review runs");
        assert!(!panel.is_busy() && !panel.in_phone_turn());
        assert!(panel
            .entries
            .iter()
            .any(|e| matches!(e, Entry::Assistant { text, .. } if text == "Five open items.")));
    }

    #[test]
    fn usage_reports_and_replays_do_not_start_or_end_turns() {
        let mut panel = ChatPanel::new();
        let (tx, rx) = mpsc::unbounded_channel::<AcpEvent>();
        panel.acp_rx = Some(rx);
        // Before `Ready`, a user message is a replayed one.
        tx.send(AcpEvent::UserText("earlier question".into()))
            .unwrap();
        let actions = panel.poll_events();
        assert!(!actions.acp_turn_started && !panel.is_busy());
        assert!(matches!(&panel.entries[0], Entry::User(t) if t == "earlier question"));
        // Kognit's own turn reports usage before its prompt is answered;
        // only `PromptDone` ends it.
        panel.acp_ready = true;
        panel.busy = true;
        tx.send(AcpEvent::CycleEnded).unwrap();
        let actions = panel.poll_events();
        assert!(!actions.acp_turn_done && panel.is_busy());
        // An agent that echoes Kognit's prompt (guide and all) adds nothing.
        panel.acp_last_shown = "fix the build".into();
        let before = panel.entries.len();
        tx.send(AcpEvent::UserText(
            "# Kognit's guide\n---\nfix the build".into(),
        ))
        .unwrap();
        panel.poll_events();
        assert_eq!(
            panel.entries.len(),
            before,
            "an echo is not a phone message"
        );
    }

    #[test]
    fn stop_ends_a_phone_turn_here_too() {
        let mut panel = ChatPanel::new();
        let (tx, rx) = mpsc::unbounded_channel::<AcpEvent>();
        panel.acp_rx = Some(rx);
        panel.acp_ready = true;
        tx.send(AcpEvent::UserText("run the tests".into())).unwrap();
        panel.poll_events();
        assert!(panel.in_phone_turn());
        // What the Stop button does besides asking the agent to cancel.
        panel.phone_turn_stopped = true;
        let actions = panel.poll_events();
        assert!(actions.acp_turn_done);
        assert!(!panel.is_busy() && !panel.in_phone_turn());
    }

    #[test]
    fn a_card_answered_on_another_device_closes() {
        let mut panel = ChatPanel::new();
        let (tx, rx) = interact::channel();
        panel.interact_rx = Some(rx);
        let (request, answer) = UserRequest::new(UserPrompt::Approve {
            action: "the agent wants to run".into(),
            detail: "touch /tmp/x".into(),
            remember_key: "acp:run".into(),
        });
        tx.send(request).unwrap();
        panel.poll_events();
        assert!(panel.pending_request.is_some(), "the card is up");
        // The agent withdrew the question: the user answered on the phone.
        drop(answer);
        panel.poll_events();
        assert!(panel.pending_request.is_none(), "the card went");
        assert!(panel
            .entries
            .iter()
            .any(|e| matches!(e, Entry::Info(t) if t.starts_with("Answered on another device"))));
    }

    #[test]
    fn slash_commands_are_told_from_paths_and_prose() {
        assert!(acp::is_slash_command("/remote-control"));
        assert!(acp::is_slash_command("  /remote-control Kognit  "));
        assert!(acp::is_slash_command("/compact keep the plan"));
        assert!(acp::is_slash_command("/plugin:command"));
        assert!(!acp::is_slash_command("/home/brad/notes.md"));
        assert!(!acp::is_slash_command("/remote-control\nand more"));
        assert!(!acp::is_slash_command("please run /remote-control"));
        assert!(!acp::is_slash_command("/"));
        assert!(!acp::is_slash_command("/2fast"));
    }
}
