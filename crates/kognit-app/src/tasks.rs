//! The Tasks pane: every command running under Kognit, with its elapsed
//! time, how it ended, a tail of its output and a Stop button. The first
//! item on the wish list from the first long agent session (ROADMAP.md).
//!
//! Four kinds of command meet here:
//! - **The API assistant's tools** (`run_command`, `run_tests`,
//!   `get_diagnostics`, `git`) run through `shell::run_shell_with`, which
//!   tells the registry when the command starts, prints and ends, and
//!   listens for Stop.
//! - **An ACP agent's `terminal/create` commands** run as tabs in the
//!   Terminal pane. The app links the task to the tab and finishes it when
//!   the tab's process exits; Stop kills that process.
//! - **Commands an ACP agent runs in its own shell** (Claude Code's Bash
//!   tool) reach Kognit as mirrored text. They show here too, but cannot be
//!   stopped from here: cancelling the turn is the only handle.
//! - **The user's own shells** are not in the registry at all: the pane asks
//!   each shell tab what it has in the foreground right now (`terminal.rs`
//!   reads it from the PTY). Stop there sends Ctrl+C.
//!
//! The registry is an `Arc<Mutex<..>>` because the API tools run on the
//! tokio runtime while the pane is drawn on the GUI thread. `Tasks` is a
//! cheap clone of that handle; everything that runs commands gets one.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use crate::theme::Palette;

/// Output kept per task (the tail; the head is dropped once over the cap).
const OUTPUT_CAP: usize = 64 * 1024;
/// Finished tasks kept in the list; the oldest finished one goes first.
const KEEP_FINISHED: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TaskId(u64);

/// Who started the command. Shown as a small label on each row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The API assistant's tools, through `shell::run_shell_with`.
    Api,
    /// An ACP agent asked Kognit to run it (a Terminal pane tab).
    AcpTerminal,
    /// An ACP agent ran it in its own shell and mirrored the output.
    AcpOwn,
    /// The user started it, from the Tools menu.
    User,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Api => "assistant",
            Source::AcpTerminal => "agent",
            Source::AcpOwn => "agent's shell",
            Source::User => "you",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Running,
    /// The process ended on its own. `None` means it was killed by a signal.
    Exited(Option<i32>),
    /// It finished, and nobody told us the exit code (an agent's own shell
    /// command whose tool call completed without terminal metadata).
    Ended,
    TimedOut,
    /// Stopped from the Tasks pane (or its tab was closed).
    Stopped,
    /// It never ran (`sh` could not start, or the like).
    Failed(String),
}

impl State {
    /// Short text for the row: "running", "exit 0", "timed out"...
    pub fn label(&self) -> String {
        match self {
            State::Running => "running".into(),
            State::Exited(Some(code)) => format!("exit {code}"),
            State::Exited(None) => "signal".into(),
            State::Ended => "done".into(),
            State::TimedOut => "timed out".into(),
            State::Stopped => "stopped".into(),
            State::Failed(_) => "failed".into(),
        }
    }
}

pub struct Task {
    pub id: TaskId,
    /// The command line as the user would type it.
    pub command: String,
    pub source: Source,
    pub started: Instant,
    pub ended: Option<Instant>,
    pub state: State,
    /// The last `OUTPUT_CAP` bytes the command printed.
    pub output: String,
    /// True once the beginning of the output was dropped.
    pub output_cut: bool,
    /// Fired by Stop. Present only for runners that asked for one
    /// (`Tasks::stop_signal`); `None` once used.
    stop: Option<oneshot::Sender<()>>,
    /// The Terminal pane tab this task runs in, if it is one of those.
    pub terminal: Option<u64>,
    /// Meant to keep running (a language server, a background command,
    /// a project's server or game): listed apart in the pane, above the
    /// commands that run and end, and counted apart in the status bar.
    pub background: bool,
}

impl Task {
    pub fn is_running(&self) -> bool {
        self.state == State::Running
    }

    /// Time running so far, or the total once finished.
    pub fn elapsed(&self) -> Duration {
        self.ended.unwrap_or_else(Instant::now) - self.started
    }

