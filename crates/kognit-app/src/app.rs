//! The top-level application state and layout.
//!
//! ```text
//! ┌──────────────────────── menu bar ────────────────────────┐
//! │ files │            editor / preview            │  chat   │
//! │ tree  │                                        │  panel  │
//! ├──────────────────────── status bar ──────────────────────┤
//! ```

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kognit_ai::{AnthropicProvider, ModelInfo, Provider};
use kognit_core::{Decision, DiffReview, Document, Edit};

use crate::chat::{AgentContext, Backend, ChatPanel, HeaderOptions};
use crate::config::{SavedLayout, Settings};
use crate::doc_tools::{CaretInfo, DocKey, FileChange, FsEvent, SelectionInfo};
use crate::file_tree::FileTree;
use crate::review::{review_ui, ReviewAction};
use crate::tabs::Tabs;
use crate::terminal::TerminalPanel;

// The Settings window lives in `src/app/settings_ui.rs`. Declaring the
// module here makes it a child of `app`, so its code may use KognitApp's
// private fields.
mod settings_ui;

/// The Node K at 32px for the title bar (drawn at 18px on screen).
const ICON_PNG: &[u8] = include_bytes!("../../../assets/icons/png/kognit_32.png");

/// F12 at work: where its answer comes, what was asked about (for the
/// status line), and where the cursor was (for Back).
struct DefinitionAsked {
    rx: std::sync::mpsc::Receiver<crate::lsp_assist::Definitions>,
    word: String,
    from: crate::nav::Place,
}

pub struct KognitApp {
    settings: Settings,
    rt: tokio::runtime::Runtime,
    provider: Option<Arc<dyn Provider>>,
    provider_error: Option<String>,
    /// Models the API says we can use, for the header dropdown.
    models: Vec<ModelInfo>,
    /// In-flight fetch of that list.
    models_rx: Option<tokio::sync::oneshot::Receiver<Result<Vec<ModelInfo>, String>>>,

    files: FileTree,
    /// The Files pane menu's dialog (a name to type, or delete's yes).
    files_prompt: Option<crate::files_menu::Prompt>,
    /// A pick from that menu, carried out after the panes are drawn: while
    /// they draw, the layout is lent out, so switching panes would be lost.
    files_menu_pick: Option<crate::files_menu::MenuAction>,
    /// The projects and files worked on (`history.rs`): the Welcome pane's
    /// lists.
    history: crate::history::History,
    welcome: crate::welcome::WelcomePane,
    /// A click on the Welcome pane, carried out after the panes are drawn
    /// (as `files_menu_pick`).
    welcome_pick: Option<crate::welcome::Action>,
    /// File ▸ New Project's window, while open.
    new_project: Option<crate::new_project::NewProjectDialog>,
    /// File ▸ Clone Repository's window, while open.
    clone_dialog: Option<crate::new_project::CloneDialog>,
    /// The tab the editor's tab strip last showed as active, so it scrolls
    /// to a newly active tab once rather than every frame.
    tab_strip_shown: Option<usize>,
    /// The open folder's tabs and chat as last written to its
    /// `.kognit/session.toml` (see `session.rs`).
    session: crate::session::FolderSession,
    /// The open documents; `editor` dereferences to the active one.
    editor: Tabs,
    chat: ChatPanel,

    show_settings: bool,
    /// Help ▸ About Kognit is open.
    show_about: bool,
    /// What is typed in the Open pane's filter box.
    open_filter: String,
    /// The Outline pane: the rows for the document in the editor, the
    /// text they were made from (as a hash, to know when to make them
    /// again), and its filter box.
    outline: Vec<crate::outline::Item>,
    outline_of: Option<(Option<PathBuf>, u64)>,
    outline_filter: String,
    /// Where the cursor has been, for Back and Forward (`nav.rs`).
    nav: crate::nav::NavHistory,
    /// Where the cursor was when the last frame began: the place a jump
    /// made during the frame leaves behind.
    nav_here: Option<crate::nav::Place>,
    /// The open folder's tools (the Tools menu), and when they were read:
    /// the files are read again after a moment, so an edit shows up.
    project_tools: Vec<crate::project_tools::ProjectTool>,
    project_tools_read: Option<(PathBuf, std::time::Instant)>,
    /// The tool behind the Run button (F5), read with the list.
    project_run: Option<crate::project_tools::ProjectTool>,
    /// Kognit's own web server for the folder, while it runs.
    web_server: Option<crate::web_server::WebServer>,
    /// Whether the folder looks like a web site (it has HTML), and when
    /// that was last looked at; the web server is offered only then.
    site_check: Option<(PathBuf, std::time::Instant, bool)>,
    /// Tools ▸ Add a tool… is open.
    tool_dialog: Option<ToolDialog>,
    /// Starting the open file's language server by itself (`auto_lsp.rs`).
    auto_lsp: crate::auto_lsp::AutoLsp,
    /// F12 asked where a name is defined; the answer comes from a thread.
    definition_asked: Option<DefinitionAsked>,
    /// The page the Settings window shows (not saved between runs).
    settings_page: settings_ui::Page,
    /// A tab the user asked to close while it had unsaved changes.
    pending_close: Option<usize>,
    /// Close all was asked for with unsaved files open: the question is up.
    pending_close_all: bool,
    /// The window was asked to close while tabs had unsaved changes.
    pending_quit: bool,
    /// The restart was asked for by the agent's `restart_kognit` tool:
    /// don't also ask about a review at the computer, where nobody may be.
    review_warning_waived: bool,
    /// The user chose to quit anyway; let the next close request through.
    quit_confirmed: bool,
    /// Open Folder or Close Folder was chosen while the agent was working
    /// or a review was open: the change waits for the user's answer.
    pending_folder: Option<FolderChange>,
    /// File ▸ Restart Kognit was chosen: the window is closing so that a
    /// new Kognit can start (see `restart.rs`). Cleared if the user cancels
    /// at the unsaved-changes question.
    restarting: bool,
    /// Last logged border diagnostic, so each change is logged once.
    resize_debug: String,
    palette: crate::palette::CommandPalette,
    /// The change currently on screen for Accept/Reject, which document it
    /// is for, and whether it is already applied (ACP) or a proposal (API).
    review: Option<(DocKey, DiffReview, bool)>,
    /// Files an ACP agent wrote during the current turn, for review when it ends.
    acp_changes: Vec<FileChange>,
    /// The pane arrangement; see `layout.rs`. Taken out of `self` while
    /// it is drawn, so the pane bodies can borrow the rest of the app.
    layout: egui_tiles::Tree<crate::layout::Pane>,
    terminal: TerminalPanel,
    /// ACP terminal id -> terminal session uid.
    acp_terminals: std::collections::HashMap<String, u64>,
    /// Agent-run command ids (terminal extension) seen so far, so each gets
    /// one header in the "Agent output" tab.
    acp_term_logs: std::collections::HashMap<String, crate::tasks::TaskId>,
    /// Tasks for the agent's own shell commands, by tool-call id; started
    /// when the tool call appears, so the clock covers the whole run.
    acp_cmd_tasks: std::collections::HashMap<String, crate::tasks::TaskId>,
    /// Every command running under Kognit, for the Tasks pane. Cloned into
    /// the tools (API) and fed by the ACP terminal handlers.
    tasks: crate::tasks::Tasks,
    tasks_view: crate::tasks::TasksView,
    /// Files the assistant changed, run by run, with review outcomes.
    changes: crate::changes::ChangesPane,
    /// The Memory pane: `.kognit/memory.md`'s notes.
    memory: crate::memory::MemoryPane,
    /// The To do pane: `TASKLIST.md`'s checklist.
    todo: crate::todo::TodoPane,
    /// The Git pane (beside Files): status, staging, commit, push.
    git: crate::git_pane::GitPane,
    /// The Code map pane, and the reading of the map in the background.
    code_map: crate::codemap_pane::CodeMapPane,
    /// The Search pane: find in files.
    search: crate::search_pane::SearchPane,
    /// The Web pane (beside the Editor): pages read as Markdown.
    web: crate::web_pane::WebPane,
    /// The MCP pane: what the agent does with Kognit's tools.
    mcp_pane: crate::mcp_pane::McpPane,
    usage_pane: crate::usage_pane::UsagePane,
    /// "Connect an assistant": pick the Claude API or an ACP agent.
    connect: crate::connect::ConnectDialog,
    /// The next review is shown even with auto-apply on: the user asked
    /// for it (Diff in the Changes pane).
    force_review: bool,
    /// A Run check from the Problems pane is in flight.
    check_running: bool,
    check_done: Option<std::sync::mpsc::Receiver<()>>,
    /// The project's test command as last looked up: the folder it is
    /// for, when, and the command (`None`: no way to run tests is known).
    test_command_read: Option<(PathBuf, std::time::Instant, Option<String>)>,
    /// What each shell tab is running, refreshed every frame.
    shell_jobs: Vec<crate::tasks::ShellJob>,
    acp_terminal_seq: u64,
    /// Files the agent said it would touch with its own tools this turn,
    /// keyed by resolved path, holding the text *before* it did. Diffed
    /// against the disk when the turn ends so the user still gets a review.
    acp_native_before: std::collections::HashMap<PathBuf, String>,
    /// Those of `acp_native_before` whose "before" is the user's unsaved
    /// text in the editor rather than the disk: git's view of the disk must
    /// not replace it (see `collect_native_edits`).
    acp_native_unsaved: std::collections::HashSet<PathBuf>,
    /// Git's view of the workspace when the current ACP turn began, so
    /// edits made with tools that name no file are still caught.
    acp_git_before: Option<crate::gitwatch::Snapshot>,
    /// Phone turns that ended while the screen was locked with the next
    /// turn's message already waiting (`ChatActions::acp_turn_queued`).
    /// Their review is held and joins the next turn's, so `acp_git_before`
    /// keeps the first of them until then. Zero otherwise.
    acp_turns_held: usize,
    /// Agents waiting for a command to finish.
    acp_waiters: Vec<(
        u64,
        tokio::sync::oneshot::Sender<Result<crate::acp::ExitInfo, String>>,
    )>,
    /// Command output from tools, mirrored into the terminal's log tab.
    output_log_tx: tokio::sync::mpsc::UnboundedSender<String>,
    output_log_rx: tokio::sync::mpsc::UnboundedReceiver<String>,
    problems_tx: tokio::sync::mpsc::UnboundedSender<(String, Vec<crate::shell::Diagnostic>)>,
    /// Edits an ACP agent proposes through Kognit's tools (MCP's
    /// `insert_at_cursor`), held for the review at the end of its turn.
    agent_edits_tx: tokio::sync::mpsc::UnboundedSender<FileChange>,
    agent_edits_rx: tokio::sync::mpsc::UnboundedReceiver<FileChange>,
    problems_rx: tokio::sync::mpsc::UnboundedReceiver<(String, Vec<crate::shell::Diagnostic>)>,
    bottom: crate::bottom::BottomPanel,
    /// Further changed documents waiting their turn.
    review_queue: VecDeque<FileChange>,
    /// How many files of this run have left the queue for review, the one
    /// on screen included. With the queue's length it gives the review's
    /// "File 2 of 3" line, so the user knows more are waiting.
    review_taken: usize,
    /// True while "Accept all files" or "Reject all files" goes through
    /// the queue: each file is then opened as a review (also when reviews
    /// are switched off in Settings), for the one decision to be applied
    /// to it.
    review_set_active: bool,
    /// "Reject all files" was clicked once and waits for its second click.
    reject_all_armed: bool,
    /// `review_key` of the review as it was last written to the session
    /// file: a different key now means there is something to write.
    review_key_saved: u64,
    /// Development aid: a prompt from `KOGNIT_DEV_PROMPT` to send on the
    /// first frame, so the chat pipeline can be exercised without typing
    /// (pair it with `tools/fake-claude.py`). Consumed once.
    dev_prompt: Option<String>,
    font_report: crate::fonts::FontReport,
    /// The inspector port is open (from the setting or the environment).
    /// It cannot be closed again without a restart.
    /// The port the inspector listens on, once it does (see
    /// `start_inspection`).
    inspection_port: Option<u16>,
    status: String,
    /// Holds off sleep while the "keep the computer awake" setting is on
    /// (dropping it lets go).
    sleep_block: Option<crate::keep_awake::SleepBlock>,
    /// The Remote Control window (link and QR code) is open.
    show_phone: bool,
    /// The name typed in View ▸ Layout's "Save as" box.
    layout_name: String,
}

impl KognitApp {
    pub fn new(cc: &eframe::CreationContext<'_>, start_path: Option<PathBuf>) -> Self {
        // Lets egui decode and show PNG/JPEG/SVG, used by the Markdown preview.
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let font_report = crate::fonts::install_fonts(&cc.egui_ctx);

        let settings = Settings::load();
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        let (output_log_tx, output_log_rx) = tokio::sync::mpsc::unbounded_channel();
        let (problems_tx, problems_rx) = tokio::sync::mpsc::unbounded_channel();
        let (agent_edits_tx, agent_edits_rx) = tokio::sync::mpsc::unbounded_channel();
        let layout = crate::layout::load(&settings.layout_json, crate::layout::Preset::CodeFirst);

        let mut app = Self {
            settings,
            rt,
            provider: None,
            provider_error: None,
            models: Vec::new(),
            models_rx: None,
            files: FileTree::default(),
            files_prompt: None,
            files_menu_pick: None,
            history: crate::history::History::default(),
            welcome: crate::welcome::WelcomePane::default(),
            welcome_pick: None,
            new_project: None,
            clone_dialog: None,
            tab_strip_shown: None,
            session: crate::session::FolderSession::default(),
            editor: Tabs::new(),
            chat: ChatPanel::new(),
            show_settings: false,
            show_about: false,
            open_filter: String::new(),
            outline: Vec::new(),
            outline_of: None,
            outline_filter: String::new(),
            nav: crate::nav::NavHistory::default(),
            nav_here: None,
            project_tools: Vec::new(),
            project_tools_read: None,
            web_server: None,
            site_check: None,
            project_run: None,
            tool_dialog: None,
            auto_lsp: Default::default(),
            definition_asked: None,
            settings_page: settings_ui::Page::default(),
            pending_close: None,
            pending_close_all: false,
            pending_folder: None,
            pending_quit: false,
            review_warning_waived: false,
            quit_confirmed: false,
            restarting: false,
            resize_debug: String::new(),
            palette: crate::palette::CommandPalette::default(),
            review: None,
            acp_changes: Vec::new(),
            layout,
            terminal: TerminalPanel::default(),
            acp_terminals: std::collections::HashMap::new(),
            acp_term_logs: std::collections::HashMap::new(),
            acp_cmd_tasks: std::collections::HashMap::new(),
            tasks: crate::tasks::Tasks::default(),
            tasks_view: crate::tasks::TasksView::default(),
            changes: crate::changes::ChangesPane::default(),
            memory: crate::memory::MemoryPane::default(),
            todo: crate::todo::TodoPane::default(),
            git: crate::git_pane::GitPane::default(),
            code_map: crate::codemap_pane::CodeMapPane::default(),
            search: crate::search_pane::SearchPane::default(),
            web: crate::web_pane::WebPane::default(),
            mcp_pane: crate::mcp_pane::McpPane::default(),
            usage_pane: crate::usage_pane::UsagePane::default(),
            connect: crate::connect::ConnectDialog::default(),
            force_review: false,
            check_running: false,
            check_done: None,
            test_command_read: None,
            shell_jobs: Vec::new(),
            acp_terminal_seq: 0,
            acp_native_before: std::collections::HashMap::new(),
            acp_native_unsaved: std::collections::HashSet::new(),
            acp_git_before: None,
            acp_turns_held: 0,
            acp_waiters: Vec::new(),
            output_log_tx,
            output_log_rx,
            problems_tx,
            agent_edits_tx,
            agent_edits_rx,
            problems_rx,
            bottom: crate::bottom::BottomPanel::default(),
            review_queue: VecDeque::new(),
            review_taken: 0,
            review_set_active: false,
            reject_all_armed: false,
            review_key_saved: 0,
            dev_prompt: std::env::var("KOGNIT_DEV_PROMPT")
                .ok()
                .filter(|p| !p.is_empty()),
            font_report,
            // `EGUI_INSPECTION` opened it already, perhaps on a port of
            // its own (the test copy's 5720).
            inspection_port: egui_inspection::bind_addr_from_env()
                .map(|addr| port_of(&addr).unwrap_or(INSPECTOR_PORT)),
            status: String::new(),
            sleep_block: None,
            show_phone: false,
            layout_name: String::new(),
        };
        if app.settings.inspection && app.inspection_port.is_none() {
            app.start_inspection(&cc.egui_ctx);
        }
        app.rebuild_provider();
        app.chat.set_wake(cc.egui_ctx.clone());
        app.apply_keep_awake();
        // A first start with nothing set up opens the connect window, once.
        if !app.settings.connect_seen && app.provider.is_none() {
            app.connect.show(&app.rt);
            app.settings.connect_seen = true;
            let _ = app.settings.save();
        }

        app.history = crate::history::History::load(&app.settings.recent_folders);
        match start_path {
            // `kognit <folder>`: that folder, with its own tabs and chat.
            Some(p) if p.is_dir() => app.enter_folder(p, &cc.egui_ctx),
            Some(p) if p.is_file() => {
                if let Some(parent) = p.parent() {
                    app.open_folder(parent.to_path_buf());
                }
                app.open_file(p);
            }
            // With "Show Welcome at start-up" ticked, no project opens:
            // the Welcome pane lists them. Otherwise the last one comes
            // back, and with none to come back to, Welcome shows anyway.
            _ => {
                let last = app.settings.last_workspace.clone().filter(|ws| ws.is_dir());
                match last {
                    Some(ws) if !app.settings.show_welcome => {
                        app.enter_folder(ws, &cc.egui_ctx)
                    }
                    _ => crate::layout::activate(&mut app.layout, crate::layout::Pane::Welcome),
                }
            }
        }
        app
    }

    /// Open `path` and bring back what was open in it: its tabs and its
    /// chat, from the folder's own session file. At start-up and after
    /// File ▸ Open Folder alike.
    fn enter_folder(&mut self, path: PathBuf, ctx: &egui::Context) {
        self.open_folder(path);
        let Some(root) = self.files.root().map(PathBuf::from) else {
            return;
        };
        self.session = crate::session::FolderSession::load(&root, &self.settings);
        self.restore_tabs();
        let stale_reviews = self.restore_pending_reviews(&root);
        let reopened = self.reopen_last_chat(ctx);
        if !reopened && self.settings.remote_control {
            // Nothing to reopen, but the user wants to be reachable from
            // the phone: start the agent now, and it turns Remote Control
            // on.
            self.sync_chat_settings();
            let agent = self.agent_context();
            self.chat.start_agent(ctx, &agent);
        }
        let restored = self.review_waiting();
        if restored > 0 {
            self.chat.info(format!(
                "The review that was open in this folder is back: {restored} changed \
                 file(s) waiting, with the changes marked as you left them."
            ));
            self.status = format!("Review restored: {restored} file(s) waiting");
        }
        if stale_reviews > 0 {
            self.chat.info(format!(
                "{stale_reviews} file(s) of the saved review were left out: the file has \
                 changed since. It is as it is on disk now; `git diff` shows what is in it."
            ));
        }
        // The session file now says what is really waiting (what was left
        // out is gone from it).
        self.review_key_saved = 0;
        self.sync_saved_reviews();
    }

    /// Reopen the files that were open in this folder last time (missing
    /// ones are skipped).
    fn restore_tabs(&mut self) {
        let files = self.session.open_files.clone();
        for p in files.iter().filter(|p| p.is_file()) {
            if let Err(e) = self.editor.open(p) {
                tracing::warn!("{e}");
            }
        }
        if let Some(active) = self.session.active_file.clone() {
            if let Some(i) = self.editor.find(&active) {
                self.editor.set_active(i);
            }
        }
    }

    /// Once a folder is open (at start-up, or after File ▸ Open Folder):
    /// reopen the chat that was open when this folder was last open; each
    /// folder has its own. At start-up this runs before the window first
    /// draws, so it works when Kognit is restarted
    /// while the screen is locked (from the phone, with `restart_kognit`):
    /// the agent starts, loads the session and turns Remote Control on, all
    /// without the window.
    /// Returns whether there was a chat to reopen.
    fn reopen_last_chat(&mut self, ctx: &egui::Context) -> bool {
        let (chat_id, acp_session) = (
            self.session.chat_id.clone(),
            self.session.acp_session.clone(),
        );
        if self.files.root().is_none() || (chat_id.is_none() && acp_session.is_none()) {
            return false;
        }
        self.sync_chat_settings();
        let agent = self.agent_context();
        self.chat.reopen(chat_id, acp_session, &agent);
        // Kognit's tools get the editor's state now rather than at the first
        // turn, which might come from the phone before the window has drawn.
        self.chat.set_tool_context(ctx, &agent);
        true
    }

    /// Turn Remote Control on or off (the palette's commands, the phone
    /// window's button). A reason it cannot goes to the status bar.
    fn switch_remote_control(&mut self, ctx: &egui::Context, on: bool) {
        let name = self.settings.remote_control_name(self.files.root());
        let agent = self.agent_context();
        if let Err(e) = self.chat.switch_remote_control(ctx, &agent, on, &name) {
            self.status = e;
        }
    }

