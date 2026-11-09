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
use crate::config::{LastChat, SavedLayout, Settings};
use crate::doc_tools::{CaretInfo, DocKey, FileChange, FsEvent, SelectionInfo};
use crate::file_tree::FileTree;
use crate::review::{review_ui, ReviewAction};
use crate::tabs::Tabs;
use crate::terminal::TerminalPanel;

/// The Node K at 32px for the title bar (drawn at 18px on screen).
const ICON_PNG: &[u8] = include_bytes!("../../../assets/icons/png/kognit_32.png");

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
    /// The open documents; `editor` dereferences to the active one.
    editor: Tabs,
    chat: ChatPanel,

    show_settings: bool,
    /// A tab the user asked to close while it had unsaved changes.
    pending_close: Option<usize>,
    /// The window was asked to close while tabs had unsaved changes.
    pending_quit: bool,
    /// The user chose to quit anyway; let the next close request through.
    quit_confirmed: bool,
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
    /// What each shell tab is running, refreshed every frame.
    shell_jobs: Vec<crate::tasks::ShellJob>,
    acp_terminal_seq: u64,
    /// Files the agent said it would touch with its own tools this turn,
    /// keyed by resolved path, holding the text *before* it did. Diffed
    /// against the disk when the turn ends so the user still gets a review.
    acp_native_before: std::collections::HashMap<PathBuf, String>,
    /// Git's view of the workspace when the current ACP turn began, so
    /// edits made with tools that name no file are still caught.
    acp_git_before: Option<crate::gitwatch::Snapshot>,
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
    /// Development aid: a prompt from `KOGNIT_DEV_PROMPT` to send on the
    /// first frame, so the chat pipeline can be exercised without typing
    /// (pair it with `tools/fake-claude.py`). Consumed once.
    dev_prompt: Option<String>,
    font_report: crate::fonts::FontReport,
    /// The inspector port is open (from the setting or the environment).
    /// It cannot be closed again without a restart.
    inspection_active: bool,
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
            editor: Tabs::new(),
            chat: ChatPanel::new(),
            show_settings: false,
            pending_close: None,
            pending_quit: false,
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
            mcp_pane: crate::mcp_pane::McpPane::default(),
            usage_pane: crate::usage_pane::UsagePane::default(),
            connect: crate::connect::ConnectDialog::default(),
            force_review: false,
            check_running: false,
            check_done: None,
            shell_jobs: Vec::new(),
            acp_terminal_seq: 0,
            acp_native_before: std::collections::HashMap::new(),
            acp_git_before: None,
            acp_waiters: Vec::new(),
            output_log_tx,
            output_log_rx,
            problems_tx,
            agent_edits_tx,
            agent_edits_rx,
            problems_rx,
            bottom: crate::bottom::BottomPanel::default(),
            review_queue: VecDeque::new(),
            dev_prompt: std::env::var("KOGNIT_DEV_PROMPT")
                .ok()
                .filter(|p| !p.is_empty()),
            font_report,
            inspection_active: egui_inspection::bind_addr_from_env().is_some(),
            status: String::new(),
            sleep_block: None,
            show_phone: false,
            layout_name: String::new(),
        };
        if app.settings.inspection && !app.inspection_active {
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

        match start_path {
            Some(p) if p.is_dir() => app.open_folder(p),
            Some(p) if p.is_file() => {
                if let Some(parent) = p.parent() {
                    app.open_folder(parent.to_path_buf());
                }
                app.open_file(p);
            }
            _ => {
                if let Some(ws) = app.settings.last_workspace.clone() {
                    if ws.is_dir() {
                        app.open_folder(ws);
                        app.restore_tabs();
                        if !app.reopen_last_chat(&cc.egui_ctx) && app.settings.remote_control {
                            // Nothing to reopen, but the user wants to be
                            // reachable from the phone: start the agent now,
                            // and it turns Remote Control on.
                            app.sync_chat_settings();
                            let agent = app.agent_context();
                            app.chat.start_agent(&cc.egui_ctx, &agent);
                        }
                    }
                }
            }
        }
        app
    }

    /// Reopen the files that were open last time (missing ones are skipped).
    fn restore_tabs(&mut self) {
        let files = self.settings.open_files.clone();
        for p in files.iter().filter(|p| p.is_file()) {
            if let Err(e) = self.editor.open(p) {
                tracing::warn!("{e}");
            }
        }
        if let Some(active) = self.settings.active_file.clone() {
            if let Some(i) = self.editor.find(&active) {
                self.editor.set_active(i);
            }
        }
    }

    /// At start-up, once the last folder is open: reopen the chat that was
    /// open when Kognit last closed, if it belongs to this folder. This runs
    /// before the window first draws, so it works when Kognit is restarted
    /// while the screen is locked (from the phone, with `restart_kognit`):
    /// the agent starts, loads the session and turns Remote Control on, all
    /// without the window.
    /// Returns whether there was a chat to reopen.
    fn reopen_last_chat(&mut self, ctx: &egui::Context) -> bool {
        let Some(last) = self.settings.last_chat.clone() else {
            return false;
        };
        if self.files.root() != Some(last.workspace.as_path()) {
            return false;
        }
        self.sync_chat_settings();
        let agent = self.agent_context();
        self.chat.reopen(last.chat_id, last.acp_session, &agent);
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

    /// Keep the settings' note of the open chat current (each frame), so
    /// the next start reopens it: a restart asked for while the window is
    /// not drawing finds it on disk already. Saved only when it changes.
    fn remember_open_chat(&mut self) {
        let (chat_id, acp_session) = self.chat.open_chat();
        let last = match self.files.root() {
            Some(root) if chat_id.is_some() || acp_session.is_some() => Some(LastChat {
                workspace: root.to_path_buf(),
                chat_id,
                acp_session,
            }),
            // An empty chat (New chat), or no folder: nothing to reopen.
            _ => None,
        };
        if last != self.settings.last_chat {
            self.settings.last_chat = last;
            if let Err(e) = self.settings.save() {
                tracing::warn!("could not save settings: {e}");
            }
        }
    }

    /// Pass the chat panel the settings it works by. Each frame, since the
    /// Settings window can change them at any time, and once more before
    /// the chat is reopened at start-up.
    fn sync_chat_settings(&mut self) {
        self.chat.set_auto_approve(self.settings.auto_approve_tools);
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

    /// Remember which tabs are open for next time.
    fn save_session(&mut self) {
        let open = self.editor.open_paths();
        let active = self.editor.doc.path().map(PathBuf::from);
        if open != self.settings.open_files || active != self.settings.active_file {
            self.settings.open_files = open;
            self.settings.active_file = active;
            if let Err(e) = self.settings.save() {
                tracing::warn!("could not save settings: {e}");
            }
        }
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
        self.settings.last_workspace = Some(path);
        if let Err(e) = self.settings.save() {
            tracing::warn!("could not save settings: {e}");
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
            inspection: self.inspection_active,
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
                    .add(egui::Button::new("New").shortcut_text("Ctrl+N"))
                    .clicked()
                {
                    self.editor.new_untitled();
                    ui.close();
                }
                if ui.button("Open File…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_file() {
                        self.request_open_file(p);
                    }
                    ui.close();
                }
                if ui.button("Open Folder…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.open_folder(p);
                    }
                    ui.close();
                }
                ui.separator();
                if ui
                    .add_enabled(self.editor.doc.path().is_some(), egui::Button::new("Save"))
                    .clicked()
                {
                    self.editor.save();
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
                    if let Err(e) = self.editor.save_all() {
                        self.status = format!("Save failed: {e}");
                    }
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
                if item(ui, true, "Go to Line…", "Ctrl+G") {
                    self.editor.open_goto();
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
                ui.add_enabled(false, egui::Button::new(format!("{} Editor", tick(true))))
                    .on_disabled_hover_text("The editor is always shown.");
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
                            "{} Panel (Terminal, Tasks, Changes, Problems, Logs, Memory, To do, MCP, Usage)",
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
                ui.menu_button("Layout", |ui| {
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
        });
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
                                        .small_button("↻")
                                        .on_hover_text("Re-read the folder")
                                        .clicked()
                                    {
                                        self.files.refresh();
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        self.open_section(ui, p);
                        ui.add_space(8.0);
                        crate::theme::pane_title(ui, p, "Folder");
                        if let Some((path, pinned)) = self.files.ui(ui) {
                            if pinned {
                                self.request_open_file(path);
                            } else {
                                self.open_preview_file(path);
                            }
                        }
                    }
                    Pane::Editor => {
                        if let Some((_, review, applied)) = &mut self.review {
                            // While an agent turn runs, the review takes no
                            // decisions: an agent that can drive the window
                            // (the inspector) must not keep its own edits,
                            // and a mid-turn misclick is no better.
                            let busy = self.chat.is_busy();
                            let action = ui
                                .add_enabled_ui(!busy, |ui| review_ui(ui, review, *applied))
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
                                _ => {}
                            }
                        } else {
                            let branch = self.files.branch().map(str::to_owned);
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
                        let (j, run) = self.bottom.problems_ui(
                            ui,
                            p,
                            root.as_deref(),
                            checker.as_deref(),
                            self.check_running,
                        );
                        *jump = j;
                        if run {
                            if let Some(cmd) = checker {
                                self.run_project_check(cmd);
                            }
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
                    Pane::Mcp => self.mcp_pane.ui(ui, p, &self.chat.mcp_activity()),
                    Pane::Usage => self.usage_pane.ui(ui, p, self.chat.usage()),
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
    /// next start.
    fn start_inspection(&mut self, ctx: &egui::Context) {
        const ADDR: &str = "127.0.0.1:5719";
        ctx.add_plugin(egui_inspection::InspectionPlugin::new(Some(
            "Kognit".into(),
        )));
        match egui_inspection::serve(ctx, ADDR) {
            Ok(()) => {
                self.inspection_active = true;
                self.status = format!("Inspector listening on {ADDR}");
            }
            Err(e) => self.status = format!("Inspector could not listen on {ADDR}: {e}"),
        }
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

    /// Run the project's checker from the Problems pane: a Tasks row, the
    /// output in the Agent output tab, the parsed diagnostics into the
    /// pane, the same path `get_diagnostics` takes.
    fn run_project_check(&mut self, command: String) {
        let Some(root) = self.files.root().map(Path::to_path_buf) else {
            return;
        };
        self.check_running = true;
        let tasks = self.tasks.clone();
        let problems = self.problems_tx.clone();
        let output = self.output_log_tx.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        self.check_done = Some(done_rx);
        self.rt.spawn(async move {
            let result = crate::shell::run_shell(
                &root,
                &command,
                std::time::Duration::from_secs(600),
                Some(&tasks),
            )
            .await;
            match result {
                Ok(r) => {
                    let _ = output.send(format!(
                        "$ {command}\n{}\n[exit code {:?}]\n\n",
                        r.output, r.exit_code
                    ));
                    let diags = crate::shell::parse_diagnostics(&r.output);
                    let _ = problems.send((command, diags));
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
                    let running = self.tasks.running()
                        + self
                            .shell_jobs
                            .iter()
                            .filter(|j| j.command.is_some())
                            .count();
                    let mut open_tasks = false;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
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
                        if self.inspection_active {
                            ui.weak("inspectable").on_hover_text(
                                "The inspector port is open (Settings ▸ Inspection)",
                            );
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
                            self.usage_meter(ui);
                        } else if let Some(err) = &self.provider_error {
                            ui.colored_label(ui.visuals().warn_fg_color, err);
                        } else if let Some((inp, out)) = self.chat.last_usage() {
                            ui.weak(format!("last turn: {inp} in / {out} out tokens"));
                        }
                    });
                    if open_tasks {
                        self.show_tasks();
                    }
                });
            });
    }

    /// The status bar's usage meter: how full the agent's context window
    /// is, and any plan limit that is close, with the details on hover.
    fn usage_meter(&self, ui: &mut egui::Ui) {
        let (Some(usage), limits) = self.chat.usage() else {
            return;
        };
        let warn = ui.visuals().warn_fg_color;
        let tip = usage.describe(limits);
        // Close limits first (they land rightmost, nearest the agent).
        for limit in limits.iter().filter(|l| l.is_pressing()) {
            let text = match limit.used_percent {
                Some(p) => format!("{} {p:.0}%", limit.name()),
                None => limit.name().to_owned(),
            };
            ui.colored_label(warn, text).on_hover_text(&tip);
        }
        if let Some(pct) = usage.context_percent() {
            let text = format!("context {pct}%");
            let label = if pct >= 80 {
                ui.colored_label(warn, text)
            } else {
                ui.weak(text)
            };
            label.on_hover_text(&tip);
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        let mut save = false;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("settings_grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("API key");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.api_key)
                                .password(true)
                                .desired_width(300.0),
                        );
                        ui.end_row();

                        ui.label("");
                        ui.weak(format!(
                        "Currently using: {}. Leave blank to use ANTHROPIC_API_KEY, ./key.txt, \
                         or ~/.config/kognit/key.txt. Stored in plain text.",
                        self.settings.api_key_source()
                    ));
                        ui.end_row();

                        ui.label("Model");
                        ui.text_edit_singleline(&mut self.settings.model);
                        ui.end_row();

                        ui.label("Effort");
                        egui::ComboBox::from_id_salt("effort")
                            .selected_text(&self.settings.effort)
                            .show_ui(ui, |ui| {
                                for e in ["low", "medium", "high", "xhigh", "max"] {
                                    ui.selectable_value(&mut self.settings.effort, e.to_owned(), e);
                                }
                            });
                        ui.end_row();

                        ui.label("Show thinking");
                        ui.checkbox(
                            &mut self.settings.show_thinking,
                            "summaries of the model's reasoning",
                        );
                        ui.end_row();

                        ui.label("Refusal fallback");
                        ui.checkbox(
                            &mut self.settings.refusal_fallback,
                            "retry on another model if declined",
                        )
                        .on_hover_text("Sends the server-side-fallback beta header.");
                        ui.end_row();

                        ui.label("Max output tokens");
                        ui.add(
                            egui::DragValue::new(&mut self.settings.max_tokens)
                                .range(1024..=128_000)
                                .speed(500),
                        );
                        ui.end_row();

                        ui.label("API base URL");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.base_url)
                                .desired_width(300.0),
                        )
                        .on_hover_text(
                            "Leave as is unless you use a proxy or a local test server \
                             (tools/fake-claude.py).",
                        );
                        ui.end_row();

                        ui.label("Backend");
                        ui.vertical(|ui| {
                            let mut backend = Backend::from_setting(&self.settings.backend);
                            ui.horizontal(|ui| {
                                ui.radio_value(&mut backend, Backend::Api, "Claude API");
                                ui.radio_value(&mut backend, Backend::Acp, "ACP agent");
                            });
                            self.settings.backend = backend.as_setting().to_owned();
                            ui.horizontal(|ui| {
                                ui.label("Agent command");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.settings.acp_command)
                                        .desired_width(300.0),
                                )
                                .on_hover_text(
                                    "Started as a subprocess speaking the Agent Client Protocol. \
                                     E.g. claude-agent-acp, or python3 tools/fake-acp-agent.py",
                                );
                            });
                        });
                        ui.end_row();

                        ui.label("Terminal shell");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.terminal_shell)
                                .hint_text(std::env::var("SHELL").unwrap_or_else(|_| "$SHELL".into()))
                                .desired_width(300.0),
                        )
                        .on_hover_text(
                            "Shell for new terminal tabs: fish, bash, zsh, or a full path. \
                             Blank uses $SHELL.",
                        );
                        ui.end_row();

                        ui.label("Theme file");
                        ui.vertical(|ui| {
                            match crate::theme::theme_source() {
                                Some(p) => {
                                    ui.weak(format!("Using {}", p.display()));
                                }
                                None => {
                                    ui.weak("Built-in colours (no theme.toml found).");
                                }
                            }
                            ui.horizontal(|ui| {
                                if ui
                                    .button("Create theme.toml")
                                    .on_hover_text(
                                        "Writes the built-in colours to ~/.config/kognit/theme.toml \
                                         so you can edit them. Changes apply as you save.",
                                    )
                                    .clicked()
                                {
                                    match crate::theme::user_theme_path() {
                                        Some(path) => match crate::theme::write_default_theme(&path) {
                                            Ok(()) => self.status = format!("Wrote {}", path.display()),
                                            Err(e) => self.status = e,
                                        },
                                        None => self.status = "No config directory".into(),
                                    }
                                }
                                ui.weak("A project can carry its own at .kognit/theme.toml.");
                            });
                        });
                        ui.end_row();

                        ui.label("Window");
                        {
                            let mut system = !self.settings.custom_title_bar;
                            if ui
                                .checkbox(&mut system, "Use the system title bar")
                                .on_hover_text(
                                    "Kognit draws its own title bar by default (menus, title, \
                                     window buttons). Turn this on if your desktop handles \
                                     windows better with its own decorations.",
                                )
                                .changed()
                            {
                                self.settings.custom_title_bar = !system;
                                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(system));
                                save = true;
                            }
                        }
                        ui.end_row();

                        ui.label("Inspection");
                        ui.vertical(|ui| {
                            if ui
                                .checkbox(
                                    &mut self.settings.inspection,
                                    "Let agents inspect and drive this window (egui-mcp)",
                                )
                                .on_hover_text(
                                    "Opens egui's inspector on 127.0.0.1:5719, which the egui-mcp \
                                     server connects to: an agent can then read the widget tree, \
                                     click, type and take screenshots. Loopback only. The same as \
                                     starting Kognit with EGUI_INSPECTION=1.",
                                )
                                .changed()
                            {
                                save = true;
                                if self.settings.inspection && !self.inspection_active {
                                    self.start_inspection(ctx);
                                }
                            }
                            if self.inspection_active && !self.settings.inspection {
                                ui.weak("Still open until Kognit is restarted.");
                            } else if self.inspection_active {
                                ui.weak("Listening on 127.0.0.1:5719.");
                            }
                        });
                        ui.end_row();

                        ui.label("Autonomy");
                        ui.vertical(|ui| {
                            // Stored as "review on"; shown as "auto-apply" because
                            // that is the choice the user is making.
                            let mut auto_apply = !self.settings.review_edits;
                            ui.checkbox(&mut auto_apply, "Auto-apply edits (skip the diff review)")
                                .on_hover_text("Edits land immediately. Still undoable with Undo.");
                            self.settings.review_edits = !auto_apply;
                            ui.checkbox(
                                &mut self.settings.auto_approve_tools,
                                "Auto-approve commands and file operations",
                            )
                            .on_hover_text(
                                "Skips the Allow/Deny card for run_command, get_diagnostics, \
                                 run_tests, git_commit, rename_file and delete_file. Questions from ask_user still show.",
                            );
                            if self.settings.auto_approve_tools {
                                ui.colored_label(
                                    ui.visuals().warn_fg_color,
                                    "Claude can run any shell command without asking while this is on.",
                                );
                            }
                        });
                        ui.end_row();

                        ui.label("Remote Control");
                        ui.vertical(|ui| {
                            if ui
                                .checkbox(
                                    &mut self.settings.remote_control,
                                    "Turn on Claude Code's Remote Control in each chat",
                                )
                                .on_hover_text(
                                    "Sends /remote-control as the first message of each Claude \
                                     Code session (a new chat, or one reopened at start-up), so \
                                     you can carry on from the Claude app on your phone or \
                                     claude.ai/code. Needs Claude Code signed in with a claude.ai \
                                     subscription. While connected, the conversation passes \
                                     through Anthropic's servers.",
                                )
                                .changed()
                            {
                                save = true;
                            }
                            ui.horizontal(|ui| {
                                ui.label("Name on your phone");
                                ui.add(
                                    egui::TextEdit::singleline(
                                        &mut self.settings.remote_control_name,
                                    )
                                    .hint_text(Settings::default().remote_control_name(self.files.root()))
                                    .desired_width(220.0),
                                )
                                .on_hover_text(
                                    "The session's name in the Claude app's list. Blank uses \
                                     \"Kognit: \" and the folder's name.",
                                );
                            });
                            ui.weak("Takes effect with the next chat (New chat, or a restart).");
                        });
                        ui.end_row();

                        ui.label("Sleep");
                        ui.vertical(|ui| {
                            if ui
                                .checkbox(
                                    &mut self.settings.keep_awake,
                                    "Keep the computer awake while Kognit runs",
                                )
                                .on_hover_text(
                                    "Stops the computer sleeping while Kognit is open, so an \
                                     agent at work and Remote Control keep going while you are \
                                     away. The screen still locks as usual. Closing a laptop's \
                                     lid may still put it to sleep, by the desktop's own power \
                                     settings.",
                                )
                                .changed()
                            {
                                self.apply_keep_awake();
                                save = true;
                            }
                            if let Some(block) = &mut self.sleep_block {
                                if !block.holding() {
                                    ui.colored_label(
                                        ui.visuals().warn_fg_color,
                                        "The system refused: sleep is not held off.",
                                    );
                                }
                            }
                        });
                        ui.end_row();

                        ui.label("Turn cap (API)");
                        ui.add(
                            egui::DragValue::new(&mut self.settings.max_turns).range(4..=500),
                        )
                        .on_hover_text(
                            "Model calls one request may take; each tool round is one. The run \
                             stops with a note when it is reached. Does not apply to ACP agents.",
                        );
                        ui.end_row();
                    });
                ui.add_space(8.0);
                ui.weak("Fonts: JetBrains Mono Nerd Font + Noto Sans Symbols 2 (embedded)");
                if let Some(dir) = crate::fonts::user_font_dir() {
                    ui.weak(format!(
                        "Extra fonts from {}: {}",
                        dir.display(),
                        if self.font_report.extra_fonts.is_empty() {
                            "none".to_owned()
                        } else {
                            self.font_report.extra_fonts.len().to_string()
                        }
                    ));
                }
                if let Some(p) = Settings::path() {
                    ui.weak(format!("Saved to {}", p.display()));
                }
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        save = true;
                    }
                });
            });
        self.show_settings = open;
        if save {
            match self.settings.save() {
                Ok(()) => self.status = "Settings saved".into(),
                Err(e) => self.status = format!("Could not save settings: {e}"),
            }
            self.models.clear();
            self.rebuild_provider();
            self.show_settings = false;
        }
    }

    /// Two cases share one dialog: closing a dirty tab, and closing the
    /// window with dirty tabs.
    fn unsaved_changes_dialog(&mut self, ctx: &egui::Context) {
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
            egui::Window::new("Unsaved changes")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!("Unsaved: {}", names.join(", ")));
                    ui.horizontal(|ui| {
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
                }
                None => {}
            }
        }
    }

    /// The agent edited files with its own tools, not through Kognit. Compare
    /// the disk with the snapshots taken when it announced those files, turn
    /// each difference into an already-applied change for review, and reload
    /// the open document if it was one of them.
    fn collect_native_edits(&mut self) {
        let mut snapshots = std::mem::take(&mut self.acp_native_before);
        // Git fallback: anything dirty now that was not when the turn
        // began, unless a tool call already told us about the file.
        if let (Some(before), Some(root)) = (self.acp_git_before.take(), self.files.root()) {
            for c in crate::gitwatch::changes_since(std::path::Path::new(root), &before) {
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

    /// Answer an agent's file read: the editor's text for the open document
    /// (so unsaved edits count), the disk otherwise.
    fn acp_read(&self, path: &std::path::Path) -> Result<String, String> {
        let resolved = self.acp_path_allowed(path)?;
        if self.current_doc_key().as_deref() == Some(resolved.as_path()) {
            return Ok(self.editor.doc.text().to_owned());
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
        self.files.refresh();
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
        if self.settings.review_edits || forced {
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

    /// Apply the accepted hunks (or none, on discard) as a single undo step,
    /// then move on to the next queued document.
    fn finish_review(&mut self, apply: bool) {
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
        self.chat.note_review_outcome(accepted, rejected);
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
                self.editor.save();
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
                    self.open_folder(p);
                }
            }
            C::Save => {
                if self.editor.doc.path().is_some() {
                    self.editor.save();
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
            C::SaveAll => {
                if let Err(e) = self.editor.save_all() {
                    self.status = format!("Save failed: {e}");
                }
            }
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
            C::NextTab => self.editor.next(),
            C::PrevTab => self.editor.prev(),
            C::Find => self.editor.open_find(),
            C::GoToLine => self.editor.open_goto(),
            C::SelectAll => self.editor.select_all(ctx),
            C::ToggleTerminal => self.toggle_terminal(ctx),
            C::ToggleFiles => self.toggle_setting(|s| &mut s.show_files),
            C::ToggleChat => self.toggle_setting(|s| &mut s.show_chat),
            C::ShowTasks => self.show_tasks(),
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

    /// The side bar's "Open" section: a title that folds it, and one row per
    /// tab in a scroll area whose height the user can drag.
    fn open_section(&mut self, ui: &mut egui::Ui, p: &crate::theme::Palette) {
        let n = self.editor.panes().count();
        let collapsed = self.settings.open_list_collapsed;
        let title = |ui: &mut egui::Ui, collapsed: bool| -> bool {
            let chevron = if collapsed { "▸" } else { "▾" };
            let text = egui::RichText::new(format!("{chevron} OPEN ({n})"))
                .small()
                .strong()
                .color(p.muted);
            ui.add(egui::Label::new(text).sense(egui::Sense::click()))
                .on_hover_text("Fold or unfold the open files")
                .clicked()
        };
        if collapsed {
            if title(ui, true) {
                self.settings.open_list_collapsed = false;
                let _ = self.settings.save();
            }
            return;
        }
        // A top panel inside the side bar: it takes a draggable share of the
        // height and the folder tree gets the rest.
        let max = (ui.available_height() * 0.6).max(80.0);
        let toggled = egui::Panel::top("open_section")
            .resizable(true)
            .default_size(160.0)
            .min_size(48.0)
            .max_size(max)
            .frame(egui::Frame::NONE)
            .show_separator_line(false)
            .show(ui, |ui| {
                let clicked = title(ui, false);
                // egui's default scroll bar floats over the content, right
                // where each row's × sits. A solid bar gets a column of its
                // own when the list overflows, so the × stays clickable.
                // (Set on this panel's `ui`, so it reaches nothing else.)
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                egui::ScrollArea::vertical()
                    .id_salt("open_rows")
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.open_list(ui, p));
                clicked
            })
            .inner;
        if toggled {
            self.settings.open_list_collapsed = true;
            let _ = self.settings.save();
        }
    }

    /// One row per tab. Preview tabs are italic; double-click pins one;
    /// the right-click menu prunes.
    fn open_list(&mut self, ui: &mut egui::Ui, p: &crate::theme::Palette) {
        let mut switch: Option<usize> = None;
        let mut close: Option<usize> = None;
        let mut pin: Option<usize> = None;
        let mut close_others: Option<usize> = None;
        let mut close_saved = false;
        let active = self.editor.active_index();
        let rows: Vec<(String, bool, bool)> = self
            .editor
            .panes()
            .map(|pane| (pane.doc.title(), pane.doc.is_dirty(), pane.preview))
            .collect();
        for (i, (title, dirty, preview)) in rows.into_iter().enumerate() {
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
                if r.double_clicked() {
                    pin = Some(i);
                } else if r.clicked() {
                    switch = Some(i);
                }
                if r.middle_clicked() {
                    close = Some(i);
                }
                r.context_menu(|ui| {
                    if preview && ui.button("Keep open").clicked() {
                        pin = Some(i);
                        ui.close();
                    }
                    if ui.button("Close").clicked() {
                        close = Some(i);
                        ui.close();
                    }
                    if ui.button("Close others").clicked() {
                        close_others = Some(i);
                        ui.close();
                    }
                    if ui.button("Close saved").clicked() {
                        close_saved = true;
                        ui.close();
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("×").color(p.muted)).frame(false),
                        )
                        .on_hover_text("Close (Ctrl+W)")
                        .clicked()
                    {
                        close = Some(i);
                    }
                });
            });
        }
        if let Some(i) = switch {
            self.editor.set_active(i);
            self.save_session();
        }
        if let Some(i) = pin {
            self.editor.set_active(i);
            self.editor.pin(i);
            self.save_session();
        }
        if let Some(i) = close {
            self.request_close_tab(i);
        }
        if let Some(i) = close_others {
            let n = self.editor.close_others(i);
            self.status = format!("Closed {n} file(s)");
            self.save_session();
        }
        if close_saved {
            let n = self.editor.close_saved();
            self.status = format!("Closed {n} saved file(s)");
            self.save_session();
        }
    }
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
        // The agent asked for a restart (from the phone, most likely).
        if crate::restart::take_tool_request() {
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
            self.open_file(path);
            self.editor.goto_line(ctx, line);
        }
        if actions.acp_turn_started {
            // A phone turn brings the snapshot taken as its message arrived.
            self.acp_git_before = actions.acp_baseline.or_else(|| {
                self.files
                    .root()
                    .and_then(|r| crate::gitwatch::take(std::path::Path::new(r)))
            });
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
        if actions.acp_turn_done {
            self.collect_native_edits();
            let changes = std::mem::take(&mut self.acp_changes);
            if !changes.is_empty() {
                self.files.refresh();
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

        // A close request with unsaved tabs is turned into a question.
        if ctx.input(|i| i.viewport().close_requested())
            && !self.quit_confirmed
            && !self.editor.dirty().is_empty()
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
        self.phone_window(ctx);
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
            if let Some(action) = self.palette.ui(ctx, &p, root.as_deref()) {
                match action {
                    crate::palette::Action::OpenFile(path) => self.request_open_file(path),
                    crate::palette::Action::Run(cmd) => self.run_command(cmd, ctx),
                }
            }
        }
        self.resize_edges(ui);
    }
}