    /// Whether the Stop button can do anything for this task.
    pub fn can_stop(&self) -> bool {
        self.is_running() && (self.stop.is_some() || self.terminal.is_some())
    }
}

#[derive(Default)]
struct Inner {
    next: u64,
    list: Vec<Task>,
    /// Commands an agent started in the background (`start_command`), by
    /// the name it gave them, oldest first.
    named: Vec<Named>,
}

/// A background command's name, its task, and how many of its log lines
/// the agent has read (`read_command_output` returns only what is new).
struct Named {
    name: String,
    id: TaskId,
    read: usize,
}

/// What `Tasks::stop` did, so the app knows whether there is more to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    /// The runner was told; it kills its process and reports back.
    Signalled,
    /// The task lives in this Terminal tab: the app has to kill it there.
    Terminal(u64),
    /// Nothing to stop (already finished, or an agent's own shell).
    Nothing,
}

/// The shared registry. Clone it freely: all clones see the same list.
#[derive(Clone, Default)]
pub struct Tasks {
    inner: Arc<Mutex<Inner>>,
}

impl Tasks {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A panic while holding the lock would poison it; the list is only
        // bookkeeping, so carry on with whatever is in there.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Record that a command started. Returns its id for the later calls.
    pub fn start(&self, command: &str, source: Source) -> TaskId {
        let mut inner = self.lock();
        inner.next += 1;
        let id = TaskId(inner.next);
        inner.list.push(Task {
            id,
            command: command.trim().to_owned(),
            source,
            started: Instant::now(),
            ended: None,
            state: State::Running,
            output: String::new(),
            output_cut: false,
            stop: None,
            terminal: None,
            background: false,
        });
        // Forget old finished tasks so the list stays a list, not a log.
        let finished = inner.list.iter().filter(|t| !t.is_running()).count();
        if finished > KEEP_FINISHED {
            let mut to_drop = finished - KEEP_FINISHED;
            inner.list.retain(|t| {
                if to_drop > 0 && !t.is_running() {
                    to_drop -= 1;
                    false
                } else {
                    true
                }
            });
        }
        id
    }