    /// The Remote Control window, opened from the status bar's phone: the
    /// link, a QR code to scan with the phone, and a way to turn it off.
    fn phone_window(&mut self, ctx: &egui::Context) {
        if !self.show_phone {
            return;
        }
        let Some(link) = self.chat.remote_control_link().map(str::to_owned) else {
            self.show_phone = false; // it went off meanwhile
            return;
        };
        let mut open = true;
        let mut turn_off = false;
        egui::Window::new("Remote Control")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            // Just above the status bar's right end, where the phone is.
            .anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -36.0])
            .show(ctx, |ui| {
                ui.label("Continue this conversation in the Claude app on your phone, or at claude.ai/code.");
                if link.is_empty() {
                    ui.weak("The agent gave no link: look for the session by its name in the Claude app.");
                } else {
                    ui.horizontal(|ui| {
                        ui.hyperlink(&link);
                        if ui.button("Copy").clicked() {
                            ui.ctx().copy_text(link.clone());
                        }
                    });
                    ui.add_space(6.0);
                    crate::phone::qr_code(ui, &link, 4.0);
                    ui.weak("Scan it with the phone's camera.");
                }
                ui.add_space(6.0);
                if ui.button("Turn off").clicked() {
                    turn_off = true;
                }
            });
        if turn_off {
            self.switch_remote_control(ctx, false);
            open = false;
        }
        self.show_phone = open;
    }

    /// Keep the folder's note of the open chat current (each frame), so
    /// the next start reopens it: a restart asked for while the window is
    /// not drawing finds it on disk already. Saved only when it changes.
    /// An empty chat (New chat) clears the note: nothing to reopen.
    fn remember_open_chat(&mut self) {
        let (chat_id, acp_session) = self.chat.open_chat();
        if chat_id != self.session.chat_id || acp_session != self.session.acp_session {
            self.session.chat_id = chat_id;
            self.session.acp_session = acp_session;
            self.write_session();
        }
    }

    /// Write the open folder's session to its `.kognit/`. With no folder
    /// open there is nowhere to keep it, and nothing is remembered.
    fn write_session(&mut self) {
        if let Some(root) = self.files.root() {
            if let Err(e) = self.session.save(root) {
                tracing::warn!("could not save the session: {e}");
            }
        }
    }

    /// Pass the chat panel the settings it works by. Each frame, since the
    /// Settings window can change them at any time, and once more before
    /// the chat is reopened at start-up.
    fn sync_chat_settings(&mut self) {
        self.chat.set_auto_approve(self.settings.auto_approve_tools);
        self.chat.set_saved_options(&self.settings.agent_options);
        self.chat.set_max_turns(self.settings.max_turns);
        self.chat.set_backend(
            Backend::from_setting(&self.settings.backend),
            &self.settings.acp_command,
        );
        self.chat
            .set_store_dir(crate::chats::store_dir(self.files.root()));
        self.chat
            .set_workspace(self.files.root().map(PathBuf::from));
        // `bool::then` gives `Some(name)` when the setting is on, else `None`.
        let remote_control = self
            .settings
            .remote_control
            .then(|| self.settings.remote_control_name(self.files.root()));
        self.chat.set_remote_control(remote_control);
    }

    /// Hold off sleep, or stop holding it off, to match the setting.
    fn apply_keep_awake(&mut self) {
        match (self.settings.keep_awake, self.sleep_block.is_some()) {
            (true, false) => match crate::keep_awake::SleepBlock::start() {
                Ok(block) => self.sleep_block = Some(block),
                Err(e) => self.status = e,
            },
            // Dropping the block lets go of the lock.
            (false, true) => self.sleep_block = None,
            _ => {}
        }
    }

    /// Remember which tabs are open in this folder for next time.
    fn save_session(&mut self) {
        let open = self.editor.open_paths();
        let active = self.editor.doc.path().map(PathBuf::from);
        if open != self.session.open_files || active != self.session.active_file {
            self.session.open_files = open;
            self.session.active_file = active;
            self.write_session();
        }
    }

    /// A number that changes whenever the review to be saved does: which
    /// files wait, and how each change of the one on screen is marked.
    /// The texts are not hashed, only their lengths: comparing megabytes
    /// on every frame is what this number is there to avoid.
    fn review_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        if let Some((path, review, applied)) = &self.review {
            (path, applied, review.before().len(), review.after().len()).hash(&mut hasher);
            for hunk in &review.hunks {
                // An enum has no `Hash` of its own here; its number does.
                (hunk.decision as u8).hash(&mut hasher);
            }
        }
        for change in &self.review_queue {
            (
                &change.path,
                change.applied,
                change.before.len(),
                change.after.len(),
            )
                .hash(&mut hasher);
        }
        (self.review_queue.len(), self.review_taken).hash(&mut hasher);
        hasher.finish()
    }

    /// Write the review to the folder's session file if it has changed
    /// since it was last written (a change marked, a file finished, a new
    /// one queued). Called every frame; it costs a hash unless there is
    /// something to write.
    fn sync_saved_reviews(&mut self) {
        let key = self.review_key();
        if key != self.review_key_saved {
            self.session.pending_reviews = self.pending_reviews_snapshot();
            self.write_session();
            self.review_key_saved = key;
        }
    }

    /// How many of the files waiting for review would not come back after
    /// a restart: a document with no file, or one too large to keep in
    /// the session file. Those are what a question before closing is for.
    fn reviews_not_saved(&self) -> usize {
        let saved = self.pending_reviews_snapshot();
        let kept = usize::from(saved.current.is_some()) + saved.queued.len();
        self.review_waiting().saturating_sub(kept)
    }

    /// The review as it is saved: the file on screen with its marks, and
    /// the files waiting behind it.
    fn pending_reviews_snapshot(&self) -> crate::session::PendingReviews {
        use crate::session::{PendingReview, PendingReviews, ReviewDecision as SavedDecision};

        // Both texts of a file go into the session file: past this size
        // it is not kept, and that review is lost with a restart as all
        // of them used to be.
        const MAX_BYTES: usize = 2 * 1024 * 1024;
        let fits = |before: &str, after: &str| before.len() + after.len() <= MAX_BYTES;
        let current = self.review.as_ref().and_then(|(path, review, applied)| {
            if !fits(review.before(), review.after()) {
                return None;
            }
            Some(PendingReview {
                path: path.clone()?,
                before: review.before().to_owned(),
                after: review.after().to_owned(),
                applied: *applied,
                decisions: Some(
                    review
                        .hunks
                        .iter()
                        .map(|hunk| match hunk.decision {
                            Decision::Pending => SavedDecision::Pending,
                            Decision::Accepted => SavedDecision::Accepted,
                            Decision::Rejected => SavedDecision::Rejected,
                        })
                        .collect(),
                ),
            })
        });
        let queued = self
            .review_queue
            .iter()
            .filter(|change| fits(&change.before, &change.after))
            .filter_map(|change| {
                Some(PendingReview {
                    path: change.path.clone()?,
                    before: change.before.clone(),
                    after: change.after.clone(),
                    applied: change.applied,
                    decisions: None,
                })
            })
            .collect();
        PendingReviews {
            taken: if current.is_some() {
                self.review_taken
            } else {
                0
            },
            current,
            queued,
        }
    }

    /// Restore only file-backed entries whose expected version is still on
    /// disk. A changed file is left alone and omitted from the queue.
    fn restore_pending_reviews(&mut self, root: &Path) -> usize {
        use crate::session::ReviewDecision as SavedDecision;

        let saved = self.session.pending_reviews.clone();
        let had_current = saved.current.is_some();
        let taken = saved.taken;
        let mut stale = 0;
        let mut valid = VecDeque::new();
        for item in saved.current.into_iter().chain(saved.queued) {
            if !item.matches_disk(root) {
                stale += 1;
                continue;
            }
            let mut review = DiffReview::new(item.before.clone(), item.after.clone());
            if review.is_empty() {
                stale += 1;
                continue;
            }
            if let Some(decisions) = &item.decisions {
                if decisions.len() != review.hunks.len() {
                    stale += 1;
                    continue;
                }
                for (hunk, decision) in review.hunks.iter_mut().zip(decisions) {
                    hunk.decision = match decision {
                        SavedDecision::Pending => Decision::Pending,
                        SavedDecision::Accepted => Decision::Accepted,
                        SavedDecision::Rejected => Decision::Rejected,
                    };
                }
            }
            valid.push_back((item, review));
        }

        self.review_queue.clear();
        self.review = None;
        self.review_taken = 0;
        while let Some((item, mut review)) = valid.pop_front() {
            let change = FileChange {
                path: Some(item.path.clone()),
                before: item.before,
                after: item.after,
                applied: item.applied,
            };
            if self.editor.open(&item.path).is_err() {
                stale += 1;
                continue;
            }
            let Some(index) = self.editor.find(&item.path) else {
                stale += 1;
                continue;
            };
            self.editor.set_active(index);
            let expected = if item.applied {
                &change.after
            } else {
                &change.before
            };
            if self.editor.doc.text() != *expected {
                stale += 1;
                continue;
            }
            // A file whose marks were not saved (it was waiting, not on
            // screen) starts as any review does: an agent's own edits
            // accepted until rejected, a proposal undecided. Starting an
            // agent's edits as undecided would have Finish revert them.
            if item.decisions.is_none() && item.applied {
                review.set_all(Decision::Accepted);
            }
            self.review = Some((change.path.clone(), review, change.applied));
            self.review_taken = if had_current { taken.max(1) } else { 1 };
            self.review_queue
                .extend(valid.into_iter().map(|(queued, _)| FileChange {
                    path: Some(queued.path),
                    before: queued.before,
                    after: queued.after,
                    applied: queued.applied,
                }));
            let mut restored_changes = vec![change];
            restored_changes.extend(self.review_queue.iter().cloned());
            self.changes
                .record_run("Restored review", &restored_changes);
            crate::layout::activate(&mut self.layout, crate::layout::Pane::Editor);
            return stale;
        }
        stale
    }

    /// Close tab `i`, asking first if it has unsaved changes.
    fn request_close_tab(&mut self, i: usize) {
        match self.editor.pane_mut(i) {
            Some(p) if p.doc.is_dirty() => self.pending_close = Some(i),
            Some(_) => {
                self.editor.close(i);
                self.save_session();
            }
            None => {}
        }
    }

    /// Close every open file. With unsaved changes in any, ask first
    /// (`unsaved_changes_dialog`); otherwise close them at once.
    fn request_close_all(&mut self) {
        if self.editor.dirty().is_empty() {
            let n = self.editor.panes().count();
            self.editor.close_all();
            self.status = format!("Closed {n} file(s)");
            self.save_session();
        } else {
            self.pending_close_all = true;
        }
    }

    /// (Re)create the LLM client from settings. Cheap; called after Settings save.
    fn rebuild_provider(&mut self) {
        self.provider = None;
        self.provider_error = None;
        match self.settings.anthropic_config() {
            None => self.provider_error = Some("No API key configured".into()),
            Some(cfg) => match AnthropicProvider::new(cfg) {
                Ok(p) => self.provider = Some(Arc::new(p)),
                Err(e) => self.provider_error = Some(e.to_string()),
            },
        }
        if self.models.is_empty() {
            self.fetch_models();
        }
    }

    /// Ask the API which models exist, in the background. The answer arrives
    /// through a one-shot channel that `poll_models` checks each frame.
    fn fetch_models(&mut self) {
        let Some(provider) = self.provider.clone() else {
            return;
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.models_rx = Some(rx);
        self.rt.spawn(async move {
            let result = provider.list_models().await.map_err(|e| e.to_string());
            let _ = tx.send(result);
        });
    }

    fn poll_models(&mut self) {
        let Some(rx) = &mut self.models_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(mut models)) => {
                models.retain(|m| m.id.starts_with("claude"));
                self.models = models;
                self.models_rx = None;
            }
            Ok(Err(e)) => {
                tracing::warn!("could not list models: {e}");
                self.models_rx = None;
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {}
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => self.models_rx = None,
        }
    }

    /// The user picked a model or effort in the chat header.
    fn apply_header_action(&mut self, action: crate::chat::HeaderAction) {
        let mut changed = false;
        if let Some(model) = action.model {
            self.settings.model = model;
            changed = true;
        }
        if let Some(effort) = action.effort {
            self.settings.effort = effort;
            changed = true;
        }
        if action.open_connect {
            self.connect.show(&self.rt);
        }
        if let Some(command) = action.acp_command {
            // The user resumed a Claude Code session while another agent
            // was set; the chat has already switched, so keep it switched.
            self.settings.acp_command = command;
            self.status = "Agent: Claude Code (to resume a Claude Code session)".into();
            changed = true;
        }
        if let Some(backend) = action.backend {
            self.settings.backend = backend.as_setting().to_owned();
            if let Err(e) = self.settings.save() {
                tracing::warn!("could not save settings: {e}");
            }
            self.status = format!("Backend: {}", backend.label());
        }
        if changed {
            if let Err(e) = self.settings.save() {
                tracing::warn!("could not save settings: {e}");
            }
            self.rebuild_provider();
            self.status = format!(
                "Model: {} at {} effort",
                self.settings.model, self.settings.effort
            );
        }
    }

    fn open_folder(&mut self, path: PathBuf) {
        // Turn "." or "../foo" into a full path so the label is meaningful
        // and the saved workspace survives a change of working directory.
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        // Make `.kognit/` and its gitignore line now rather than on first
        // use, and say so: an unexplained dirty `.gitignore` is the kind of
        // thing a careful agent stops to investigate.
        match crate::workspace::ensure_kognit_dir(&path) {
            Ok(true) => {
                self.status =
                    "Added .kognit/ to this repository's .gitignore (not committed)".into();
                self.chat.note(
                    "Kognit added `.kognit/` to the workspace `.gitignore` (uncommitted); \
                     commit it whenever convenient.",
                );
            }
            Ok(false) => {}
            Err(e) => tracing::warn!("could not prepare .kognit/: {e}"),
        }
        // Finished commands belong to the folder they ran in; running
        // ones stay listed so they can still be stopped.
        self.tasks.clear_finished();
        self.changes.clear();
        self.files.set_root(path.clone());
        crate::config::remember_folder(&mut self.settings.recent_folders, &path);
        self.history.opened(&path, crate::timefmt::unix_now());
        self.history.save();
        self.settings.last_workspace = Some(path);
        if let Err(e) = self.settings.save() {
            tracing::warn!("could not save settings: {e}");
        }
    }

    /// The user asked for another folder, or for none (the File menu, the
    /// palette). A chat belongs to its folder, so the one on screen ends
    /// with it; if that would cut off a running turn, leave pending reviews,
    /// or carry running background jobs into another folder, ask first.
    fn request_folder(&mut self, change: FolderChange, ctx: &egui::Context) {
        // Canonical paths make "is this the open folder?" a plain comparison.
        let change = match change {
            FolderChange::Open(p) => FolderChange::Open(std::fs::canonicalize(&p).unwrap_or(p)),
            FolderChange::Close => FolderChange::Close,
        };
        match &change {
            // Already open: just read it again, and leave the chat alone.
            FolderChange::Open(p) if self.files.root() == Some(p.as_path()) => {
                self.files.refresh();
            }
            FolderChange::Close if self.files.root().is_none() => {}
            // A running turn is cut off, and a review that cannot be
            // saved is lost: ask first.
            _ if self.chat.is_busy() || self.reviews_not_saved() > 0 => {
                self.pending_folder = Some(change);
            }
            _ => {
                // Background commands lose nothing: they run on, listed
                // in Tasks. Worth a line, not a question.
                let running = self.tasks.running_backgrounds().len();
                self.change_folder(change, ctx);
                if running > 0 {
                    self.status = format!(
                        "{running} background command(s) from the other folder keep running (Tasks pane)"
                    );
                }
            }
        }
    }

    /// Leave the open folder for another one, or for none. The chat is
    /// saved and noted in this folder's session file with its tabs, its
    /// agent is stopped (it runs in this folder), and the saved tabs are
    /// closed; tabs with unsaved changes stay open so nothing is lost. The
    /// new folder's own tabs and chat then come back as at start-up.
    fn change_folder(&mut self, change: FolderChange, ctx: &egui::Context) {
        // 1. Bring this folder's session file up to date, for when the
        //    folder is opened again.
        self.chat.save_now();
        self.remember_open_chat();
        self.save_session();
        self.sync_saved_reviews();
        // A language server knows one project: the old folder's is done.
        crate::lsp::stop_for_other_folders(match &change {
            FolderChange::Open(path) => Some(path.as_path()),
            FolderChange::Close => None,
        });
        // 2. Take what belongs to the old folder off the screen: a review
        //    (saved just now, and back when the folder is opened again)
        //    and the notes kept for the turn's review.
        self.review = None;
        self.review_queue.clear();
        self.review_taken = 0;
        self.acp_changes.clear();
        self.acp_native_before.clear();
        self.acp_native_unsaved.clear();
        self.acp_git_before = None;
        self.acp_turns_held = 0;
        // 3. End the chat and its agent. `clear`, not `new_chat`: the latter
        //    may ask for a new agent, and `enter_folder` decides that.
        self.chat.clear();
        self.editor.close_all_saved();
        // The places Back would return to are in the folder being left.
        self.nav.clear();
        self.nav_here = None;
        // 4. The new folder, with its own tabs and chat; or none.
        match change {
            FolderChange::Open(path) => self.enter_folder(path, ctx),
            FolderChange::Close => {
                self.tasks.clear_finished();
                self.changes.clear();
                self.files.clear_root();
                self.session = crate::session::FolderSession::default();
                self.settings.last_workspace = None;
                self.status = "Folder closed".into();
                crate::layout::activate(&mut self.layout, crate::layout::Pane::Welcome);
                if let Err(e) = self.settings.save() {
                    tracing::warn!("could not save settings: {e}");
                }
            }
        }
    }

    /// The question `request_folder` leaves before stopping a turn, leaving
    /// pending reviews, or carrying background jobs into another folder.
    fn folder_dialog(&mut self, ctx: &egui::Context) {
        let Some(change) = self.pending_folder.clone() else {
            return;
        };
        let (title, go) = match change {
            FolderChange::Open(_) => ("Open another folder?", "Open it anyway"),
            FolderChange::Close => ("Close this folder?", "Close it anyway"),
        };
        let jobs = self.tasks.running_backgrounds();
        let mut decision: Option<bool> = None; // Some(true)=go on, Some(false)=stay
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                if self.chat.is_busy() {
                    ui.label(format!(
                        "{} is still working in this folder. Leaving the folder stops it.",
                        self.chat.speaker()
                    ));
                }
                let lost = self.reviews_not_saved();
                if lost > 0 {
                    ui.label(review_warning(lost, "Leaving this folder"));
                }
                if !jobs.is_empty() {
                    ui.label(background_jobs_warning(
                        &jobs,
                        "They keep running, and stay in the Tasks pane.",
                    ));
                }
                ui.horizontal(|ui| {
                    if ui.button(go).clicked() {
                        decision = Some(true);
                    }
                    if ui.button("Stay here").clicked() {
                        decision = Some(false);
                    }
                });
            });
        match decision {
            Some(true) => {
                self.pending_folder = None;
                self.change_folder(change, ctx);
            }
            Some(false) => self.pending_folder = None,
            None => {}
        }
    }

    /// Show `path` in a tab: the existing one if it is open, else a new one.
    fn open_file(&mut self, path: PathBuf) {
        // Canonical paths make "is this the same file?" a plain comparison.
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        let existed = path.exists();
        // The Editor may be a tab behind another pane; opening a file is a
        // request to see it.
        crate::layout::activate(&mut self.layout, crate::layout::Pane::Editor);
        match self.editor.open(&path) {
            Ok(true) => self.status = format!("Switched to {}", path.display()),
            Ok(false) if existed => self.status = format!("Opened {}", path.display()),
            // A file Claude asked to create: empty until saved.
            Ok(false) => self.status = format!("New file {}", path.display()),
            Err(e) => self.status = e,
        }
        // Into the Welcome pane's recent files; Kognit's own (the How to…
        // guide, kept beside the settings) are not the user's work.
        let own = dirs::config_dir().is_some_and(|c| path.starts_with(c.join("kognit")));
        if path.is_file() && !own {
            self.history.opened_file(&path);
            self.history.save();
        }
        self.save_session();
    }

    fn current_doc_key(&self) -> DocKey {
        self.editor.doc.path().map(PathBuf::from)
    }

    fn agent_context(&self) -> AgentContext {
        let caret = self.editor.caret;
        let selection = caret.selection.and_then(|(start, end)| {
            let text = self.editor.selected_text()?;
            Some(SelectionInfo {
                start,
                end,
                start_line: self.editor.line_of(start),
                // `end` is one past the last selected char; look at the char before it.
                end_line: self.editor.line_of(end.saturating_sub(1).max(start)),
                text,
            })
        });
        let root = self.files.root().map(PathBuf::from);
        // Re-read each send so edits to KOGNIT.md or the memory file apply
        // immediately. Both are small, capped files.
        let instructions = root
            .as_deref()
            .and_then(crate::workspace::load_instructions);
        let memory = root.as_deref().and_then(crate::workspace::load_memory);
        let todo = root.as_deref().and_then(crate::todo::open_items);
        AgentContext {
            workspace_root: root,
            doc_path: self.current_doc_key(),
            doc_text: self.editor.doc.text().to_owned(),
            doc_title: self.editor.doc.title(),
            open_buffers: self.editor.background_buffers(),
            show_thinking: self.settings.show_thinking,
            caret: CaretInfo {
                cursor: caret.cursor,
                cursor_line: self.editor.line_of(caret.cursor),
                selection,
            },
            instructions,
            memory,
            todo,
            output_log: Some(self.output_log_tx.clone()),
            tasks: Some(self.tasks.clone()),
            problems: Some(self.problems_tx.clone()),
            agent_edits: Some(self.agent_edits_tx.clone()),
            inspection: self.inspection_port,
        }
    }

    /// The Tasks row for output arriving under terminal id `id`. The
    /// adapter's terminal ids are the tool-call ids in practice; failing
    /// that, the newest running agent command without output yet takes it;
    /// failing that, a row of its own.
    fn task_for_terminal(&mut self, id: &str, title: Option<&str>) -> crate::tasks::TaskId {
        if let Some(t) = self.acp_term_logs.get(id) {
            return *t;
        }
        let linked: std::collections::HashSet<_> = self.acp_term_logs.values().copied().collect();
        let task = self
            .acp_cmd_tasks
            .get(id)
            .copied()
            .or_else(|| {
                self.tasks
                    .running_of(crate::tasks::Source::AcpOwn)
                    .into_iter()
                    .rev()
                    .find(|t| !linked.contains(t))
            })
            .unwrap_or_else(|| {
                self.tasks.start(
                    title.unwrap_or("agent command"),
                    crate::tasks::Source::AcpOwn,
                )
            });
        self.acp_term_logs.insert(id.to_owned(), task);
        let name = self
            .tasks
            .command_of(task)
            .unwrap_or_else(|| "agent command".into());
        self.terminal.log_agent_output(&format!("$ {name}\n"));
        task
    }

    /// Flip one boolean setting and save.
    fn toggle_setting(&mut self, field: impl Fn(&mut Settings) -> &mut bool) {
        let slot = field(&mut self.settings);
        *slot = !*slot;
        if let Err(e) = self.settings.save() {
            tracing::warn!("could not save settings: {e}");
        }
    }

    /// Forget every remembered panel size, scroll position and collapsed
    /// state. The way back when a panel has been dragged somewhere silly.
    fn reset_layout(&mut self, ctx: &egui::Context) {
        ctx.memory_mut(|m| m.data.clear());
        self.apply_preset(crate::layout::Preset::CodeFirst);
    }

    /// Switch to one of the shipped arrangements and remember it.
    fn apply_preset(&mut self, preset: crate::layout::Preset) {
        self.layout = crate::layout::preset(preset);
        self.settings.layout_json = crate::layout::save(&self.layout);
        if let Err(e) = self.settings.save() {
            tracing::warn!("could not save settings: {e}");
        }
    }

    /// View ▸ Layout ▸ Save: keep the current arrangement under `name`,
    /// replacing one saved under the same name.
    fn save_layout_as(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let json = crate::layout::save(&self.layout);
        match self
            .settings
            .saved_layouts
            .iter_mut()
            .find(|l| l.name == name)
        {
            Some(old) => old.json = json,
            None => self.settings.saved_layouts.push(SavedLayout {
                name: name.to_owned(),
                json,
            }),
        }
        self.status = format!("Saved the layout as \u{201c}{name}\u{201d}");
        if let Err(e) = self.settings.save() {
            tracing::warn!("could not save settings: {e}");
        }
    }

    /// Switch to a layout saved by name, and remember it as the current one.
    fn restore_layout(&mut self, name: &str, json: &str) {
        self.status = format!("Layout \u{201c}{name}\u{201d}");
        // `load` fills in any pane added to Kognit since it was saved.
        self.layout = crate::layout::load(json, crate::layout::Preset::CodeFirst);
        self.settings.layout_json = crate::layout::save(&self.layout);
        if let Err(e) = self.settings.save() {
            tracing::warn!("could not save settings: {e}");
        }
    }

    fn toggle_terminal(&mut self, ctx: &egui::Context) {
        self.settings.terminal_open = !self.settings.terminal_open;
        if self.settings.terminal_open && self.terminal.sessions.is_empty() {
            let root = self.files.root().map(PathBuf::from);
            if let Err(e) = self.terminal.open_shell(root.as_deref(), ctx) {
                self.status = e;
            }
        }
        if let Err(e) = self.settings.save() {
            tracing::warn!("could not save settings: {e}");
        }
    }

    /// Open `path`, or ask first if the current document has unsaved changes.
    /// Open a file the user picked. With tabs there is nothing to ask: the
    /// current document keeps its unsaved text in its own tab.
    fn request_open_file(&mut self, path: PathBuf) {
        self.open_file(path);
    }

    /// The menus, either in the system-decorated window's own top panel or
    /// inside Kognit's title bar.
    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        if self.settings.custom_title_bar {
            self.title_bar(ui);
            return;
        }
        let p = crate::theme::palette(ui.ctx());
        egui::Panel::top("menu")
            .frame(
                egui::Frame::NONE
                    .fill(p.raised)
                    .inner_margin(egui::Margin::symmetric(6, 4)),
            )
            .show_separator_line(false)
            .show(ui, |ui| self.menus(ui));
    }

    /// Kognit's own title bar: menus on the left, the window title in the
    /// middle, minimise / maximise / close on the right. The empty parts
    /// drag the window and a double click toggles maximised, through egui's
    /// viewport commands (winit does the real work on X11 and Wayland).
    fn title_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = crate::theme::palette(&ctx);
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        egui::Panel::top("title_bar")
            .exact_size(36.0)
            .frame(egui::Frame::NONE.fill(p.raised))
            .show_separator_line(false)
            .show(ui, |ui| {
                let rect = ui.max_rect();
                // Registered first, so every widget drawn after it sits on
                // top and wins clicks; the bare background is left to drag.
                let bar = ui.interact(
                    rect,
                    egui::Id::unique("kognit_title_bar_drag"),
                    egui::Sense::click_and_drag(),
                );
                if bar.double_clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                } else if bar.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    Self::release_pointer(&ctx);
                }
                // Three regions laid out by hand: menus | title | buttons.
                // Explicit rectangles, because nested horizontal layouts do
                // not reserve room for each other and the pieces overlapped.
                let btn = egui::vec2(34.0, 28.0);
                let buttons_left = rect.right() - 6.0 - 3.0 * btn.x;
                // The app icon at the far left, 18px, then the menus.
                let icon_size = 18.0;
                let icon_rect = egui::Rect::from_center_size(
                    egui::pos2(rect.left() + 8.0 + icon_size / 2.0, rect.center().y),
                    egui::vec2(icon_size, icon_size),
                );
                // `from_bytes` registers the compiled-in PNG under a URI the
                // image loader caches, so it is decoded once.
                ui.put(
                    icon_rect,
                    egui::Image::from_bytes("bytes://kognit-icon-32.png", ICON_PNG)
                        .fit_to_exact_size(icon_rect.size()),
                );
                let menus_left = icon_rect.right() + 6.0;
                // The menu bar widget takes all the width it is given, so it
                // gets a fixed region rather than being measured.
                let menus_right = menus_left + 220.0;
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(egui::Rect::from_min_max(
                            egui::pos2(menus_left, rect.top()),
                            egui::pos2(menus_right, rect.bottom()),
                        ))
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| self.menus(ui),
                );

                let glyphs: [(&str, &str); 3] = [
                    ("−", "Minimise"),
                    (if maximized { "▣" } else { "▢" }, "Maximise"),
                    ("✕", "Close"),
                ];
                for (k, (text, tip)) in glyphs.iter().enumerate() {
                    let r = egui::Rect::from_min_size(
                        egui::pos2(buttons_left + k as f32 * btn.x, rect.top() + 4.0),
                        btn,
                    );
                    let clicked = ui
                        .put(
                            r,
                            egui::Button::new(egui::RichText::new(*text).color(p.muted))
                                .frame(false),
                        )
                        .on_hover_text(*tip)
                        .clicked();
                    if clicked {
                        match k {
                            0 => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                            1 => {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized))
                            }
                            _ => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                        }
                    }
                }

                // The title sits in whatever is left between menus and buttons.
                let folder = self
                    .files
                    .root()
                    .and_then(|r| r.file_name())
                    .map(|n| n.to_string_lossy().to_string());
                let title = match folder {
                    Some(f) => format!("{f}  ·  {}", self.editor.doc.title()),
                    None => self.editor.doc.title(),
                };
                let gap = egui::Rect::from_min_max(
                    egui::pos2(menus_right + 12.0, rect.top()),
                    egui::pos2(buttons_left - 12.0, rect.bottom()),
                );
                if gap.width() > 40.0 {
                    // The title doubles as the way into the command palette:
                    // a quiet box (like a search field) that opens it on click.
                    // Not a selectable label: that grabbed the window drag.
                    let box_w = gap.width().min(420.0);
                    let box_rect =
                        egui::Rect::from_center_size(gap.center(), egui::vec2(box_w, 24.0));
                    let resp = ui.interact(
                        box_rect,
                        egui::Id::unique("kognit_title_box"),
                        egui::Sense::click(),
                    );
                    let fill = if resp.hovered() { p.hover } else { p.base };
                    ui.painter().rect_filled(box_rect, 4.0, fill);
                    ui.painter().text(
                        box_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        title,
                        egui::TextStyle::Body.resolve(ui.style()),
                        p.muted,
                    );
                    if resp
                        .on_hover_text("Go to file (Ctrl+P), run a command (Ctrl+Shift+P)")
                        .clicked()
                    {
                        self.palette.open_files();
                    }
                }
            });
    }

    /// Invisible strips along the window edges that resize it, for the
    /// frameless window. Registered on the root `ui` at the very end of the
    /// frame: egui gives overlapping widgets of one layer to the one added
    /// last, so these win over the panels and the title bar along the
    /// border. (A separate foreground layer does not work: egui only
    /// hit-tests a layer whose own area covers the pointer.)
    fn resize_edges(&mut self, ui: &mut egui::Ui) {
        use egui::{CursorIcon as C, ResizeDirection as D};
        if !self.settings.custom_title_bar {
            return;
        }
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        if ctx.input(|i| {
            i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)
        }) {
            return;
        }
        let r = ctx.viewport_rect();
        let b = 8.0; // border width in points
        let c = 20.0; // corner grab size
        let regions: [(&str, D, C, egui::Rect); 8] = [
            (
                "n",
                D::North,
                C::ResizeNorth,
                egui::Rect::from_min_max(
                    egui::pos2(r.left() + c, r.top()),
                    egui::pos2(r.right() - c, r.top() + b),
                ),
            ),
            (
                "s",
                D::South,
                C::ResizeSouth,
                egui::Rect::from_min_max(
                    egui::pos2(r.left() + c, r.bottom() - b),
                    egui::pos2(r.right() - c, r.bottom()),
                ),
            ),
            (
                "w",
                D::West,
                C::ResizeWest,
                egui::Rect::from_min_max(
                    egui::pos2(r.left(), r.top() + c),
                    egui::pos2(r.left() + b, r.bottom() - c),
                ),
            ),
            (
                "e",
                D::East,
                C::ResizeEast,
                egui::Rect::from_min_max(
                    egui::pos2(r.right() - b, r.top() + c),
                    egui::pos2(r.right(), r.bottom() - c),
                ),
            ),
            (
                "nw",
                D::NorthWest,
                C::ResizeNorthWest,
                egui::Rect::from_min_size(r.left_top(), egui::vec2(c, c)),
            ),
            (
                "ne",
                D::NorthEast,
                C::ResizeNorthEast,
                egui::Rect::from_min_size(egui::pos2(r.right() - c, r.top()), egui::vec2(c, c)),
            ),
            (
                "sw",
                D::SouthWest,
                C::ResizeSouthWest,
                egui::Rect::from_min_size(egui::pos2(r.left(), r.bottom() - c), egui::vec2(c, c)),
            ),
            (
                "se",
                D::SouthEast,
                C::ResizeSouthEast,
                egui::Rect::from_min_size(
                    egui::pos2(r.right() - c, r.bottom() - c),
                    egui::vec2(c, c),
                ),
            ),
        ];
        // Diagnostics (RUST_LOG=kognit=info, the default): one line whenever
        // the situation at the border changes, so a log paste shows which
        // link fails: pointer never in a strip, strip not hovered, or the
        // command sent but ignored by the window manager.
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let mut hovered_name = "none";
        for (name, dir, cursor, rect) in regions {
            let id = egui::Id::unique("kognit_resize_edge").with(name);
            let resp = ui.interact(rect, id, egui::Sense::click_and_drag());
            // `contains_pointer`, not `hovered`: egui reports nothing as
            // hovered while it believes a button is held, and after the
            // window manager runs a resize the release never reaches egui.
            let over = resp.contains_pointer();
            if over {
                ctx.set_cursor_icon(cursor);
                hovered_name = name;
            }
            // Begin on the press, like a native frame, not after a drag
            // threshold; keep drag_started as a fallback.
            let pressed = over && ctx.input(|i| i.pointer.primary_pressed());
            if pressed || resp.drag_started() {
                tracing::debug!(
                    "resize: BeginResize({dir:?}) sent (pressed={pressed}, drag_started={})",
                    resp.drag_started()
                );
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
                Self::release_pointer(ctx);
            }
        }
        let near = pointer.is_some_and(|p| {
            p.x < r.left() + 10.0
                || p.x > r.right() - 10.0
                || p.y < r.top() + 10.0
                || p.y > r.bottom() - 10.0
        });
        let state = match (pointer, near) {
            (Some(p), true) => format!(
                "pointer near edge at ({:.0},{:.0}); strip hovered: {hovered_name}; top layer: {:?}; window {:?}",
                p.x,
                p.y,
                ctx.layer_id_at(p).map(|l| l.order),
                r.size()
            ),
            _ => String::new(),
        };
        if state != self.resize_debug {
            if !state.is_empty() {
                tracing::debug!("resize: {state}");
            }
            self.resize_debug = state;
        }
    }

    /// Forget any pressed mouse button. Called right after a drag or resize
    /// is handed to the window manager: it takes the pointer, and the
    /// button release never reaches egui, which would otherwise think the
    /// button is still down (no hover anywhere until the next click).
    fn release_pointer(ctx: &egui::Context) {
        ctx.input_mut(|i| i.pointer = Default::default());
        ctx.stop_dragging();
    }

    fn menus(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui
                    .add(egui::Button::new("New File").shortcut_text("Ctrl+N"))
                    .clicked()
                {
                    self.editor.new_untitled();
                    ui.close();
                }
                if ui
                    .button("New Project…")
                    .on_hover_text(
                        "A new folder made ready to work in: starter files, the Run \
                         button, and notes for the agents",
                    )
                    .clicked()
                {
                    self.open_new_project();
                    ui.close();
                }
                if ui
                    .button("Clone Repository…")
                    .on_hover_text("Copy a git repository from its address and open it")
                    .clicked()
                {
                    self.open_clone_dialog();
                    ui.close();
                }
                if ui
                    .button("Welcome")
                    .on_hover_text("Recent projects, new ones, and where to learn Kognit")
                    .clicked()
                {
                    crate::layout::activate(&mut self.layout, crate::layout::Pane::Welcome);
                    ui.close();
                }
                ui.separator();
                if ui.button("Open File…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_file() {
                        self.request_open_file(p);
                    }
                    ui.close();
                }
                if ui.button("Open Folder…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.request_folder(FolderChange::Open(p), ctx);
                    }
                    ui.close();
                }
                // Folders opened lately, other than the open one. Cloned so
                // the loop can call `&mut self` methods.
                let recent: Vec<PathBuf> = self
                    .settings
                    .recent_folders
                    .iter()
                    .filter(|f| Some(f.as_path()) != self.files.root())
                    .cloned()
                    .collect();
                ui.add_enabled_ui(!recent.is_empty(), |ui| {
                    ui.menu_button("Open Recent", |ui| {
                        for folder in recent {
                            // The folder's own name; the full path on hover.
                            let name = folder
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| folder.display().to_string());
                            if ui
                                .button(name)
                                .on_hover_text(folder.display().to_string())
                                .clicked()
                            {
                                if folder.is_dir() {
                                    self.request_folder(FolderChange::Open(folder), ctx);
                                } else {
                                    self.status = format!("{} is gone", folder.display());
                                    self.settings.recent_folders.retain(|f| *f != folder);
                                }
                                ui.close();
                            }
                        }
                    });
                });
                if ui
                    .add_enabled(
                        self.files.root().is_some(),
                        egui::Button::new("Close Folder and Chat"),
                    )
                    .on_hover_text(
                        "Close this folder, its saved tabs and its chat. \
                         The chat is kept: it comes back when the folder is opened again.",
                    )
                    .clicked()
                {
                    self.request_folder(FolderChange::Close, ctx);
                    ui.close();
                }
                ui.separator();
                                if ui
                    .add_enabled(self.editor.doc.path().is_some(), egui::Button::new("Save"))
                    .clicked()
                {
                    self.save_document(ctx);
                    ui.close();
                }
                if ui.button("Save As…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().save_file() {
                        match self.editor.doc.save_as(p) {
                            Ok(()) => {
                                self.files.refresh();
                                self.save_session();
                            }
                            Err(e) => self.status = format!("Save failed: {e}"),
                        }
                    }
                    ui.close();
                }
                if ui
                    .add_enabled(
                        !self.editor.dirty().is_empty(),
                        egui::Button::new("Save All"),
                    )
                                        .clicked()
                {
                    self.save_all_documents();
                    ui.close();
                }
                if ui
                    .add(egui::Button::new("Close File").shortcut_text("Ctrl+W"))
                    .clicked()
                {
                    let i = self.editor.active_index();
                    self.request_close_tab(i);
                    ui.close();
                }
                if ui.button("Close Other Files").clicked() {
                    let i = self.editor.active_index();
                    let n = self.editor.close_others(i);
                    self.status = format!("Closed {n} file(s)");
                    self.save_session();
                    ui.close();
                }
                if ui.button("Close Saved Files").clicked() {
                    let n = self.editor.close_saved();
                    self.status = format!("Closed {n} saved file(s)");
                    self.save_session();
                    ui.close();
                }
                if ui.button("Close All Files").clicked() {
                    self.request_close_all();
                    ui.close();
                }
                ui.separator();
                if ui.button("Connect an assistant…").clicked() {
                    self.connect.show(&self.rt);
                    ui.close();
                }
                if ui.button("Settings…").clicked() {
                    self.show_settings = true;
                    ui.close();
                }
                ui.separator();
                if ui
                    .button("Restart Kognit")
                    .on_hover_text(
                        "Quit and start Kognit again, with the same folder and files. \
                         After installing a new build, this starts the new one.",
                    )
                    .clicked()
                {
                    self.restart(ctx);
                    ui.close();
                }
                if ui.button("Quit").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Edit", |ui| {
                let editing = self.review.is_none() && !self.chat.is_busy();
                let has_sel = self.editor.caret.selection.is_some();
                let item = |ui: &mut egui::Ui, enabled: bool, label: &str, key: &str| {
                    ui.add_enabled(enabled, egui::Button::new(label).shortcut_text(key))
                        .clicked()
                };
                if item(ui, editing && self.editor.doc.can_undo(), "Undo", "Ctrl+Z") {
                    self.editor.doc.undo();
                    self.editor.sync_from_doc();
                    ui.close();
                }
                if item(
                    ui,
                    editing && self.editor.doc.can_redo(),
                    "Redo",
                    "Ctrl+Shift+Z",
                ) {
                    self.editor.doc.redo();
                    self.editor.sync_from_doc();
                    ui.close();
                }
                ui.separator();
                if item(ui, editing && has_sel, "Cut", "Ctrl+X") {
                    self.editor.cut(ctx);
                    ui.close();
                }
                if item(ui, has_sel, "Copy", "Ctrl+C") {
                    self.editor.copy(ctx);
                    ui.close();
                }
                if item(ui, editing, "Paste", "Ctrl+V") {
                    self.editor.paste(ctx);
                    ui.close();
                }
                if item(ui, true, "Select All", "Ctrl+A") {
                    self.editor.select_all(ctx);
                    ui.close();
                }
                ui.separator();
                if item(ui, true, "Find…", "Ctrl+F") {
                    self.editor.open_find();
                    ui.close();
                }
                                if item(ui, true, "Find in Files…", "Ctrl+Shift+F") {
                    self.find_in_files();
                    ui.close();
                }
                if item(ui, true, "Look Up in the Web Pane", "F1") {
                    self.look_up(ctx);
                    ui.close();
                }
                if item(ui, true, "Go to Definition", "F12") {
                    self.go_to_definition(ctx);
                    ui.close();
                }
                if item(ui, true, "Who Uses This? (Code Map)", "Shift+F12") {
                    self.who_uses();
                    ui.close();
                }
                if item(ui, self.nav.can_go_back(), "Back", "Alt+Left") {
                    self.navigate(false, ctx);
                    ui.close();
                }
                if item(ui, self.nav.can_go_forward(), "Forward", "Alt+Right") {
                    self.navigate(true, ctx);
                    ui.close();
                }
                                if item(ui, true, "Go to Line…", "Ctrl+G") {
                    self.editor.open_goto();
                    ui.close();
                }
                ui.separator();
                if item(ui, true, "Format Document", "Ctrl+Shift+I") {
                    self.format_document(ctx);
                    ui.close();
                }
                if ui
                    .button(format!(
                        "{} Format on Save",
                        tick(self.settings.format_on_save)
                    ))
                    .on_hover_text(
                        "Format a document each time you save it. JavaScript, TypeScript, \
                         JSON and Markdown are formatted by Kognit itself; other languages \
                         by their usual formatter if it is installed (rustfmt, ruff or \
                         black, gofmt, gdformat), or by the command the project names \
                         under [format] in kognit.toml.",
                    )
                    .clicked()
                {
                    self.toggle_setting(|s| &mut s.format_on_save);
                    ui.close();
                }
                ui.separator();
                if item(ui, has_sel, "Ask Claude about selection", "") {
                    self.editor.ask_claude = self.editor.selected_text();
                    ui.close();
                }
            });
            ui.menu_button("View", |ui| {
                // The parts of the window, each a tick: off and on.
                ui.label(egui::RichText::new("Panels").weak().small());
                let mut files = self.settings.show_files;
                if ui
                    .add(
                        egui::Button::new(format!("{} Files", tick(files))).shortcut_text("Ctrl+B"),
                    )
                    .clicked()
                {
                    files = !files;
                }
                if ui
                    .button(format!(
                        "{} Indent guides",
                        tick(self.settings.indent_guides)
                    ))
                    .on_hover_text(
                        "Faint vertical lines in code, one per level of indentation.",
                    )
                    .clicked()
                {
                    self.toggle_setting(|s| &mut s.indent_guides);
                    ui.close();
                }
                if ui
                    .button(format!("{} Minimap", tick(self.settings.minimap)))
                    .on_hover_text(
                        "The whole file drawn small at the right of the editor: click \
                         or drag in it to scroll. It takes some width from the text.",
                    )
                    .clicked()
                {
                    self.toggle_setting(|s| &mut s.minimap);
                    ui.close();
                }
                if ui
                    .button(format!("{} New code editor", tick(self.settings.new_code_editor)))
                    .on_hover_text(
                        "Edit code with the new editor: blocks fold (the arrows by the \
                         line numbers, or Ctrl+Shift+[ and ]), matching brackets show, \
                         and long files stay quick, with completion and hovers. On by \
                         default; untick it for the old editor (which has the minimap).",
                    )
                    .clicked()
                {
                    self.toggle_setting(|s| &mut s.new_code_editor);
                    ui.close();
                }
                if ui
                    .button(format!("{} Open files", tick(self.settings.show_open)))
                    .on_hover_text(
                        "The list of open documents. A pane of its own: drag its tab to \
                         put it beside the editor or anywhere else.",
                    )
                    .clicked()
                {
                    self.toggle_setting(|s| &mut s.show_open);
                    ui.close();
                }
                if ui
                    .button(format!("{} Editor tabs", tick(self.settings.editor_tabs)))
                    .on_hover_text(
                        "A tab for each open file along the top of the editor: the same \
                         files as the Open pane, which can stay or be hidden.",
                    )
                    .clicked()
                {
                    self.toggle_setting(|s| &mut s.editor_tabs);
                    ui.close();
                }
                if ui
                    .button(format!(
                        "{} Kognit's notes in chat",
                        tick(self.settings.show_kognit_notes)
                    ))
                    .on_hover_text(
                        "Kognit's own lines in the chat (an agent starting, a review's \
                         results, a command you allowed), shown in a card marked \
                         \"Kognit\". They are not the agent's words and are never sent \
                         to it, so they use no tokens. Untick to hide them.",
                    )
                    .clicked()
                {
                    self.toggle_setting(|s| &mut s.show_kognit_notes);
                    ui.close();
                }
                let mut chat = self.settings.show_chat;
                if ui
                    .add(
                        egui::Button::new(format!("{} Chat", tick(chat)))
                            .shortcut_text("Ctrl+Shift+B"),
                    )
                    .clicked()
                {
                    chat = !chat;
                }
                let git_showing = self.settings.show_files
                    && crate::layout::is_showing(&self.layout, crate::layout::Pane::Git);
                if ui
                    .button(format!("{} Git", tick(git_showing)))
                    .on_hover_text(
                        "Changed files, staging, commits, pull and push. A tab beside \
                         Files; it shows and hides with the sidebar.",
                    )
                    .clicked()
                {
                    if git_showing {
                        crate::layout::activate(&mut self.layout, crate::layout::Pane::Files);
                    } else {
                        self.show_git();
                        if let Err(e) = self.settings.save() {
                            tracing::warn!("could not save settings: {e}");
                        }
                    }
                    ui.close();
                }
                ui.add_enabled(false, egui::Button::new(format!("{} Editor", tick(true))))
                    .on_disabled_hover_text("The editor is always shown.");
                let web_showing = crate::layout::is_showing(&self.layout, crate::layout::Pane::Web);
                if ui
                    .button(format!("{} Web", tick(web_showing)))
                    .on_hover_text(
                        "Documentation, crates and web searches, read as text. A tab \
                         beside the Editor.",
                    )
                    .clicked()
                {
                    if web_showing {
                        crate::layout::activate(&mut self.layout, crate::layout::Pane::Editor);
                    } else {
                        self.show_web();
                    }
                    ui.close();
                }
                let welcome_showing =
                    crate::layout::is_showing(&self.layout, crate::layout::Pane::Welcome);
                if ui
                    .button(format!("{} Welcome", tick(welcome_showing)))
                    .on_hover_text("Recent projects, new ones, and where to learn Kognit")
                    .clicked()
                {
                    let pane = if welcome_showing {
                        crate::layout::Pane::Editor
                    } else {
                        crate::layout::Pane::Welcome
                    };
                    crate::layout::activate(&mut self.layout, pane);
                    ui.close();
                }
                if files != self.settings.show_files || chat != self.settings.show_chat {
                    self.settings.show_files = files;
                    self.settings.show_chat = chat;
                    if let Err(e) = self.settings.save() {
                        tracing::warn!("could not save settings: {e}");
                    }
                    ui.close();
                }
                if ui
                    .add(
                        egui::Button::new(format!(
                            "{} Panel (Terminal, Tasks, Changes, Problems, Logs, Memory, To do, MCP, Usage, Code map, Search)",
                            tick(self.settings.terminal_open)
                        ))
                        .shortcut_text("Ctrl+`"),
                    )
                    .clicked()
                {
                    self.toggle_terminal(ctx);
                    ui.close();
                }
                // Memory, To do and MCP are tabs in that panel (or wherever
                // they were dragged); these go straight to them.
                for (pane, tip) in [
                    (
                        crate::layout::Pane::Memory,
                        "The notes every new conversation is given (.kognit/memory.md).",
                    ),
                    (
                        crate::layout::Pane::Todo,
                        "The checklist you and the agent share (TASKLIST.md).",
                    ),
                    (
                        crate::layout::Pane::Mcp,
                        "Kognit's tools as an ACP agent uses them: who connected, and \
                         each call with its arguments and result.",
                    ),
                    (
                        crate::layout::Pane::Usage,
                        "Tokens Claude Code has used on this computer, by day, and this \
                         session's context and plan limits.",
                    ),
                                        (
                        crate::layout::Pane::CodeMap,
                        "Who uses each function and type, what each file is tied to, \
                         and what looks unused. Shift+F12 asks about the word at the \
                         cursor.",
                    ),
                    (
                        crate::layout::Pane::Search,
                        "Find text in every file of the project (Ctrl+Shift+F).",
                    ),
                ] {
                    let showing = self.settings.terminal_open
                        && crate::layout::is_showing(&self.layout, pane);
                    if ui
                        .button(format!("{} {}", tick(showing), pane.title()))
                        .on_hover_text(format!(
                            "{tip} It shows and hides with the panel above, so unticking \
                             hides the panel."
                        ))
                        .clicked()
                    {
                        if showing {
                            self.settings.terminal_open = false;
                        } else {
                            self.settings.terminal_open = true;
                            crate::layout::activate(&mut self.layout, pane);
                        }
                        if let Err(e) = self.settings.save() {
                            tracing::warn!("could not save settings: {e}");
                        }
                        ui.close();
                    }
                }
                ui.separator();
                // A menu normally closes on any click inside it, which shut
                // this one the moment the name box was clicked, so a layout
                // could never be saved. This one closes only on a click
                // outside; its buttons close it themselves (`ui.close()`).
                let stay_open = egui::containers::menu::MenuConfig::new()
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
                let layout_menu =
                    egui::containers::menu::SubMenuButton::new("Layout").config(stay_open);
                layout_menu.ui(ui, |ui| {
                    ui.label(egui::RichText::new("Presets").weak().small());
                    for preset in [
                        crate::layout::Preset::CodeFirst,
                        crate::layout::Preset::AgentFirst,
                    ] {
                        if ui.button(preset.label()).clicked() {
                            self.apply_preset(preset);
                            ui.close();
                        }
                    }
                    // Layouts saved by name: click one to go back to it.
                    if !self.settings.saved_layouts.is_empty() {
                        ui.separator();
                        ui.label(egui::RichText::new("Saved").weak().small());
                    }
                    let mut restore = None;
                    let mut forget = None;
                    for (i, saved) in self.settings.saved_layouts.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui.button(&saved.name).clicked() {
                                restore = Some((saved.name.clone(), saved.json.clone()));
                            }
                            if ui.small_button("×").on_hover_text("Forget this layout").clicked() {
                                forget = Some(i);
                            }
                        });
                    }
                    if let Some((name, json)) = restore {
                        self.restore_layout(&name, &json);
                        ui.close();
                    }
                    if let Some(i) = forget {
                        self.settings.saved_layouts.remove(i);
                        if let Err(e) = self.settings.save() {
                            tracing::warn!("could not save settings: {e}");
                        }
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        let field = ui.add(
                            egui::TextEdit::singleline(&mut self.layout_name)
                                .hint_text("Name")
                                .desired_width(120.0),
                        );
                        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let save = ui
                            .add_enabled(!self.layout_name.trim().is_empty(), egui::Button::new("Save layout"))
                            .on_hover_text("Keep this arrangement under the name, to come back to from this menu")
                            .clicked();
                        if save || (enter && !self.layout_name.trim().is_empty()) {
                            let name = std::mem::take(&mut self.layout_name);
                            self.save_layout_as(&name);
                            ui.close();
                        }
                    });
                    ui.separator();
                    ui.weak(
                        "Drag a pane by its tab to move it; drop it beside\n\
                         another pane to split, or on a tab bar to stack.",
                    );
                    if ui
                        .button("Reset Layout")
                        .on_hover_text("Back to Code first, and forget scroll positions")
                        .clicked()
                    {
                        self.reset_layout(ctx);
                        ui.close();
                    }
                });
                ui.separator();
                ui.menu_button("Theme", |ui| {
                    ui.label(egui::RichText::new("Mode").weak().small());
                    let mut pref = ctx.options(|o| o.theme_preference);
                    let before = pref;
                    ui.radio_value(&mut pref, egui::ThemePreference::System, "Follow system");
                    ui.radio_value(&mut pref, egui::ThemePreference::Dark, "Dark");
                    ui.radio_value(&mut pref, egui::ThemePreference::Light, "Light");
                    if pref != before {
                        ctx.set_theme(pref);
                    }
                    ui.separator();
                    ui.label(egui::RichText::new("Palette").weak().small());
                    // Built-in, the shipped palettes, and the user's / the
                    // project's theme.toml when those files exist.
                    use crate::theme::Choice;
                    let mut choice = Choice::from_setting(&self.settings.theme_palette);
                    let before = choice.clone();
                    ui.radio_value(&mut choice, Choice::Builtin, "Kognit (built-in)");
                    for (name, _) in crate::theme::SHIPPED {
                        ui.radio_value(&mut choice, Choice::Shipped((*name).to_owned()), *name);
                    }
                    let user_file = crate::theme::user_theme_path().filter(|p| p.is_file());
                    let project_file = self
                        .files
                        .root()
                        .map(crate::theme::workspace_theme_path)
                        .filter(|p| p.is_file());
                    if user_file.is_some() || project_file.is_some() {
                        ui.separator();
                    }
                    if let Some(p) = &user_file {
                        ui.radio_value(&mut choice, Choice::User, "theme.toml (user)")
                            .on_hover_text(p.display().to_string());
                    }
                    if let Some(p) = &project_file {
                        ui.radio_value(&mut choice, Choice::Project, "theme.toml (project)")
                            .on_hover_text(p.display().to_string());
                    }
                    if user_file.is_some() || project_file.is_some() {
                        ui.radio_value(&mut choice, Choice::Auto, "Automatic")
                            .on_hover_text("Project file, else user file, else built-in");
                    }
                    if choice != before {
                        self.settings.theme_palette = choice.to_setting();
                        if let Err(e) = self.settings.save() {
                            tracing::warn!("could not save settings: {e}");
                        }
                    }
                    ui.separator();
                    ui.label(egui::RichText::new("Code").weak().small());
                    use crate::code_theme::CodeColors;
                    let mut code = CodeColors::from_setting(&self.settings.code_colors);
                    let before = code;
                    ui.radio_value(&mut code, CodeColors::Quiet, "Quiet")
                        .on_hover_text(
                            "Bold keywords, accent strings, faded comments. Colour is kept \
                             for what the AI is doing.",
                        );
                    ui.radio_value(&mut code, CodeColors::Full, "Full colour")
                        .on_hover_text("Every token type in its own colour, from the palette.");
                    if code != before {
                        self.settings.code_colors = code.to_setting().to_owned();
                        if let Err(e) = self.settings.save() {
                            tracing::warn!("could not save settings: {e}");
                        }
                    }
                });
            });
            ui.menu_button("Tools", |ui| {
                // The project's own programs (see `project_tools.rs`).
                let has_folder = self.files.root().is_some();
                let tools = self.current_project_tools();
                if !has_folder {
                    ui.weak("Open a folder to use its tools");
                } else if tools.is_empty() {
                    ui.weak("No tools for this project yet");
                }
                for tool in &tools {
                    // The command on hover: what one click will run.
                    let hover = if tool.name == crate::web_server::TOOL_NAME {
                        match &self.web_server {
                            Some(w) => format!("Serving at {}: click to open it in the browser", w.base_url()),
                            None => "Serve this folder at http://127.0.0.1:8000 and open it in \
                                     the browser; pages reload when a file changes"
                                .to_owned(),
                        }
                    } else {
                        tool.command.clone()
                    };
                    if ui.button(&tool.name).on_hover_text(hover).clicked() {
                        self.start_project_tool(tool);
                        ui.close();
                    }
                }
                if self.web_server.is_some() && ui.button("Stop the web server").clicked() {
                    self.stop_web_server();
                    ui.close();
                }
                ui.separator();
                self.language_server_item(ui);
                if ui
                    .add_enabled(has_folder, egui::Button::new("Add a tool…"))
                    .on_hover_text(
                        "A program this project uses often: its game, an editor, a server. \
                         The agent can start the project's tools too.",
                    )
                    .clicked()
                {
                    self.tool_dialog = Some(ToolDialog::default());
                    ui.close();
                }
                // Which tool the Run button (F5) starts.
                let pinned = self.project_run.as_ref().map(|t| t.name.clone());
                ui.add_enabled_ui(!tools.is_empty(), |ui| {
                    ui.menu_button("Run button (F5)", |ui| {
                        for tool in &tools {
                            let is_it = pinned.as_deref() == Some(tool.name.as_str());
                            if ui.radio(is_it, &tool.name).clicked() {
                                self.set_run_tool(Some(&tool.name));
                                ui.close();
                            }
                        }
                        if ui.radio(pinned.is_none(), "None").clicked() {
                            self.set_run_tool(None);
                            ui.close();
                        }
                    });
                });
                // Only the tools Kognit wrote can be taken out from here.
                let removable: Vec<String> = tools
                    .iter()
                    .filter(|t| t.removable)
                    .map(|t| t.name.clone())
                    .collect();
                ui.add_enabled_ui(!removable.is_empty(), |ui| {
                    ui.menu_button("Remove a tool", |ui| {
                        for name in removable {
                            if ui.button(&name).clicked() {
                                self.remove_project_tool(&name);
                                ui.close();
                            }
                        }
                    });
                });
                if ui
                    .add_enabled(has_folder, egui::Button::new("Edit the tools file"))
                    .on_hover_text(crate::project_tools::TOOLS_FILE)
                    .clicked()
                {
                    self.edit_tools_file();
                    ui.close();
                }
            });
            ui.menu_button("Help", |ui| {
                if ui
                    .button("How to…")
                    .on_hover_text("Short answers: folders, chats, reviews, the phone")
                    .clicked()
                {
                    self.show_howto();
                    ui.close();
                }
                if ui.button("About Kognit").clicked() {
                    self.show_about = true;
                    ui.close();
                }
            });
            // The Run button: the project's pinned tool, one click (F5).
            // While it runs the button is Stop (Shift+F5).
            self.current_project_tools(); // brings `project_run` up to date
            if let Some(tool) = self.project_run.clone() {
                ui.add_space(8.0);
                if self.project_run_running() {
                    if ui
                        .button("■")
                        .on_hover_text(format!("Stop {} (Shift+F5)", tool.name))
                        .clicked()
                    {
                        self.stop_project_run();
                    }
                } else if ui
                    .button("▶")
                    .on_hover_text(format!("{}: {} (F5)", tool.name, tool.command))
                    .clicked()
                {
                    self.start_project_tool(&tool);
                }
            }
        });
    }

    /// The open folder's tools, read from its files at most once a second
    /// (the menu and the palette ask every frame).
    fn current_project_tools(&mut self) -> Vec<crate::project_tools::ProjectTool> {
        let Some(root) = self.files.root().map(PathBuf::from) else {
            self.project_tools.clear();
            self.project_tools_read = None;
            self.project_run = None;
            self.web_server = None; // the folder is closed: stop serving it
            return Vec::new();
        };
        // Another folder opened: the old one's server stops.
        if self.web_server.as_ref().is_some_and(|w| w.root() != root) {
            self.web_server = None;
        }
        // Fresh if read for this folder less than a second ago.
        let fresh = self
            .project_tools_read
            .as_ref()
            .is_some_and(|(read_for, at)| {
                *read_for == root && at.elapsed() < std::time::Duration::from_secs(1)
            });
        if !fresh {
            self.project_tools = crate::project_tools::load(&root);
            // Kognit's own web server joins the list for a folder with
            // HTML in it (or while it runs), so it can be the Run button's.
            if self.web_server.is_some() || self.is_a_site(&root) {
                self.project_tools.push(crate::project_tools::ProjectTool {
                    name: crate::web_server::TOOL_NAME.to_owned(),
                    // Never run as a command (`start_project_tool` knows
                    // it); a `#` line would do nothing if it were.
                    command: "# Kognit's own: serves this folder on 127.0.0.1 and reloads \
                              the page when a file changes"
                        .to_owned(),
                    removable: false,
                });
            }
            self.project_run = crate::project_tools::run_tool(&root, &self.project_tools);
            self.project_tools_read = Some((root, std::time::Instant::now()));
        }
        self.project_tools.clone()
    }

    /// F1: search the web for the word at the cursor (or a short
    /// selection) and show the results in the Web pane, read as text like
    /// any page there. The file's kind goes in front ("rust retain"), so
    /// the search finds that language's meaning of the word.
    fn look_up(&mut self, ctx: &egui::Context) {
        let Some(word) = self.editor.lookup_text() else {
            self.status = "Put the cursor on a word to look it up".into();
            return;
        };
        let prefix = crate::editor::lookup_prefix(self.editor.doc.path());
        let terms = if prefix.is_empty() {
            word.clone()
        } else {
            format!("{prefix} {word}")
        };
        self.web.look_up(ctx, &self.rt, &terms);
        self.show_web();
        self.status = format!("Looking up \"{terms}\" in the Web pane");
    }

    /// F12: find where the name at the cursor is defined, on a thread (the
    /// language server may take a moment, the code map may have to be
    /// read); `poll_definition` goes there when the answer comes.
    fn go_to_definition(&mut self, ctx: &egui::Context) {
        let Some(word) = self.editor.lookup_text() else {
            self.status = "Put the cursor on a name to go to its definition".into();
            return;
        };
        let Some(here) = self.editor.doc.path().map(Path::to_path_buf) else {
            self.status = "Save the file first: definitions are looked for in a project".into();
            return;
        };
        let root = self.files.root().map(Path::to_path_buf);
        let live = root
            .as_deref()
            .and_then(|root| crate::lsp::Live::for_file(root, &here));
        // The cursor as a line and a column (from 0, in characters).
        let text = self.editor.doc.text().to_owned();
        let before: String = text.chars().take(self.editor.caret.cursor).collect();
        let line = before.matches('\n').count();
        let col = before.rsplit('\n').next().unwrap_or("").chars().count();
        let from = crate::nav::Place {
            path: here.clone(),
            line: line + 1,
        };
        let runtime = self.rt.handle().clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let found = crate::lsp_assist::find_definition(
                live.as_ref(),
                root.as_deref(),
                &runtime,
                &here,
                &text,
                (line, col),
            );
            let _ = tx.send(found);
            repaint.request_repaint();
        });
        self.status = format!("Looking for where \"{word}\" is defined…");
        self.definition_asked = Some(DefinitionAsked { rx, word, from });
    }

    /// F12's answer, if it has come: go to the first place, and say where
    /// it came from (and how many there were, when the code map found
    /// several by the name).
    fn poll_definition(&mut self, ctx: &egui::Context) {
        let Some(asked) = &self.definition_asked else {
            return;
        };
        let found = match asked.rx.try_recv() {
            Ok(found) => found,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.definition_asked = None;
                return;
            }
        };
        let Some(asked) = self.definition_asked.take() else {
            return;
        };
        let by = found.by.unwrap_or("nothing");
        let count = found.places.len();
        let Some(place) = found.places.into_iter().next() else {
            self.status = format!("No definition found for \"{}\" ({by})", asked.word);
            return;
        };
        if self.jump_to_definition(ctx, Some(asked.from), place) {
            let more = if count > 1 {
                format!("; the first of {count} by that name, Shift+F12 lists them")
            } else {
                String::new()
            };
            self.status = format!("{} (from {by}{more})", self.status);
        }
    }

    /// Go to a definition: open its file if it is another, select the
    /// name there and flash its line. `from` is remembered for Back.
    /// Returns whether it went (the status line says where, or why not).
    fn jump_to_definition(
        &mut self,
        ctx: &egui::Context,
        from: Option<crate::nav::Place>,
        place: egui_pop_editors::assist::Location,
    ) -> bool {
        let path = PathBuf::from(&place.editor);
        if !path.is_file() {
            self.status = format!(
                "The definition is in {}, which is not a file",
                path.display()
            );
            return false;
        }
        if let Some(from) = from {
            self.nav.record(from);
        }
        let here = self.editor.doc.path().map(Path::to_path_buf);
        if !here.is_some_and(|here| crate::lsp_assist::same_file(&here, &path)) {
            self.open_file(path.clone());
        }
        let (start, end) = (place.span.start, place.span.end);
        let end_col = if end.line == start.line {
            end.col
        } else {
            start.col
        };
        self.editor
            .goto_span(ctx, start.line + 1, start.col, end_col);
        // Where it is, from the project folder when it is in it.
        let shown = self
            .files
            .root()
            .and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(&path)
            .display()
            .to_string();
        self.status = format!("Defined at {shown}:{}", start.line + 1);
        true
    }

    /// Shift+F12: ask the Code map pane who uses the word at the cursor
    /// (or the selection).
    fn who_uses(&mut self) {
        let Some(word) = self.editor.lookup_text() else {
            self.status = "Put the cursor on a name to see who uses it".into();
            return;
        };
        if self.files.root().is_none() {
            self.status = "Open a folder: the code map is of a project".into();
            return;
        }
        self.code_map.ask(&word);
        self.show_code_map();
        self.status = format!("Who uses \"{word}\": see the Code map pane");
    }

    /// Why the document in the editor must not be reformatted just now, if
    /// it must not: the agent is at work on the files, or its changes are
    /// being reviewed (a review compares against the text as it stands).
    fn formatting_must_wait(&self) -> Option<&'static str> {
        if self.chat.is_busy() {
            Some("the agent's turn is running")
        } else if self.review.is_some() {
            Some("a review is open")
        } else {
            None
        }
    }

    /// Format the document in the editor, if something formats its kind
    /// of file (`format.rs`). Returns what to tell the user about it.
    fn format_in_editor(&mut self, ctx: &egui::Context) -> crate::format::Outcome {
        use crate::format::Outcome;
        let Some(path) = self.editor.doc.path().map(Path::to_path_buf) else {
            return Outcome::NoFormatter;
        };
        let outcome = crate::format::format(self.files.root(), &path, self.editor.doc.text());
        if let Outcome::Changed(formatted) = &outcome {
            self.editor.replace_text(Some(ctx), formatted);
        }
        outcome
    }

    /// Edit ▸ Format Document (Ctrl+Shift+I): format the document in the
    /// editor now, saved or not, and say what came of it.
    fn format_document(&mut self, ctx: &egui::Context) {
        use crate::format::Outcome;
        if let Some(why) = self.formatting_must_wait() {
            self.status = format!("Not formatted: {why}");
            return;
        }
        if self.editor.doc.path().is_none() {
            self.status = "Save the document first: its name says what kind of file it is".into();
            return;
        }
        let title = self.editor.doc.title();
        self.status = match self.format_in_editor(ctx) {
            Outcome::Changed(_) => format!("Formatted {title} (Ctrl+Z takes it back)"),
            Outcome::Unchanged => format!("{title} is formatted already"),
            Outcome::NoFormatter => format!(
                "Nothing formats {title}: kognit.toml can name a command for its kind under [format]"
            ),
            Outcome::Failed(why) => format!("Not formatted: {why}"),
        };
    }

    /// Save the document in the editor (Ctrl+S). With Format on save on,
    /// it is formatted first; a formatter that fails never stops the save.
    fn save_document(&mut self, ctx: &egui::Context) {
        use crate::format::Outcome;
        let formatted = if self.settings.format_on_save && self.formatting_must_wait().is_none() {
            Some(self.format_in_editor(ctx))
        } else {
            None
        };
        self.editor.save();
        // `save` left "Saved <name>" (or why not) for the status line; add
        // what the formatter did, when that is news.
        match formatted {
            Some(Outcome::Changed(_)) => self.editor.status.push_str(", formatted"),
            Some(Outcome::Failed(why)) => {
                self.editor
                    .status
                    .push_str(&format!(" (not formatted: {why})"));
            }
            _ => {}
        }
    }

    /// File ▸ Save All, formatting each document first when Format on
    /// save is on.
    fn save_all_documents(&mut self) {
        let format = self.settings.format_on_save && self.formatting_must_wait().is_none();
        let root = self.files.root().map(Path::to_path_buf);
        let saved = if format {
            self.editor.save_all_with(|path, text| {
                match crate::format::format(root.as_deref(), path, text) {
                    crate::format::Outcome::Changed(formatted) => Some(formatted),
                    _ => None,
                }
            })
        } else {
            self.editor.save_all()
        };
        if let Err(e) = saved {
            self.status = format!("Save failed: {e}");
        }
    }

    /// Ctrl+Shift+F: show the Search pane with the keyboard in its box,
    /// looking for the editor's selection if there is one.
    fn find_in_files(&mut self) {
        if self.files.root().is_none() {
            self.status = "Open a folder to search its files".into();
            return;
        }
        self.search.open(self.editor.selected_text());
        self.settings.terminal_open = true;
        crate::layout::activate(&mut self.layout, crate::layout::Pane::Search);
    }

    /// Show the bottom panel on its Code map tab.
    fn show_code_map(&mut self) {
        self.settings.terminal_open = true;
        crate::layout::activate(&mut self.layout, crate::layout::Pane::CodeMap);
    }

    /// The file and line the cursor is on, if the document is a file.
    fn current_place(&self) -> Option<crate::nav::Place> {
        let path = self.editor.doc.path()?.to_path_buf();
        let line = self.editor.line_of(self.editor.caret.cursor);
        Some(crate::nav::Place { path, line })
    }

    /// Each frame, before anything can move the cursor: notice the jumps
    /// made since the last frame and remember the places they left.
    fn track_place(&mut self) {
        let now = self.current_place();
        // Go to line (the editor's own dialog) moved within the file.
        if let (Some(line), Some(here)) = (self.editor.jumped_from.take(), &now) {
            self.nav.record(crate::nav::Place {
                path: here.path.clone(),
                line,
            });
        }
        // Another file came to the front (a click in the tree or the Open
        // list, the palette, a link): the place left is in the old file.
        if let Some(before) = &self.nav_here {
            if now.as_ref().map(|n| &n.path) != Some(&before.path) {
                self.nav.record(before.clone());
            }
        }
        self.nav_here = now;
        // The header line's two buttons: enabled, and clicked?
        self.editor.nav_enabled = (self.nav.can_go_back(), self.nav.can_go_forward());
        self.editor.indent_guides = self.settings.indent_guides;
        self.editor.minimap = self.settings.minimap;
        self.editor.new_editor = self.settings.new_code_editor;
        // And its problems: what the last check found in this file (the
        // count in the header; the new editor underlines them).
        let problems = self.problems_in_open_file();
        let count = |level: &str| problems.iter().filter(|d| d.level == level).count();
        self.editor.problem_counts = (count("error"), count("warning"));
        self.editor.problems = problems;
        // The project and the runtime, for the new editor's completion
        // from the language server.
        self.editor.project = self
            .files
            .root()
            .map(|root| (root.to_path_buf(), self.rt.handle().clone()));
        if std::mem::take(&mut self.editor.problems_clicked) {
            self.settings.terminal_open = true;
            crate::layout::activate(&mut self.layout, crate::layout::Pane::Problems);
        }
    }

    /// How many errors and warnings the Problems tab holds for the file in
    /// the editor. A diagnostic names its file relative to the folder.
    /// Tools ▸ Start rust-analyzer (and the like): the servers `kognit.toml` names,
    /// one item each, whatever file is open, so the new code editor
    /// completes and shows hovers from them. Like a project tool, one
    /// click starts one and the command is on hover (the agent's start
    /// asks on a card, as the agent is the one asking).
    fn language_server_item(&mut self, ui: &mut egui::Ui) {
        let Some(root) = self.files.root().map(Path::to_path_buf) else {
            return;
        };
        let servers = crate::lsp::project_servers(&root);
        if servers.is_empty() {
            ui.add_enabled(false, egui::Button::new("Start Language Server"))
                .on_disabled_hover_text(
                    "The project's kognit.toml names no language server \
                     ([language_servers.<name>] with a command and extensions)",
                );
            return;
        }
        for server in servers {
            let crate::lsp::ProjectServer {
                name,
                label,
                command_line,
                connect_only,
                running,
            } = server;
            if running {
                ui.add_enabled(false, egui::Button::new(format!("{label} Running")))
                    .on_disabled_hover_text(format!(
                        "The {name} language server is running: the new code editor \
                         completes and shows hovers from it. Stop it in the Tasks pane."
                    ));
                continue;
            }
            // One only connected to (Godot's, inside the Godot editor) is
            // not started: "Connect to port 6005".
            let (item, hover) = if connect_only {
                (
                    format!("Connect to {name} ({label})"),
                    format!(
                        "Connect to the {name} language server listening on {label}, \
                         for completion and hovers in the new code editor. For Godot, \
                         the Godot editor has to be open with this project."
                    ),
                )
            } else {
                (
                    format!("Start {label}"),
                    format!(
                        "Start {name}'s language server for this project, for completion \
                         and hovers in the new code editor ({command_line}). It reads the \
                         project first (its row in the Tasks pane)."
                    ),
                )
            };
            if ui.button(item).on_hover_text(hover).clicked() {
                self.start_language_server(&root, &name, &label, connect_only);
                ui.close();
            }
        }
    }

    /// Settings ▸ Advanced ▸ start a project's language server when one
    /// of its files is opened (`auto_lsp.rs`): look at the open file when
    /// it changes (and each minute), start its server if approved, ask
    /// if not; and draw that question.
    fn auto_language_server(&mut self, ctx: &egui::Context) {
        use crate::auto_lsp::{approval_of, ask_ui, decide, Decision};
        if let Some((root, server)) = self.auto_lsp.asking.clone() {
            match ask_ui(ctx, &server) {
                Some(true) => {
                    self.auto_lsp.asking = None;
                    self.settings
                        .approved_language_servers
                        .push(approval_of(&root, &server));
                    if let Err(e) = self.settings.save() {
                        self.status = format!("Could not save settings: {e}");
                    }
                    self.start_language_server(&root, &server.name, &server.command, false);
                }
                Some(false) => {
                    self.auto_lsp.asking = None;
                    self.auto_lsp.declined.insert(approval_of(&root, &server));
                }
                None => {}
            }
            return;
        }
        if !self.settings.auto_language_servers {
            return;
        }
        let (Some(root), Some(file)) = (self.files.root(), self.editor.doc.path()) else {
            return;
        };
        if !self.auto_lsp.due(file) {
            return;
        }
        // Approvals name the folder as the disk does (no `..`, no links).
        let Ok(root) = root.canonicalize() else {
            return;
        };
        let Some(server) = crate::lsp::server_of_file(&root, file) else {
            return;
        };
        let approved = &self.settings.approved_language_servers;
        match decide(&root, &server, approved, &self.auto_lsp.declined) {
            Decision::Start => {
                // Something listens on its port already: only a connection.
                let connect = server.listening;
                self.start_language_server(&root, &server.name, &server.command, connect)
            }
            Decision::Ask => self.auto_lsp.asking = Some((root, server)),
            Decision::Nothing => {}
        }
    }

    /// Start the project's language server `name`, for the user (the
    /// Tools menu, or by itself as approved); `connect` when it is only
    /// connected to (Godot's), for the status line.
    fn start_language_server(&mut self, root: &Path, name: &str, command: &str, connect: bool) {
        // Its reading tasks run on the runtime: enter it to start them.
        let _inside = self.rt.enter();
        self.status = match crate::lsp::start_named(root, name, Some(&self.tasks)) {
            Ok(()) if connect => format!("Connected to the {name} language server ({command})"),
            Ok(()) => format!("Started the {name} language server ({command})"),
            Err(why) => why,
        };
    }

    fn problems_in_open_file(&self) -> Vec<crate::shell::Diagnostic> {
        let (Some(root), Some(path)) = (self.files.root(), self.editor.doc.path()) else {
            return Vec::new();
        };
        self.bottom
            .problems
            .iter()
            .filter(|d| root.join(&d.file) == path)
            .cloned()
            .collect()
    }

    /// A jump within Kognit is about to move the cursor (a link, a row in
    /// Problems or Changes): remember where it is now. `track_place` sees
    /// a change of file by itself; this also covers a jump inside one file.
    fn note_jump(&mut self) {
        if let Some(here) = self.current_place() {
            self.nav.record(here);
        }
    }

    /// Back (`forward == false`) or Forward through the remembered places.
    fn navigate(&mut self, forward: bool, ctx: &egui::Context) {
        let current = self.current_place();
        let target = if forward {
            self.nav.go_forward(current)
        } else {
            self.nav.go_back(current)
        };
        let Some(place) = target else {
            return;
        };
        if !place.path.is_file() {
            self.status = format!("{} is gone", place.path.display());
            return;
        }
        self.open_file(place.path.clone());
        self.editor.goto_line(ctx, place.line);
        // This move is not a new jump: tell `track_place` it is expected.
        self.nav_here = Some(place);
    }

    /// Start a tool from the Tools menu or the palette: in the background,
    /// in the project folder, as a row in the Tasks pane with its output
    /// logged. No card: the user's click is the approval. It gets the
    /// tool's name as its background name, so the agent can read its
    /// output (`read_command_output`) or stop it.
    fn start_project_tool(&mut self, tool: &crate::project_tools::ProjectTool) {
        if tool.name == crate::web_server::TOOL_NAME {
            self.start_web_server();
            return;
        }
        let Some(root) = self.files.root().map(PathBuf::from) else {
            return;
        };
        let env = crate::workspace::project_env(&root);
        let started = crate::doc_tools::start_background(
            self.rt.handle(),
            crate::tasks::Source::User,
            &root,
            &self.tasks,
            &tool.slug(),
            &tool.command,
            env,
            crate::doc_tools::TOOL_TIMEOUT,
        );
        match started {
            Ok(_) => {
                self.status = format!("Started {} (see the Tasks pane)", tool.name);
                self.show_tasks();
            }
            Err(e) => self.status = e,
        }
    }

    /// Tools ▸ Run button: pick the tool F5 starts, or none.
    fn set_run_tool(&mut self, name: Option<&str>) {
        let Some(root) = self.files.root().map(PathBuf::from) else {
            return;
        };
        self.status = match crate::project_tools::set_run_tool(&root, name) {
            Ok(()) => match name {
                Some(name) => format!("The Run button (F5) starts {name}"),
                None => "The Run button is off".to_owned(),
            },
            Err(e) => e,
        };
        self.project_tools_read = None; // read the choice again
    }

    /// The Tasks row of the Run button's tool, while it is running.
    fn project_run_task(&self) -> Option<crate::tasks::TaskId> {
        let tool = self.project_run.as_ref()?;
        let id = self.tasks.named(&tool.slug())?;
        // `then_some` gives the id only when the row is still running.
        matches!(
            self.tasks.status_of(id),
            Some((crate::tasks::State::Running, ..))
        )
        .then_some(id)
    }

    fn project_run_running(&self) -> bool {
        let web = self
            .project_run
            .as_ref()
            .is_some_and(|t| t.name == crate::web_server::TOOL_NAME);
        if web {
            self.web_server.is_some()
        } else {
            self.project_run_task().is_some()
        }
    }

    /// Does the folder have HTML in it? Looked at again every half minute.
    fn is_a_site(&mut self, root: &Path) -> bool {
        let fresh = self.site_check.as_ref().is_some_and(|(r, at, _)| {
            r == root && at.elapsed() < std::time::Duration::from_secs(30)
        });
        if !fresh {
            let site = crate::web_server::looks_like_a_site(root);
            self.site_check = Some((root.to_path_buf(), std::time::Instant::now(), site));
        }
        self.site_check.as_ref().is_some_and(|c| c.2)
    }

    /// Start serving the folder and open the page in the browser: the
    /// HTML file in the editor if there is one, else the folder's start.
    /// Already serving: just open the page again.
    fn start_web_server(&mut self) {
        let Some(root) = self.files.root().map(PathBuf::from) else {
            return;
        };
        if self.web_server.is_none() {
            match crate::web_server::WebServer::start(&self.rt, &root) {
                Ok(server) => self.web_server = Some(server),
                Err(e) => {
                    self.status = e;
                    return;
                }
            }
            self.project_tools_read = None; // the menu shows it running
        }
        let Some(server) = &self.web_server else {
            return;
        };
        let url = server.url_for(self.editor.doc.path());
        self.status = match crate::desktop::open_url(&url) {
            Ok(()) => format!(
                "Serving {} at {} (pages reload when a file changes)",
                root.display(),
                server.base_url()
            ),
            Err(e) => format!("Serving at {url}, but the browser did not open: {e}"),
        };
    }

    fn stop_web_server(&mut self) {
        if self.web_server.take().is_some() {
            self.status = "Web server stopped".into();
        }
    }

    /// F5: start the Run button's tool, unless it is running already.
    fn run_project(&mut self) {
        self.current_project_tools();
        match self.project_run.clone() {
            // The web server: F5 again opens the page again.
            Some(tool) if tool.name == crate::web_server::TOOL_NAME => self.start_web_server(),
            Some(_) if self.project_run_running() => {
                self.status = "Already running (Shift+F5 stops it)".into();
            }
            Some(tool) => self.start_project_tool(&tool),
            None => {
                self.status = "No tool is set for the Run button: Tools ▸ Run button (F5)".into();
            }
        }
    }

    /// Shift+F5, or the Stop button: end the Run button's tool.
    fn stop_project_run(&mut self) {
        let web = self
            .project_run
            .as_ref()
            .is_some_and(|t| t.name == crate::web_server::TOOL_NAME);
        if web {
            self.stop_web_server();
            return;
        }
        if let Some(id) = self.project_run_task() {
            self.tasks.stop(id);
            self.status = "Stopped".into();
        }
    }

    /// Tools ▸ Remove a tool.
    fn remove_project_tool(&mut self, name: &str) {
        let Some(root) = self.files.root().map(PathBuf::from) else {
            return;
        };
        self.status = match crate::project_tools::remove(&root, name) {
            Ok(()) => format!("Removed the tool {name}"),
            Err(e) => e,
        };
        self.project_tools_read = None; // read the list again
    }

    /// Tools ▸ Edit the tools file: open `.kognit/tools.toml` in a tab,
    /// making it (with its explanation at the top) if it is not there yet.
    fn edit_tools_file(&mut self) {
        let Some(root) = self.files.root().map(PathBuf::from) else {
            return;
        };
        let path = root.join(crate::project_tools::TOOLS_FILE);
        if !path.exists() {
            // Adding and removing a placeholder leaves an empty, explained file.
            let made = crate::project_tools::add(&root, "Example", "echo hello")
                .and_then(|_| crate::project_tools::remove(&root, "Example"));
            if let Err(e) = made {
                self.status = e;
                return;
            }
        }
        self.open_file(path);
    }

    /// Tools ▸ Add a tool…: a name, a command, and a search over the
    /// programs installed on this computer to fill them in.
    fn tool_window(&mut self, ctx: &egui::Context) {
        // Taken out while it is drawn, so the closure below can use `self`
        // freely; put back unless the window was closed.
        let Some(mut dialog) = self.tool_dialog.take() else {
            return;
        };
        let Some(root) = self.files.root().map(PathBuf::from) else {
            return; // the folder was closed under it
        };
        // The list of programs is read once, the first time it is shown.
        if dialog.programs.is_none() {
            dialog.programs = Some(crate::project_tools::installed_programs());
        }
        let mut open = true; // the window's own close button clears it
        let mut added = false;
        let mut cancelled = false;
        egui::Window::new("Add a tool")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("A program this project uses, started from the Tools menu.");
                ui.add_space(4.0);
                egui::Grid::new("tool_fields")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Name");
                        ui.add(
                            egui::TextEdit::singleline(&mut dialog.name)
                                .hint_text("Run game")
                                .desired_width(340.0),
                        );
                        ui.end_row();
                        ui.label("Command");
                        ui.add(
                            egui::TextEdit::singleline(&mut dialog.command)
                                .hint_text("godot --path .")
                                .desired_width(340.0),
                        );
                        ui.end_row();
                        ui.label("Find a program");
                        ui.add(
                            egui::TextEdit::singleline(&mut dialog.find)
                                .hint_text("type part of its name")
                                .desired_width(340.0),
                        );
                        ui.end_row();
                    });
                // Matches among the installed programs: a click fills the
                // fields above, to adjust before adding.
                let programs = dialog.programs.as_deref().unwrap_or_default();
                let hits = crate::project_tools::search(programs, &dialog.find, 8);
                let mut picked = None;
                for program in hits {
                    if ui
                        .button(format!("{}   ({})", program.name, program.command))
                        .clicked()
                    {
                        picked = Some(program.clone());
                    }
                }
                if let Some(program) = picked {
                    dialog.name = program.name;
                    dialog.command = program.command;
                    dialog.find.clear();
                }
                ui.weak("The command runs in the project folder, in the background.");
                if let Some(error) = &dialog.error {
                    ui.colored_label(crate::theme::palette(ui.ctx()).err, error);
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Add").clicked() {
                        match crate::project_tools::add(&root, &dialog.name, &dialog.command) {
                            Ok(_) => added = true,
                            Err(e) => dialog.error = Some(e),
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        cancelled = true;
                    }
                });
            });
        if added {
            self.status = format!("Added the tool {}", dialog.name.trim());
            self.project_tools_read = None; // read the list again
        } else if open && !cancelled {
            // Still open: keep it for the next frame.
            self.tool_dialog = Some(dialog);
        }
    }

    /// Help ▸ How to…: show the guide (`docs/HOWTO.md`, compiled in) in a
    /// tab, as rendered Markdown. A tab shows a file, so the guide is
    /// written beside the settings first; it is written again each time,
    /// so it is always this build's guide.
    fn show_howto(&mut self) {
        let Some(dir) = dirs::config_dir().map(|d| d.join("kognit")) else {
            self.status = "No settings folder to keep the guide in".into();
            return;
        };
        let path = dir.join("HOWTO.md");
        // `and_then` runs the write only if the folder could be made.
        let written = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, HOWTO));
        if let Err(e) = written {
            self.status = format!("Could not write the guide: {e}");
            return;
        }
        self.open_file(path);
        // An open tab may hold an older build's text: read the file again.
        if !self.editor.doc.is_dirty() {
            if let Some(path) = self.editor.doc.path().map(PathBuf::from) {
                if let Ok(doc) = Document::open(&path) {
                    self.editor.set_document(doc);
                }
            }
        }
        self.editor.mode = crate::editor::ViewMode::Preview;
        self.status = "How to… (Help menu)".into();
    }

    /// Help ▸ About Kognit: the version and where the project lives.
    fn about_window(&mut self, ctx: &egui::Context) {
        if !self.show_about {
            return;
        }
        let mut open = true; // the window's own close button clears it
        let mut howto = false;
        egui::Window::new("About Kognit")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.heading("Kognit");
                // `env!` reads the value when Kognit is compiled.
                ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                ui.label("An editor with Claude built in.");
                ui.hyperlink(env!("CARGO_PKG_REPOSITORY"));
                ui.add_space(6.0);
                if ui.button("How to…").clicked() {
                    howto = true;
                }
            });
        if howto {
            self.show_howto();
            open = false;
        }
        self.show_about = open;
    }

    /// The body of one pane. The tab bar above it is drawn by the tree
    /// and already names the pane, so bodies carry no title of their own.
    fn draw_pane(
        &mut self,
        ui: &mut egui::Ui,
        pane: crate::layout::Pane,
        p: &crate::theme::Palette,
        jump: &mut Option<crate::bottom::Jump>,
    ) {
        use crate::layout::Pane;
        // Paint the whole pane first (a frame only paints behind its
        // content), then lay the content out with the pane's margin.
        let frame = match pane {
            Pane::Editor => crate::theme::base_frame(p),
            _ => crate::theme::panel_frame(p.surface),
        };
        ui.painter().rect_filled(ui.max_rect(), 0.0, frame.fill);
        egui::Frame::NONE
            .inner_margin(frame.inner_margin)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                let root = self.files.root().map(PathBuf::from);
                match pane {
                    Pane::Files => {
                        ui.horizontal(|ui| {
                            if let Some(root) = self.files.root() {
                                let name = root
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_else(|| root.display().to_string());
                                ui.label(egui::RichText::new(name).strong())
                                    .on_hover_text(root.display().to_string());
                            } else {
                                ui.weak("No folder open");
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        // Font Awesome's refresh icon: the
                                        // fonts have no ↻.
                                        .small_button("\u{f021}")
                                        .on_hover_text("Re-read the folder")
                                        .clicked()
                                    {
                                        self.files.refresh();
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        crate::theme::pane_title(ui, p, "Folder");
                        // Git's marks, from the Git pane's last status read.
                        let git = &self.git;
                        let mark = |path: &std::path::Path| {
                            git.mark(path).map(|m| (m.letter(), m.colour(p), m.tip()))
                        };
                        let mut menu = None;
                        if let Some((path, pinned)) = self.files.ui(ui, &mark, &mut menu) {
                            if pinned {
                                self.request_open_file(path);
                            } else {
                                self.open_preview_file(path);
                            }
                        }
                        if menu.is_some() {
                            self.files_menu_pick = menu;
                        }
                    }
                    Pane::Open => self.open_pane(ui, p),
                    Pane::Outline => {
                        let ctx = ui.ctx().clone();
                        self.outline_pane(ui, p, &ctx);
                    }
                    Pane::Editor => {
                        if let Some((_, review, applied)) = &mut self.review {
                            // While an agent turn runs, the review takes no
                            // decisions: an agent that can drive the window
                            // (the inspector) must not keep its own edits,
                            // and a mid-turn misclick is no better.
                            let busy = self.chat.is_busy();
                            // (this file's place, files in the run)
                            let place = (
                                self.review_taken,
                                self.review_taken + self.review_queue.len(),
                            );
                            let action = ui
                                .add_enabled_ui(!busy, |ui| {
                                    review_ui(
                                        ui,
                                        review,
                                        *applied,
                                        place,
                                        &mut self.reject_all_armed,
                                    )
                                })
                                .inner;
                            if busy {
                                ui.label(
                                    egui::RichText::new(
                                        "Claude is working; keep or revert when the turn ends.",
                                    )
                                    .color(p.accent),
                                );
                            }
                            match action {
                                ReviewAction::None => {}
                                ReviewAction::Apply if !busy => self.finish_review(true),
                                ReviewAction::Discard if !busy => self.finish_review(false),
                                ReviewAction::ApplySet if !busy => self.finish_review_set(true),
                                ReviewAction::DiscardSet if !busy => self.finish_review_set(false),
                                _ => {}
                            }
                        } else {
                            // The Git pane's status read is the fresher (it
                            // sees a switch at once); the tree's `.git/HEAD`
                            // read covers the moment before it arrives.
                            let branch =
                                self.git.branch().or(self.files.branch()).map(str::to_owned);
                            if self.settings.editor_tabs {
                                self.editor_tab_strip(ui, p);
                            }
                            self.editor.ui(ui, self.chat.is_busy(), branch.as_deref());
                        }
                    }
                    Pane::Chat => {
                        let agent = self.agent_context();
                        let header = HeaderOptions {
                            models: &self.models,
                            current_model: &self.settings.model,
                            current_effort: &self.settings.effort,
                            backend: Backend::from_setting(&self.settings.backend),
                        };
                        self.chat.show_notes = self.settings.show_kognit_notes;
                        let action =
                            self.chat
                                .ui(ui, &self.rt, self.provider.clone(), &agent, header);
                        self.apply_header_action(action);
                    }
                    Pane::Terminal => self.terminal.ui(ui, root),
                    Pane::Tasks => {
                        let jobs = std::mem::take(&mut self.shell_jobs);
                        let actions = self.tasks_view.ui(ui, p, &self.tasks, &jobs);
                        self.shell_jobs = jobs;
                        self.apply_task_actions(actions);
                    }
                    Pane::Changes => {
                        let ctx = ui.ctx().clone();
                        for action in self.changes.ui(ui, p, root.as_deref()) {
                            self.apply_change_action(action, &ctx);
                        }
                    }
                    Pane::Problems => {
                        let checker = root
                            .as_deref()
                            .and_then(|r| crate::shell::detect_checker(r, None))
                            .map(|(_, c)| c);
                        let tests = self.test_command();
                        let (j, run) = self.bottom.problems_ui(
                            ui,
                            p,
                            root.as_deref(),
                            checker.as_deref(),
                            tests.as_deref(),
                            self.check_running,
                        );
                        *jump = j;
                        // The command for the button that was pressed.
                        let command = match run {
                            Some(crate::bottom::Run::Check) => checker,
                            Some(crate::bottom::Run::Tests) => tests,
                            None => None,
                        };
                        if let (Some(kind), Some(command)) = (run, command) {
                            self.run_for_problems(command, kind);
                        }
                    }
                    Pane::Logs => self.bottom.logs_ui(ui, p, root.as_deref()),
                    Pane::Memory => {
                        if let Some(crate::memory::Action::OpenFile(path)) =
                            self.memory.ui(ui, p, root.as_deref())
                        {
                            self.request_open_file(path);
                        }
                    }
                    Pane::Todo => {
                        let busy = self.chat.is_busy();
                        if let Some(crate::todo::Action::OpenFile(path)) =
                            self.todo.ui(ui, p, root.as_deref(), busy)
                        {
                            self.request_open_file(path);
                        }
                    }
                    Pane::Git => {
                        let busy = self.chat.is_busy();
                        for action in self.git.ui(ui, p, root.as_deref(), busy) {
                            match action {
                                crate::git_pane::Action::OpenFile(path) => {
                                    self.request_open_file(path)
                                }
                                crate::git_pane::Action::FilesChanged => self.reload_clean_tabs(),
                                crate::git_pane::Action::AskAgent(text) => {
                                    self.draft_for_agent(&text)
                                }
                            }
                        }
                    }
                    Pane::Web => self.web.ui(ui, p, &self.rt),
                    Pane::Welcome => {
                        let shown = self.settings.show_welcome;
                        if let Some(action) = self.welcome.ui(ui, p, &self.history, shown) {
                            self.welcome_pick = Some(action);
                        }
                    }
                    Pane::Mcp => self.mcp_pane.ui(ui, p, &self.chat.mcp_activity()),
                    Pane::Usage => {
                        self.usage_pane
                            .ui(ui, p, self.chat.acp_agent_name(), self.chat.usage())
                    }
                    Pane::CodeMap => {
                        // A link in it opens a file at a line, like a row
                        // of the Problems tab.
                        if let Some(place) = self.code_map.ui(ui, p) {
                            *jump = Some(place);
                        }
                    }
                    Pane::Search => {
                        if let Some(place) = self.search.ui(ui, p) {
                            *jump = Some(place);
                        }
                    }
                }
            });
    }

    /// File ▸ Restart Kognit: close the window as Quit does (asking about
    /// unsaved files first), and have a new Kognit started afterwards.
    /// Checked first, so a missing program file is reported here rather
    /// than by a window that closes and never comes back.
    fn restart(&mut self, ctx: &egui::Context) {
        match crate::restart::program() {
            Ok(_) => {
                self.restarting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.status = e,
        }
    }

    /// Open the inspector port, as `EGUI_INSPECTION=1` would at startup.
    /// Loopback only; the thread it spawns lives for the process, which is
    /// why there is no stop: turning the setting off takes effect at the
    /// next start. A second Kognit finds 5719 taken by the first, so the
    /// next few ports are tried in turn; the one that worked is shown in
    /// Settings and told to the agent.
    fn start_inspection(&mut self, ctx: &egui::Context) {
        ctx.add_plugin(egui_inspection::InspectionPlugin::new(Some(
            "Kognit".into(),
        )));
        let mut last_error = String::new();
        for port in INSPECTOR_PORT..INSPECTOR_PORT + INSPECTOR_TRIES {
            let addr = format!("127.0.0.1:{port}");
            match egui_inspection::serve(ctx, &addr) {
                Ok(()) => {
                    self.inspection_port = Some(port);
                    self.status = format!("Inspector listening on {addr}");
                    return;
                }
                Err(e) => last_error = e.to_string(),
            }
        }
        self.status = format!("Inspector could not listen: {last_error}");
    }

    /// What the user picked in Connect an assistant.
    fn apply_connect_action(&mut self, action: crate::connect::Action) {
        use crate::connect::Action;
        match action {
            Action::UseApiKey(key) => {
                self.settings.api_key = key;
                self.settings.backend = Backend::Api.as_setting().to_owned();
                self.rebuild_provider();
                self.status = match &self.provider_error {
                    None => "Connected to the Claude API".into(),
                    Some(e) => format!("Key saved, but: {e}"),
                };
            }
            Action::UseAgent { command, name } => {
                self.settings.acp_command = command;
                self.settings.backend = Backend::Acp.as_setting().to_owned();
                self.chat.clear(); // a new agent means a new session
                self.status = format!("Agent: {name}. It starts with your first message.");
                self.chat.note(&format!(
                    "{name} is set as the agent. The first message starts it (npx downloads \
                     it the first time, which can take a minute); if it needs you to sign \
                     in, a window or terminal prompt will appear."
                ));
            }
        }
        if let Err(e) = self.settings.save() {
            tracing::warn!("could not save settings: {e}");
        }
    }

    /// The command that runs the project's tests, for the Problems pane's
    /// Run tests button. Looked up again every couple of seconds, not
    /// every frame: finding it reads `kognit.toml` and looks for files.
    /// (How long it may run is read when the button is pressed.)
    fn test_command(&mut self) -> Option<String> {
        let root = self.files.root()?.to_path_buf();
        let fresh = self
            .test_command_read
            .as_ref()
            .is_some_and(|(for_root, at, _)| {
                *for_root == root && at.elapsed() < std::time::Duration::from_secs(2)
            });
        if !fresh {
            let command = crate::testrun::plan(&root).map(|plan| plan.command);
            self.test_command_read = Some((root, std::time::Instant::now(), command));
        }
        self.test_command_read
            .as_ref()
            .and_then(|(_, _, command)| command.clone())
    }

    /// Run the project's checker or its tests from the Problems pane: a
    /// Tasks row, the output in the Agent output tab, and what the output
    /// says into the pane, the same path `get_diagnostics` and `run_tests`
    /// take.
    fn run_for_problems(&mut self, command: String, kind: crate::bottom::Run) {
        let Some(root) = self.files.root().map(Path::to_path_buf) else {
            return;
        };
        self.check_running = true;
        let tasks = self.tasks.clone();
        let problems = self.problems_tx.clone();
        let output = self.output_log_tx.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        self.check_done = Some(done_rx);
        // Ten minutes, or for the tests what the project's `[test]
        // timeout_secs` allows a long suite.
        // For the tests, the project's plan also says which lines of the
        // output it wants shown whatever else is (`[test] watch`).
        let plan = match kind {
            crate::bottom::Run::Check => None,
            crate::bottom::Run::Tests => crate::testrun::plan(&root),
        };
        let limit = plan
            .as_ref()
            .map_or(crate::testrun::DEFAULT_TIMEOUT, |plan| plan.timeout_secs);
        let (watch, show) = plan.map(|plan| (plan.watch, plan.show)).unwrap_or_default();
        self.rt.spawn(async move {
            // With the project's `[env]` (kognit.toml), like the tools.
            let env = crate::workspace::project_env(&root);
            let result = crate::shell::run_shell_with(
                &root,
                &command,
                std::time::Duration::from_secs(limit),
                &env,
                None,
                Some(&tasks),
            )
            .await;
            match result {
                Ok(r) => {
                    // The whole output is read for problems; the log gets
                    // it cut in the middle if it is long.
                    let (rows, source) = match kind {
                        crate::bottom::Run::Check => {
                            let mut rows = crate::shell::parse_diagnostics(&r.output);
                            crate::shell::relative_to(&root, &mut rows);
                            (rows, command.clone())
                        }
                        crate::bottom::Run::Tests => {
                            let (rows, went) =
                                crate::testrun::for_problems(&root, &r.output, &watch, &show);
                            // "cargo test (229 passed, 0 failed)", or how
                            // it ended if the output counted nothing.
                            let went = if went.is_empty() { r.status() } else { went };
                            (rows, format!("{command} ({went})"))
                        }
                    };
                    let _ = output.send(format!(
                        "$ {command}\n{}\n[{}]\n\n",
                        crate::shell::truncate_middle(&r.output),
                        r.status()
                    ));
                    let _ = problems.send((source, rows));
                }
                Err(e) => {
                    let _ = output.send(format!("$ {command}\n{e}\n\n"));
                    let _ = problems.send((format!("{command} (failed: {e})"), Vec::new()));
                }
            }
            let _ = done_tx.send(());
        });
    }

    /// A click in the Changes pane.
    fn apply_change_action(&mut self, action: crate::changes::Action, ctx: &egui::Context) {
        use crate::changes::Action;
        match action {
            Action::Open { path, line } => {
                self.note_jump();
                self.open_file(path);
                self.editor.goto_line(ctx, line);
            }
            Action::DiffAgain(change) => {
                // Only meaningful while the file still holds what the agent
                // left; after further edits the diff would not line up.
                let Some(path) = change.path.clone() else {
                    return;
                };
                let current = self
                    .editor
                    .with_path_mut(&path)
                    .map(|pane| pane.doc.text().to_owned())
                    .or_else(|| std::fs::read_to_string(&path).ok());
                if current.as_deref() != Some(change.after.as_str()) {
                    self.status = format!(
                        "{} has changed since that review; nothing to show again",
                        path.display()
                    );
                    return;
                }
                if self.review.is_some() {
                    self.status = "Finish the current review first".into();
                    return;
                }
                self.open_file(path);
                self.review_queue.push_front(change);
                self.review_taken = 0; // a run of one: no "file N of M" line
                self.force_review = true;
                self.advance_review();
            }
            Action::Clear => self.changes.clear(),
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let p = crate::theme::palette(ui.ctx());
        egui::Panel::bottom("status")
            .frame(
                egui::Frame::NONE
                    .fill(p.raised)
                    .inner_margin(egui::Margin::symmetric(10, 3)),
            )
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let msg = if !self.editor.status.is_empty() {
                        std::mem::take(&mut self.editor.status)
                    } else {
                        String::new()
                    };
                    if !msg.is_empty() {
                        self.status = msg;
                    }
                    ui.weak(&self.status);
                    // Commands that run and end, and what keeps running
                    // (language servers, background commands), apart.
                    let (commands, background) = self.tasks.running_split();
                    let running = commands
                        + self
                            .shell_jobs
                            .iter()
                            .filter(|j| j.command.is_some())
                            .count();
                    let mut open_tasks = false;
                    let mut open_usage = false;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if background > 0 {
                            // Quieter: these are meant to keep running.
                            let text = format!("◆ {background} in the background");
                            if ui
                                .add(
                                    egui::Label::new(egui::RichText::new(text).color(p.muted))
                                        .sense(egui::Sense::click()),
                                )
                                .on_hover_text(
                                    "Language servers and background commands: they keep \
                                     running until stopped. Show the Tasks pane",
                                )
                                .clicked()
                            {
                                open_tasks = true;
                            }
                        }
                        if running > 0 {
                            // A quiet reminder that something is still going,
                            // wherever the Tasks pane is; click to see it.
                            let text = if running == 1 {
                                "● 1 command running".to_owned()
                            } else {
                                format!("● {running} commands running")
                            };
                            if ui
                                .add(
                                    egui::Label::new(egui::RichText::new(text).color(p.accent))
                                        .sense(egui::Sense::click()),
                                )
                                .on_hover_text("Show the Tasks pane")
                                .clicked()
                            {
                                open_tasks = true;
                            }
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_millis(500));
                        }
                        if self.inspection_port.is_some() {
                            ui.weak("inspectable").on_hover_text(
                                "The inspector port is open (Settings ▸ Inspection)",
                            );
                        }
                        if let Some(server) = &self.web_server {
                            let url = server.url_for(self.editor.doc.path());
                            let text = format!(
                                "\u{f0ac}  {}",
                                // "127.0.0.1:8000": the address without its
                                // `http://` and closing slash.
                                server
                                    .base_url()
                                    .trim_start_matches("http://")
                                    .trim_end_matches('/')
                            );
                            if ui
                                .add(
                                    egui::Label::new(egui::RichText::new(text).color(p.accent))
                                        .sense(egui::Sense::click()),
                                )
                                .on_hover_text(
                                    "Kognit's web server: click to open the page in the \
                                     browser. Tools ▸ Stop the web server ends it.",
                                )
                                .clicked()
                            {
                                if let Err(e) = crate::desktop::open_url(&url) {
                                    self.status = e;
                                }
                            }
                        }
                        if self.chat.remote_control_link().is_some() {
                            let phone = egui::RichText::new(format!(
                                "{} Remote Control",
                                crate::chat::PHONE
                            ))
                            .color(p.accent);
                            if ui
                                .add(egui::Label::new(phone).sense(egui::Sense::click()))
                                .on_hover_text(
                                    "Remote Control is on: click for the link, and a QR code \
                                     to scan with your phone",
                                )
                                .clicked()
                            {
                                self.show_phone = !self.show_phone;
                            }
                        }
                        if let Some(name) = self.chat.acp_agent_name() {
                            ui.weak(format!("agent: {name}"));
                            // Right to left: this lands left of the agent.
                            open_usage = self.usage_meter(ui);
                        } else if let Some(err) = &self.provider_error {
                            ui.colored_label(ui.visuals().warn_fg_color, err);
                        } else if let Some((inp, out)) = self.chat.last_usage() {
                            ui.weak(format!("last turn: {inp} in / {out} out tokens"));
                        }
                    });
                    if open_tasks {
                        self.show_tasks();
                    }
                    if open_usage {
                        self.settings.terminal_open = true;
                        crate::layout::activate(&mut self.layout, crate::layout::Pane::Usage);
                    }
                });
            });
    }

    /// The status bar's usage meters: a small bar for the agent's context
    /// window, and for each plan limit worth a place there, with the full
    /// card on hover. True when one was clicked (open the Usage pane).
    fn usage_meter(&self, ui: &mut egui::Ui) -> bool {
        let (Some(usage), limits) = self.chat.usage() else {
            return false;
        };
        let p = crate::theme::palette(ui.ctx());
        let meters = crate::usage::meters(Some(usage), limits);
        let agent = self.chat.acp_agent_name();
        let mut clicked = false;
        // The row is laid out right to left, so the last meter is drawn
        // first; `rev` keeps them reading context, 5h, 7d from the left.
        for meter in meters.iter().rev().filter(|m| m.in_status_bar) {
            let response = crate::usage_card::compact(ui, &p, meter).on_hover_ui(|ui| {
                crate::usage_card::card(ui, &p, agent, &meters, usage.cost, 280.0);
                ui.label(
                    egui::RichText::new("Click for the Usage pane")
                        .small()
                        .color(p.muted),
                );
            });
            clicked |= response.clicked();
            ui.add_space(6.0); // a gap between one meter's value and the next name
        }
        clicked
    }

    /// Close all, with unsaved files among them: save them, drop them, or
    /// keep everything open.
    fn close_all_dialog(&mut self, ctx: &egui::Context) {
        let names: Vec<String> = self
            .editor
            .dirty()
            .into_iter()
            .filter_map(|i| self.editor.pane_mut(i).map(|p| p.doc.title()))
            .collect();
        let mut decision: Option<bool> = None; // Some(true)=close all, Some(false)=cancel
        egui::Window::new("Close all files")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(format!("Unsaved: {}", names.join(", ")));
                ui.horizontal(|ui| {
                    if ui.button("Save all and close").clicked() {
                        match self.editor.save_all() {
                            Ok(()) if self.editor.dirty().is_empty() => decision = Some(true),
                            Ok(()) => {
                                self.status = "An untitled document needs Save As first".into()
                            }
                            Err(e) => self.status = format!("Save failed: {e}"),
                        }
                    }
                    if ui.button("Close without saving").clicked() {
                        decision = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        decision = Some(false);
                    }
                });
            });
        match decision {
            Some(true) => {
                self.pending_close_all = false;
                self.editor.close_all();
                self.status = "Closed all files".into();
                self.save_session();
            }
            Some(false) => self.pending_close_all = false,
            None => {}
        }
    }

    /// Two cases share one dialog: closing a dirty tab, and closing the
    /// window with dirty tabs.
    fn unsaved_changes_dialog(&mut self, ctx: &egui::Context) {
        if self.pending_close_all {
            self.close_all_dialog(ctx);
            return;
        }
        if let Some(i) = self.pending_close {
            let Some(title) = self.editor.pane_mut(i).map(|p| p.doc.title()) else {
                self.pending_close = None;
                return;
            };
            let mut decision: Option<bool> = None; // Some(true)=close, Some(false)=cancel
            egui::Window::new("Unsaved changes")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!("“{title}” has unsaved changes."));
                    ui.horizontal(|ui| {
                        if ui.button("Save and close").clicked() {
                            if let Some(p) = self.editor.pane_mut(i) {
                                if p.doc.path().is_some() {
                                    p.save();
                                    decision = Some(!p.doc.is_dirty());
                                } else if let Some(dest) = rfd::FileDialog::new().save_file() {
                                    decision = Some(p.doc.save_as(dest).is_ok());
                                }
                            }
                        }
                        if ui.button("Discard and close").clicked() {
                            decision = Some(true);
                        }
                        if ui.button("Cancel").clicked() {
                            decision = Some(false);
                        }
                    });
                });
            match decision {
                Some(true) => {
                    self.pending_close = None;
                    self.editor.close(i);
                    self.save_session();
                }
                Some(false) => self.pending_close = None,
                None => {}
            }
            return;
        }
        if self.pending_quit {
            let names: Vec<String> = self
                .editor
                .dirty()
                .into_iter()
                .filter_map(|i| self.editor.pane_mut(i).map(|p| p.doc.title()))
                .collect();
            let mut decision: Option<bool> = None; // Some(true)=quit, Some(false)=stay
                                                   // The same question serves Quit and Restart; only the words differ.
            let verb = if self.restarting { "restart" } else { "quit" };
            // A review is saved with the folder and comes back; only the
            // files of it that cannot be saved are worth a question.
            let waiting = if self.review_warning_waived {
                0
            } else {
                self.reviews_not_saved()
            };
            let title = if names.is_empty() {
                if waiting > 0 {
                    "Review still open"
                } else {
                    "Commands still running"
                }
            } else {
                "Unsaved changes"
            };
            let jobs = self.tasks.running_backgrounds();
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    if !names.is_empty() {
                        ui.label(format!("Unsaved: {}", names.join(", ")));
                    }
                    if waiting > 0 {
                        let verb = if self.restarting {
                            "Restarting"
                        } else {
                            "Quitting"
                        };
                        ui.label(review_warning(waiting, verb));
                    }
                    if !jobs.is_empty() {
                        let effect = if self.restarting {
                            "Restarting stops them; they are not started again."
                        } else {
                            "Quitting stops them."
                        };
                        ui.label(background_jobs_warning(&jobs, effect));
                    }
                    ui.horizontal(|ui| {
                        if names.is_empty() {
                            let anyway = if self.restarting {
                                "Restart anyway"
                            } else {
                                "Quit anyway"
                            };
                            if ui.button(anyway).clicked() {
                                decision = Some(true);
                            }
                            let back = if waiting > 0 {
                                "Back to the review"
                            } else {
                                "Keep working"
                            };
                            if ui.button(back).clicked() {
                                decision = Some(false);
                            }
                            return;
                        }
                        if ui.button(format!("Save all and {verb}")).clicked() {
                            match self.editor.save_all() {
                                Ok(()) if self.editor.dirty().is_empty() => decision = Some(true),
                                Ok(()) => {
                                    self.status = "An untitled document needs Save As first".into()
                                }
                                Err(e) => self.status = format!("Save failed: {e}"),
                            }
                        }
                        let without = if self.restarting {
                            "Restart without saving"
                        } else {
                            "Quit without saving"
                        };
                        if ui.button(without).clicked() {
                            decision = Some(true);
                        }
                        if ui.button("Cancel").clicked() {
                            decision = Some(false);
                        }
                    });
                });
            match decision {
                Some(true) => {
                    self.pending_quit = false;
                    self.quit_confirmed = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Some(false) => {
                    self.pending_quit = false;
                    self.restarting = false;
                    self.review_warning_waived = false;
                }
                None => {}
            }
        }
    }

    /// How many changed files wait for the user's review: the one on
    /// screen and those queued behind it.
    fn review_waiting(&self) -> usize {
        usize::from(self.review.is_some()) + self.review_queue.len()
    }

    /// The agent edited files with its own tools, not through Kognit. Compare
    /// the disk with the snapshots taken when it announced those files, turn
    /// each difference into an already-applied change for review, and reload
    /// the open document if it was one of them.
    fn collect_native_edits(&mut self) {
        let mut snapshots = std::mem::take(&mut self.acp_native_before);
        let unsaved = std::mem::take(&mut self.acp_native_unsaved);
        if let (Some(before), Some(root)) = (self.acp_git_before.take(), self.files.root()) {
            let root = std::path::Path::new(root);
            // A tool call's snapshot is the file as the call was announced.
            // A shell command earlier in the turn (or in an earlier turn
            // held with this one while the screen was locked) may already
            // have changed it, and the review would miss that. Git's view
            // from the turn's start is older, so where git knows the file,
            // its text is the "before". (Not for the user's unsaved text:
            // that is what a revert must bring back.)
            for (path, text) in snapshots.iter_mut() {
                if unsaved.contains(path) {
                    continue;
                }
                if let Some(start) = crate::gitwatch::text_at(root, &before, path) {
                    *text = start;
                }
            }
            // Git fallback: anything dirty now that was not when the turn
            // began, unless a tool call already told us about the file.
            for c in crate::gitwatch::changes_since(root, &before) {
                snapshots.entry(c.path).or_insert(c.before);
            }
        }
        for (path, before) in snapshots {
            // A deleted file reads as "" here, which the review shows as
            // every line removed; rejecting it recreates the file.
            let after = std::fs::read_to_string(&path).unwrap_or_default();
            // Unchanged, or the to-do list as only Kognit's `todo_add` and
            // `todo_done` left it: the user sees that in the To do pane.
            if after == before || crate::todo::written_by_tool(&path, &after) {
                continue;
            }
            let key: DocKey = Some(path.clone());
            // Bring an open tab in line with the disk so the review's
            // "expected text" check passes and nothing is overwritten.
            if let Ok(doc) = Document::open(&path) {
                if let Some(pane) = self.editor.with_path_mut(&path) {
                    pane.set_document(doc);
                }
            }
            // A write that *did* come through Kognit already has a change
            // entry; just make sure its "after" is the final disk text.
            // (Only an applied one: a proposal from `insert_at_cursor` for
            // the same file is the editor's text, not the disk's.)
            match self
                .acp_changes
                .iter_mut()
                .find(|c| c.path == key && c.applied)
            {
                Some(c) => c.after = after,
                None => self.acp_changes.push(FileChange {
                    path: key,
                    before,
                    after,
                    applied: true,
                }),
            }
        }
    }

    /// Serve one `terminal/*` request from an ACP agent using the terminal panel.
    fn handle_acp_terminal(&mut self, ev: crate::acp::AcpEvent, ctx: &egui::Context) {
        use crate::acp::{AcpEvent, ExitInfo, TerminalSnapshot};
        match ev {
            AcpEvent::TerminalCreate {
                command,
                args,
                env,
                cwd,
                reply,
            } => {
                let root = self.files.root().map(PathBuf::from);
                let cwd = match cwd {
                    Some(c) => match self.acp_path_allowed(&c) {
                        Ok(p) => Some(p),
                        Err(e) => {
                            let _ = reply.send(Err(e));
                            return;
                        }
                    },
                    None => root,
                };
                let mut argv = vec![command];
                argv.extend(args);
                match self.terminal.open_command(&argv, cwd.as_deref(), &env, ctx) {
                    Ok(uid) => {
                        // The Tasks pane lists it; the sweep each frame
                        // finishes it when the tab's process exits.
                        let task = self
                            .tasks
                            .start(&argv.join(" "), crate::tasks::Source::AcpTerminal);
                        self.tasks.link_terminal(task, uid);
                        // The agent's `execute` tool call already made a row
                        // for this command (timed from the call); this tab
                        // is the real thing, so the placeholder goes and the
                        // call's updates follow the tab's row instead.
                        if let Some(own) = self.tasks.newest_silent(crate::tasks::Source::AcpOwn) {
                            self.tasks.remove(own);
                            for v in self.acp_cmd_tasks.values_mut() {
                                if *v == own {
                                    *v = task;
                                }
                            }
                        }
                        self.acp_terminal_seq += 1;
                        let id = format!("kognit-term-{}", self.acp_terminal_seq);
                        self.acp_terminals.insert(id.clone(), uid);
                        self.settings.terminal_open = true;
                        let _ = reply.send(Ok(id));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                }
            }
            AcpEvent::TerminalOutput { id, reply } => {
                let result = match self.acp_terminals.get(&id).copied() {
                    Some(uid) => match self.terminal.session_mut(uid) {
                        Some(s) => {
                            s.poll_exit();
                            let (output, truncated) = s.agent_output();
                            Ok(TerminalSnapshot {
                                output,
                                truncated,
                                exit: s.exit_code.map(|c| ExitInfo {
                                    code: Some(c),
                                    signal: s.exit_signal.clone(),
                                }),
                            })
                        }
                        None => Err("terminal was closed".into()),
                    },
                    None => Err(format!("unknown terminal {id}")),
                };
                let _ = reply.send(result);
            }
            AcpEvent::TerminalWait { id, reply } => match self.acp_terminals.get(&id).copied() {
                Some(uid) => self.acp_waiters.push((uid, reply)),
                None => {
                    let _ = reply.send(Err(format!("unknown terminal {id}")));
                }
            },
            AcpEvent::TerminalKill { id, reply } => {
                if let Some(s) = self
                    .acp_terminals
                    .get(&id)
                    .copied()
                    .and_then(|uid| self.terminal.session_mut(uid))
                {
                    s.kill();
                }
                let _ = reply.send(Ok(()));
            }
            AcpEvent::AgentCommand { id, title, status } => {
                // The agent's own shell command, timed from the tool call
                // itself. Output and the exit code arrive separately (if the
                // adapter sends them); "completed" without them is "done".
                let task = match self.acp_cmd_tasks.get(&id) {
                    Some(t) => *t,
                    None => {
                        let t = self.tasks.start(
                            title.as_deref().unwrap_or("agent command"),
                            crate::tasks::Source::AcpOwn,
                        );
                        self.acp_cmd_tasks.insert(id.clone(), t);
                        t
                    }
                };
                // A row that became a Terminal tab keeps the tab's name and
                // ends when its process does, not when the tool call says.
                if self.tasks.source_of(task) != Some(crate::tasks::Source::AcpOwn) {
                    return;
                }
                if let Some(t) = title {
                    self.tasks.rename(task, &t);
                }
                match status.as_deref() {
                    Some("completed") => self.tasks.finish(task, crate::tasks::State::Ended),
                    Some("failed") => self
                        .tasks
                        .finish(task, crate::tasks::State::Failed("failed".into())),
                    _ => {}
                }
            }
            AcpEvent::TerminalText { id, title, data } => {
                // A command the agent ran itself: mirror its output into the
                // shared "Agent output" tab, with a header the first time this
                // command id is seen. (Real PTYs the agent asks us to open get
                // their own tabs; mirrors all go to one place.)
                let task = self.task_for_terminal(&id, title.as_deref());
                self.tasks.feed(task, data.as_bytes());
                self.terminal.log_agent_output(&data);
                self.settings.terminal_open = true;
            }
            AcpEvent::FilesMayChange(files) => {
                for (p, text) in files {
                    // Only files inside the workspace; the first sighting in
                    // a turn wins, so a second edit does not erase the original.
                    let Ok(resolved) = self.acp_path_allowed(&p) else {
                        continue;
                    };
                    if self.acp_native_before.contains_key(&resolved) {
                        continue;
                    }
                    // The text as the agent's thread read it when the call was
                    // announced (none: a new file), not the disk now, which a
                    // locked screen can make much later. An open document with
                    // unsaved changes is the user's text, so that is "before".
                    let open_unsaved = self.current_doc_key().as_deref()
                        == Some(resolved.as_path())
                        && self.editor.doc.is_dirty();
                    let before = if open_unsaved {
                        self.acp_native_unsaved.insert(resolved.clone());
                        self.editor.doc.text().to_owned()
                    } else {
                        text.unwrap_or_default()
                    };
                    self.acp_native_before.insert(resolved, before);
                }
            }
            AcpEvent::TerminalExited { id, code } => {
                if let Some(task) = self.acp_term_logs.remove(&id) {
                    self.tasks
                        .finish(task, crate::tasks::State::Exited(code.map(|c| c as i32)));
                    let line = match code {
                        Some(c) => format!("\n[exit code {c}]\n\n"),
                        None => "\n[finished]\n\n".to_owned(),
                    };
                    self.terminal.log_agent_output(&line);
                }
            }
            AcpEvent::TerminalRelease { id, reply } => {
                // Kill if still running; keep the tab so the user can read it.
                if let Some(uid) = self.acp_terminals.remove(&id) {
                    if let Some(s) = self.terminal.session_mut(uid) {
                        if s.is_running() {
                            s.kill();
                        }
                    }
                }
                let _ = reply.send(Ok(()));
            }
            _ => {}
        }
    }

    /// Answer `terminal/wait_for_exit` requests whose command has finished.
    /// Finish the Tasks rows of commands that run in Terminal tabs once
    /// their process has exited (or their tab was closed). Also looks at
    /// what the user's shells are running, every frame, so a job's clock
    /// starts when it starts and not when the Tasks pane is first shown.
    fn sync_terminal_tasks(&mut self) {
        use crate::tasks::State;
        self.shell_jobs = self.terminal.shell_jobs();
        for (task, uid) in self.tasks.running_in_terminals() {
            match self.terminal.session_mut(uid) {
                Some(s) => {
                    s.poll_exit();
                    if let Some(code) = s.exit_code {
                        let state = match &s.exit_signal {
                            Some(_) => State::Exited(None),
                            None => State::Exited(Some(code as i32)),
                        };
                        self.tasks.finish(task, state);
                    }
                }
                None => self.tasks.finish(task, State::Stopped),
            }
        }
    }

    /// Carry out what the user clicked in the Tasks pane.
    fn apply_task_actions(&mut self, actions: Vec<crate::tasks::Action>) {
        use crate::tasks::{Action, Stop};
        for a in actions {
            match a {
                Action::Stop(id) => match self.tasks.stop(id) {
                    Stop::Signalled | Stop::Nothing => {}
                    Stop::Terminal(uid) => {
                        if let Some(s) = self.terminal.session_mut(uid) {
                            s.kill();
                        }
                    }
                },
                Action::ShowTerminal(uid) => {
                    if self.terminal.show(uid) {
                        self.settings.terminal_open = true;
                        crate::layout::activate(&mut self.layout, crate::layout::Pane::Terminal);
                    }
                }
                Action::Interrupt(uid) => {
                    if let Some(s) = self.terminal.session_mut(uid) {
                        s.interrupt();
                    }
                }
                Action::ClearFinished => self.tasks.clear_finished(),
            }
        }
    }

    /// Bring the Web pane forward.
    /// Where New Project and Clone Repository start: where the last one
    /// went, else the Documents folder, else home.
    fn projects_parent(&self) -> PathBuf {
        self.settings
            .new_project_parent
            .clone()
            .filter(|p| p.is_dir())
            .or_else(dirs::document_dir)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn open_new_project(&mut self) {
        self.new_project = Some(crate::new_project::NewProjectDialog::new(
            &self.projects_parent(),
            self.settings.new_project_no_attribution,
        ));
    }

    fn open_clone_dialog(&mut self) {
        self.clone_dialog = Some(crate::new_project::CloneDialog::new(&self.projects_parent()));
    }

    /// A click on the Welcome pane.
    fn welcome_action(&mut self, action: crate::welcome::Action, ctx: &egui::Context) {
        use crate::welcome::Action;
        match action {
            Action::NewFile => {
                self.editor.new_untitled();
                crate::layout::activate(&mut self.layout, crate::layout::Pane::Editor);
            }
            Action::OpenFile => {
                if let Some(p) = rfd::FileDialog::new().pick_file() {
                    self.request_open_file(p);
                }
            }
            Action::OpenFolder => {
                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                    self.request_folder(FolderChange::Open(p), ctx);
                }
            }
            Action::NewProject => self.open_new_project(),
            Action::CloneRepository => self.open_clone_dialog(),
            Action::OpenProject(path) => {
                self.request_folder(FolderChange::Open(path), ctx);
                if self.files.root().is_some() {
                    crate::layout::activate(&mut self.layout, crate::layout::Pane::Editor);
                }
            }
            Action::Forget(path) => {
                self.history.forget(&path);
                self.settings.recent_folders.retain(|f| *f != path);
                self.history.save();
                if let Err(e) = self.settings.save() {
                    tracing::warn!("could not save settings: {e}");
                }
            }
            Action::OpenRecentFile(path) => self.request_open_file(path),
            Action::HowTo => self.show_howto(),
            Action::Commands => self.palette.open_commands(),
            Action::Settings => self.show_settings = true,
            Action::About => self.show_about = true,
            Action::ShowAtStartup(on) => {
                self.settings.show_welcome = on;
                if let Err(e) = self.settings.save() {
                    tracing::warn!("could not save settings: {e}");
                }
            }
        }
    }

    /// New Project's and Clone Repository's windows, and what they make.
    fn project_dialogs(&mut self, ctx: &egui::Context) {
        use crate::new_project::Outcome;
        let mut opened: Option<(PathBuf, Option<PathBuf>)> = None;
        if let Some(dialog) = &mut self.new_project {
            match crate::new_project::new_project_ui(ctx, dialog) {
                Outcome::Open => {}
                Outcome::Made(spec, made) => {
                    self.history.began(
                        &made.root,
                        crate::history::Began::Created,
                        Some(spec.kind.label()),
                        None,
                    );
                    self.settings.new_project_parent = Some(spec.parent.clone());
                    self.settings.new_project_no_attribution = spec.no_attribution;
                    if let Some(note) = &made.note {
                        self.status = note.clone();
                    }
                    opened = Some((made.root, Some(made.open)));
                    self.new_project = None;
                }
                _ => self.new_project = None,
            }
        }
        if let Some(dialog) = &mut self.clone_dialog {
            match crate::new_project::clone_ui(ctx, dialog) {
                Outcome::Open => {}
                Outcome::Cloned { url, root } => {
                    self.history
                        .began(&root, crate::history::Began::Cloned, None, Some(&url));
                    if let Some(parent) = root.parent() {
                        self.settings.new_project_parent = Some(parent.to_path_buf());
                    }
                    opened = Some((root, None));
                    self.clone_dialog = None;
                }
                _ => self.clone_dialog = None,
            }
        }
        if let Some((root, file)) = opened {
            self.history.save();
            if let Err(e) = self.settings.save() {
                tracing::warn!("could not save settings: {e}");
            }
            self.request_folder(FolderChange::Open(root.clone()), ctx);
            // Opened now (not held back by a question about the old one):
            // show its main file.
            let here = self
                .files
                .root()
                .is_some_and(|r| std::fs::canonicalize(&root).is_ok_and(|c| c == r));
            if here {
                if let Some(file) = file {
                    self.open_file(file);
                }
                self.chat.note(&format!(
                    "Opened {}, {}.",
                    root.display(),
                    self.history
                        .projects
                        .first()
                        .and_then(|p| p.origin())
                        .unwrap_or_else(|| "new".to_owned())
                ));
            }
        }
    }

    fn show_web(&mut self) {
        crate::layout::activate(&mut self.layout, crate::layout::Pane::Web);
    }

    /// Show the sidebar on its Git tab.
    fn show_git(&mut self) {
        self.settings.show_files = true;
        crate::layout::activate(&mut self.layout, crate::layout::Pane::Git);
    }

    /// Put `text` in the chat box and show the chat, for the user to read
    /// and send (the Git pane's "Ask the agent").
    fn draft_for_agent(&mut self, text: &str) {
        self.chat.draft(text);
        self.settings.show_chat = true;
        crate::layout::activate(&mut self.layout, crate::layout::Pane::Chat);
    }

    /// Files changed on disk outside the editor (a discard or a pull in the
    /// Git pane): bring every tab without unsaved edits in line with the
    /// disk, and read the folder again. A tab with unsaved edits is left
    /// as it is; saving it would then overwrite what git wrote.
    fn reload_clean_tabs(&mut self) {
        for path in self.editor.open_paths() {
            let Some(pane) = self.editor.with_path_mut(&path) else {
                continue;
            };
            if pane.doc.is_dirty() {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&path) {
                if text != pane.doc.text() {
                    if let Ok(doc) = Document::open(&path) {
                        pane.set_document(doc);
                    }
                }
            }
        }
        self.files.refresh();
    }

    /// Carry out a pick from the Files pane's right-click menu. Those that
    /// need a name or a yes open a dialog; `files_menu_done` finishes them.
    fn files_menu_action(&mut self, action: crate::files_menu::MenuAction, ctx: &egui::Context) {
        use crate::files_menu::{MenuAction as A, NameKind, Prompt};
        let root = self.files.root().map(PathBuf::from).unwrap_or_default();
        // The quick ones report through the status bar.
        let result: Result<String, String> = match action {
            A::NewFile(dir) => {
                self.files_prompt = Some(Prompt::name(NameKind::NewFile, dir));
                Ok(String::new())
            }
            A::NewFolder(dir) => {
                self.files_prompt = Some(Prompt::name(NameKind::NewFolder, dir));
                Ok(String::new())
            }
            A::Rename(path) => {
                self.files_prompt = Some(Prompt::name(NameKind::Rename, path));
                Ok(String::new())
            }
            A::Delete(path) => {
                self.files_prompt = Some(Prompt::delete(path));
                Ok(String::new())
            }
            A::CopyPath(path) => {
                ctx.copy_text(path.display().to_string());
                Ok("Path copied".into())
            }
            A::CopyRelativePath(path) => {
                ctx.copy_text(crate::files_menu::relative(&root, &path));
                Ok("Relative path copied".into())
            }
            A::OpenWithDefault(path) => {
                crate::desktop::open_with_default(&path).map(|_| String::new())
            }
            A::ShowInFileManager(path) => {
                crate::desktop::show_in_file_manager(&path).map(|_| String::new())
            }
            A::OpenTerminal(dir) => self.terminal.open_shell(Some(&dir), ctx).map(|_| {
                self.settings.terminal_open = true;
                crate::layout::activate(&mut self.layout, crate::layout::Pane::Terminal);
                format!("Terminal opened in {}", dir.display())
            }),
            A::GitIgnore(path, is_dir) => {
                crate::files_menu::gitignore_add(&root, &path, is_dir).map(|mut said| {
                    if crate::files_menu::is_tracked(&root, &path) {
                        said.push_str(
                            ". Git tracks it already, so it still will until \
                             `git rm --cached` (the file stays on disk)",
                        );
                    }
                    // A .gitignore open in a tab shows the new line.
                    self.reload_clean_tabs();
                    said
                })
            }
        };
        match result {
            Ok(said) if !said.is_empty() => self.status = said,
            Ok(_) => {}
            Err(e) => self.status = e,
        }
    }

    /// A Files pane dialog changed the disk: follow it in the tree and in
    /// the open tabs.
    fn files_menu_done(&mut self, done: crate::files_menu::Done) {
        use crate::files_menu::Done;
        // Every open tab's path, previews too, to find those affected.
        let open: Vec<PathBuf> = self
            .editor
            .panes()
            .filter_map(|p| p.doc.path().map(PathBuf::from))
            .collect();
        match done {
            Done::Created(path, is_dir) => {
                self.files.refresh();
                if is_dir {
                    self.status = format!("Made {}", path.display());
                } else {
                    self.request_open_file(path);
                }
            }
            Done::Renamed { from, to } => {
                // The file itself, or (a folder) everything open inside it.
                for old in open.iter().filter(|p| p.starts_with(&from)) {
                    let rest = old.strip_prefix(&from).unwrap_or(Path::new(""));
                    let new = if rest.as_os_str().is_empty() {
                        to.clone()
                    } else {
                        to.join(rest)
                    };
                    if let Some(pane) = self.editor.with_path_mut(old) {
                        pane.doc.set_path(new);
                    }
                }
                self.files.refresh();
                self.status = format!("Renamed to {}", to.display());
                self.save_session();
            }
            Done::Trashed(path) => {
                for gone in open.iter().filter(|p| p.starts_with(&path)) {
                    let Some(i) = self.editor.find(gone) else {
                        continue;
                    };
                    let dirty = self.editor.pane_mut(i).is_some_and(|p| p.doc.is_dirty());
                    if dirty {
                        // Unsaved text is kept, as an untitled document.
                        if let Some(pane) = self.editor.pane_mut(i) {
                            let mut doc = Document::from_text(pane.doc.text().to_owned());
                            doc.mark_dirty();
                            pane.set_document(doc);
                        }
                    } else {
                        self.editor.close(i);
                    }
                }
                self.files.refresh();
                self.status = format!("Moved {} to the trash", path.display());
                self.save_session();
            }
        }
    }

    /// Open the bottom group on the Tasks pane.
    fn show_tasks(&mut self) {
        self.settings.terminal_open = true;
        crate::layout::activate(&mut self.layout, crate::layout::Pane::Tasks);
    }

    fn resolve_acp_waiters(&mut self) {
        if self.acp_waiters.is_empty() {
            return;
        }
        self.terminal.poll_all();
        let mut still = Vec::new();
        for (uid, reply) in self.acp_waiters.drain(..) {
            match self.terminal.session_mut(uid) {
                Some(s) if s.exit_code.is_some() => {
                    let _ = reply.send(Ok(crate::acp::ExitInfo {
                        code: s.exit_code,
                        signal: s.exit_signal.clone(),
                    }));
                }
                Some(_) => still.push((uid, reply)),
                None => {
                    let _ = reply.send(Err("terminal was closed".into()));
                }
            }
        }
        self.acp_waiters = still;
        // While a command runs the chat is busy, which already keeps frames
        // coming (and the terminal's reader thread repaints on output).
    }

    /// Is `path` inside the open workspace? ACP agents send absolute paths.
    fn acp_path_allowed(&self, path: &std::path::Path) -> Result<PathBuf, String> {
        let Some(root) = self.files.root() else {
            return Err("Kognit has no workspace folder open".into());
        };
        let abs = if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        };
        // Resolve symlinks and `..` when the file exists; otherwise compare
        // the parent, which must exist for a write to succeed anyway.
        let resolved = std::fs::canonicalize(&abs).or_else(|_| {
            let parent = abs.parent().ok_or("bad path")?;
            let parent = std::fs::canonicalize(parent).map_err(|e| e.to_string())?;
            Ok::<_, String>(parent.join(abs.file_name().ok_or("bad path")?))
        })?;
        if resolved.starts_with(root) {
            Ok(resolved)
        } else {
            Err(format!("{} is outside the workspace", path.display()))
        }
    }

    /// Answer an agent's file read: the editor's text where a tab has
    /// unsaved changes to the file (the tab on screen or one behind it),
    /// the disk otherwise.
    fn acp_read(&self, path: &std::path::Path) -> Result<String, String> {
        let resolved = self.acp_path_allowed(path)?;
        if let Some(text) = self.editor.unsaved_text_for_path(&resolved) {
            return Ok(text.to_owned());
        }
        crate::workspace::read_text_file(&resolved)
    }

    /// Perform an agent's file write: to disk, and into the editor if that
    /// file is open. Remembered as an applied change for review afterwards.
    fn acp_write(&mut self, path: &std::path::Path, content: String) -> Result<(), String> {
        let resolved = self.acp_path_allowed(path)?;
        // The tab holding the file (any tab, not only the active one) is the
        // truth for "before", and gets the new text afterwards.
        let before = match self.editor.with_path_mut(&resolved) {
            Some(pane) => pane.doc.text().to_owned(),
            None => std::fs::read_to_string(&resolved).unwrap_or_default(),
        };
        if let Some(parent) = resolved.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&resolved, &content).map_err(|e| e.to_string())?;
        if let Some(pane) = self.editor.with_path_mut(&resolved) {
            pane.doc.set_text(&content);
            pane.doc.end_edit_group();
            pane.doc.mark_clean();
            pane.sync_from_doc();
        }
        // Several writes to one file in a turn: keep the first `before`.
        let key = Some(resolved.clone());
        match self
            .acp_changes
            .iter_mut()
            .find(|c| c.path == key && c.applied)
        {
            Some(c) => c.after = content,
            None => self.acp_changes.push(FileChange {
                path: key,
                before,
                after: content,
                applied: true,
            }),
        }
        self.status = format!("Agent wrote {}", resolved.display());
        Ok(())
    }

    /// Mirror what the model did to the disk: follow renames, drop deleted
    /// files, and refresh the tree after anything that may have changed it.
    fn apply_fs_events(&mut self, events: &[FsEvent]) {
        if events.is_empty() {
            return;
        }
        for ev in events {
            match ev {
                FsEvent::Renamed { from, to } => {
                    if let Some(pane) = self.editor.with_path_mut(from) {
                        pane.doc.set_path(to);
                        self.status = format!("Renamed to {}", to.display());
                        self.save_session();
                    }
                }
                FsEvent::Deleted(path) => {
                    if let Some(pane) = self.editor.with_path_mut(path) {
                        // The file is gone; keep the text in its tab as an
                        // untitled buffer so nothing is lost.
                        let text = pane.doc.text().to_owned();
                        let mut doc = Document::from_text(text);
                        doc.mark_dirty();
                        pane.set_document(doc);
                        self.chat.info(
                            "The open file was deleted; its text is kept as an untitled buffer.",
                        );
                        self.save_session();
                    }
                }
                FsEvent::CommandRan => {}
            }
        }
    }

    /// Claude finished. Queue every changed document for review, and make
    /// sure the editor ends up on the document Claude was working in.
    fn on_agent_finished(&mut self, changes: Vec<FileChange>, active: DocKey) {
        let total: usize = changes.len();
        if total == 0 {
            // No edits, but Claude may have navigated with open_file.
            if active != self.current_doc_key() {
                if let Some(path) = active {
                    self.request_open_file(path);
                }
            }
            return;
        }
        // The Changes pane keeps the list; the review below walks it.
        let by = match Backend::from_setting(&self.settings.backend) {
            Backend::Acp => self.chat.acp_agent_name().unwrap_or("agent").to_owned(),
            Backend::Api => self.settings.model.clone(),
        };
        self.changes.record_run(&by, &changes);
        crate::layout::activate(&mut self.layout, crate::layout::Pane::Changes);
        // Review the document that is already on screen first.
        let current = self.current_doc_key();
        let (mut first, rest): (Vec<_>, Vec<_>) =
            changes.into_iter().partition(|c| c.path == current);
        first.extend(rest);
        if self.review.is_some() {
            // A review is still open: the user is away, and another turn
            // from their phone has ended. Queue these behind it, one entry
            // per file, so the review shows the file's whole change.
            for change in first {
                match self
                    .review_queue
                    .iter_mut()
                    .find(|c| c.path == change.path && c.applied && change.applied)
                {
                    Some(c) => c.after = change.after,
                    None => self.review_queue.push_back(change),
                }
            }
            self.chat.info(format!(
                "{} changed {total} more file(s); they are reviewed after this one.",
                self.chat.speaker()
            ));
            return;
        }
        self.review_queue = first.into();
        self.review_taken = 0;
        if total > 1 {
            self.chat.info(format!(
                "{} changed {total} files. Reviewing them one at a time.",
                self.chat.speaker()
            ));
        }
        self.advance_review();
    }

    /// Pull the next changed document off the queue and put it on screen,
    /// opening it in the editor first if needed.
    fn advance_review(&mut self) {
        while let Some(front) = self.review_queue.front() {
            if front.path != self.current_doc_key() {
                let Some(path) = front.path.clone() else {
                    // An untitled buffer that is no longer on screen can't be
                    // reviewed meaningfully; drop it.
                    self.review_queue.pop_front();
                    self.review_taken += 1;
                    self.chat
                        .info("Skipped changes to the untitled buffer (it was replaced).");
                    self.changes
                        .note_skipped(&None, "the untitled buffer was replaced");
                    continue;
                };
                // With tabs this never asks: the current document keeps its
                // unsaved text in its own tab while the next one is reviewed.
                self.open_file(path);
                continue; // re-check: the front now matches the editor
            }
            let change = self.review_queue.pop_front().expect("front exists");
            self.review_taken += 1;
            if self.start_review(change) {
                return;
            }
        }
    }

    /// Show `change` for the document on screen. Returns false if there was
    /// nothing to review (so the caller moves on).
    fn start_review(&mut self, change: FileChange) -> bool {
        let applied = change.applied;
        let forced = std::mem::take(&mut self.force_review);
        // For a proposal the editor must still hold `before`; for an applied
        // change (ACP wrote the file) it must hold `after`.
        let expected = if applied {
            &change.after
        } else {
            &change.before
        };
        if applied && self.editor.doc.text() != *expected {
            // The file was written behind the editor's back (an ACP agent, or
            // the API tools flushing edits so a command could see them). If
            // the disk holds exactly `after`, reload it and carry on.
            if let Some(path) = &change.path {
                if let Ok(doc) = Document::open(path) {
                    if doc.text() == change.after {
                        self.editor.set_document(doc);
                    }
                }
            }
        }
        if self.editor.doc.text() != *expected {
            // Should be impossible (the editor is locked while Claude works),
            // but never silently clobber the user's text.
            self.status =
                "Document changed while Claude was working; its edits were not applied".into();
            self.chat.info(format!(
                "Edits to {} dropped: the file changed during the request.",
                self.editor.doc.title()
            ));
            self.changes
                .note_skipped(&change.path, "the file changed during the request");
            return false;
        }
        let mut review = DiffReview::new(change.before, change.after);
        if review.is_empty() {
            self.changes.note_skipped(&change.path, "no difference");
            return false;
        }
        let n = review.hunks.len();
        let plural = if n == 1 { "" } else { "s" };
        if applied {
            review.set_all(Decision::Accepted);
        }
        if self.review_set_active {
            // One decision is being applied to the whole queue: this file
            // is finished at once by `finish_review_set`, with nothing to
            // announce in between.
            self.review = Some((change.path, review, applied));
        } else if self.settings.review_edits || forced {
            self.chat.info(if applied {
                format!(
                    "The agent made {n} change{plural} to {}. Reject any you want reverted.",
                    self.editor.doc.title()
                )
            } else {
                format!(
                    "Claude proposes {n} change{plural} to {}. Review them in the editor pane.",
                    self.editor.doc.title()
                )
            });
            self.review = Some((change.path, review, applied));
            // The review lives in the Editor pane: bring it forward.
            crate::layout::activate(&mut self.layout, crate::layout::Pane::Editor);
        } else {
            review.set_all(Decision::Accepted);
            self.review = Some((change.path, review, applied));
            self.finish_review(true);
        }
        true
    }

    /// Finish the file on screen and every file waiting behind it with
    /// one decision. Each still goes through `finish_review`, so a file
    /// that changed since is left alone exactly as it would be one by one.
    ///
    /// Accepting keeps what the user already rejected in the file on
    /// screen (they looked at it and said no) and accepts everything not
    /// decided; rejecting rejects it all.
    fn finish_review_set(&mut self, apply: bool) {
        self.review_set_active = true;
        // `finish_review` takes the review off the screen and puts the
        // next file's there, or none when the queue is empty: that ends
        // the loop.
        while let Some((_, review, _)) = &mut self.review {
            if apply {
                for hunk in &mut review.hunks {
                    if hunk.decision == Decision::Pending {
                        hunk.decision = Decision::Accepted;
                    }
                }
            } else {
                review.set_all(Decision::Rejected);
            }
            self.finish_review(apply);
        }
        self.review_set_active = false;
        self.reject_all_armed = false;
    }

    /// Apply the accepted hunks (or none, on discard) as a single undo step,
    /// then move on to the next queued document.
    fn finish_review(&mut self, apply: bool) {
        // A half-given "Reject all files" does not carry over to the next
        // file.
        self.reject_all_armed = false;
        let Some((key, review, applied)) = self.review.take() else {
            return;
        };
        // The agent wrote this file itself, and it may have written it
        // again while the review sat open (a turn from the user's phone).
        // Writing the reviewed text now would wipe that out, so leave the
        // file as it is; the newer change is reviewed next.
        if applied {
            if let Some(path) = &key {
                let disk = std::fs::read_to_string(path).unwrap_or_default();
                // Compared with `\n` line ends, so a file saved with
                // Windows ones is not taken for a changed one.
                if disk.replace("\r\n", "\n") != review.after().replace("\r\n", "\n") {
                    let title = self.editor.doc.title();
                    self.chat.info(format!(
                        "{title} changed again while you were reviewing it, so it was left \
                         as it is now. Its newer change comes next."
                    ));
                    self.changes
                        .note_skipped(&key, "changed again during the review");
                    if let Ok(doc) = Document::open(path) {
                        self.editor.set_document(doc);
                    }
                    self.advance_review();
                    return;
                }
            }
        }
        let accepted = if apply {
            review.count(Decision::Accepted)
        } else {
            0
        };
        let rejected = review.hunks.len() - accepted;
        // Which changes were turned down, for the note to the agent: all of
        // them on a discard, else every one not accepted.
        let rejected_hunks: Vec<String> = review
            .hunks
            .iter()
            .filter(|h| !apply || h.decision != Decision::Accepted)
            .map(|h| h.summary())
            .collect();

        // What the document should contain after this decision.
        let target = if apply {
            review.merged_text()
        } else if applied {
            review.before().to_owned() // revert everything the agent did
        } else {
            self.editor.doc.text().to_owned() // proposal discarded: no change
        };
        if target != self.editor.doc.text() {
            let edit = Edit::replace_all(self.editor.doc.char_len(), target);
            if let Err(e) = self.editor.doc.apply(&edit) {
                self.status = format!("Could not apply changes: {e}");
                return;
            }
            self.editor.sync_from_doc();
            if applied {
                // The agent's version is on disk; a revert must be too.
                self.editor.save();
            }
        }
        let title = self.editor.doc.title();
        self.chat
            .info(format!("{title}: applied {accepted}, rejected {rejected}."));
        // The file as the agent knows it: its path in the workspace.
        let file = match (&key, self.files.root()) {
            (Some(path), Some(root)) => path
                .strip_prefix(root)
                .unwrap_or(path)
                .display()
                .to_string(),
            (Some(path), None) => path.display().to_string(),
            (None, _) => title.clone(),
        };
        self.chat
            .note_review_outcome(&file, accepted, &rejected_hunks);
        self.changes.note_outcome(&key, accepted, rejected);
        self.status = format!("{title}: applied {accepted} change(s), rejected {rejected}");
        self.advance_review();
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        {
            use egui::{Key, KeyboardShortcut as Ks, Modifiers as M};
            if ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND | M::SHIFT, Key::P))) {
                self.palette.open_commands();
            } else if ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND, Key::P))) {
                self.palette.open_files();
            }
        }
        // F1: look up the word at the cursor in the Web pane.
        if ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::NONE,
                egui::Key::F1,
            ))
        }) {
            self.look_up(ctx);
        }
        // Ctrl+Shift+I: format the document.
        if ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::I,
            ))
        }) {
            self.format_document(ctx);
        }
        // Ctrl+Shift+F: find in files. Taken here, before the editor sees
        // the keys: its own Ctrl+F would take Ctrl+Shift+F for itself.
        if ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::F,
            ))
        }) {
            self.find_in_files();
        }
        // Shift+F12: who uses the word at the cursor (the Code map pane).
        // F12: where it is defined. Taken here, before the editor sees it,
        // for both editors and so the status line can say what was found.
        // (Shift first: a plain F12 also matches Shift+F12.)
        {
            use egui::{Key, KeyboardShortcut as Ks, Modifiers as M};
            if ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::SHIFT, Key::F12))) {
                self.who_uses();
            } else if ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::NONE, Key::F12))) {
                self.go_to_definition(ctx);
            }
        }
        // The Run button's keys: F5 starts the project's pinned tool,
        // Shift+F5 stops it. (Shift first: a plain F5 also matches it.)
        {
            use egui::{Key, KeyboardShortcut as Ks, Modifiers as M};
            if ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::SHIFT, Key::F5))) {
                self.stop_project_run();
            } else if ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::NONE, Key::F5))) {
                self.run_project();
            }
        }
        // Back and Forward: Alt+Left / Alt+Right, the mouse's side buttons,
        // and the two arrows in the editor's header line.
        {
            use egui::{Key, KeyboardShortcut as Ks, Modifiers as M, PointerButton as B};
            let back_key = ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::ALT, Key::ArrowLeft)));
            let forward_key =
                ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::ALT, Key::ArrowRight)));
            let (back_button, forward_button) = ctx.input(|i| {
                (
                    i.pointer.button_pressed(B::Extra1),
                    i.pointer.button_pressed(B::Extra2),
                )
            });
            // `take` empties the header's click as it is read.
            let clicked = self.editor.nav_clicked.take();
            if back_key || back_button || clicked == Some(false) {
                self.navigate(false, ctx);
            } else if forward_key || forward_button || clicked == Some(true) {
                self.navigate(true, ctx);
            }
        }
        let term = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Backtick);
        if ctx.input_mut(|i| i.consume_shortcut(&term)) {
            self.toggle_terminal(ctx);
        }
        {
            use egui::{Key, KeyboardShortcut as Ks, Modifiers as M};
            if ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND | M::SHIFT, Key::B))) {
                self.toggle_setting(|s| &mut s.show_chat);
            } else if ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND, Key::B))) {
                self.toggle_setting(|s| &mut s.show_files);
            }
        }
        let save = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::S);
        if ctx.input_mut(|i| i.consume_shortcut(&save)) {
            if self.editor.doc.path().is_some() {
                self.save_document(ctx);
            } else if let Some(p) = rfd::FileDialog::new().save_file() {
                if let Err(e) = self.editor.doc.save_as(p) {
                    self.status = format!("Save failed: {e}");
                }
                self.files.refresh();
                self.save_session();
            }
        }
        // Tabs: Ctrl+N new, Ctrl+W close, Ctrl+Tab / Ctrl+Shift+Tab cycle,
        // Ctrl+1..9 jump.
        use egui::{Key, KeyboardShortcut as Ks, Modifiers as M};
        if ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND, Key::N))) {
            self.editor.new_untitled();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND, Key::W))) {
            let i = self.editor.active_index();
            self.request_close_tab(i);
        }
        if ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND | M::SHIFT, Key::Tab))) {
            self.editor.prev();
        } else if ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND, Key::Tab))) {
            self.editor.next();
        }
        const DIGITS: [Key; 9] = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        for (n, key) in DIGITS.iter().enumerate() {
            if ctx.input_mut(|i| i.consume_shortcut(&Ks::new(M::COMMAND, *key))) {
                self.editor.set_active(n);
            }
        }
    }

    /// Carry out a palette command. Each arm calls what the menu item for
    /// the same action calls.
    fn run_command(&mut self, cmd: crate::palette::CommandId, ctx: &egui::Context) {
        use crate::palette::CommandId as C;
        match cmd {
            C::NewFile => self.editor.new_untitled(),
            C::OpenFileDialog => {
                if let Some(p) = rfd::FileDialog::new().pick_file() {
                    self.request_open_file(p);
                }
            }
            C::OpenFolderDialog => {
                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                    self.request_folder(FolderChange::Open(p), ctx);
                }
            }
            C::CloseFolder => self.request_folder(FolderChange::Close, ctx),
            C::Save => {
                if self.editor.doc.path().is_some() {
                    self.save_document(ctx);
                } else {
                    self.run_command(C::SaveAs, ctx);
                }
            }
            C::SaveAs => {
                if let Some(p) = rfd::FileDialog::new().save_file() {
                    match self.editor.doc.save_as(p) {
                        Ok(()) => {
                            self.files.refresh();
                            self.save_session();
                        }
                        Err(e) => self.status = format!("Save failed: {e}"),
                    }
                }
            }
            C::SaveAll => self.save_all_documents(),
            C::CloseFile => {
                let i = self.editor.active_index();
                self.request_close_tab(i);
            }
            C::CloseOthers => {
                let i = self.editor.active_index();
                let n = self.editor.close_others(i);
                self.status = format!("Closed {n} file(s)");
                self.save_session();
            }
            C::CloseSaved => {
                let n = self.editor.close_saved();
                self.status = format!("Closed {n} saved file(s)");
                self.save_session();
            }
            C::CloseAll => self.request_close_all(),
            C::NextTab => self.editor.next(),
            C::PrevTab => self.editor.prev(),
            C::Find => self.editor.open_find(),
            C::GoToLine => self.editor.open_goto(),
            C::LookUp => self.look_up(ctx),
            C::GoToDefinition => self.go_to_definition(ctx),
            C::WhoUses => self.who_uses(),
            C::FindInFiles => self.find_in_files(),
            C::FormatDocument => self.format_document(ctx),
            C::ToggleFormatOnSave => {
                self.toggle_setting(|s| &mut s.format_on_save);
                self.status = if self.settings.format_on_save {
                    "Format on save is on".into()
                } else {
                    "Format on save is off".into()
                };
            }
            C::ShowCodeMap => {
                self.show_code_map();
                self.code_map.focus_search();
            }
            C::GoBack => self.navigate(false, ctx),
            C::GoForward => self.navigate(true, ctx),
            C::SelectAll => self.editor.select_all(ctx),
            C::ToggleTerminal => self.toggle_terminal(ctx),
            C::ToggleFiles => self.toggle_setting(|s| &mut s.show_files),
            C::ToggleChat => self.toggle_setting(|s| &mut s.show_chat),
            C::ToggleOpen => self.toggle_setting(|s| &mut s.show_open),
            C::ToggleEditorTabs => self.toggle_setting(|s| &mut s.editor_tabs),
            C::ToggleKognitNotes => self.toggle_setting(|s| &mut s.show_kognit_notes),
            C::ShowOutline => {
                self.settings.show_files = true;
                crate::layout::activate(&mut self.layout, crate::layout::Pane::Outline);
            }
            C::ShowTasks => self.show_tasks(),
            C::ShowGit => self.show_git(),
            C::ShowWeb => self.show_web(),
            C::ResetLayout => self.reset_layout(ctx),
            C::LayoutCodeFirst => self.apply_preset(crate::layout::Preset::CodeFirst),
            C::LayoutAgentFirst => self.apply_preset(crate::layout::Preset::AgentFirst),
            C::NewChat => self.chat.new_chat(),
            C::RemoteControlOn => self.switch_remote_control(ctx, true),
            C::RemoteControlOff => self.switch_remote_control(ctx, false),
            C::AttachScreenshot => self.chat.request_screenshot(ctx),
            C::AttachImageFile => self.chat.pick_image_file(ctx),
            C::RefreshFolder => self.files.refresh(),
            C::Settings => self.show_settings = true,
            C::HowTo => self.show_howto(),
            C::NewProject => self.open_new_project(),
            C::CloneRepository => self.open_clone_dialog(),
            C::ShowWelcome => {
                crate::layout::activate(&mut self.layout, crate::layout::Pane::Welcome)
            }
            C::RunProject => self.run_project(),
            C::StopProject => self.stop_project_run(),
            C::AddTool => {
                if self.files.root().is_some() {
                    self.tool_dialog = Some(ToolDialog::default());
                } else {
                    self.status = "Open a folder to add a tool to it".into();
                }
            }
            C::ThemeDark => ctx.set_theme(egui::ThemePreference::Dark),
            C::ThemeLight => ctx.set_theme(egui::ThemePreference::Light),
            C::ThemeSystem => ctx.set_theme(egui::ThemePreference::System),
            C::Restart => self.restart(ctx),
            C::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    /// Show `path` as a preview tab (single click in the tree).
    fn open_preview_file(&mut self, path: PathBuf) {
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        crate::layout::activate(&mut self.layout, crate::layout::Pane::Editor);
        if let Err(e) = self.editor.open_preview(&path) {
            self.status = e;
        }
    }

    /// The Open pane: one row per open document (Kognit's tab bar), with a
    /// filter box once there are enough of them to need one.
    fn open_pane(&mut self, ui: &mut egui::Ui, p: &crate::theme::Palette) {
        let count = self.editor.panes().count();
        // A row of buttons over the list, so closing in bulk is in sight
        // (the right-click menu has the same and more).
        ui.horizontal(|ui| {
            let small = |text: &str| egui::Button::new(egui::RichText::new(text).small());
            if ui
                .add(small("Close all"))
                .on_hover_text(
                    "Close every open file (asks about unsaved ones). \
                     Right-click a file in the list for more.",
                )
                .clicked()
            {
                self.request_close_all();
            }
            if ui
                .add(small("Close saved"))
                .on_hover_text(
                    "Close the files with no unsaved changes, but this one. \
                     Right-click a file in the list for more.",
                )
                .clicked()
            {
                let n = self.editor.close_saved();
                self.status = format!("Closed {n} saved file(s)");
                self.save_session();
            }
        });
        ui.add_space(2.0);
        // The box stays while it has text, so a filter is never stuck on
        // with nothing to clear it.
        if count >= OPEN_FILTER_FROM || !self.open_filter.is_empty() {
            ui.add(
                egui::TextEdit::singleline(&mut self.open_filter)
                    .hint_text(format!("Filter {count} open files"))
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(2.0);
        }
        // egui's default scroll bar floats over the content, right where
        // each row's × sits. A solid bar gets a column of its own when the
        // list overflows, so the × stays clickable. (Set on this pane's
        // `ui`, so it reaches nothing else.)
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        egui::ScrollArea::vertical()
            .id_salt("open_rows")
            .auto_shrink([false, false])
            .show(ui, |ui| self.open_list(ui, p));
    }

    /// The Outline pane: the open document's functions and types, or its
    /// headings (`outline.rs`). A click goes to the line; the row the
    /// cursor is in is marked.
    fn outline_pane(&mut self, ui: &mut egui::Ui, p: &crate::theme::Palette, ctx: &egui::Context) {
        use std::hash::{Hash, Hasher};
        let path = self.editor.doc.path().map(PathBuf::from);
        if !crate::outline::supported(path.as_deref()) {
            ui.label(
                egui::RichText::new(
                    "No outline for this kind of file. Code in the common languages \
                     (Rust, Python, GDScript, JavaScript, TypeScript, C#, Java, C, \
                     C++, Visual Basic, Go and others), Markdown and TOML have one.",
                )
                .small()
                .color(p.muted),
            );
            return;
        }
        // Made again only when the text (or the document) has changed. A
        // hash of the text is the cheap way to notice: reading every line
        // on every frame would not be.
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.editor.doc.text().hash(&mut hasher);
        let key = (path.clone(), hasher.finish());
        if self.outline_of.as_ref() != Some(&key) {
            self.outline = crate::outline::outline(path.as_deref(), self.editor.doc.text());
            self.outline_of = Some(key);
        }
        if self.outline.is_empty() {
            ui.label(
                egui::RichText::new("Nothing to list yet: no functions, types or headings.")
                    .small()
                    .color(p.muted),
            );
            return;
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.outline_filter)
                .hint_text(format!("Filter {} items", self.outline.len()))
                .desired_width(f32::INFINITY),
        );
        ui.add_space(2.0);
        let filter = self.outline_filter.trim().to_lowercase();
        let cursor_line = self.editor.line_of(self.editor.caret.cursor);
        let here = crate::outline::current(&self.outline, cursor_line);
        let mut go: Option<usize> = None;
        egui::ScrollArea::vertical()
            .id_salt("outline_rows")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (i, item) in self.outline.iter().enumerate() {
                    if !filter.is_empty() && !item.label.to_lowercase().contains(&filter) {
                        continue;
                    }
                    let is_here = here == Some(i);
                    ui.horizontal(|ui| {
                        // Indented by depth, unless filtering (then the
                        // matches are a flat list).
                        let depth = if filter.is_empty() { item.depth } else { 0 };
                        ui.add_space(depth as f32 * 12.0);
                        let text = egui::RichText::new(&item.label).color(if is_here {
                            p.text
                        } else {
                            p.muted
                        });
                        if ui
                            .selectable_label(is_here, text)
                            .on_hover_text(format!("Line {}", item.line))
                            .clicked()
                        {
                            go = Some(item.line);
                        }
                    });
                }
            });
        if let Some(line) = go {
            // A jump like any other: Back returns from it.
            self.note_jump();
            self.editor.mode = crate::editor::ViewMode::Edit;
            self.editor.goto_line(ctx, line);
        }
    }

    /// One row per tab. Preview tabs are italic; double-click pins one;
    /// the right-click menu prunes.
    fn open_list(&mut self, ui: &mut egui::Ui, p: &crate::theme::Palette) {
        let mut act: Option<TabAct> = None;
        let active = self.editor.active_index();
        let rows = self.tab_rows();
        // The filter: part of the name, in any case.
        let filter = self.open_filter.trim().to_lowercase();
        for (i, (title, dirty, preview)) in rows.into_iter().enumerate() {
            if !filter.is_empty() && !title.to_lowercase().contains(&filter) {
                continue;
            }
            let is_active = i == active;
            ui.horizontal(|ui| {
                // The active row gets a 2px accent bar on its left edge.
                let (bar, _) =
                    ui.allocate_exact_size(egui::Vec2::new(2.0, 20.0), egui::Sense::hover());
                if is_active {
                    ui.painter().rect_filled(bar, 0.0, p.accent);
                }
                let label = if dirty { format!("{title} ●") } else { title };
                let mut text =
                    egui::RichText::new(label).color(if is_active { p.text } else { p.muted });
                if preview {
                    text = text.italics();
                }
                let r = ui.selectable_label(is_active, text);
                tab_clicks(&r, i, &mut act);
                r.context_menu(|ui| tab_menu(ui, i, preview, &mut act));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("×").color(p.muted)).frame(false),
                        )
                        .on_hover_text("Close (Ctrl+W)")
                        .clicked()
                    {
                        act = Some(TabAct::Close(i));
                    }
                });
            });
        }
        if let Some(act) = act {
            self.apply_tab_act(act);
        }
    }

    /// Each open tab's title, whether it has unsaved changes, and whether
    /// it is a preview, for the Open pane and the editor's tab strip.
    fn tab_rows(&self) -> Vec<(String, bool, bool)> {
        self.editor
            .panes()
            .map(|pane| (pane.doc.title(), pane.doc.is_dirty(), pane.preview))
            .collect()
    }

    /// The tab strip above the editor (View ▸ Editor tabs): one tab per
    /// open file, the same files and menu as the Open pane. Scrolls
    /// sideways when they do not fit, keeping the active tab in view.
    fn editor_tab_strip(&mut self, ui: &mut egui::Ui, p: &crate::theme::Palette) {
        let mut act: Option<TabAct> = None;
        let active = self.editor.active_index();
        // Scroll to the active tab only when it changes, so the strip can
        // still be scrolled by hand.
        let moved = self.tab_strip_shown != Some(active);
        self.tab_strip_shown = Some(active);
        let strip = egui::Frame::NONE.fill(p.raised).show(ui, |ui| {
            egui::ScrollArea::horizontal()
                .id_salt("editor_tabs")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 1.0;
                        for (i, (title, dirty, preview)) in self.tab_rows().into_iter().enumerate()
                        {
                            let is_active = i == active;
                            let tab = egui::Frame::NONE
                                .fill(if is_active { p.base } else { p.surface })
                                .inner_margin(egui::Margin::symmetric(10, 5))
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let mut text = egui::RichText::new(&title)
                                        .color(if is_active { p.text } else { p.muted });
                                    if preview {
                                        text = text.italics();
                                    }
                                    let name = ui
                                        .add(
                                            egui::Label::new(text)
                                                .selectable(false)
                                                .sense(egui::Sense::click()),
                                        )
                                        .on_hover_text(if preview {
                                            "A preview: the next file you click replaces it. \
                                             Double-click to keep it open."
                                        } else {
                                            "Right-click for more"
                                        });
                                    tab_clicks(&name, i, &mut act);
                                    name.context_menu(|ui| tab_menu(ui, i, preview, &mut act));
                                    // An unsaved file shows a dot where the
                                    // × is; the × comes back on hover.
                                    let mark = if dirty && !name.hovered() {
                                        "●"
                                    } else {
                                        "×"
                                    };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new(mark).color(p.muted),
                                            )
                                            .frame(false)
                                            .small(),
                                        )
                                        .on_hover_text("Close (Ctrl+W)")
                                        .clicked()
                                    {
                                        act = Some(TabAct::Close(i));
                                    }
                                });
                            let rect = tab.response.rect;
                            if is_active {
                                // The active tab's accent line along its top.
                                let line = egui::Rect::from_min_size(
                                    rect.min,
                                    egui::vec2(rect.width(), 2.0),
                                );
                                ui.painter().rect_filled(line, 0.0, p.accent);
                                if moved {
                                    ui.scroll_to_rect(rect, None);
                                }
                            }
                        }
                    });
                });
        });
        // A thin line under the strip, between it and the text.
        let r = strip.response.rect;
        ui.painter()
            .hline(r.x_range(), r.bottom(), egui::Stroke::new(1.0, p.border));
        if let Some(act) = act {
            self.apply_tab_act(act);
        }
    }

    /// Do what a tab's click or menu asked for.
    fn apply_tab_act(&mut self, act: TabAct) {
        match act {
            TabAct::Switch(i) => {
                self.editor.set_active(i);
                self.save_session();
            }
            TabAct::Pin(i) => {
                self.editor.set_active(i);
                self.editor.pin(i);
                self.save_session();
            }
            TabAct::Close(i) => self.request_close_tab(i),
            TabAct::CloseOthers(i) => {
                let n = self.editor.close_others(i);
                self.status = format!("Closed {n} file(s)");
                self.save_session();
            }
            TabAct::CloseSaved => {
                let n = self.editor.close_saved();
                self.status = format!("Closed {n} saved file(s)");
                self.save_session();
            }
            TabAct::CloseAll => self.request_close_all(),
        }
    }
}