    /// A runner that can kill its process asks for this: the receiver
    /// completes when the user presses Stop. (One per task; asking again
    /// replaces the earlier sender, whose receiver then errors.)
    pub fn stop_signal(&self, id: TaskId) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        if let Some(t) = self.lock().list.iter_mut().find(|t| t.id == id) {
            t.stop = Some(tx);
        }
        rx
    }

    /// Say which Terminal pane tab the task runs in.
    pub fn link_terminal(&self, id: TaskId, uid: u64) {
        if let Some(t) = self.lock().list.iter_mut().find(|t| t.id == id) {
            t.terminal = Some(uid);
        }
    }

    /// Append output as it arrives. Keeps the last `OUTPUT_CAP` bytes.
    pub fn feed(&self, id: TaskId, bytes: &[u8]) {
        let mut inner = self.lock();
        // Output that trickles in after the end (a straggler the kill
        // missed) would only confuse the reader.
        let Some(t) = inner.list.iter_mut().find(|t| t.id == id && t.is_running()) else {
            return;
        };
        t.output.push_str(&String::from_utf8_lossy(bytes));
        if t.output.len() > OUTPUT_CAP {
            // Cut on a character boundary, at the start of a line if one is
            // near, so the tail never begins mid-word.
            let mut cut = t.output.len() - OUTPUT_CAP;
            while !t.output.is_char_boundary(cut) {
                cut += 1;
            }
            if let Some(nl) = t.output[cut..].find('\n') {
                if nl < 200 {
                    cut += nl + 1;
                }
            }
            t.output.drain(..cut);
            t.output_cut = true;
        }
    }

    /// Running tasks from one source, oldest first.
    pub fn running_of(&self, source: Source) -> Vec<TaskId> {
        self.lock()
            .list
            .iter()
            .filter(|t| t.is_running() && t.source == source)
            .map(|t| t.id)
            .collect()
    }

    /// The command text of a task, if it exists.
    pub fn command_of(&self, id: TaskId) -> Option<String> {
        self.lock()
            .list
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.command.clone())
    }

    /// Give a task a better name (the tool call's title arrived after it).
    pub fn rename(&self, id: TaskId, command: &str) {
        if let Some(t) = self.lock().list.iter_mut().find(|t| t.id == id) {
            if !command.trim().is_empty() {
                t.command = command.trim().to_owned();
            }
        }
    }

    /// Record how a task ended. A second call for the same task is ignored,
    /// so a runner and the app's terminal sweep cannot disagree.
    pub fn finish(&self, id: TaskId, state: State) {
        if let Some(t) = self
            .lock()
            .list
            .iter_mut()
            .find(|t| t.id == id && t.is_running())
        {
            t.state = state;
            t.ended = Some(Instant::now());
            t.stop = None;
        }
    }

    /// The Stop button. Fires the runner's signal when there is one;
    /// otherwise tells the app which Terminal tab to kill.
    pub fn stop(&self, id: TaskId) -> Stop {
        let mut inner = self.lock();
        let Some(t) = inner.list.iter_mut().find(|t| t.id == id) else {
            return Stop::Nothing;
        };
        if !t.is_running() {
            return Stop::Nothing;
        }
        if let Some(tx) = t.stop.take() {
            // Ignore a dead receiver: the runner finished at the same moment.
            let _ = tx.send(());
            return Stop::Signalled;
        }
        match t.terminal {
            Some(uid) => Stop::Terminal(uid),
            None => Stop::Nothing,
        }
    }

    pub fn running(&self) -> usize {
        self.lock().list.iter().filter(|t| t.is_running()).count()
    }

    /// How many are running: commands that run and end, and those meant
    /// to keep running (`background`), apart.
    pub fn running_split(&self) -> (usize, usize) {
        let inner = self.lock();
        let running = inner.list.iter().filter(|t| t.is_running());
        let background = running.clone().filter(|t| t.background).count();
        (running.count() - background, background)
    }

    /// Mark a task as meant to keep running (see `Task::background`).
    pub fn mark_background(&self, id: TaskId) {
        if let Some(t) = self.lock().list.iter_mut().find(|t| t.id == id) {
            t.background = true;
        }
    }

    /// Give a task the name an agent will refer to it by. A name used
    /// before now means the new task (the old one has ended: the caller
    /// checks), and its read count starts again.
    pub fn set_name(&self, id: TaskId, name: &str) {
        let mut inner = self.lock();
        // A named command is a background one: it keeps running.
        if let Some(t) = inner.list.iter_mut().find(|t| t.id == id) {
            t.background = true;
        }
        inner.named.retain(|n| n.name != name);
        inner.named.push(Named {
            name: name.to_owned(),
            id,
            read: 0,
        });
    }

    /// The task a background command's name refers to.
    pub fn named(&self, name: &str) -> Option<TaskId> {
        self.lock()
            .named
            .iter()
            .find(|n| n.name == name)
            .map(|n| n.id)
    }

    /// Every background command's name, oldest first.
    pub fn names(&self) -> Vec<String> {
        self.lock().named.iter().map(|n| n.name.clone()).collect()
    }

    /// The background commands that are still running, as name and
    /// command: the agent's (`start_command`, `run_project_tool`) and the
    /// user's own from the Tools menu alike. Closing Kognit stops them
    /// all, so all of them are what a warning has to name.
    pub fn running_backgrounds(&self) -> Vec<(String, String)> {
        let inner = self.lock();
        inner
            .named
            .iter()
            .filter_map(|named| {
                let task = inner
                    .list
                    .iter()
                    .find(|task| task.id == named.id && task.is_running())?;
                Some((named.name.clone(), task.command.clone()))
            })
            .collect()
    }

    /// How many log lines of the named command have been read.
    pub fn read_mark(&self, name: &str) -> usize {
        self.lock()
            .named
            .iter()
            .find(|n| n.name == name)
            .map_or(0, |n| n.read)
    }

    pub fn set_read_mark(&self, name: &str, lines: usize) {
        if let Some(n) = self.lock().named.iter_mut().find(|n| n.name == name) {
            n.read = lines;
        }
    }

    /// A task's state, time so far (or in all) and command, while it is
    /// still listed (Clear in the Tasks pane drops finished ones).
    pub fn status_of(&self, id: TaskId) -> Option<(State, Duration, String)> {
        self.lock()
            .list
            .iter()
            .find(|t| t.id == id)
            .map(|t| (t.state.clone(), t.elapsed(), t.command.clone()))
    }

    pub fn clear_finished(&self) {
        self.lock().list.retain(|t| t.is_running());
    }

    /// Drop one task outright (a placeholder that a better row replaced).
    pub fn remove(&self, id: TaskId) {
        self.lock().list.retain(|t| t.id != id);
    }

    pub fn source_of(&self, id: TaskId) -> Option<Source> {
        self.lock()
            .list
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.source)
    }

    /// The newest running task from `source` that has printed nothing yet.
    pub fn newest_silent(&self, source: Source) -> Option<TaskId> {
        self.lock()
            .list
            .iter()
            .rev()
            .find(|t| t.is_running() && t.source == source && t.output.is_empty())
            .map(|t| t.id)
    }

    /// Read the list without copying it. `f` runs under the lock, so keep
    /// it short (drawing a frame is short enough).
    pub fn with<R>(&self, f: impl FnOnce(&[Task]) -> R) -> R {
        f(&self.lock().list)
    }

    /// Ids of running tasks that live in Terminal tabs, for the app's
    /// once-a-frame sweep of their exit codes.
    pub fn running_in_terminals(&self) -> Vec<(TaskId, u64)> {
        self.lock()
            .list
            .iter()
            .filter(|t| t.is_running())
            .filter_map(|t| t.terminal.map(|uid| (t.id, uid)))
            .collect()
    }
}

/// A command in the foreground of one of the user's shell tabs. Comes
/// from `TerminalPanel::shell_jobs`, not from the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellJob {
    /// The tab's session uid.
    pub uid: u64,
    /// The shell's name (the tab title): "bash", "fish".
    pub shell: String,
    /// The foreground command line, or `None` when the shell is idle.
    pub command: Option<String>,
    pub since: Instant,
}

/// What the user clicked in the pane; the app carries it out.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Stop(TaskId),
    /// Bring this Terminal tab forward.
    ShowTerminal(u64),
    /// Send Ctrl+C to this shell tab.
    Interrupt(u64),
    ClearFinished,
}

/// "3.2s", "1m 05s", "1h 02m": short enough for a column, live while running.
pub fn format_elapsed(d: Duration) -> String {
    let secs = d.as_secs();
    if secs < 60 {
        format!("{:.1}s", d.as_secs_f64())
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

/// The pane's own state: which task is open for reading.
#[derive(Default)]
pub struct TasksView {
    selected: Option<TaskId>,
}

impl TasksView {
    /// Draw the pane. Returns what the user asked for.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        tasks: &Tasks,
        jobs: &[ShellJob],
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        let running = tasks.running() + jobs.iter().filter(|j| j.command.is_some()).count();
        if running > 0 {
            // Keep the timers ticking while something runs.
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }

        ui.horizontal(|ui| {
            let text = match running {
                0 => "Nothing running".to_owned(),
                1 => "1 running".to_owned(),
                n => format!("{n} running"),
            };
            ui.label(egui::RichText::new(text).small().color(p.muted));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button("Clear finished")
                    .on_hover_text("Forget the commands that have ended")
                    .clicked()
                {
                    actions.push(Action::ClearFinished);
                    self.selected = None;
                }
            });
        });

        let selected_output = tasks.with(|list| {
            // Newest first: the one just started is the one being watched.
            let mut selected_output = None;
            if list.is_empty() {
                ui.label(
                    egui::RichText::new(
                        "Commands the assistant runs show here with their time and exit \
                         code; a running one can be stopped.",
                    )
                    .small()
                    .color(p.muted),
                );
            }
            if self
                .selected
                .is_some_and(|s| !list.iter().any(|t| t.id == s))
            {
                self.selected = None;
            }
            egui::ScrollArea::vertical()
                .id_salt("tasks_rows")
                .auto_shrink([false, true])
                .max_height(ui.available_height() * if self.selected.is_some() { 0.5 } else { 1.0 })
                .show(ui, |ui| {
                    // What keeps running (language servers, background
                    // commands) first, in a group of its own, oldest
                    // first: it stays put while commands come and go
                    // below. Once ended, it joins the others.
                    let kept = |t: &&Task| t.background && t.is_running();
                    let has_kept = list.iter().any(|t| kept(&t));
                    if has_kept {
                        crate::theme::pane_title(ui, p, "Running in the background");
                    }
                    let rows = list
                        .iter()
                        .filter(kept)
                        .chain(list.iter().rev().filter(|t| !kept(t)));
                    let mut titled = false;
                    for t in rows {
                        if has_kept && !titled && !kept(&t) {
                            ui.add_space(6.0);
                            crate::theme::pane_title(ui, p, "Commands");
                            titled = true;
                        }
                        self.task_row(ui, p, t, &mut actions);
                        if self.selected == Some(t.id) {
                            selected_output =
                                Some((t.output.clone(), t.output_cut, t.terminal, t.source));
                        }
                    }
                });
            selected_output
        });

        if !jobs.is_empty() {
            ui.add_space(6.0);
            crate::theme::pane_title(ui, p, "Shells");
            for j in jobs {
                shell_row(ui, p, j, &mut actions);
            }
        }

        if let Some((output, cut, terminal, source)) = selected_output {
            ui.add_space(6.0);
            ui.separator();
            match terminal {
                Some(uid) => {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("This command runs in a Terminal tab.")
                                .small()
                                .color(p.muted),
                        );
                        if ui.small_button("Show in Terminal").clicked() {
                            actions.push(Action::ShowTerminal(uid));
                        }
                    });
                }
                None => {
                    ui.horizontal(|ui| {
                        let what = if output.is_empty() {
                            "No output yet.".to_owned()
                        } else if cut {
                            "Output (the beginning was dropped):".to_owned()
                        } else {
                            "Output:".to_owned()
                        };
                        ui.label(egui::RichText::new(what).small().color(p.muted));
                        if source == Source::AcpOwn {
                            ui.label(
                                egui::RichText::new("(mirrored from the agent's shell)")
                                    .small()
                                    .color(p.muted),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !output.is_empty() && ui.small_button("Copy").clicked() {
                                ui.ctx().copy_text(output.clone());
                            }
                        });
                    });
                    egui::ScrollArea::both()
                        .id_salt("task_output")
                        .auto_shrink([false, false])
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(output.as_str())
                                        .monospace()
                                        .color(p.text),
                                )
                                .wrap_mode(egui::TextWrapMode::Extend),
                            );
                        });
                }
            }
        }
        actions
    }

    fn task_row(&mut self, ui: &mut egui::Ui, p: &Palette, t: &Task, actions: &mut Vec<Action>) {
        let (glyph, colour) = match &t.state {
            State::Running => ("●", p.accent),
            State::Exited(Some(0)) | State::Ended => ("✓", p.ok),
            State::Exited(_) | State::Failed(_) => ("✗", p.err),
            State::TimedOut | State::Stopped => ("■", p.warn),
        };
        let selected = self.selected == Some(t.id);
        // The row is laid out from the right first (buttons, timings), so
        // the command on the left gets whatever width is left and truncates
        // there instead of pushing the buttons off the pane. `horizontal`
        // keeps it one row tall: a bare `with_layout` would take the whole
        // remaining height and centre the row in it.
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if t.can_stop() {
                    if ui
                        .small_button("Stop")
                        .on_hover_text("Kill this command")
                        .clicked()
                    {
                        actions.push(Action::Stop(t.id));
                    }
                } else if t.is_running() && t.source == Source::AcpOwn {
                    ui.label(
                        egui::RichText::new("cancel the turn to stop")
                            .small()
                            .color(p.muted),
                    )
                    .on_hover_text("The agent runs this in its own shell; Kognit cannot reach it.");
                }
                ui.label(
                    egui::RichText::new(t.state.label())
                        .small()
                        .color(if t.is_running() { p.text } else { colour }),
                );
                ui.label(
                    egui::RichText::new(format_elapsed(t.elapsed()))
                        .small()
                        .monospace()
                        .color(p.muted),
                );
                ui.label(egui::RichText::new(t.source.label()).small().color(p.muted));
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(glyph).color(colour));
                    let text = egui::RichText::new(&t.command)
                        .monospace()
                        .color(if selected { p.accent } else { p.text });
                    let label = ui
                        .add(
                            egui::Label::new(text)
                                .sense(egui::Sense::click())
                                .truncate(),
                        )
                        .on_hover_text(&t.command);
                    if label.clicked() {
                        self.selected = if selected { None } else { Some(t.id) };
                    }
                });
            });
        });
        if let State::Failed(why) = &t.state {
            ui.label(egui::RichText::new(why).small().color(p.err));
        }
    }
}