/// What a click on an open file's tab or row asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TabAct {
    Switch(usize),
    /// Keep a preview open (double-click).
    Pin(usize),
    Close(usize),
    CloseOthers(usize),
    CloseSaved,
    CloseAll,
}

/// Clicks on tab `i`: a click shows it, a double-click keeps a preview
/// open, a middle-click closes it.
fn tab_clicks(r: &egui::Response, i: usize, act: &mut Option<TabAct>) {
    if r.double_clicked() {
        *act = Some(TabAct::Pin(i));
    } else if r.clicked() {
        *act = Some(TabAct::Switch(i));
    }
    if r.middle_clicked() {
        *act = Some(TabAct::Close(i));
    }
}

/// The right-click menu of tab `i`, shared by the Open pane and the tab
/// strip.
fn tab_menu(ui: &mut egui::Ui, i: usize, preview: bool, act: &mut Option<TabAct>) {
    let mut pick = |ui: &mut egui::Ui, text: &str, a: TabAct| {
        if ui.button(text).clicked() {
            *act = Some(a);
            ui.close();
        }
    };
    if preview {
        pick(ui, "Keep open", TabAct::Pin(i));
    }
    pick(ui, "Close", TabAct::Close(i));
    pick(ui, "Close others", TabAct::CloseOthers(i));
    pick(ui, "Close saved", TabAct::CloseSaved);
    pick(ui, "Close all", TabAct::CloseAll);
}

/// A tick mark for an on/off menu item.
fn tick(on: bool) -> &'static str {
    if on {
        "✓"
    } else {
        "  "
    }
}

impl eframe::App for KognitApp {
    /// Called when the window closes: the chat on screen is saved so a
    /// conversation is never lost to a quit.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.chat.save_now();
        // That save may have given the chat its file just now.
        self.remember_open_chat();
        self.save_session();
        self.sync_saved_reviews();
        // The agent turns Remote Control off before it goes, so its
        // claude.ai session is archived, not left in the list offline.
        self.chat.close_agent();
        // Nothing Kognit started is left running behind it.
        let stopped = crate::shell::stop_everything();
        if stopped > 0 {
            tracing::info!("stopped {stopped} running command(s) on the way out");
        }
        self.settings.layout_json = crate::layout::save(&self.layout);
        if let Err(e) = self.settings.save() {
            tracing::warn!("could not save settings: {e}");
        }
        // Everything is saved; `main` starts the new Kognit once the
        // window is gone.
        if self.restarting {
            crate::restart::request();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        {
            let root = self.files.root().map(PathBuf::from);
            crate::theme::set_choice(crate::theme::Choice::from_setting(
                &self.settings.theme_palette,
            ));
            crate::theme::set_code_colors(crate::code_theme::CodeColors::from_setting(
                &self.settings.code_colors,
            ));
            crate::theme::apply(ctx, root.as_deref());
        }
        // A preview tab the user started typing in is theirs now.
        self.editor.pin_if_touched();
        self.track_place();
        // 1. Absorb anything the background agent produced since last frame.
        self.poll_models();
        self.sync_chat_settings();
        let actions = self.chat.poll_events();
        self.remember_open_chat();
        // What `restart_kognit` checks from the tools' thread.
        crate::restart::set_unsaved(
            self.editor
                .panes()
                .filter(|p| p.doc.is_dirty())
                .map(|p| p.doc.title())
                .collect(),
        );
        crate::restart::set_review_waiting(self.review_waiting());
        // The folder a restart comes back to: this window's, whatever
        // another Kognit has open.
        crate::restart::set_folder(self.files.root());
        // The agent asked for a restart (from the phone, most likely).
        if crate::restart::take_tool_request() {
            self.review_warning_waived = true;
            self.restart(ctx);
        }
        // New chat with Remote Control on: start its agent now, so the phone
        // can reach the new chat before anything is typed here.
        if self.chat.take_agent_request() {
            let agent = self.agent_context();
            self.chat.start_agent(ctx, &agent);
        }
        if let Some(active) = actions.active {
            self.apply_fs_events(&actions.fs_events);
            // Re-read the folder after every run: a file the agent made
            // may not be in the review (the to-do list from `todo_add`,
            // say) but still belongs in the tree.
            self.files.refresh();
            self.on_agent_finished(actions.changes, active);
        }
        for (path, line, limit, reply) in actions.acp_reads {
            let _ = reply.send(
                self.acp_read(&path)
                    .map(|text| crate::acp::slice_lines(&text, line, limit)),
            );
        }
        for (path, content, reply) in actions.acp_writes {
            let _ = reply.send(self.acp_write(&path, content));
        }
        for ev in actions.acp_terminal {
            self.handle_acp_terminal(ev, ctx);
        }
        self.resolve_acp_waiters();
        self.sync_terminal_tasks();
        if let Some((path, line)) = actions.open_at {
            self.note_jump();
            self.open_file(path);
            self.editor.goto_line(ctx, line);
        }
        // A model or other option picked in the chat header: keep it, so
        // the next session (after a restart, or New chat) starts on it.
        if let Some((id, value)) = actions.acp_option_picked.clone() {
            crate::config::remember_option(&mut self.settings.agent_options, id, value);
            if let Err(e) = self.settings.save() {
                tracing::warn!("could not save settings: {e}");
            }
        }
        if actions.acp_turn_started {
            // A phone turn brings the snapshot taken as its message arrived.
            // While earlier turns' reviews are held (below), theirs stays:
            // the one review covers everything since the first of them.
            if self.acp_turns_held == 0 {
                self.acp_git_before = actions.acp_baseline.or_else(|| {
                    self.files
                        .root()
                        .and_then(|r| crate::gitwatch::take(std::path::Path::new(r)))
                });
            }
            // A turn started from the user's phone: Kognit's own turns hand
            // the tools the editor's state when the prompt is sent, this one
            // gets it now.
            if self.chat.in_phone_turn() {
                let agent = self.agent_context();
                self.chat.set_tool_context(ctx, &agent);
            }
        }
        // Proposed edits from Kognit's tools arrive before the turn's end
        // (the agent waits for each tool's answer), so they join this
        // turn's review. A second one for the same document carries the
        // first in it, so it replaces the first's "after".
        while let Ok(change) = self.agent_edits_rx.try_recv() {
            match self
                .acp_changes
                .iter_mut()
                .find(|c| c.path == change.path && !c.applied)
            {
                Some(c) => c.after = change.after,
                None => self.acp_changes.push(change),
            }
        }
        if actions.acp_turn_done && actions.acp_turn_queued {
            // The next phone turn is already waiting: both ran while the
            // screen was locked, and the disk holds its edits too. Hold this
            // turn's review (its snapshot and announced files stay put) and
            // review everything together when the last waiting turn ends.
            self.acp_turns_held += 1;
        } else if actions.acp_turn_done {
            let turns = self.acp_turns_held + 1;
            self.acp_turns_held = 0;
            self.collect_native_edits();
            // As for the API runs above: the tree is read again after every
            // turn, reviewed changes or not.
            self.files.refresh();
            let changes = std::mem::take(&mut self.acp_changes);
            if !changes.is_empty() {
                if turns > 1 {
                    self.chat.info(format!(
                        "{turns} turns from your phone ended while the screen was locked; \
                         their changes are reviewed together, from before the first turn \
                         to after the last."
                    ));
                }
                let active = self.current_doc_key();
                self.on_agent_finished(changes, active);
            }
        }

        self.handle_shortcuts(ctx);

        if let Some(prompt) = self.dev_prompt.take() {
            let agent = self.agent_context();
            self.chat
                .submit(ctx, &self.rt, self.provider.clone(), &agent, prompt);
        }

        // Command output from tools goes to the terminal's log tab.
        let mut logged = false;
        while let Ok(text) = self.output_log_rx.try_recv() {
            self.terminal.log_agent_output(&text);
            logged = true;
        }
        if logged && !self.settings.terminal_open {
            self.settings.terminal_open = true;
        }
        if self
            .check_done
            .as_ref()
            .is_some_and(|rx| rx.try_recv().is_ok())
        {
            self.check_running = false;
            self.check_done = None;
        }
        while let Ok((source, diags)) = self.problems_rx.try_recv() {
            let has_errors = diags.iter().any(|d| d.level == "error");
            if self.bottom.set_problems(&source, diags) && has_errors {
                // Errors are worth bringing forward; warnings wait their turn.
                self.settings.terminal_open = true;
                crate::layout::activate(&mut self.layout, crate::layout::Pane::Problems);
            }
        }
        self.editor.suppress_shortcuts = self.settings.terminal_open && self.terminal.focused;
        self.terminal.shell = self.settings.terminal_shell.clone();

        // Hand "Ask Claude about selection" to the chat box.
        if self.editor.ask_claude.take().is_some() {
            self.chat.prefill("About the selected text: ");
        }
        // The look-ups picked in the editor's right-click menu.
        match self.editor.lookup.take() {
            Some(crate::editor::Lookup::Definition) => self.go_to_definition(ctx),
            Some(crate::editor::Lookup::Web) => self.look_up(ctx),
            Some(crate::editor::Lookup::WhoUses) => self.who_uses(),
            None => {}
        }
        // Go to definition: a Ctrl+click in the new editor, or F12's answer.
        if let Some(found) = self.editor.definition.take() {
            let from = self.editor.doc.path().map(|path| crate::nav::Place {
                path: path.to_path_buf(),
                line: found.from_line + 1,
            });
            self.jump_to_definition(ctx, from, found.place);
        }
        self.poll_definition(ctx);

        // Remember the window size (saved on exit) so it comes back as left.
        ctx.input(|i| {
            let vp = i.viewport();
            self.settings.window_maximized = vp.maximized.unwrap_or(false);
            if !self.settings.window_maximized {
                if let Some(r) = vp.inner_rect {
                    self.settings.window_size = Some([r.width(), r.height()]);
                }
            }
        });

        // A close request is turned into a question when closing would
        // lose something: unsaved tabs, a review that cannot be saved, or
        // background commands, which are stopped.
        let close_asked = ctx.input(|i| i.viewport().close_requested());
        if close_asked
            && !self.quit_confirmed
            && (!self.editor.dirty().is_empty()
                || (self.reviews_not_saved() > 0 && !self.review_warning_waived)
                || !self.tasks.running_backgrounds().is_empty())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pending_quit = true;
        }