fn shell_row(ui: &mut egui::Ui, p: &Palette, j: &ShellJob, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("Show")
                .on_hover_text("Open this tab")
                .clicked()
            {
                actions.push(Action::ShowTerminal(j.uid));
            }
            if j.command.is_some() {
                if ui
                    .small_button("Ctrl+C")
                    .on_hover_text("Interrupt the command in this shell")
                    .clicked()
                {
                    actions.push(Action::Interrupt(j.uid));
                }
                ui.label(
                    egui::RichText::new(format_elapsed(j.since.elapsed()))
                        .small()
                        .monospace()
                        .color(p.muted),
                );
            }
            ui.with_layout(
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| match &j.command {
                    Some(cmd) => {
                        ui.label(egui::RichText::new("●").color(p.accent));
                        ui.label(egui::RichText::new(&j.shell).small().color(p.muted));
                        ui.label(egui::RichText::new("›").color(p.muted));
                        ui.add(
                            egui::Label::new(egui::RichText::new(cmd).monospace().color(p.text))
                                .truncate(),
                        )
                        .on_hover_text(cmd);
                    }
                    None => {
                        ui.label(egui::RichText::new("○").color(p.muted));
                        ui.label(egui::RichText::new(&j.shell).small().color(p.muted));
                        ui.label(egui::RichText::new("idle").small().color(p.muted));
                    }
                },
            );
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_goes_start_feed_finish() {
        let tasks = Tasks::default();
        let id = tasks.start(" cargo build ", Source::Api);
        assert_eq!(tasks.running(), 1);
        tasks.feed(id, b"Compiling\n");
        tasks.feed(id, b"Finished\n");
        tasks.finish(id, State::Exited(Some(0)));
        // A late second finish changes nothing.
        tasks.finish(id, State::TimedOut);
        tasks.with(|list| {
            let t = &list[0];
            assert_eq!(t.command, "cargo build");
            assert_eq!(t.output, "Compiling\nFinished\n");
            assert_eq!(t.state, State::Exited(Some(0)));
            assert!(t.ended.is_some());
        });
        assert_eq!(tasks.running(), 0);
        tasks.clear_finished();
        assert!(tasks.with(|l| l.is_empty()));
    }

    #[test]
    fn stop_reaches_the_runner_or_names_the_terminal() {
        let tasks = Tasks::default();
        // No handle at all: an agent's own shell.
        let own = tasks.start("ls", Source::AcpOwn);
        assert_eq!(tasks.stop(own), Stop::Nothing);

        // A runner that listens.
        let api = tasks.start("sleep 9", Source::Api);
        let mut rx = tasks.stop_signal(api);
        assert!(rx.try_recv().is_err(), "nothing yet");
        assert_eq!(tasks.stop(api), Stop::Signalled);
        assert!(rx.try_recv().is_ok());
        // Pressing it twice does nothing more.
        assert_eq!(tasks.stop(api), Stop::Nothing);

        // A Terminal tab.
        let term = tasks.start("npm test", Source::AcpTerminal);
        tasks.link_terminal(term, 7);
        assert_eq!(tasks.running_in_terminals(), vec![(term, 7)]);
        assert_eq!(tasks.stop(term), Stop::Terminal(7));
        tasks.finish(term, State::Stopped);
        assert_eq!(tasks.stop(term), Stop::Nothing);
        assert!(tasks.running_in_terminals().is_empty());
    }

    #[test]
    fn output_keeps_the_tail_and_old_finished_tasks_are_dropped() {
        let tasks = Tasks::default();
        let id = tasks.start("yes", Source::Api);
        let line = "0123456789\n";
        for _ in 0..(OUTPUT_CAP / line.len()) * 2 {
            tasks.feed(id, line.as_bytes());
        }
        tasks.with(|list| {
            let t = &list[0];
            assert!(t.output_cut);
            assert!(t.output.len() <= OUTPUT_CAP);
            assert!(t.output.starts_with('0'), "cut at a line start");
        });

        for i in 0..(KEEP_FINISHED + 10) {
            let id = tasks.start(&format!("echo {i}"), Source::Api);
            tasks.finish(id, State::Exited(Some(0)));
        }
        tasks.with(|list| {
            assert!(list.len() <= KEEP_FINISHED + 2, "{} kept", list.len());
            // The running one survived the trim.
            assert!(list.iter().any(|t| t.command == "yes"));
        });
    }

    #[test]
    fn elapsed_text() {
        assert_eq!(format_elapsed(Duration::from_millis(3210)), "3.2s");
        assert_eq!(format_elapsed(Duration::from_secs(65)), "1m 05s");
        assert_eq!(format_elapsed(Duration::from_secs(3720)), "1h 02m");
    }

    #[test]
    fn running_backgrounds_are_the_named_commands_still_running() {
        let tasks = Tasks::default();
        let agent = tasks.start("cargo run", Source::Api);
        tasks.set_name(agent, "server");
        let user = tasks.start("godot --path .", Source::User);
        tasks.set_name(user, "run-game");
        let finished = tasks.start("echo done", Source::Api);
        tasks.set_name(finished, "done");
        tasks.finish(finished, State::Exited(Some(0)));
        // A command the agent is waiting for (`run_command`) has no name:
        // it is not a background one.
        tasks.start("cargo build", Source::Api);

        assert_eq!(
            tasks.running_backgrounds(),
            vec![
                ("server".into(), "cargo run".into()),
                ("run-game".into(), "godot --path .".into())
            ]
        );
    }

    #[test]
    fn what_keeps_running_is_counted_and_listed_apart() {
        let tasks = Tasks::default();
        tasks.start("cargo build", Source::Api);
        let server = tasks.start("rust-analyzer (language server: rust)", Source::User);
        tasks.mark_background(server);
        let named = tasks.start("python3 -m http.server", Source::Api);
        tasks.set_name(named, "web");
        let done = tasks.start("echo hi", Source::Api);
        tasks.finish(done, State::Exited(Some(0)));
        assert_eq!(
            tasks.running_split(),
            (1, 2),
            "a build; a server and a named one"
        );

        // Drawn: the background group first (oldest first), then the
        // commands (newest first). Read back as the screen reader would
        // (pane titles are drawn in capitals).
        let mut view = TasksView::default();
        let p = Palette::dark();
        let shown = tasks.clone();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(700.0, 400.0))
            // Kognit's fonts, for the row's ● and ✓.
            .with_context_setup(|ctx| {
                crate::fonts::install_fonts(ctx);
            })
            .build_ui(move |ui| {
                view.ui(ui, &p, &shown, &[]);
            });
        h.run();
        use egui_kittest::kittest::Queryable;
        let y = |text: &str| h.get_by_label_contains(text).rect().top();
        assert!(y("RUNNING IN THE BACKGROUND") < y("rust-analyzer"));
        assert!(y("rust-analyzer") < y("http.server"), "oldest first");
        assert!(y("http.server") < y("COMMANDS"));
        assert!(y("COMMANDS") < y("echo hi"));
        assert!(y("echo hi") < y("cargo build"), "newest first");

        // A background one that has ended joins the commands.
        tasks.finish(server, State::Stopped);
        assert_eq!(tasks.running_split(), (1, 1));
    }
}