        // 2. Lay out the window.
        self.menu_bar(ui);
        self.status_bar(ui);

        // The panes. Visibility follows the settings (View menu, shortcuts);
        // where each pane sits is the tree's business.
        let p = crate::theme::palette(ctx);
        use crate::layout::{self as layout, Pane};
        layout::set_visible(&mut self.layout, Pane::Files, self.settings.show_files);
        layout::set_visible(&mut self.layout, Pane::Git, self.settings.show_files);
        layout::set_visible(&mut self.layout, Pane::Outline, self.settings.show_files);
        layout::set_visible(&mut self.layout, Pane::Open, self.settings.show_open);
        // The Git pane's state stays fresh while hidden: the file tree's
        // marks come from it.
        for action in self.git.poll(ctx, self.files.root()) {
            match action {
                crate::git_pane::Action::OpenFile(path) => self.request_open_file(path),
                crate::git_pane::Action::FilesChanged => self.reload_clean_tabs(),
                crate::git_pane::Action::AskAgent(text) => self.draft_for_agent(&text),
            }
        }
        // The code map is read when a folder opens, and kept fresh while
        // its pane is on screen.
        self.code_map.poll(ctx, self.files.root());
        self.search.poll(ctx, self.files.root());
        // What the notifications need to know of the window: that it drew
        // this frame, and whether it is in front.
        let folder = self
            .files
            .root()
            .and_then(|r| r.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        crate::notify::frame(
            ctx,
            self.settings.notify,
            self.chat.has_card(),
            &self.chat.speaker(),
            folder.as_deref(),
        );
        layout::set_visible(&mut self.layout, Pane::Chat, self.settings.show_chat);
        for pane in Pane::BOTTOM {
            layout::set_visible(&mut self.layout, pane, self.settings.terminal_open);
        }
        let mut jump: Option<crate::bottom::Jump> = None;
        // The tree is drawn by a `Host` whose closure borrows `self` for the
        // pane bodies, so the tree itself has to be out of `self` meanwhile.
        let mut tree = std::mem::replace(
            &mut self.layout,
            egui_tiles::Tree::empty(egui::Id::unique("kognit_layout_placeholder")),
        );
        egui::CentralPanel::default()
            // The 1px gaps between panes show this fill: the border colour.
            .frame(egui::Frame::NONE.fill(p.border))
            .show(ui, |ui| {
                let mut draw =
                    |pane: Pane, ui: &mut egui::Ui| self.draw_pane(ui, pane, &p, &mut jump);
                let mut host = layout::Host {
                    palette: p,
                    draw: &mut draw,
                };
                tree.ui(&mut host, ui);
            });
        self.layout = tree;
        if let Some(j) = jump {
            self.note_jump();
            self.open_file(j.path);
            self.editor.goto_line(ctx, j.line);
        }

        // 3. Floating windows.
        {
            let p = crate::theme::palette(ctx);
            let has_key = self.provider.is_some();
            let current = self.settings.acp_command.clone();
            if let Some(action) = self.connect.ui(ctx, &p, &self.rt, &current, has_key) {
                self.apply_connect_action(action);
            }
        }
        if self.show_settings {
            if self.chat.is_busy() {
                // Same reason as the review lock: nothing that can drive the
                // window changes autonomy or secrets mid-turn.
                self.show_settings = false;
                self.status = "Settings open when the agent's turn ends".into();
            } else {
                self.settings_window(ctx);
            }
        }
        self.unsaved_changes_dialog(ctx);
        self.auto_language_server(ctx);
        if let Some(action) = self.files_menu_pick.take() {
            self.files_menu_action(action, ctx);
        }
        if let Some(action) = self.welcome_pick.take() {
            self.welcome_action(action, ctx);
        }
        self.project_dialogs(ctx);
        if let Some(done) = crate::files_menu::prompt_ui(ctx, &mut self.files_prompt) {
            self.files_menu_done(done);
        }
        self.about_window(ctx);
        self.tool_window(ctx);
        self.folder_dialog(ctx);
        self.phone_window(ctx);
        // A change marked or a file finished changes the review with no
        // other event to save it on: look every frame (a hash, usually).
        self.sync_saved_reviews();
        crate::restart::set_running_jobs(
            self.tasks
                .running_backgrounds()
                .into_iter()
                .map(|(name, _)| name)
                .collect(),
        );
        // The palette offers whichever Remote Control switch applies.
        self.palette
            .set_hidden(vec![if self.chat.remote_control_link().is_some() {
                crate::palette::CommandId::RemoteControlOn
            } else {
                crate::palette::CommandId::RemoteControlOff
            }]);
        {
            let p = crate::theme::palette(ctx);
            let root = self.files.root().map(PathBuf::from);
            // The project's tools are palette commands too ("Tool: Run game").
            let tool_names = self
                .current_project_tools()
                .into_iter()
                .map(|t| t.name)
                .collect();
            self.palette.set_tools(tool_names);
            if let Some(action) = self.palette.ui(ctx, &p, root.as_deref()) {
                match action {
                    crate::palette::Action::OpenFile(path) => self.request_open_file(path),
                    crate::palette::Action::Run(cmd) => self.run_command(cmd, ctx),
                    crate::palette::Action::RunTool(name) => {
                        let tools = self.current_project_tools();
                        if let Some(tool) = crate::project_tools::find(&tools, &name) {
                            self.start_project_tool(tool);
                        }
                    }
                }
            }
        }
        self.resize_edges(ui);
    }
}

/// From this many open documents on, the Open pane shows a filter box.
const OPEN_FILTER_FROM: usize = 8;

/// What Tools ▸ Add a tool… holds while it is open.
#[derive(Default)]
struct ToolDialog {
    name: String,
    command: String,
    /// The search box over installed programs.
    find: String,
    /// The installed programs, read when the window first draws.
    programs: Option<Vec<crate::project_tools::Program>>,
    /// Why the last Add was refused.
    error: Option<String>,
}

/// The user's guide, shown by Help ▸ How to….
const HOWTO: &str = include_str!("../../../docs/HOWTO.md");

/// The inspector's usual port (what `egui-mcp` attaches to by default).
const INSPECTOR_PORT: u16 = 5719;
/// How many ports from there on are tried: one per Kognit running.
const INSPECTOR_TRIES: u16 = 8;

/// The port in an address like `127.0.0.1:5720`.
fn port_of(addr: &str) -> Option<u16> {
    // `rsplit_once` splits at the last `:`; `?` gives up if there is none.
    addr.rsplit_once(':')?.1.parse().ok()
}

/// What File ▸ Open Folder and Close Folder ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FolderChange {
    Open(PathBuf),
    Close,
}

/// The line about an open review in the quit, restart and folder questions.
/// `verb` is what the user is about to do: "Quitting", "Restarting",
/// "Leaving this folder".
fn review_warning(files: usize, verb: &str) -> String {
    let what = if files == 1 {
        "1 changed file is".to_owned()
    } else {
        format!("{files} changed files are")
    };
    format!(
        "{what} waiting for your review and cannot be kept for next time (a document \
         with no file, or a very large one). {verb} now keeps the changes as they are \
         but drops that review."
    )
}

/// The line about running background commands in those questions: how
/// many, their names, and what the step about to be taken does to them.
fn background_jobs_warning(jobs: &[(String, String)], effect: &str) -> String {
    let names = jobs
        .iter()
        .map(|(name, _)| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let what = if jobs.len() == 1 {
        "1 background command is running".to_owned()
    } else {
        format!("{} background commands are running", jobs.len())
    };
    format!("{what}: {names}. {effect}")
}
