//! The tools Claude gets while it works in your workspace.
//!
//! The agent loop runs on a background thread, so it cannot touch the live
//! `Document` the GUI owns. Instead it works on *snapshots*. The executor
//! starts with one: the document open in the editor, keyed by its path
//! (`None` for an untitled buffer). `open_file` adds more, loaded from disk.
//! Edits apply to the active snapshot, so the model sees its own changes if
//! it reads again. When the loop ends, every snapshot that changed goes back
//! to the GUI as a `FileChange` for the user to review.
//!
//! The editor is read-only while the agent runs, so the editor's text cannot
//! drift from the snapshot taken from it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use kognit_ai::interact::{self, InteractSender, UserPrompt, UserReply};
use kognit_ai::{require_str, ImageSource, ToolExecutor, ToolOutcome, ToolSpec};
use kognit_core::{Document, Edit};
use serde_json::{json, Value};

use crate::shell::Diagnostic;
use crate::shell::{
    detect_checker, parse_cargo_test, parse_diagnostics, run_shell, shell_quote, tail_lines,
    truncate_middle, CommandResult, TestReport,
};
use crate::shell::{
    is_secret_name, run_registered, run_shell_with, shown_command, valid_package_name,
};

use crate::workspace::{
    append_memory, display_rel, list_files, list_logs, load_memory, log_path, read_text_file,
    remove_memory, resolve_path, search_files, valid_log_name, write_file, LOGS_DIR, MEMORY_FILE,
};

/// `None` means the untitled buffer.
pub type DocKey = Option<PathBuf>;

/// What the user has highlighted in the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionInfo {
    /// Char range, `start < end`.
    pub start: usize,
    pub end: usize,
    /// 1-based line numbers.
    pub start_line: usize,
    pub end_line: usize,
    pub text: String,
}

/// Cursor position and selection in the editor's document at send time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaretInfo {
    pub cursor: usize,
    pub cursor_line: usize,
    pub selection: Option<SelectionInfo>,
}

/// A document the model changed, for the GUI to diff and review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: DocKey,
    pub before: String,
    pub after: String,
    /// `true` when `after` is already on disk / in the editor (an ACP agent
    /// wrote it) and the review is about keeping or reverting; `false` when
    /// the change is a proposal still to be applied.
    pub applied: bool,
}

/// Something the model did to the filesystem directly (after approval),
/// which the GUI needs to mirror: follow a rename of the open file, drop a
/// deleted one, refresh the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsEvent {
    Renamed {
        from: PathBuf,
        to: PathBuf,
    },
    Deleted(PathBuf),
    /// A shell command ran; anything may have changed.
    CommandRan,
}

/// Everything the GUI needs when a run ends.
#[derive(Debug, Default)]
pub struct RunOutcome {
    pub changes: Vec<FileChange>,
    pub active: DocKey,
    pub fs_events: Vec<FsEvent>,
}

struct WorkDoc {
    original: String,
    doc: Document,
}

pub struct WorkspaceTools {
    root: Option<PathBuf>,
    docs: HashMap<DocKey, WorkDoc>,
    active: DocKey,
    /// Documents in the order the model touched them, so review order is
    /// predictable (the editor's document comes first).
    order: Vec<DocKey>,
    /// The document that was in the editor when the run started; the only
    /// one with a meaningful cursor.
    editor_key: DocKey,
    caret: CaretInfo,
    /// Channel to the GUI for approvals and questions. `None` (tests) means
    /// every approval is denied.
    interact: Option<InteractSender>,
    fs_events: Vec<FsEvent>,
    /// Where to mirror command output for the user (the terminal panel).
    output_log: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    /// The Tasks pane's registry: commands run through the tools show
    /// there and can be stopped from there. `None` in tests.
    tasks: Option<crate::tasks::Tasks>,
    /// Where to send parsed diagnostics for the Problems tab:
    /// `(source command, diagnostics)`.
    problems: Option<tokio::sync::mpsc::UnboundedSender<(String, Vec<Diagnostic>)>>,
    /// The window, for the `screenshot` tool. `None` in tests: no window.
    egui: Option<egui::Context>,
    /// Documents whose pending edits were written to disk so a command or
    /// checker could see them, with the text that was written. A later edit
    /// makes the document pending again (the text differs from what is on
    /// disk), so the next command flushes it once more. Their final text is
    /// written again when the run ends and they are reviewed in
    /// keep-or-revert (applied) mode.
    flushed: HashMap<DocKey, String>,
}

const MAX_GIT_LOG: u64 = 50;
/// Sites `fetch_url` reads without asking: documentation and code hosts,
/// whose logs no attacker reads. Elsewhere, a URL could carry data out of
/// the workspace to a server someone controls (a page the model read may
/// have told it to), so the user is asked first. Subdomains count.
const READ_FREELY: &[&str] = &[
    "docs.rs",
    "crates.io",
    "lib.rs",
    "rust-lang.org",
    "github.com",
    "githubusercontent.com",
    "gitlab.com",
    "developer.mozilla.org",
    "wikipedia.org",
    "python.org",
    "stackoverflow.com",
];
/// Most characters of a page `fetch_url` returns.
const MAX_PAGE_CHARS: usize = 40_000;
/// Most lines `git_blame` covers in one call.
const MAX_BLAME_LINES: u64 = 200;

const DEFAULT_COMMAND_TIMEOUT: u64 = 120;
const MAX_COMMAND_TIMEOUT: u64 = 600;
/// A background command (`start_command`) is stopped after this long
/// unless it asks for another limit, up to the maximum: a dev server left
/// running should not outlive the day.
const DEFAULT_BACKGROUND_TIMEOUT: u64 = 2 * 3600;
const MAX_BACKGROUND_TIMEOUT: u64 = 8 * 3600;
/// How long `start_command` waits to report the first output (or an
/// early exit) before answering.
const DEFAULT_START_WAIT: u64 = 3;
const MAX_START_WAIT: u64 = 30;
/// Most lines `read_command_output` returns at once (the newest win).
const MAX_OUTPUT_LINES: usize = 200;
const MAX_DIAGNOSTICS: usize = 60;
/// `read_log` defaults and cap.
const DEFAULT_LOG_LINES: u64 = 100;
const MAX_LOG_LINES: u64 = 500;
/// `run_tests` limits, so a run where everything fails stays readable.
const MAX_TEST_FAILURES: usize = 30;
const MAX_FAILURE_LINES: usize = 15;
const MAX_CAPTURED_LINES: usize = 10;
/// How much of the log to show when the test output could not be parsed.
const TEST_TAIL_LINES: usize = 40;

impl WorkspaceTools {
    /// `editor_path`/`editor_text` describe the document open in the editor.
    pub fn new(
        root: Option<PathBuf>,
        editor_path: DocKey,
        editor_text: &str,
        caret: CaretInfo,
    ) -> Self {
        let mut docs = HashMap::new();
        docs.insert(
            editor_path.clone(),
            WorkDoc {
                original: editor_text.to_owned(),
                doc: Document::from_text(editor_text),
            },
        );
        Self {
            root,
            docs,
            active: editor_path.clone(),
            order: vec![editor_path.clone()],
            editor_key: editor_path,
            caret,
            interact: None,
            fs_events: Vec::new(),
            output_log: None,
            tasks: None,
            problems: None,
            egui: None,
            flushed: HashMap::new(),
        }
    }

    /// Seed snapshots for files open in other tabs, so `read_file`,
    /// `search_files` and `open_file` see their unsaved text, and an edit to
    /// one of them is diffed against what the tab holds.
    pub fn with_open_buffers(mut self, buffers: Vec<(PathBuf, String)>) -> Self {
        for (path, text) in buffers {
            let key = Some(path);
            if self.docs.contains_key(&key) {
                continue;
            }
            self.docs.insert(
                key.clone(),
                WorkDoc {
                    original: text.clone(),
                    doc: Document::from_text(text),
                },
            );
            self.order.push(key);
        }
        self
    }

    /// Send parsed diagnostics to the GUI's Problems tab.
    pub fn with_problems(
        mut self,
        tx: tokio::sync::mpsc::UnboundedSender<(String, Vec<Diagnostic>)>,
    ) -> Self {
        self.problems = Some(tx);
        self
    }

    fn publish_problems(&self, source: &str, diags: Vec<Diagnostic>) {
        if let Some(tx) = &self.problems {
            let _ = tx.send((source.to_owned(), diags));
        }
    }

    /// Mirror command output to the GUI's terminal panel.
    pub fn with_output_log(mut self, tx: tokio::sync::mpsc::UnboundedSender<String>) -> Self {
        self.output_log = Some(tx);
        self
    }

    /// List the commands the tools run in the Tasks pane.
    pub fn with_tasks(mut self, tasks: crate::tasks::Tasks) -> Self {
        self.tasks = Some(tasks);
        self
    }

    fn log_output(&self, text: String) {
        if let Some(tx) = &self.output_log {
            let _ = tx.send(text);
        }
    }

    /// Give the tools the window, so `screenshot` can photograph it.
    pub fn with_egui(mut self, ctx: egui::Context) -> Self {
        self.egui = Some(ctx);
        self
    }

    /// Connect the GUI channel used for approvals and questions.
    pub fn with_interact(mut self, tx: InteractSender) -> Self {
        self.interact = Some(tx);
        self
    }

    async fn approved(&self, action: &str, detail: &str) -> bool {
        match &self.interact {
            Some(tx) => {
                // A card is about to wait for the user (unless they have
                // said "always allow"): tell them, if they are elsewhere.
                crate::notify::waiting();
                interact::approve(tx, action, detail, detail).await
            }
            None => false,
        }
    }

    /// Everything that changed, plus which document should be active in the
    /// editor afterwards. (The app uses `into_outcome`; tests use this.)
    #[cfg(test)]
    pub fn into_changes(self) -> (Vec<FileChange>, DocKey) {
        let out = self.into_outcome();
        (out.changes, out.active)
    }

    pub fn into_outcome(mut self) -> RunOutcome {
        let mut changes = Vec::new();
        for key in std::mem::take(&mut self.order) {
            if let Some(wd) = self.docs.remove(&key) {
                if wd.doc.text() != wd.original {
                    // A flushed document is already on disk (possibly in an
                    // older state if the model kept editing): write the final
                    // text so disk, editor and review all agree.
                    let applied = self.flushed.contains_key(&key);
                    if applied {
                        if let Some(path) = &key {
                            let _ = write_file(path, wd.doc.text());
                        }
                    }
                    changes.push(FileChange {
                        path: key,
                        before: wd.original,
                        after: wd.doc.text().to_owned(),
                        applied,
                    });
                }
            }
        }
        RunOutcome {
            changes,
            active: self.active,
            fs_events: self.fs_events,
        }
    }

    /// Documents (with a path) whose snapshot differs from what the run
    /// started with and is not yet on disk. Labels for messages.
    fn pending_edits(&self) -> Vec<(DocKey, String)> {
        let mut out: Vec<(DocKey, String)> = self
            .order
            .iter()
            .filter(|k| k.is_some())
            .filter(|k| {
                let Some(wd) = self.docs.get(*k) else {
                    return false;
                };
                // Pending = differs from what the run started with, and from
                // what was last written to disk (if anything was).
                match self.flushed.get(*k) {
                    Some(written) => wd.doc.text() != written,
                    None => wd.doc.text() != wd.original,
                }
            })
            .map(|k| (k.clone(), self.label_of(k)))
            .collect();
        out.sort_by(|a, b| a.1.cmp(&b.1));
        out
    }

    /// Ask the user to run `command`, writing any pending edits to disk first
    /// so the command sees them. Returns the note to put at the top of the
    /// tool result, or `Err` when the user declined.
    async fn approve_command(&mut self, action: &str, command: &str) -> Result<String, String> {
        let pending = self.pending_edits();
        let detail = if pending.is_empty() {
            command.to_owned()
        } else {
            let names: Vec<&str> = pending.iter().map(|(_, l)| l.as_str()).collect();
            format!(
                "{command}\n\nWrites Claude's pending edits to disk first so the command sees \
                 them (still reviewable afterwards): {}",
                names.join(", ")
            )
        };
        if !self.approved(action, &detail).await {
            return Err(format!(
                "The user did not allow this {}. Ask them, or try another approach.",
                action.to_lowercase()
            ));
        }
        let mut note = String::new();
        for (key, label) in pending {
            let Some(path) = &key else { continue };
            let text = self.docs[&key].doc.text().to_owned();
            match write_file(path, &text) {
                Ok(()) => {
                    self.flushed.insert(key.clone(), text.clone());
                    if note.is_empty() {
                        note.push_str("Wrote pending edits to disk first: ");
                    } else {
                        note.push_str(", ");
                    }
                    note.push_str(&label);
                }
                Err(e) => return Err(format!("could not write {label} before running: {e}")),
            }
        }
        if !note.is_empty() {
            note.push_str(".\n");
        }
        // The untitled document has no path, so nothing on disk can see it.
        if self
            .docs
            .get(&None)
            .is_some_and(|wd| wd.doc.text() != wd.original)
        {
            note.push_str("Note: edits to the untitled document are not on disk.\n");
        }
        Ok(note)
    }

    /// Run a read-only git command in the workspace. No approval needed.
    async fn git(&self, args: &str) -> ToolOutcome {
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        match run_shell(
            &root,
            &format!("git {args}"),
            Duration::from_secs(60),
            self.tasks.as_ref(),
        )
        .await
        {
            Ok(r) if r.exit_code == Some(0) => ToolOutcome::Ok(if r.output.trim().is_empty() {
                "(no output)".to_owned()
            } else {
                r.output
            }),
            Ok(r) => ToolOutcome::Err(format!("git {args} failed: {}", r.output.trim())),
            Err(e) => ToolOutcome::Err(e),
        }
    }

    /// Resolve a model-supplied path and quote it for the shell.
    fn quoted_rel(&self, input: &Value, field: &str) -> Result<Option<String>, String> {
        let Some(rel) = input.get(field).and_then(Value::as_str) else {
            return Ok(None);
        };
        let root = self.root()?;
        let abs = resolve_path(root, rel)?;
        Ok(Some(shell_quote(&display_rel(root, &abs))))
    }

    fn active_label(&self) -> String {
        match (&self.active, &self.root) {
            (Some(p), Some(root)) => display_rel(root, p),
            (Some(p), None) => p.display().to_string(),
            (None, _) => "untitled".to_owned(),
        }
    }

    fn label_of(&self, key: &DocKey) -> String {
        match (key, &self.root) {
            (Some(p), Some(root)) => display_rel(root, p),
            (Some(p), None) => p.display().to_string(),
            (None, _) => "untitled".to_owned(),
        }
    }

    /// Snapshots that exist only in memory: the untitled document and files
    /// created this run that have not been saved. `(label, text)` pairs.
    fn unsaved_buffers(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .docs
            .iter()
            .filter(|(k, _)| k.as_ref().is_none_or(|p| !p.exists()))
            .map(|(k, wd)| (self.label_of(k), wd.doc.text().to_owned()))
            .collect();
        out.sort();
        out
    }

    fn active_doc(&mut self) -> &mut WorkDoc {
        self.docs
            .get_mut(&self.active)
            .expect("active document always exists")
    }

    fn root(&self) -> Result<&Path, String> {
        self.root
            .as_deref()
            .ok_or_else(|| "no workspace folder is open (File > Open Folder)".to_owned())
    }

    // ---- document tools (operate on the active snapshot) -------------------

    fn read_document(&mut self) -> ToolOutcome {
        let label = self.active_label();
        let wd = self.active_doc();
        let text = wd.doc.text();
        ToolOutcome::Ok(format!(
            "File: {label}\nLines: {}\nChars: {}\n-----\n{text}",
            text.lines().count(),
            wd.doc.char_len(),
        ))
    }

    fn edit_document(&mut self, input: &Value) -> ToolOutcome {
        let old = match require_str(input, "old_text") {
            Ok(s) => s,
            Err(e) => return ToolOutcome::Err(e),
        };
        let new = match require_str(input, "new_text") {
            Ok(s) => s,
            Err(e) => return ToolOutcome::Err(e),
        };
        let replace_all = input
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let wd = self.active_doc();
        if replace_all {
            if old.is_empty() {
                return ToolOutcome::Err("old_text is empty".into());
            }
            let count = wd.doc.text().matches(old).count();
            if count == 0 {
                return ToolOutcome::Err(
                    "old_text was not found. Call read_document to see the current text.".into(),
                );
            }
            // One whole-document edit, so a single undo removes all of them.
            let replaced = wd.doc.text().replace(old, new);
            let edit = Edit::replace_all(wd.doc.char_len(), replaced);
            if let Err(e) = wd.doc.apply(&edit) {
                return ToolOutcome::Err(e.to_string());
            }
            return ToolOutcome::Ok(format!(
                "Replaced {count} occurrence(s). Document is now {} lines.",
                wd.doc.text().lines().count()
            ));
        }
        let edit = match wd.doc.find_replace_edit(old, new) {
            Ok(e) => e,
            Err(e) => {
                return ToolOutcome::Err(format!(
                    "{e}. Call read_document to see the current text, then pass a \
                     larger, unique old_text (or replace_all: true to change every \
                     occurrence)."
                ))
            }
        };
        if let Err(e) = wd.doc.apply(&edit) {
            return ToolOutcome::Err(e.to_string());
        }
        ToolOutcome::Ok(format!(
            "Replaced {} chars with {} chars. Document is now {} lines.",
            old.chars().count(),
            new.chars().count(),
            wd.doc.text().lines().count()
        ))
    }

    fn write_document(&mut self, input: &Value) -> ToolOutcome {
        let content = match require_str(input, "content") {
            Ok(s) => s,
            Err(e) => return ToolOutcome::Err(e),
        };
        let wd = self.active_doc();
        let edit = Edit::replace_all(wd.doc.char_len(), content);
        if let Err(e) = wd.doc.apply(&edit) {
            return ToolOutcome::Err(e.to_string());
        }
        ToolOutcome::Ok(format!(
            "Document replaced. It is now {} lines.",
            content.lines().count()
        ))
    }

    // ---- workspace tools ---------------------------------------------------

    fn list_files(&self, input: &Value) -> ToolOutcome {
        let root = match self.root() {
            Ok(r) => r,
            Err(e) => return ToolOutcome::Err(e),
        };
        let subdir = input.get("directory").and_then(Value::as_str);
        let mut files = match list_files(root, subdir) {
            Ok(files) if files.is_empty() => vec!["(no files)".to_owned()],
            Ok(files) => files,
            Err(e) => return ToolOutcome::Err(e),
        };
        // Mention buffers the user has not saved, so the model knows they
        // can be opened by name even though they are not on disk.
        let unsaved = self.unsaved_buffers();
        if !unsaved.is_empty() {
            files.push(String::new());
            files.push("Open but not saved to disk yet (open_file works on these):".to_owned());
            files.extend(unsaved.into_iter().map(|(label, _)| format!("  {label}")));
        }
        ToolOutcome::Ok(files.join("\n"))
    }

    fn read_file(&self, input: &Value) -> ToolOutcome {
        let rel = match require_str(input, "path") {
            Ok(s) => s,
            Err(e) => return ToolOutcome::Err(e),
        };
        let root = match self.root() {
            Ok(r) => r,
            Err(e) => return ToolOutcome::Err(e),
        };
        let path = match resolve_path(root, rel) {
            Ok(p) => p,
            Err(e) => return ToolOutcome::Err(e),
        };
        // If we already hold a snapshot (possibly edited), show that, so the
        // model sees a consistent picture of its own work.
        let (text, note) = match self.docs.get(&Some(path.clone())) {
            Some(wd) => (
                wd.doc.text().to_owned(),
                " (open, may include your unsaved edits)",
            ),
            None => match read_text_file(&path) {
                Ok(text) => (text, ""),
                Err(e) => return ToolOutcome::Err(e),
            },
        };
        // Optional 1-based inclusive line range, for big files.
        let total = text.lines().count();
        let start = input
            .get("start_line")
            .and_then(Value::as_u64)
            .map(|n| n.max(1) as usize);
        let end = input
            .get("end_line")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        if start.is_none() && end.is_none() {
            return ToolOutcome::Ok(format!("File: {rel}{note}\n-----\n{text}"));
        }
        let start = start.unwrap_or(1);
        let end = end.unwrap_or(total).min(total);
        if start > end {
            return ToolOutcome::Err(format!(
                "start_line {start} is past the end (the file has {total} lines)"
            ));
        }
        let body: Vec<String> = text
            .lines()
            .enumerate()
            .skip(start - 1)
            .take(end + 1 - start)
            .map(|(i, l)| format!("{:>5}| {l}", i + 1))
            .collect();
        ToolOutcome::Ok(format!(
            "File: {rel}{note}, lines {start}-{end} of {total}\n-----\n{}",
            body.join("\n")
        ))
    }

    /// Tidy a document's layout with the formatter the editor's Format
    /// Document uses (`format.rs`): the project's own from `[format]` in
    /// kognit.toml, the one built in for JavaScript, TypeScript, JSON and
    /// Markdown, or the usual one installed (rustfmt, ruff, gofmt, ...).
    /// With `path`, that file (it becomes the document being edited); else
    /// the active one. Like an edit, the change waits for the user's review.
    async fn format_document(&mut self, input: &Value) -> ToolOutcome {
        if input.get("path").and_then(Value::as_str).is_some() {
            if let ToolOutcome::Err(e) = self.open_file(input) {
                return ToolOutcome::Err(e);
            }
        }
        let Some(path) = self.active.clone() else {
            return ToolOutcome::Err(
                "The untitled document has no file name to tell its language by. \
                 Format a file instead (path)."
                    .into(),
            );
        };
        let label = self.active_label();
        let root = self.root.clone();
        let before = self.active_doc().doc.text().to_owned();
        // A formatter may be a program (rustfmt), which waits for its
        // answer: run it off the async threads.
        let text = before.clone();
        let file = path.clone();
        let outcome = match tokio::task::spawn_blocking(move || {
            crate::format::format(root.as_deref(), &file, &text)
        })
        .await
        {
            Ok(o) => o,
            Err(e) => return ToolOutcome::Err(format!("the formatter stopped: {e}")),
        };
        let formatted = match outcome {
            crate::format::Outcome::Changed(t) => t,
            crate::format::Outcome::Unchanged => {
                return ToolOutcome::Ok(format!("{label} is already formatted: nothing changed."))
            }
            crate::format::Outcome::NoFormatter => {
                return ToolOutcome::Err(format!(
                    "No formatter for {label}: none is built in for its kind of file and \
                     none of the usual ones is installed. A project can name one in \
                     kognit.toml ([format], e.g. py = \"black -q -\")."
                ))
            }
            crate::format::Outcome::Failed(why) => {
                return ToolOutcome::Err(format!("The formatter could not format {label}: {why}"))
            }
        };
        let places = kognit_core::DiffReview::new(&before, &formatted).hunks.len();
        let wd = self.active_doc();
        let edit = Edit::replace_all(wd.doc.char_len(), &formatted);
        if let Err(e) = wd.doc.apply(&edit) {
            return ToolOutcome::Err(e.to_string());
        }
        ToolOutcome::Ok(format!(
            "Formatted {label}: changed in {places} place(s). It is now {} lines.",
            formatted.lines().count()
        ))
    }

    fn open_file(&mut self, input: &Value) -> ToolOutcome {
        let rel = match require_str(input, "path") {
            Ok(s) => s.to_owned(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let create = input
            .get("create")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        // The untitled buffer has no path; let the model get back to it.
        if rel.trim() == "untitled" && self.docs.contains_key(&None) {
            self.active = None;
            let lines = self.active_doc().doc.text().lines().count();
            return ToolOutcome::Ok(format!(
                "Now editing the untitled document ({lines} lines). read_document / \
                 edit_document / write_document apply to it."
            ));
        }
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let path = match resolve_path(&root, &rel) {
            Ok(p) => p,
            Err(e) => return ToolOutcome::Err(e),
        };
        let key = Some(path.clone());

        if !self.docs.contains_key(&key) {
            let text = if path.exists() {
                match read_text_file(&path) {
                    Ok(t) => t,
                    Err(e) => return ToolOutcome::Err(e),
                }
            } else if create {
                String::new()
            } else {
                return ToolOutcome::Err(format!(
                    "`{rel}` does not exist on disk and is not an open buffer. Pass \
                     create: true to start a new file."
                ));
            };
            self.docs.insert(
                key.clone(),
                WorkDoc {
                    original: text.clone(),
                    doc: Document::from_text(text),
                },
            );
            self.order.push(key.clone());
        }
        self.active = key;
        let wd = self.active_doc();
        let on_disk = if path.exists() {
            ""
        } else {
            " It exists only as a buffer until the user saves it."
        };
        ToolOutcome::Ok(format!(
            "Now editing {rel} ({} lines). read_document / edit_document / \
             write_document apply to it.{on_disk}",
            wd.doc.text().lines().count()
        ))
    }
}

impl WorkspaceTools {
    fn search_files(&self, input: &Value) -> ToolOutcome {
        let pattern = match require_str(input, "pattern") {
            Ok(s) => s,
            Err(e) => return ToolOutcome::Err(e),
        };
        let root = match self.root() {
            Ok(r) => r,
            Err(e) => return ToolOutcome::Err(e),
        };
        let glob = input.get("glob").and_then(Value::as_str);
        let ci = input
            .get("case_insensitive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let offset = input.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
        // Open documents are searched from memory so unsaved edits count.
        let override_text = |p: &Path| {
            self.docs
                .get(&Some(p.to_path_buf()))
                .map(|wd| wd.doc.text().to_owned())
        };
        let unsaved = self.unsaved_buffers();
        match search_files(root, pattern, glob, ci, offset, &override_text, &unsaved) {
            Ok(r) if r.files_searched == 0 && glob.is_some() => ToolOutcome::Ok(format!(
                "No files match the glob `{}` (globs take *, ?, ** and {{a,b}}).",
                glob.unwrap_or_default()
            )),
            Ok(r) if r.hits.is_empty() && offset == 0 => {
                ToolOutcome::Ok(format!("No matches in {} files.", r.files_searched))
            }
            Ok(r) if r.hits.is_empty() => {
                ToolOutcome::Ok(format!("No more matches past offset {offset}."))
            }
            Ok(r) => {
                let mut out: Vec<String> = r
                    .hits
                    .iter()
                    .map(|h| format!("{}:{}: {}", h.path, h.line, h.text))
                    .collect();
                if r.truncated {
                    out.push(format!(
                        "... (showing {} of more; pass offset: {} for the next page, or \
                         narrow the pattern / add a glob)",
                        r.hits.len(),
                        offset + r.hits.len()
                    ));
                }
                ToolOutcome::Ok(out.join("\n"))
            }
            Err(e) => ToolOutcome::Err(e),
        }
    }

    fn get_selection(&self) -> ToolOutcome {
        let title = match (&self.editor_key, &self.root) {
            (Some(p), Some(root)) => display_rel(root, p),
            (Some(p), None) => p.display().to_string(),
            (None, _) => "untitled".to_owned(),
        };
        match &self.caret.selection {
            Some(sel) => ToolOutcome::Ok(format!(
                "Selected in {title}, lines {}-{} (chars {}..{}):\n-----\n{}",
                sel.start_line, sel.end_line, sel.start, sel.end, sel.text
            )),
            None => ToolOutcome::Ok(format!(
                "Nothing is selected. The cursor is at line {} of {title}.",
                self.caret.cursor_line
            )),
        }
    }

    fn insert_at_cursor(&mut self, input: &Value) -> ToolOutcome {
        let text = match require_str(input, "text") {
            Ok(s) => s.to_owned(),
            Err(e) => return ToolOutcome::Err(e),
        };
        if self.active != self.editor_key {
            let editor = self.label_of(&self.editor_key);
            return ToolOutcome::Err(format!(
                "The cursor is in `{editor}` (the document that was in the editor when \
                 this request started), but the active document is `{}`. Use edit_document \
                 on the active document, or call open_file(\"{editor}\") first to go back.",
                self.active_label()
            ));
        }
        let at = self.caret.cursor;
        let wd = self.active_doc();
        if at > wd.doc.char_len() {
            return ToolOutcome::Err(
                "The cursor position is no longer valid after earlier edits; use edit_document."
                    .into(),
            );
        }
        if let Err(e) = wd.doc.apply(&Edit::insert(at, text.clone())) {
            return ToolOutcome::Err(e.to_string());
        }
        // Keep the cursor after what we just inserted, so a second insert
        // continues rather than going in front of the first.
        self.caret.cursor += text.chars().count();
        ToolOutcome::Ok(format!(
            "Inserted {} chars at the cursor (line {}).",
            text.chars().count(),
            self.caret.cursor_line
        ))
    }
}

impl WorkspaceTools {
    async fn run_command(&mut self, input: &Value) -> ToolOutcome {
        let command = match require_str(input, "command") {
            Ok(s) => s.trim().to_owned(),
            Err(e) => return ToolOutcome::Err(e),
        };
        if command.is_empty() {
            return ToolOutcome::Err("command is empty".into());
        }
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let secs = input
            .get("timeout_secs")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_COMMAND_TIMEOUT)
            .clamp(1, MAX_COMMAND_TIMEOUT);

        // Debug logging: save the full, timestamped output under
        // `.kognit/logs/<log_name>.log`, and set RUST_LOG so Rust programs
        // that use `tracing` / `log` actually print their debug lines.
        let log_name = match log_name_arg(input) {
            Ok(n) => n,
            Err(e) => return ToolOutcome::Err(e),
        };
        let extra_env = match log_level_env(input) {
            Ok(e) => command_env(&root, e),
            Err(e) => return ToolOutcome::Err(e),
        };
        let log_file = match &log_name {
            Some(n) => match log_path(&root, n) {
                Ok(p) => Some(p),
                Err(e) => return ToolOutcome::Err(e),
            },
            None => None,
        };

        // The card shows exactly what will run, environment included.
        let mut shown = String::new();
        for (k, v) in &extra_env {
            shown.push_str(&format!("{k}={v} "));
        }
        shown.push_str(&command);
        if let Some(p) = &log_file {
            shown.push_str(&format!(
                "\n\nFull output logged to {}",
                display_rel(&root, p)
            ));
        }
        let note = match self.approve_command("Run command", &shown).await {
            Ok(n) => n,
            Err(e) => return ToolOutcome::Err(e),
        };
        self.fs_events.push(FsEvent::CommandRan);
        match run_shell_with(
            &root,
            &command,
            Duration::from_secs(secs),
            &extra_env,
            log_file.as_deref(),
            self.tasks.as_ref(),
        )
        .await
        {
            Ok(r) => {
                let status = r.status();
                let output = truncate_middle(&r.output);
                self.log_output(format!("$ {command}\n{output}\n[{status}]\n\n"));
                let saved = match (&log_name, &log_file) {
                    (Some(n), Some(p)) => format!(
                        "\nFull output ({} lines, timestamped) saved as log `{n}` ({}). \
                         Query it with read_log.",
                        r.output.lines().count(),
                        display_rel(&root, p)
                    ),
                    _ => String::new(),
                };
                ToolOutcome::Ok(format!("{note}$ {command}\n[{status}]\n{output}{saved}"))
            }
            Err(e) => ToolOutcome::Err(e),
        }
    }

    /// Start a command in the background: it runs on after this call
    /// returns, listed in the Tasks pane (where the user can stop it), its
    /// output saved to `.kognit/logs/<name>.log`. For servers and watchers
    /// that never end on their own, and long builds to check on later.
    async fn start_command(&mut self, input: &Value) -> ToolOutcome {
        self.start_command_as(input, None).await
    }

    /// `start_command`, or `run_project_tool` starting the project tool
    /// called `tool` (its name is then on the approval card).
    async fn start_command_as(&mut self, input: &Value, tool: Option<&str>) -> ToolOutcome {
        let command = match require_str(input, "command") {
            Ok(s) => s.trim().to_owned(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let name = match require_str(input, "name") {
            Ok(s) => s.trim().to_owned(),
            Err(e) => return ToolOutcome::Err(e),
        };
        if command.is_empty() {
            return ToolOutcome::Err("command is empty".into());
        }
        if !valid_log_name(&name) {
            return ToolOutcome::Err(format!(
                "`{name}` is not a valid name (letters, digits, . - _ only)"
            ));
        }
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let extra_env = match log_level_env(input) {
            Ok(e) => command_env(&root, e),
            Err(e) => return ToolOutcome::Err(e),
        };
        let Some(tasks) = self.tasks.clone() else {
            return ToolOutcome::Err(
                "background commands need Kognit's Tasks pane, which is not available \
                 here; use run_command"
                    .into(),
            );
        };
        if let Some(id) = tasks.named(&name) {
            if matches!(
                tasks.status_of(id),
                Some((crate::tasks::State::Running, ..))
            ) {
                return ToolOutcome::Err(format!(
                    "a background command named `{name}` is still running; stop it with \
                     stop_command or choose another name"
                ));
            }
        }
        let log = match log_path(&root, &name) {
            Ok(p) => p,
            Err(e) => return ToolOutcome::Err(e),
        };
        let secs = input
            .get("timeout_secs")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_BACKGROUND_TIMEOUT)
            .clamp(1, MAX_BACKGROUND_TIMEOUT);
        let wait = input
            .get("wait_secs")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_START_WAIT)
            .min(MAX_START_WAIT);

        let shown = shown_command(&command, &extra_env);
        let heading = match tool {
            Some(tool) => format!("Project tool \"{tool}\" (Tools menu):\n"),
            None => String::new(),
        };
        let detail = format!(
            "{heading}{shown}\n\nRuns in the background as `{name}` (stopped after {}, or \
             with Stop in the Tasks pane). Output logged to {}.",
            human_duration(Duration::from_secs(secs)),
            display_rel(&root, &log)
        );
        let note = match self
            .approve_command("Start in the background", &detail)
            .await
        {
            Ok(n) => n,
            Err(e) => return ToolOutcome::Err(e),
        };
        self.fs_events.push(FsEvent::CommandRan);
        let id = match start_background(
            &tokio::runtime::Handle::current(),
            crate::tasks::Source::Api,
            &root,
            &tasks,
            &name,
            &command,
            extra_env,
            secs,
        ) {
            Ok(id) => id,
            Err(e) => return ToolOutcome::Err(e),
        };
        // Wait a moment, so a typo or a crash at start-up comes back now
        // rather than on the next read.
        let deadline = std::time::Instant::now() + Duration::from_secs(wait);
        while std::time::Instant::now() < deadline
            && matches!(
                tasks.status_of(id),
                Some((crate::tasks::State::Running, ..))
            )
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        match output_report(&root, &tasks, &name, None) {
            Ok(report) => ToolOutcome::Ok(format!(
                "{note}Started `{name}` in the background. read_command_output shows \
                 what it prints next; stop_command ends it.\n{report}"
            )),
            Err(e) => ToolOutcome::Err(e),
        }
    }

    /// `code_map`: what is defined where in the project's code and who
    /// uses it (`codemap.rs`). Read-only; done on a thread of its own,
    /// since reading a big project's files takes a moment.
    async fn code_map(&self, input: &Value) -> ToolOutcome {
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        // Owned copies of the arguments, to move into the thread.
        let text = |key: &str| {
            input
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let (name, file, under) = (text("name"), text("file"), text("under"));
        let unused = input
            .get("unused")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        // `spawn_blocking`: reading many files would hold up the async
        // runtime's own threads.
        let answer = tokio::task::spawn_blocking(move || {
            // The map kept from last time, if no file has changed since.
            let map = crate::codemap::shared(&root);
            if map.defs.is_empty() {
                return "No definitions found: this folder has no code in a language \
                        Kognit maps (see the tool's description for the list)."
                    .to_owned();
            }
            match (name, file, unused) {
                (Some(name), _, _) => map.about_name(&name),
                (None, Some(file), _) => map.about_file(&file),
                (None, None, true) => map.unused_report(under.as_deref()),
                (None, None, false) => map.summary(),
            }
        })
        .await;
        match answer {
            Ok(text) => ToolOutcome::Ok(text),
            Err(e) => ToolOutcome::Err(format!("the code map could not be built: {e}")),
        }
    }

    /// `go_to_definition` and `find_references`: ask the project's language
    /// server (`lsp.rs`). The server is the project's choice of program
    /// (`kognit.toml`), so starting it asks the user; once it is running,
    /// questions go straight to it.
    async fn language_query(&self, input: &Value, kind: crate::lsp::QueryKind) -> ToolOutcome {
        let rel = match require_str(input, "path") {
            Ok(path) => path,
            Err(error) => return ToolOutcome::Err(error),
        };
        let line = match input.get("line").and_then(Value::as_u64) {
            Some(line) => match usize::try_from(line) {
                Ok(line) if line > 0 => line,
                _ => return ToolOutcome::Err("`line` must be a positive 1-based integer".into()),
            },
            None => return ToolOutcome::Err("missing required positive integer `line`".into()),
        };
        // Where on the line: the name the agent means (the usual case, it
        // read the line and knows the name) or an exact column.
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| !n.is_empty());
        let column = match input.get("column").and_then(Value::as_u64) {
            Some(column) => match usize::try_from(column) {
                Ok(column) if column > 0 => Some(column),
                _ => return ToolOutcome::Err("`column` must be a positive 1-based integer".into()),
            },
            None => None,
        };
        if name.is_none() && column.is_none() {
            return ToolOutcome::Err(
                "say which thing on the line is meant: `name` (the function or type as \
                 written there) or `column`"
                    .into(),
            );
        }
        let root = match self.root() {
            Ok(root) => match root.canonicalize() {
                Ok(root) => root,
                Err(error) => {
                    return ToolOutcome::Err(format!("cannot resolve workspace folder: {error}"))
                }
            },
            Err(error) => return ToolOutcome::Err(error),
        };
        let path = match resolve_path(&root, rel) {
            Ok(path) => path,
            Err(error) => return ToolOutcome::Err(error),
        };
        let path = match path.canonicalize() {
            Ok(path) if path.starts_with(&root) && path.is_file() => path,
            Ok(_) => {
                return ToolOutcome::Err(
                    "language-server queries are limited to files inside the workspace".into(),
                )
            }
            Err(error) => return ToolOutcome::Err(format!("cannot resolve `{rel}`: {error}")),
        };
        let config = crate::workspace::load_project_config(&root);
        let (language_id, server) =
            match crate::lsp::server_for_file(&config.language_servers, &path) {
                Ok(server) => server,
                Err(error) => return ToolOutcome::Err(error),
            };
        if let Err(error) = server.validate_for_tool(language_id) {
            return ToolOutcome::Err(error);
        }

        let text = self.docs.iter().find_map(|(key, doc)| {
            let snapshot_path = key.as_ref()?;
            (snapshot_path.canonicalize().ok().as_deref() == Some(path.as_path()))
                .then(|| doc.doc.text().to_owned())
        });
        let text = match text {
            Some(text) => text,
            None => {
                let file = match std::fs::File::open(&path) {
                    Ok(file) => file,
                    Err(error) => return ToolOutcome::Err(format!("cannot read `{rel}`: {error}")),
                };
                let mut text = String::new();
                use std::io::Read as _;
                let most = crate::lsp::MAX_DOCUMENT_BYTES as u64;
                // One byte more than allowed, to tell "too large" from "just fits".
                let size = match file.take(most + 1).read_to_string(&mut text) {
                    Ok(size) => size,
                    Err(error) => {
                        return ToolOutcome::Err(format!("cannot read `{rel}` as UTF-8: {error}"))
                    }
                };
                if size > crate::lsp::MAX_DOCUMENT_BYTES {
                    return ToolOutcome::Err(crate::lsp::too_large());
                }
                text
            }
        };
        let column = match (column, name) {
            (Some(column), _) => column,
            (None, Some(name)) => match crate::lsp::column_of(&text, line, name) {
                Ok(column) => column,
                Err(error) => return ToolOutcome::Err(error),
            },
            (None, None) => unreachable!("checked above: one of them is given"),
        };
        // A card only when the server has to be started. The text of the
        // card is the same for every question (no line or column in it),
        // so "always allow this exact command" covers a later start too.
        if crate::lsp::needs_start(&root, rel) {
            let mut executable = server.command.clone();
            for argument in &server.args {
                executable.push_str(&format!(" {argument:?}"));
            }
            let detail = format!(
                "{executable}\n\nThe language server this project names for .{} files \
                 (kognit.toml), started in {}. It reads the project to answer where \
                 things are defined and used, and keeps running, with a row in the \
                 Tasks pane, until Kognit closes, another folder is opened, you stop \
                 it there, or 15 minutes pass with no question.",
                path.extension().and_then(|e| e.to_str()).unwrap_or(""),
                root.display(),
            );
            if !self.approved("Start language server", &detail).await {
                return ToolOutcome::Err(
                    "The user did not allow starting the language server. code_map \
                     answers the same questions by matching names, with nothing to start."
                        .into(),
                );
            }
        }
        let question = crate::lsp::Question {
            file: &path,
            text: &text,
            position: crate::lsp::SourcePosition { line, column },
            kind,
        };
        match crate::lsp::query(&root, language_id, server, question, self.tasks.as_ref()).await {
            Ok(answer) => ToolOutcome::Ok(answer),
            Err(error) => ToolOutcome::Err(error),
        }
    }

    /// `project_tools`: the project's Tools menu as a list; with `find`,
    /// the programs installed on this computer that match, for adding one.
    fn project_tools(&self, input: &Value) -> ToolOutcome {
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let tools = crate::project_tools::load(&root);
        let mut out = if tools.is_empty() {
            "This project has no tools yet (Tools menu). add_project_tool(name, command) \
             adds one, for a program its work needs often: the game, its editor, a server."
                .to_owned()
        } else {
            let mut out = format!("Project tools (Tools menu), {}:\n", tools.len());
            // The tool behind the user's Run button (F5), if one is set.
            let run = crate::project_tools::run_tool(&root, &tools);
            for t in &tools {
                // Where a tool is written decides who can remove it.
                let from = if t.removable {
                    ""
                } else {
                    " (from kognit.toml)"
                };
                let is_run = if run.as_ref() == Some(t) {
                    " [the Run button, F5]"
                } else {
                    ""
                };
                out.push_str(&format!("- {}: `{}`{from}{is_run}\n", t.name, t.command));
            }
            out.push_str("Start one with run_project_tool(name).");
            out
        };
        if let Some(query) = input.get("find").and_then(Value::as_str) {
            let programs = crate::project_tools::installed_programs();
            let hits = crate::project_tools::search(&programs, query, MAX_PROGRAM_HITS);
            if hits.is_empty() {
                out.push_str(&format!("\n\nNo installed program matches `{query}`."));
            } else {
                out.push_str(&format!("\n\nInstalled programs matching `{query}`:\n"));
                for p in hits {
                    out.push_str(&format!("- {}: `{}`\n", p.name, p.command));
                }
            }
        }
        ToolOutcome::Ok(out)
    }

    /// `add_project_tool`: a new entry for the Tools menu, after a card.
    /// The card matters: the user starts menu entries with one click and
    /// no further question, so they must have seen the command once.
    async fn add_project_tool(&mut self, input: &Value) -> ToolOutcome {
        let (name, command) = match (require_str(input, "name"), require_str(input, "command")) {
            (Ok(n), Ok(c)) => (n.trim().to_owned(), c.trim().to_owned()),
            (Err(e), _) | (_, Err(e)) => return ToolOutcome::Err(e),
        };
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        if let Err(e) = crate::project_tools::check(&name, &command) {
            return ToolOutcome::Err(e);
        }
        let detail = format!(
            "Name: {name}\nCommand: {command}\n\nAdds it to this project's Tools menu \
             (saved in {}). From the menu it starts with one click.",
            crate::project_tools::TOOLS_FILE
        );
        if !self.approved("Add a tool", &detail).await {
            return ToolOutcome::Err(
                "The user did not allow this tool to be added. Ask them, or run the \
                 command with run_command when it is needed."
                    .into(),
            );
        }
        match crate::project_tools::add(&root, &name, &command) {
            Ok(true) => ToolOutcome::Ok(format!(
                "Changed the tool `{name}`: it now runs `{command}`."
            )),
            Ok(false) => ToolOutcome::Ok(format!(
                "Added `{name}` to the Tools menu. run_project_tool(\"{name}\") starts it."
            )),
            Err(e) => ToolOutcome::Err(e),
        }
    }

    /// `remove_project_tool`: take an entry out of the file Kognit writes.
    /// No card: nothing runs, and the entry is one line to put back.
    fn remove_project_tool(&self, input: &Value) -> ToolOutcome {
        let name = match require_str(input, "name") {
            Ok(n) => n,
            Err(e) => return ToolOutcome::Err(e),
        };
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        match crate::project_tools::remove(&root, name) {
            Ok(()) => ToolOutcome::Ok(format!("Removed `{}` from the Tools menu.", name.trim())),
            Err(e) => ToolOutcome::Err(e),
        }
    }

    /// `run_project_tool`: start a tool from the Tools menu by name. It is
    /// `start_command` with the project's command and the tool's name as
    /// the background name, so the card, the Tasks row, the log and
    /// `read_command_output` / `stop_command` all work as they do there.
    async fn run_project_tool(&mut self, input: &Value) -> ToolOutcome {
        let name = match require_str(input, "name") {
            Ok(n) => n.trim().to_owned(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let tools = crate::project_tools::load(&root);
        let Some(tool) = crate::project_tools::find(&tools, &name) else {
            let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
            return ToolOutcome::Err(if names.is_empty() {
                format!("there is no tool called `{name}`: this project has no tools yet")
            } else {
                format!(
                    "there is no tool called `{name}`. The project's tools: {}",
                    names.join(", ")
                )
            });
        };
        // The same arguments `start_command` takes, with the tool's command.
        let mut start = json!({ "command": tool.command, "name": tool.slug() });
        for key in ["wait_secs", "timeout_secs", "log_level"] {
            if let Some(v) = input.get(key) {
                start[key] = v.clone();
            }
        }
        self.start_command_as(&start, Some(&tool.name)).await
    }

    /// A background command's state and the output it printed since the
    /// last read; without a name, the list of them.
    fn read_command_output(&self, input: &Value) -> ToolOutcome {
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let Some(tasks) = &self.tasks else {
            return ToolOutcome::Err("no background commands here (no Tasks pane)".into());
        };
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| !n.is_empty());
        let Some(name) = name else {
            let names = tasks.names();
            if names.is_empty() {
                return ToolOutcome::Ok(
                    "No background commands. Start one with start_command.".into(),
                );
            }
            let lines: Vec<String> = names
                .iter()
                .map(|n| status_line(tasks, n).unwrap_or_else(|e| e))
                .collect();
            return ToolOutcome::Ok(format!("Background commands:\n{}", lines.join("\n")));
        };
        let from = input
            .get("from_line")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        match output_report(&root, tasks, name, from) {
            Ok(r) => ToolOutcome::Ok(r),
            Err(e) => ToolOutcome::Err(e),
        }
    }

    /// Stop a background command, as the Tasks pane's Stop does: it and
    /// everything it started are killed.
    async fn stop_command(&mut self, input: &Value) -> ToolOutcome {
        let name = match require_str(input, "name") {
            Ok(s) => s.trim().to_owned(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let Some(tasks) = self.tasks.clone() else {
            return ToolOutcome::Err("no background commands here (no Tasks pane)".into());
        };
        let Some(id) = tasks.named(&name) else {
            return ToolOutcome::Err(no_such_command(&tasks, &name));
        };
        let what = match tasks.stop(id) {
            crate::tasks::Stop::Signalled => {
                // The runner kills it and records the end; wait for that.
                for _ in 0..50 {
                    if !matches!(
                        tasks.status_of(id),
                        Some((crate::tasks::State::Running, ..))
                    ) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                format!("Stopped `{name}`.")
            }
            _ => format!("`{name}` had already ended."),
        };
        match output_report(&root, &tasks, &name, None) {
            Ok(report) => ToolOutcome::Ok(format!("{what}\n{report}")),
            Err(e) => ToolOutcome::Err(e),
        }
    }

    /// Query a log saved by `run_command`'s `log_name`: the last N lines,
    /// or the lines matching a regex with some context, each with its
    /// `[+seconds]` stamp and line number. Without a name, lists the logs.
    fn read_log(&self, input: &Value) -> ToolOutcome {
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| !n.is_empty());
        let Some(name) = name else {
            let logs = list_logs(&root);
            if logs.is_empty() {
                return ToolOutcome::Ok(format!(
                    "No logs yet. Run a command with log_name to create one in {LOGS_DIR}/."
                ));
            }
            let lines: Vec<String> = logs
                .iter()
                .map(|(n, bytes, when)| format!("{n}  ({} KB, {when} UTC)", bytes / 1024))
                .collect();
            return ToolOutcome::Ok(format!("Saved logs (newest first):\n{}", lines.join("\n")));
        };
        if !valid_log_name(name) {
            return ToolOutcome::Err(format!("`{name}` is not a valid log name"));
        }
        let path = match log_path(&root, name) {
            Ok(p) => p,
            Err(e) => return ToolOutcome::Err(e),
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(_) => {
                return ToolOutcome::Err(format!(
                    "no log named `{name}`; call read_log without a name to list them"
                ))
            }
        };
        let last = input
            .get("last")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_LOG_LINES)
            .clamp(1, MAX_LOG_LINES) as usize;
        let context = input
            .get("context")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(10) as usize;
        let lines: Vec<&str> = text.lines().collect();
        let total = lines.len();

        let Some(pattern) = input.get("filter").and_then(Value::as_str) else {
            // No filter: the tail of the log.
            let start = total.saturating_sub(last);
            let body: Vec<String> = lines[start..]
                .iter()
                .enumerate()
                .map(|(i, l)| format!("{:>5}| {l}", start + i + 1))
                .collect();
            return ToolOutcome::Ok(format!(
                "Log `{name}`: {total} lines; showing {}-{total}.\n{}",
                start + 1,
                body.join("\n")
            ));
        };
        let re = match regex::RegexBuilder::new(pattern)
            .case_insensitive(true)
            .build()
        {
            Ok(r) => r,
            Err(e) => return ToolOutcome::Err(format!("bad filter regex: {e}")),
        };
        // Every line that matches, plus `context` lines around each; the
        // last `last` matches win when there are too many.
        // Header lines (`# command: ...`) echo the command and would match
        // almost any filter, so only the program's own lines are searched.
        let matches: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, l)| !l.starts_with('#') && re.is_match(l))
            .map(|(i, _)| i)
            .collect();
        if matches.is_empty() {
            return ToolOutcome::Ok(format!(
                "Log `{name}`: {total} lines, none match `{pattern}`."
            ));
        }
        let shown = &matches[matches.len().saturating_sub(last)..];
        let mut want: Vec<usize> = Vec::new();
        for &m in shown {
            for i in m.saturating_sub(context)..=(m + context).min(total - 1) {
                if want.last() != Some(&i) && !want.contains(&i) {
                    want.push(i);
                }
            }
        }
        want.sort_unstable();
        let mut body = Vec::new();
        let mut prev: Option<usize> = None;
        for i in want {
            if prev.is_some_and(|p| i > p + 1) {
                body.push("  ...".to_owned());
            }
            let mark = if shown.contains(&i) { '>' } else { ' ' };
            body.push(format!("{:>5}{mark} {}", i + 1, lines[i]));
            prev = Some(i);
        }
        ToolOutcome::Ok(format!(
            "Log `{name}`: {total} lines, {} match `{pattern}`; showing the last {}.\n{}",
            matches.len(),
            shown.len(),
            body.join("\n")
        ))
    }

    /// An optional, validated `package` argument (a crate name for `-p`).
    /// `Err` carries the message for a bad one; `Ok(None)` means absent.
    fn package_arg(input: &Value) -> Result<Option<String>, String> {
        let Some(p) = input
            .get("package")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|p| !p.is_empty())
        else {
            return Ok(None);
        };
        if !valid_package_name(p) {
            return Err(format!(
                "`{p}` is not a crate name (letters, digits, - and _ only). It is the \
                 `name` under [package] in the crate's Cargo.toml, e.g. kognit-core."
            ));
        }
        Ok(Some(p.to_owned()))
    }

    async fn get_diagnostics(&mut self, input: &Value) -> ToolOutcome {
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let package = match Self::package_arg(input) {
            Ok(p) => p,
            Err(e) => return ToolOutcome::Err(e),
        };
        if package.is_some() && !root.join("Cargo.toml").exists() {
            return ToolOutcome::Err("`package` only applies to Cargo workspaces".into());
        }
        let Some((kind, command)) = detect_checker(&root, package.as_deref()) else {
            let hint = crate::shell::missing_checker_hint(&root)
                .map(|h| format!(" {h}"))
                .unwrap_or_default();
            return ToolOutcome::Err(format!(
                "No checker known for this project: no Cargo.toml, tsconfig.json, ESLint \
                 settings or Python project with ruff, and no `[check] command` in \
                 kognit.toml.{hint} Use run_command with the project's own checker, or add \
                 the command to kognit.toml so it feeds the Problems pane."
            ));
        };
        // The project's `[env]` applies to its checker too; the card
        // shows it in front of the command, as it would be typed.
        let env = command_env(&root, Vec::new());
        let shown = shown_command(&command, &env);
        let note = match self.approve_command("Check the project", &shown).await {
            Ok(n) => n,
            Err(e) => return ToolOutcome::Err(e),
        };
        let mut result = match run_shell_with(
            &root,
            &command,
            Duration::from_secs(MAX_COMMAND_TIMEOUT),
            &env,
            None,
            self.tasks.as_ref(),
        )
        .await
        {
            Ok(r) => r,
            Err(e) => return ToolOutcome::Err(e),
        };
        // Every problem is read from the whole output; what is kept and
        // shown is cut in the middle if long, as `run_shell` does.
        let mut diags = parse_diagnostics(&result.output);
        crate::shell::relative_to(&root, &mut diags);
        result.output = truncate_middle(&result.output);
        self.log_output(format!(
            "$ {command}\n{}\n[exit code {:?}]\n\n",
            result.output, result.exit_code
        ));
        self.publish_problems(&command, diags.clone());
        let errors = diags.iter().filter(|d| d.level == "error").count();
        let warnings = diags.len() - errors;
        if diags.is_empty() {
            return ToolOutcome::Ok(match result.exit_code {
                Some(0) => format!("{note}{kind}: no errors or warnings."),
                _ => format!(
                    "{kind} exited with {:?} but produced no parseable diagnostics. Raw output:\n{}",
                    result.exit_code, result.output
                ),
            });
        }
        // `note` already ends in a newline when it is not empty.
        let mut lines = vec![format!(
            "{note}{kind}: {errors} error(s), {warnings} warning(s)"
        )];
        for d in diags.iter().take(MAX_DIAGNOSTICS) {
            lines.push(format!(
                "{}:{}:{}: {}: {}",
                d.file, d.line, d.col, d.level, d.message
            ));
        }
        if diags.len() > MAX_DIAGNOSTICS {
            lines.push(format!("... {} more", diags.len() - MAX_DIAGNOSTICS));
        }
        ToolOutcome::Ok(lines.join("\n"))
    }

    /// Run the project's tests (with approval, like `run_command`) and give
    /// the model a summary instead of the raw log: counts, each failing test
    /// with its assertion message, and the end of the log when the output
    /// could not be parsed (usually a build error).
    async fn run_tests(&mut self, input: &Value) -> ToolOutcome {
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        // How this project's tests are run: its own command, or the usual
        // one for what the folder holds (`testrun.rs`).
        let Some(plan) = crate::testrun::plan(&root) else {
            return ToolOutcome::Err(
                "No test command known for this project: kognit.toml has no `[test] \
                 command`, and the workspace root has no Cargo.toml, go.mod, package.json \
                 test script or pytest tests. Add the project's command to kognit.toml \
                 (`[test]`, then `command = \"...\"`, and `filter = \"... {filter}\"` \
                 to run only some), or use run_command."
                    .into(),
            );
        };
        // An optional, non-empty filter. The chain reads: take the field if
        // present, if it is a string, trimmed, and only if not empty.
        let filter = input
            .get("filter")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|f| !f.is_empty());
        // After `--` the filter goes to the test harness, which would read a
        // leading dash as one of its own options (`--ignored`, `--nocapture`).
        // Keep the tool to what its name says. (Guard from the agent/acp branch.)
        if filter.is_some_and(|f| f.starts_with('-')) {
            return ToolOutcome::Err(
                "filter must be a test or module name, not a flag. Use run_command for \
                 other test options."
                    .into(),
            );
        }
        // The project's own limit unless this run asks for another: a
        // suite may need more than a command's ten minutes.
        let secs = input
            .get("timeout_secs")
            .and_then(Value::as_u64)
            .unwrap_or(plan.timeout_secs)
            .clamp(1, crate::testrun::MAX_TIMEOUT);
        let package = match Self::package_arg(input) {
            Ok(p) => p,
            Err(e) => return ToolOutcome::Err(e),
        };
        let command = match crate::testrun::command_for(&plan, filter, package.as_deref()) {
            Ok(c) => c,
            Err(e) => return ToolOutcome::Err(e),
        };
        // As with run_command: the whole output, timestamped, kept for
        // read_log (the summary below leaves passing tests' output out).
        let log_name = match log_name_arg(input) {
            Ok(n) => n,
            Err(e) => return ToolOutcome::Err(e),
        };
        let log_file = match &log_name {
            Some(n) => match log_path(&root, n) {
                Ok(p) => Some(p),
                Err(e) => return ToolOutcome::Err(e),
            },
            None => None,
        };
        // The project's `[env]`, shown in front of the command on the card.
        let env = command_env(&root, Vec::new());
        let typed = shown_command(&command, &env);
        let shown = match &log_file {
            Some(p) => format!("{typed}\n\nFull output logged to {}", display_rel(&root, p)),
            None => typed,
        };

        let note = match self.approve_command("Run tests", &shown).await {
            Ok(n) => n,
            Err(e) => return ToolOutcome::Err(e),
        };
        // Tests can write files (fixtures, snapshots), so refresh afterwards.
        self.fs_events.push(FsEvent::CommandRan);
        // The full output: a failure in the middle of a long log must still
        // reach the parser. Only the summary below goes to the model.
        let result = match run_shell_with(
            &root,
            &command,
            Duration::from_secs(secs),
            &env,
            log_file.as_deref(),
            self.tasks.as_ref(),
        )
        .await
        {
            Ok(r) => r,
            Err(e) => return ToolOutcome::Err(e),
        };
        let saved = match (&log_name, &log_file) {
            (Some(n), Some(p)) => format!(
                "\nFull output ({} lines, timestamped) saved as log `{n}` ({}). Query it \
                 with read_log.",
                result.output.lines().count(),
                display_rel(&root, p)
            ),
            _ => String::new(),
        };
        self.log_output(format!(
            "$ {command}\n{}\n[{}]\n\n",
            truncate_middle(&result.output),
            result.status()
        ));
        let report = parse_cargo_test(&result.output);
        // Anything but Cargo's own output (a project's command may still
        // be `cargo nextest` or the like, and print it) is read by the
        // marks test runners share.
        if !plan.cargo && report.is_empty() {
            let outcome = crate::testrun::read_output(&result.output)
                .watching(&plan.watch, &result.output)
                .showing(&plan.show, &result.output)
                .under(&root);
            // Failing tests go to the Problems tab at the place each points
            // at, with whatever else in the output reads as an error (the
            // tests did not build, say).
            let mut problems = crate::testrun::problems(&outcome);
            problems.extend(parse_diagnostics(&result.output));
            self.publish_problems(&command, problems);
            let text = crate::testrun::report(
                &command,
                &result.status(),
                result.exit_code == Some(0),
                &outcome,
                &result.output,
                plan.filter.as_deref(),
            );
            return ToolOutcome::Ok(format!("{note}{text}{saved}"));
        }
        // Failing tests go to the Problems tab too, at their panic location.
        let problems = crate::testrun::cargo_problems(&report);
        if report.is_empty() {
            // The tests did not even compile: show the compile errors.
            self.publish_problems(&command, parse_diagnostics(&result.output));
        } else {
            self.publish_problems(&command, problems);
        }
        ToolOutcome::Ok(format!(
            "{note}{}{saved}",
            format_test_report(&command, &result, &report, filter)
        ))
    }

    /// Read a web page as Markdown (`web.rs`), on the public internet only.
    async fn fetch_url(&self, input: &Value) -> ToolOutcome {
        let raw = match require_str(input, "url") {
            Ok(u) => u.trim(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let url = if raw.contains("://") {
            raw.to_owned()
        } else {
            format!("https://{raw}")
        };
        let host = match reqwest::Url::parse(&url) {
            Ok(u) => u.host_str().unwrap_or("").to_ascii_lowercase(),
            Err(e) => return ToolOutcome::Err(format!("Not a web address: {e}")),
        };
        let free = READ_FREELY
            .iter()
            .any(|d| host == *d || host.ends_with(&format!(".{d}")));
        if !free && !self.approved("Read a web page", &url).await {
            return ToolOutcome::Err(format!(
                "The user did not allow reading {url}. Ask them, or use a documentation site."
            ));
        }
        match crate::web::fetch(&crate::web::Fetcher::for_agent(), &url).await {
            Ok(page) => ToolOutcome::Ok(page_for_model(&page)),
            Err(e) => ToolOutcome::Err(e),
        }
    }

    /// Search DuckDuckGo or crates.io; the results as a numbered list.
    async fn web_search(&self, input: &Value) -> ToolOutcome {
        let query = match require_str(input, "query") {
            Ok(q) if !q.trim().is_empty() => q.trim(),
            Ok(_) => return ToolOutcome::Err("query is empty".into()),
            Err(e) => return ToolOutcome::Err(e),
        };
        let engine = match input.get("site").and_then(Value::as_str) {
            Some("crates") => crate::web::Engine::Crates,
            None | Some("web") => crate::web::Engine::Web,
            Some(other) => {
                return ToolOutcome::Err(format!("site is \"web\" or \"crates\", not {other:?}"))
            }
        };
        let url = crate::web::search_url(query, engine);
        match crate::web::fetch(&crate::web::Fetcher::for_agent(), &url).await {
            Ok(page) if page.markdown.trim().is_empty() => {
                ToolOutcome::Ok(format!("No results for {query:?}."))
            }
            Ok(page) => ToolOutcome::Ok(page_for_model(&page)),
            Err(e) => ToolOutcome::Err(e),
        }
    }

    async fn git_status(&self, input: &Value) -> ToolOutcome {
        let ignored = input
            .get("ignored")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if ignored {
            // `!!` lines are ignored paths, so the model can confirm a secret
            // file is ignored without reading it or running a shell command.
            self.git("status --porcelain=v1 --branch --ignored").await
        } else {
            self.git("status --porcelain=v1 --branch").await
        }
    }

    async fn git_diff(&self, input: &Value) -> ToolOutcome {
        let staged = input
            .get("staged")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let path = match self.quoted_rel(input, "path") {
            Ok(p) => p,
            Err(e) => return ToolOutcome::Err(e),
        };
        let mut args = String::from("diff --no-color");
        if staged {
            args.push_str(" --staged");
        }
        if let Some(p) = path {
            args.push_str(" -- ");
            args.push_str(&p);
        }
        self.git(&args).await
    }

    async fn git_log(&self, input: &Value) -> ToolOutcome {
        let count = input
            .get("count")
            .and_then(Value::as_u64)
            .unwrap_or(10)
            .clamp(1, MAX_GIT_LOG);
        let path = match self.quoted_rel(input, "path") {
            Ok(p) => p,
            Err(e) => return ToolOutcome::Err(e),
        };
        let mut args = format!("log --no-color --oneline --decorate -n {count}");
        if let Some(p) = path {
            args.push_str(" -- ");
            args.push_str(&p);
        }
        self.git(&args).await
    }

    /// One commit (message, files changed and the patch), optionally only
    /// one path's part of it; or a file as it was at a revision, given as
    /// `rev:path`. Read-only, for regression hunting after `git_log` or
    /// `git_blame` names a commit.
    async fn git_show(&self, input: &Value) -> ToolOutcome {
        let rev = input
            .get("rev")
            .and_then(Value::as_str)
            .unwrap_or("HEAD")
            .trim();
        if let Err(e) = check_rev(rev) {
            return ToolOutcome::Err(e);
        }
        let path = match self.quoted_rel(input, "path") {
            Ok(p) => p,
            Err(e) => return ToolOutcome::Err(e),
        };
        // `rev:path` names a file's content, not a commit, so there is no
        // patch to show and `--stat` would be meaningless.
        let mut args = if rev.contains(':') {
            format!("show --no-color {}", shell_quote(rev))
        } else {
            format!(
                "show --no-color --stat --patch --format=fuller {}",
                shell_quote(rev)
            )
        };
        if let Some(p) = path {
            args.push_str(" -- ");
            args.push_str(&p);
        }
        self.git(&args).await
    }

    /// Who last changed each line of a range, and in which commit. The
    /// hash leads to `git_show` for the why.
    async fn git_blame(&self, input: &Value) -> ToolOutcome {
        let path = match self.quoted_rel(input, "path") {
            Ok(Some(p)) => p,
            Ok(None) => return ToolOutcome::Err("path is required".into()),
            Err(e) => return ToolOutcome::Err(e),
        };
        let start = input.get("start_line").and_then(Value::as_u64).unwrap_or(1);
        if start == 0 {
            return ToolOutcome::Err("start_line counts from 1".into());
        }
        // A missing end covers a screenful; a range is capped so one call
        // cannot pour a whole large file into the conversation.
        let end = input
            .get("end_line")
            .and_then(Value::as_u64)
            .unwrap_or(start + 29)
            .max(start)
            .min(start + MAX_BLAME_LINES - 1);
        self.git(&format!("blame --date=short -L {start},{end} -- {path}"))
            .await
    }

    /// Commit named files with a message, after approval. Safer than a shell
    /// `git commit`: only the listed paths go in (never "everything that
    /// happens to be staged"), ignored files and secret-looking names are
    /// refused, and the card shows the message and the file list first.
    async fn git_commit(&mut self, input: &Value) -> ToolOutcome {
        let message = match require_str(input, "message") {
            Ok(m) => m.trim().to_owned(),
            Err(e) => return ToolOutcome::Err(e),
        };
        if message.is_empty() {
            return ToolOutcome::Err("message is empty".into());
        }
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        // A project that asks for no attribution gets none, whatever the
        // agent's own habits.
        if crate::workspace::load_project_config(&root).no_attribution() {
            if let Some(line) = crate::workspace::attribution_line(&message) {
                return ToolOutcome::Err(format!(
                    "Not committed: this project asks for no attribution (kognit.toml has \
                     `attribution = false`), and the message has `{line}`. Take that line \
                     out and commit again; write the message as the owner would."
                ));
            }
        }
        let paths: Vec<String> = input
            .get("paths")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if paths.is_empty() {
            return ToolOutcome::Err(
                "paths is empty: list the files to commit (git_status shows what changed)".into(),
            );
        }
        // Resolve each path inside the workspace and quote it for the shell.
        let mut rels = Vec::new();
        for p in &paths {
            let abs = match resolve_path(&root, p) {
                Ok(a) => a,
                Err(e) => return ToolOutcome::Err(e),
            };
            let rel = display_rel(&root, &abs);
            // Names that look like secrets never go in, ignored or not.
            let name = abs.file_name().map(|n| n.to_string_lossy().to_string());
            if name
                .as_deref()
                .is_some_and(|n| is_secret_name(n) || n == ".env" || n.ends_with(".pem"))
            {
                return ToolOutcome::Err(format!(
                    "`{rel}` looks like a secrets file; it will not be committed"
                ));
            }
            rels.push(rel);
        }
        let quoted: Vec<String> = rels.iter().map(|r| shell_quote(r)).collect();
        // `git check-ignore` exits 0 and prints the paths that are ignored.
        // (Unwatched: a quick internal check, not a command worth a Tasks row.)
        if let Ok(r) = run_shell(
            &root,
            &format!("git check-ignore -- {}", quoted.join(" ")),
            Duration::from_secs(30),
            None,
        )
        .await
        {
            if r.exit_code == Some(0) && !r.output.trim().is_empty() {
                return ToolOutcome::Err(format!(
                    "these paths are ignored by git and will not be committed: {}",
                    r.output.trim().replace('\n', ", ")
                ));
            }
        }
        // Pending edits must be on disk before they can be committed.
        let note = match self
            .approve_command(
                "Commit",
                &format!("{message}\n\nFiles: {}", rels.join(", ")),
            )
            .await
        {
            Ok(n) => n,
            Err(e) => return ToolOutcome::Err(e),
        };
        self.fs_events.push(FsEvent::CommandRan);
        // Stage only these paths, then commit only these paths (`--only` is
        // implied when paths follow `--`), so anything else that was already
        // staged stays out of this commit.
        let cmd = format!(
            "git add -- {files} && git commit -q --only -m {msg} -- {files} && \
             git log --no-color --oneline -n 1",
            files = quoted.join(" "),
            msg = shell_quote(&message)
        );
        match run_shell(&root, &cmd, Duration::from_secs(60), self.tasks.as_ref()).await {
            Ok(r) if r.exit_code == Some(0) => {
                ToolOutcome::Ok(format!("{note}Committed: {}", r.output.trim()))
            }
            Ok(r) => ToolOutcome::Err(format!("commit failed: {}", r.output.trim())),
            Err(e) => ToolOutcome::Err(e),
        }
    }

    /// Run git for `git_fetch` and `git_push`: unwatched or in the Tasks
    /// pane, and never able to prompt. There is no terminal to type a
    /// password into, so a remote that needs one fails with git's own
    /// message instead of hanging until the timeout.
    async fn git_remote(&self, root: &Path, args: &str, watched: bool) -> Result<String, String> {
        let no_prompt = [("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned())];
        let tasks = if watched { self.tasks.as_ref() } else { None };
        let r = run_shell_with(
            root,
            &format!("git {args}"),
            Duration::from_secs(GIT_REMOTE_TIMEOUT),
            &no_prompt,
            None,
            tasks,
        )
        .await?;
        if r.exit_code == Some(0) {
            Ok(r.output.trim().to_owned())
        } else {
            Err(format!(
                "git {args} failed ({}): {}",
                r.status(),
                r.output.trim()
            ))
        }
    }

    /// The branch that is checked out, or an error on a detached HEAD
    /// (where there is no branch to fetch for or push).
    async fn current_branch(&self, root: &Path) -> Result<String, String> {
        let branch = self
            .git_remote(root, "rev-parse --abbrev-ref HEAD", false)
            .await?;
        if branch == "HEAD" {
            return Err("no branch is checked out (detached HEAD)".into());
        }
        Ok(branch)
    }

    /// The branch's upstream (`origin/main`) and how many commits the
    /// branch is ahead of and behind it, as of the last fetch. `None` when
    /// the branch has no upstream.
    async fn upstream_state(&self, root: &Path) -> Option<(String, u64, u64)> {
        let upstream = self
            .git_remote(
                root,
                "rev-parse --abbrev-ref --symbolic-full-name @{u}",
                false,
            )
            .await
            .ok()?;
        // Prints "ahead<TAB>behind".
        let counts = self
            .git_remote(root, "rev-list --left-right --count HEAD...@{u}", false)
            .await
            .ok()?;
        let mut numbers = counts.split_whitespace().map(|n| n.parse::<u64>().ok());
        // `??`: one `?` for "no more words", one for "not a number".
        let ahead = numbers.next()??;
        let behind = numbers.next()??;
        Some((upstream, ahead, behind))
    }

    /// `git fetch`, then where the branch stands against its upstream: the
    /// answer to "is the remote ahead?" without a second call.
    async fn git_fetch(&mut self) -> ToolOutcome {
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let note = match self
            .approve_command(
                "Fetch",
                "git fetch\n\nAsks the remote what is new. Changes no files and no branch.",
            )
            .await
        {
            Ok(n) => n,
            Err(e) => return ToolOutcome::Err(e),
        };
        if let Err(e) = self.git_remote(&root, "fetch", true).await {
            return ToolOutcome::Err(e);
        }
        let branch = match self.current_branch(&root).await {
            Ok(b) => b,
            Err(e) => return ToolOutcome::Ok(format!("{note}Fetched; {e}.")),
        };
        let state = self.upstream_state(&root).await;
        ToolOutcome::Ok(format!(
            "{note}Fetched. {}",
            standing(&branch, state.as_ref())
        ))
    }

    /// Push the checked-out branch to its upstream, or to `origin` as a new
    /// branch when it has none. Never forced. The card lists the commits
    /// that will go.
    async fn git_push(&mut self) -> ToolOutcome {
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let branch = match self.current_branch(&root).await {
            Ok(b) => b,
            Err(e) => return ToolOutcome::Err(e),
        };
        // What to run and what to tell the user, by whether the branch
        // already has an upstream.
        let (args, to, commits) = match self.upstream_state(&root).await {
            Some((upstream, 0, _)) => {
                return ToolOutcome::Ok(format!(
                    "Nothing to push. {}",
                    standing(&branch, Some(&(upstream, 0, 0)))
                ))
            }
            Some((upstream, _, _)) => {
                let commits = self
                    .git_remote(&root, "log --no-color --oneline @{u}..HEAD", false)
                    .await
                    .unwrap_or_default();
                ("push".to_owned(), format!("`{upstream}`"), commits)
            }
            None => {
                let remotes = self
                    .git_remote(&root, "remote", false)
                    .await
                    .unwrap_or_default();
                if !remotes.lines().any(|r| r.trim() == "origin") {
                    return ToolOutcome::Err(format!(
                        "`{branch}` has no upstream and there is no remote named `origin` \
                         to push it to. The user sets a remote up (git remote add)."
                    ));
                }
                // The commits no remote branch has yet, newest first.
                let commits = self
                    .git_remote(
                        &root,
                        "log --no-color --oneline -n 20 HEAD --not --remotes",
                        false,
                    )
                    .await
                    .unwrap_or_default();
                (
                    format!("push -u origin {}", shell_quote(&branch)),
                    "`origin` as a new branch (and sets it as the upstream)".to_owned(),
                    commits,
                )
            }
        };
        let count = commits.lines().count();
        let detail = format!(
            "git {args}\n\nPushes `{branch}` to {to}: {count} commit(s).\n{}",
            truncate_middle(&commits)
        );
        let note = match self.approve_command("Push", &detail).await {
            Ok(n) => n,
            Err(e) => return ToolOutcome::Err(e),
        };
        match self.git_remote(&root, &args, true).await {
            Ok(_) => ToolOutcome::Ok(format!(
                "{note}Pushed {count} commit(s) from `{branch}` to {to}."
            )),
            // Most often the remote has commits this branch lacks.
            Err(e) => ToolOutcome::Err(format!(
                "{e}\nNothing was forced. If the remote is ahead, the user pulls first \
                 (Git pane, or `git pull --ff-only`)."
            )),
        }
    }

    async fn rename_file(&mut self, input: &Value) -> ToolOutcome {
        let (from_rel, to_rel) = match (require_str(input, "from"), require_str(input, "to")) {
            (Ok(a), Ok(b)) => (a.to_owned(), b.to_owned()),
            (Err(e), _) | (_, Err(e)) => return ToolOutcome::Err(e),
        };
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let (from, to) = match (resolve_path(&root, &from_rel), resolve_path(&root, &to_rel)) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(e), _) | (_, Err(e)) => return ToolOutcome::Err(e),
        };
        if !from.exists() {
            return ToolOutcome::Err(format!("`{from_rel}` does not exist"));
        }
        if to.exists() {
            return ToolOutcome::Err(format!(
                "`{to_rel}` already exists; delete it first if you mean to replace it"
            ));
        }
        if !self
            .approved("Rename file", &format!("{from_rel} -> {to_rel}"))
            .await
        {
            return ToolOutcome::Err("The user did not allow the rename.".into());
        }
        if let Some(parent) = to.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                return ToolOutcome::Err(format!("could not create folder: {e}"));
            }
        }
        if let Err(e) = std::fs::rename(&from, &to) {
            return ToolOutcome::Err(format!("rename failed: {e}"));
        }
        // Keep any snapshot of the file under its new name.
        let (old_key, new_key) = (Some(from.clone()), Some(to.clone()));
        if let Some(wd) = self.docs.remove(&old_key) {
            self.docs.insert(new_key.clone(), wd);
            for k in self.order.iter_mut() {
                if *k == old_key {
                    *k = new_key.clone();
                }
            }
        }
        if self.active == old_key {
            self.active = new_key.clone();
        }
        if self.editor_key == old_key {
            self.editor_key = new_key;
        }
        self.fs_events.push(FsEvent::Renamed { from, to });
        ToolOutcome::Ok(format!("Renamed {from_rel} to {to_rel}."))
    }

    async fn delete_file(&mut self, input: &Value) -> ToolOutcome {
        let rel = match require_str(input, "path") {
            Ok(s) => s.to_owned(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let path = match resolve_path(&root, &rel) {
            Ok(p) => p,
            Err(e) => return ToolOutcome::Err(e),
        };
        if path.is_dir() {
            return ToolOutcome::Err(format!(
                "`{rel}` is a folder; this tool only deletes files (use run_command with \
                 rmdir for an empty folder)"
            ));
        }
        if !path.is_file() {
            return ToolOutcome::Err(format!("`{rel}` does not exist"));
        }
        if !self.approved("Delete file", &rel).await {
            return ToolOutcome::Err("The user did not allow the delete.".into());
        }
        if let Err(e) = std::fs::remove_file(&path) {
            return ToolOutcome::Err(format!("delete failed: {e}"));
        }
        let key = Some(path.clone());
        self.docs.remove(&key);
        self.order.retain(|k| *k != key);
        if self.active == key {
            // Fall back to the editor's document, or the untitled buffer.
            self.active = if self.editor_key != key {
                self.editor_key.clone()
            } else {
                None
            };
            self.docs
                .entry(self.active.clone())
                .or_insert_with(|| WorkDoc {
                    original: String::new(),
                    doc: Document::new(),
                });
        }
        self.fs_events.push(FsEvent::Deleted(path));
        ToolOutcome::Ok(format!("Deleted {rel}."))
    }

    fn remember(&self, input: &Value) -> ToolOutcome {
        let note = match require_str(input, "note") {
            Ok(s) => s.trim(),
            Err(e) => return ToolOutcome::Err(e),
        };
        if note.is_empty() {
            return ToolOutcome::Err("note is empty".into());
        }
        let root = match self.root() {
            Ok(r) => r,
            Err(e) => return ToolOutcome::Err(e),
        };
        match append_memory(root, note) {
            Ok(n) => ToolOutcome::Ok(format!("Saved to {MEMORY_FILE} ({n} notes).")),
            Err(e) => ToolOutcome::Err(e),
        }
    }

    fn forget(&self, input: &Value) -> ToolOutcome {
        let needle = match require_str(input, "contains") {
            Ok(s) => s.trim(),
            Err(e) => return ToolOutcome::Err(e),
        };
        if needle.is_empty() {
            return ToolOutcome::Err("contains is empty".into());
        }
        let root = match self.root() {
            Ok(r) => r,
            Err(e) => return ToolOutcome::Err(e),
        };
        match remove_memory(root, needle) {
            Ok(0) => ToolOutcome::Ok(format!("No note in {MEMORY_FILE} contains `{needle}`.")),
            Ok(n) => ToolOutcome::Ok(format!("Removed {n} note(s) from {MEMORY_FILE}.")),
            Err(e) => ToolOutcome::Err(e),
        }
    }

    fn recall(&self) -> ToolOutcome {
        let root = match self.root() {
            Ok(r) => r,
            Err(e) => return ToolOutcome::Err(e),
        };
        match load_memory(root) {
            Some(m) => ToolOutcome::Ok(m),
            None => ToolOutcome::Ok(format!("No notes yet ({MEMORY_FILE} is empty).")),
        }
    }

    /// `todo_add`: an open item in the shared to-do list (`todo.rs`).
    fn todo_add(&self, input: &Value) -> ToolOutcome {
        let text = match require_str(input, "text") {
            Ok(s) => s,
            Err(e) => return ToolOutcome::Err(e),
        };
        let section = input.get("section").and_then(Value::as_str);
        let root = match self.root() {
            Ok(r) => r,
            Err(e) => return ToolOutcome::Err(e),
        };
        match crate::todo::tool_add(root, text, section) {
            Ok(out) => ToolOutcome::Ok(out),
            Err(e) => ToolOutcome::Err(e),
        }
    }

    /// `todo_done`: tick an item of the shared to-do list (`todo.rs`).
    fn todo_done(&self, input: &Value) -> ToolOutcome {
        let contains = match require_str(input, "contains") {
            Ok(s) => s,
            Err(e) => return ToolOutcome::Err(e),
        };
        let root = match self.root() {
            Ok(r) => r,
            Err(e) => return ToolOutcome::Err(e),
        };
        match crate::todo::tool_done(root, contains) {
            Ok(out) => ToolOutcome::Ok(out),
            Err(e) => ToolOutcome::Err(e),
        }
    }

    /// Photograph the Kognit window and hand the picture to the model.
    /// The capture happens on the GUI's next frame; we wait for it here.
    async fn screenshot(&self) -> ToolOutcome {
        let Some(ctx) = &self.egui else {
            return ToolOutcome::Err("No window to capture (no GUI).".into());
        };
        // The picture is taken as the next frame is drawn. A window that draws
        // none (screen locked, minimised) would leave us waiting for nothing,
        // so ask first, briefly, and say why there is no picture.
        let no_picture = async || {
            ToolOutcome::Err(format!(
                "No picture: {}. Do not try again until the user says they are back \
                 at the computer.",
                crate::window_state::not_drawing_reason().await
            ))
        };
        if !crate::window_state::window_drawing(ctx, crate::window_state::PROBE).await {
            return no_picture().await;
        }
        let rx = crate::screenshot::capture(ctx);
        let image = match tokio::time::timeout(std::time::Duration::from_secs(5), rx).await {
            Ok(Ok(img)) => img,
            // It stopped drawing in the meantime (the screen locked, say).
            _ => return no_picture().await,
        };
        let (png, (w, h)) = match crate::screenshot::encode_png(&image, crate::screenshot::MAX_EDGE)
        {
            Ok(x) => x,
            Err(e) => return ToolOutcome::Err(e),
        };
        let dir = crate::screenshot::dir_for(self.root.as_deref());
        let file = match crate::screenshot::save(&dir, &png) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!("screenshot not saved: {e}");
                None
            }
        };
        let saved = file
            .as_ref()
            .map(|p| format!(" Saved as {}.", self.display_path(p)))
            .unwrap_or_default();
        ToolOutcome::Image {
            text: format!("Screenshot of the Kognit window, {w}x{h} pixels.{saved}"),
            image: ImageSource::png(&png),
            file,
        }
    }

    /// A path relative to the workspace when it is inside it, else as is.
    fn display_path(&self, p: &Path) -> String {
        match &self.root {
            Some(root) => p.strip_prefix(root).unwrap_or(p).display().to_string(),
            None => p.display().to_string(),
        }
    }

    async fn ask_user(&self, input: &Value) -> ToolOutcome {
        let question = match require_str(input, "question") {
            Ok(s) => s.to_owned(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let options: Vec<String> = input
            .get("options")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let Some(tx) = &self.interact else {
            return ToolOutcome::Err("no user available to answer".into());
        };
        crate::notify::waiting();
        match interact::request(tx, UserPrompt::Ask { question, options }).await {
            Some(UserReply::Answer(a)) => ToolOutcome::Ok(format!("The user answered: {a}")),
            _ => ToolOutcome::Err("The user did not answer.".into()),
        }
    }
}

#[async_trait]
impl ToolExecutor for WorkspaceTools {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![
            ToolSpec::new(
                "read_document",
                "Read the full current text of the active document (the one open in the \
                 editor, or the one you last opened with open_file). Call this before \
                 editing whenever you have not seen the text yet.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            ToolSpec::new(
                "edit_document",
                "Replace one exact occurrence of `old_text` with `new_text` in the active \
                 document. `old_text` must match exactly once; include a few lines of \
                 surrounding context to make it unique. Prefer several small edits over \
                 one huge one. Use this for all changes to existing text.",
                json!({
                    "type": "object",
                    "properties": {
                        "old_text": { "type": "string", "description": "Exact text to find. Must occur exactly once unless replace_all is true." },
                        "new_text": { "type": "string", "description": "Replacement text. May be empty to delete." },
                        "replace_all": { "type": "boolean", "description": "Replace every occurrence of old_text (a rename, say). Default false." }
                    },
                    "required": ["old_text", "new_text"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "write_document",
                "Replace the ENTIRE active document with `content`. Only for an empty or \
                 new document, or when the user asks for a complete rewrite. Otherwise \
                 use edit_document.",
                json!({
                    "type": "object",
                    "properties": {
                        "content": { "type": "string", "description": "The complete new document text." }
                    },
                    "required": ["content"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "list_files",
                "List files in the workspace folder (recursively), as paths relative to \
                 the workspace root. Call this when the user mentions a file you have \
                 not seen, or to find where something lives. Hidden folders, build \
                 output and node_modules are skipped.",
                json!({
                    "type": "object",
                    "properties": {
                        "directory": { "type": "string", "description": "Optional subdirectory to list instead of the whole workspace." }
                    },
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "read_file",
                "Read a file in the workspace WITHOUT making it the active document. \
                 Use it to look things up (another module, a config file). To edit a \
                 file, use open_file instead. For a big file pass start_line/end_line \
                 to read a slice (returned with line numbers).",
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path relative to the workspace root, e.g. src/main.rs" },
                        "start_line": { "type": "integer", "description": "First line to return (1-based). Default 1." },
                        "end_line": { "type": "integer", "description": "Last line to return, inclusive. Default: end of file." }
                    },
                    "required": ["path"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "open_file",
                "Make a workspace file the active document: the one read_document, \
                 edit_document and write_document act on. It does NOT move the user's \
                 cursor (get_selection and insert_at_cursor stay with the document that \
                 was in the editor when the request started); the editor itself switches \
                 to the file after this request ends, when the user reviews your edits. \
                 Call it when the user asks you to change a file other than the one \
                 open. Pass \"untitled\" to return to the unsaved untitled document. Set \
                 create: true to start a new file; it exists only as an editor buffer \
                 until the user saves it.",
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path relative to the workspace root." },
                        "create": { "type": "boolean", "description": "Create the file if it does not exist. Default false." }
                    },
                    "required": ["path"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "search_files",
                "Search file contents across the workspace with a regular expression. \
                 Returns `path:line: text` lines. Use this to find where something is \
                 defined or used before reading whole files. Open documents are searched \
                 with their unsaved edits, including new files and the untitled document \
                 that are not on disk yet. Hidden folders (.kognit/) are skipped unless the \
                 glob starts in one, e.g. .kognit/chats/<id>.txt.",
                json!({
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Rust-flavoured regex, e.g. fn\\s+main or TODO" },
                        "glob": { "type": "string", "description": "Optional file filter like *.rs, src/**/*.md or src/{a,b}.rs" },
                        "case_insensitive": { "type": "boolean", "description": "Default false." },
                        "offset": { "type": "integer", "description": "Skip this many matches (paging when a result was capped). Default 0." }
                    },
                    "required": ["pattern"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "get_selection",
                "Return the text the user currently has highlighted in the editor, with \
                 its file and line numbers, or the cursor line if nothing is selected. \
                 Call this when the user says 'this', 'here', 'the selected code' or \
                 similar. The selection always belongs to the document that was in the \
                 editor when the request started, whatever open_file has done since.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            ToolSpec::new(
                "insert_at_cursor",
                "Insert text at the user's cursor position. Works only while the active \
                 document is the one that was in the editor when the request started \
                 (open_file that document again to go back). Use it when the user asks \
                 to add something 'here'. For changes elsewhere use edit_document.",
                json!({
                    "type": "object",
                    "properties": {
                        "text": { "type": "string", "description": "Text to insert, including any newlines." }
                    },
                    "required": ["text"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "run_command",
                "Run a shell command in the workspace folder and return its output and \
                 exit code. The user must approve each command before it runs, so keep \
                 commands purposeful (build, test, list, grep). If you have pending edits \
                 (edit_document / write_document), approving the command writes them to \
                 disk first so the command sees them; the user still reviews them after. \
                 Never use it to read or \
                 send secrets. Prefer get_diagnostics for compile errors. For \
                 debugging a program, pass log_name: the complete output is saved with \
                 a timestamp on every line (even if the run hangs and is killed) and \
                 read_log can search it; add log_level to turn on a Rust program's \
                 debug logging (RUST_LOG).",
                json!({
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "The command line, run with sh -c in the workspace root." },
                        "timeout_secs": { "type": "integer", "description": "Default 120, max 600." },
                        "log_name": { "type": "string", "description": "Save the full timestamped output as .kognit/logs/<log_name>.log (overwrites). Letters, digits, . - _ only." },
                        "log_level": { "type": "string", "description": "Sets RUST_LOG for the command, e.g. `debug` or `myapp=trace,warn`. Rust programs using tracing/log then print those levels." }
                    },
                    "required": ["command"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "read_log",
                "Read a log saved by run_command's log_name: by default the last 100 \
                 lines; with `filter` (a case-insensitive regex) the matching lines \
                 with their line numbers, plus `context` lines around each. Every line \
                 starts with [+seconds since the program started], so you can see \
                 timing. Without `name`, lists the saved logs. No approval needed.",
                json!({
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "The log_name given to run_command. Omit to list logs." },
                        "filter": { "type": "string", "description": "Regex; only matching lines are returned." },
                        "last": { "type": "integer", "description": "How many lines (or matches) from the end. Default 100, max 500." },
                        "context": { "type": "integer", "description": "Lines to show around each match. Default 0, max 10." }
                    },
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "start_command",
                "Start a command in the background and return after a few seconds \
                 with what it printed so far, while it keeps running: for a dev \
                 server, a file watcher, or a long build to check on later. The user \
                 approves it first and can stop it in the Tasks pane. Its full \
                 timestamped output is saved as log `name` (read_log can search it). \
                 Use read_command_output to see new output and whether it is still \
                 running, and stop_command to end it. Stopped after 2 hours unless \
                 timeout_secs says otherwise (max 8 hours).",
                json!({
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "The command line, run with sh -c in the workspace root." },
                        "name": { "type": "string", "description": "A short name to refer to it by, also its log's name. Letters, digits, . - _ only." },
                        "timeout_secs": { "type": "integer", "description": "Stop it after this long. Default 7200, max 28800." },
                        "wait_secs": { "type": "integer", "description": "How long to wait for first output before returning. Default 3, max 30." },
                        "log_level": { "type": "string", "description": "Sets RUST_LOG, e.g. `debug`." }
                    },
                    "required": ["command", "name"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "read_command_output",
                "A background command's state (running for how long, or how it \
                 ended) and the output it printed since your last read, each line \
                 numbered and stamped with seconds since it started. Without `name`, \
                 lists the background commands. No approval needed.",
                json!({
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "The name given to start_command. Omit to list them." },
                        "from_line": { "type": "integer", "description": "Read again from this line number instead of only the new lines." }
                    },
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "stop_command",
                "Stop a background command started with start_command (and everything \
                 it started), and show how it ended. No approval needed.",
                json!({
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "The name given to start_command." }
                    },
                    "required": ["name"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "format_document",
                "Tidy a file's layout with the project's formatter, the one the user's \
                 Format Document uses: the project's own from kognit.toml ([format]), \
                 the built-in one for JavaScript, TypeScript, JSON and Markdown (it \
                 keeps the file's own choices: indent, quotes, semicolons), or the \
                 usual one installed (rustfmt, ruff or black, gofmt, gdformat, taplo, \
                 clang-format). `path` is the file (default: the document being \
                 edited). Use it after writing or rewriting a file, rather than \
                 tidying the layout by hand; not on a file the user has not asked you \
                 to change, as it may touch every line. The change is reviewed like \
                 an edit.",
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "The file to format, relative to the workspace (default: the active document)." }
                    },
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "get_diagnostics",
                "Compile-check the project and return errors and warnings as \
                 file:line:col: level: message. Runs the project's own checker when \
                 kognit.toml names one ([check] command), else detects Cargo (cargo \
                 check), TypeScript (tsc) and ESLint (when the project sets it up), \
                 and for Python ruff (and mypy when configured); several run \
                 together. Your pending edits are written to disk \
                 first (with the user's approval) so the check covers them. Call it \
                 after making code changes to \
                 confirm they compile, and when the user asks to fix the build. In a \
                 Cargo workspace, `package` checks one crate (cargo check -p), which \
                 is much faster when only that crate changed; leave it out to check \
                 everything, e.g. before finishing.",
                json!({
                    "type": "object",
                    "properties": {
                        "package": { "type": "string", "description": "Cargo only: a crate name from its Cargo.toml [package] name, e.g. kognit-core. Omit for the whole workspace." }
                    },
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "run_tests",
                "Run the project's tests and return a summary: how the run ended, the \
                 counts, and for each failing test its name, file:line and message. The \
                 command is the project's own (`[test] command` in kognit.toml) or, \
                 without one, the usual one for what the folder holds: Cargo (cargo test \
                 --workspace --no-fail-fast), Go, a package.json test script, pytest. \
                 If no failing test can be read from the output (the tests did not \
                 build, or an unfamiliar runner), the end of the log is returned \
                 instead. The user must approve the run; pending edits are written to \
                 disk first, as with run_command. Use `filter` to rerun one test or \
                 group: for Cargo it matches any test whose full path contains it, \
                 e.g. `tests::parses` or `shell::`; elsewhere it goes to the runner \
                 (pytest -k, go test -run, the script's own argument, or the project's \
                 `[test] filter` command). With `log_name` the whole output (passing \
                 tests' prints included) is saved, timestamped, for read_log.",
                json!({
                    "type": "object",
                    "properties": {
                        "filter": { "type": "string", "description": "Only run tests whose path contains this text." },
                        "package": { "type": "string", "description": "Only this crate (cargo test -p), by its Cargo.toml [package] name. Omit for the whole workspace." },
                        "timeout_secs": { "type": "integer", "description": "Default 600, or the project's `[test] timeout_secs`; max 3600." },
                        "log_name": { "type": "string", "description": "Save the full timestamped output as .kognit/logs/<log_name>.log (overwrites). Letters, digits, . - _ only." }
                    },
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "fetch_url",
                "Read a web page as Markdown: documentation (docs.rs, doc.rust-lang.org), \
                 a crate's crates.io page (description, versions, links and README), a \
                 README or file on GitHub, an article. Pages built by JavaScript come back \
                 nearly empty. Documentation and code sites are read at once; others need \
                 the user's approval. Addresses on this computer or the local network are \
                 refused. Long pages are cut at 40,000 characters.",
                json!({
                    "type": "object",
                    "properties": {
                        "url": { "type": "string", "description": "The page's address (https:// is assumed)." }
                    },
                    "required": ["url"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "web_search",
                "Search the web (DuckDuckGo) or crates.io. Returns a numbered list of \
                 results with titles, addresses and snippets (for crates: version, \
                 downloads, description). Read a result with fetch_url.",
                json!({
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Search words." },
                        "site": { "type": "string", "enum": ["web", "crates"], "description": "Where to search. Default web." }
                    },
                    "required": ["query"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "git_status",
                "Show the git status of the workspace (branch and changed files, \
                 porcelain format). Read-only. With ignored: true, ignored paths are \
                 listed too (as `!!` lines), e.g. to confirm a secrets file is ignored \
                 without reading it.",
                json!({
                    "type": "object",
                    "properties": {
                        "ignored": { "type": "boolean", "description": "Also list ignored files. Default false." }
                    },
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "git_diff",
                "Show uncommitted changes as a unified diff, optionally for one path or \
                 only staged changes. Read-only. Use it to review what the user has \
                 changed before suggesting edits or a commit message.",
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Limit to this file or folder (workspace-relative)." },
                        "staged": { "type": "boolean", "description": "Show staged changes instead of the working tree." }
                    },
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "git_log",
                "Show recent commits (one line each), optionally for one path. Read-only.",
                json!({
                    "type": "object",
                    "properties": {
                        "count": { "type": "integer", "description": "Default 10, max 50." },
                        "path": { "type": "string", "description": "Limit to this file or folder." }
                    },
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "git_show",
                "Show one commit: author, date, message, files changed and the patch \
                 (optionally only one path's part). Or a file as it was at a revision, \
                 with rev written as REV:PATH (e.g. HEAD~3:src/main.rs). Read-only. \
                 Use it after git_log or git_blame names a commit, to see why a line \
                 changed.",
                json!({
                    "type": "object",
                    "properties": {
                        "rev": { "type": "string", "description": "A commit hash, branch, tag or HEAD~N; or REV:PATH for a file's old content. Default HEAD." },
                        "path": { "type": "string", "description": "Limit the patch to this file or folder (workspace-relative)." }
                    },
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "git_blame",
                "Show who last changed each line in a range of a file, with the commit \
                 hash and date. Read-only. Pass the hash to git_show to see the change \
                 and its message.",
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Workspace-relative file." },
                        "start_line": { "type": "integer", "description": "First line, from 1. Default 1." },
                        "end_line": { "type": "integer", "description": "Last line. Default start_line + 29; at most 200 lines per call." }
                    },
                    "required": ["path"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "git_commit",
                "Commit the listed files with a message. The user must approve; the card \
                 shows the message and the file list. Only the listed paths are committed \
                 (not whatever else is staged). Ignored files and secret-looking names \
                 (keys, tokens, .env) are refused. Pending edits are written to disk \
                 first. Check git_status and git_diff before committing, and keep the \
                 message in the project's style (git_log shows it).",
                json!({
                    "type": "object",
                    "properties": {
                        "message": { "type": "string", "description": "Commit message: a short summary line, optionally a blank line and details." },
                        "paths": { "type": "array", "items": { "type": "string" }, "description": "Workspace-relative files to include." }
                    },
                    "required": ["message", "paths"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "git_fetch",
                "Ask the remote what is new (git fetch), then say how the checked-out \
                 branch stands against its upstream: how many commits ahead and behind. \
                 Changes no files and no branch. The user must approve. Use it to learn \
                 whether the remote has moved before committing more or pushing.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            ToolSpec::new(
                "git_push",
                "Push the checked-out branch to its upstream; a branch with no upstream \
                 goes to `origin` under the same name and gets it as its upstream. Never \
                 forced: if the remote has commits this branch lacks, it fails and says \
                 so. The user must approve; the card lists the commits that will go. \
                 Push only when the user asks.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            ToolSpec::new(
                "rename_file",
                "Rename or move a file inside the workspace. The user must approve. The \
                 editor follows the rename if the file is open.",
                json!({
                    "type": "object",
                    "properties": {
                        "from": { "type": "string" },
                        "to": { "type": "string" }
                    },
                    "required": ["from", "to"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "delete_file",
                "Delete a file inside the workspace. The user must approve. Folders \
                 cannot be deleted (use run_command with rmdir for an empty one).",
                json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "remember",
                "Save a short note about this project to .kognit/memory.md so it is \
                 available in future conversations: conventions, decisions, where \
                 things live, what the user prefers. One fact per call. Do not store \
                 secrets or anything the user asked to keep private.",
                json!({
                    "type": "object",
                    "properties": { "note": { "type": "string" } },
                    "required": ["note"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "forget",
                "Remove notes from the project memory (.kognit/memory.md): every note \
                 containing `contains` is deleted. Use it when a remembered fact is \
                 wrong or out of date.",
                json!({
                    "type": "object",
                    "properties": {
                        "contains": { "type": "string", "description": "Text the note(s) to remove contain (case-insensitive)." }
                    },
                    "required": ["contains"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "recall",
                "Read the project memory file (.kognit/memory.md). It is also included \
                 in your instructions at the start of a conversation; call this if you \
                 need to re-read it after saving notes.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            ToolSpec::new(
                "todo_add",
                "Add an open item to the to-do list you and the user share (TASKLIST.md \
                 in the workspace root, shown in Kognit's To do pane): work that turned \
                 up and will not get done now. With `section`, it goes at the end of that \
                 `##` heading (added if missing). Answers with the open items now.",
                json!({
                    "type": "object",
                    "properties": {
                        "text": { "type": "string", "description": "The item, one line." },
                        "section": { "type": "string", "description": "A section heading to file it under (optional)." }
                    },
                    "required": ["text"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "todo_done",
                "Tick the open item of the to-do list (TASKLIST.md) whose text contains \
                 `contains` (any case), once you have finished it. If several match, \
                 nothing is ticked and they are listed: give more of the one you mean. \
                 Answers with the open items now.",
                json!({
                    "type": "object",
                    "properties": {
                        "contains": { "type": "string", "description": "Text of the item to tick." }
                    },
                    "required": ["contains"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "code_map",
                "A map of the project's code: what is defined where and who uses it. \
                 Ask it before searching by hand. With `name`: where that function, \
                 type or class is defined; every file that uses it, with counts, line \
                 numbers and the function each use is in; and, for a function, which \
                 of the project's functions it calls. `Owner::name` or `Owner.name` \
                 picks one of several things with the same name (`Tree::new`). With \
                 `file`: what that file defines (and how used each thing is), which \
                 files it uses code from and which use it. With `unused: true`: \
                 definitions whose name appears nowhere else, as suspects for dead \
                 code (`under` narrows it to a folder). With no arguments: an overview \
                 and the most used names. Read-only, from the files on disk. It \
                 matches names in the text with no compiler, for Rust, Python, \
                 GDScript, JavaScript, TypeScript, C#, Java, C, C++, Visual Basic, \
                 Go, Kotlin, Swift, PHP, Ruby, Lua and shell (scenes, pages and \
                 markup are read for mentions): things sharing a name are counted \
                 together, and 'unused' must be checked before anything is removed. \
                 Between JavaScript and TypeScript modules it follows `import` and \
                 `export` (and CommonJS `require` and `module.exports`): a use is \
                 counted only where the name is imported, and something exported \
                 that no file imports and uses is a suspect. Python's imports and \
                 those in `.vue` and `.svelte` files tie files together too. \
                 `unused` also lists the module files nothing imports: entry points, \
                 or dead files.",
                json!({
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "A function, type or class name, exactly as defined (e.g. \"load_config\"), or Owner::name for a method (e.g. \"Tree::new\")." },
                        "file": { "type": "string", "description": "A file, by its path from the project folder." },
                        "unused": { "type": "boolean", "description": "List the definitions nothing else mentions, and the module files nothing imports." },
                        "under": { "type": "string", "description": "With unused: only files whose path starts with this (e.g. \"src/ui\")." }
                    },
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "go_to_definition",
                "Where a function, type or variable is defined, from the project's \
                 language server: the exact answer, where code_map's is by name. Give \
                 the file and line where you see the thing used, and its `name` as \
                 written on that line (or an exact `column`). Returns path:line:column \
                 with the line of code; a definition outside the project (a dependency, \
                 the standard library) is given by its path. Needs a server named in \
                 kognit.toml: `[language_servers.rust]` with `command = \"rust-analyzer\"` \
                 and `extensions = [\"rs\"]` (typescript-language-server with `args = \
                 [\"--stdio\"]` for JavaScript and TypeScript, pyright-langserver, gopls, \
                 clangd likewise). The first question starts the server, after the \
                 user's approval, and waits while it loads the project (seconds to a \
                 minute); it then keeps running and later questions are answered at \
                 once. Uses the unsaved text of the file asked about.",
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "The file, by its path from the project folder." },
                        "line": { "type": "integer", "minimum": 1, "description": "1-based line where the thing is written." },
                        "name": { "type": "string", "description": "The thing's name as written on that line, e.g. \"shell_quote\"." },
                        "column": { "type": "integer", "minimum": 1, "description": "In place of name: the exact 1-based column (UTF-16 units)." }
                    },
                    "required": ["path", "line"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "find_references",
                "Every place a function, type or variable is used, from the project's \
                 language server: exact, where code_map counts by name (so two things \
                 with one name are told apart, and a use through a trait or an alias is \
                 found). Give a file and line where the thing is written (its definition \
                 or any use) and its `name` on that line. Returns up to 100 locations as \
                 path:line:column with the line of code, the definition included. The \
                 server and its starting are as for go_to_definition.",
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "The file, by its path from the project folder." },
                        "line": { "type": "integer", "minimum": 1, "description": "1-based line where the thing is written." },
                        "name": { "type": "string", "description": "The thing's name as written on that line." },
                        "column": { "type": "integer", "minimum": 1, "description": "In place of name: the exact 1-based column (UTF-16 units)." }
                    },
                    "required": ["path", "line"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "project_tools",
                "List this project's tools: the programs its work needs, by name, with \
                 the command each runs (the user's Tools menu; kept in kognit.toml's \
                 [tools] table and .kognit/tools.toml). Read-only. Check it before \
                 starting a program the project may already have a tool for (its game, \
                 an editor, a server). With `find`, also lists programs installed on \
                 this computer whose name matches, to pick a command for a new tool.",
                json!({
                    "type": "object",
                    "properties": {
                        "find": { "type": "string", "description": "Also search installed programs for this word (e.g. \"godot\")." }
                    },
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "add_project_tool",
                "Add a program to this project's Tools menu, or change the command of \
                 one already there. The user must approve; the card shows the name and \
                 the command. Use it for something the project starts often and the \
                 same way each time. The command runs in the project folder. Saved in \
                 .kognit/tools.toml.",
                json!({
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "As shown in the menu, e.g. \"Run game\". One line, at most 60 characters." },
                        "command": { "type": "string", "description": "One shell command line, run in the project folder." }
                    },
                    "required": ["name", "command"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "remove_project_tool",
                "Remove a tool that was added to the Tools menu (an entry of \
                 .kognit/tools.toml). A tool listed in kognit.toml is the team's and is \
                 removed by editing that file. No approval: nothing is run.",
                json!({
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "The tool's name." }
                    },
                    "required": ["name"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "run_project_tool",
                "Start one of the project's tools by name (see project_tools). It runs \
                 in the background like start_command, under the tool's name in lower \
                 case with dashes (\"Run game\" is `run-game`): read_command_output \
                 shows what it prints and stop_command ends it. The user must approve, \
                 unless they have turned approvals off.",
                json!({
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "The tool's name, as project_tools lists it." },
                        "wait_secs": { "type": "integer", "description": "How long to wait for its first output before answering. Default 3, max 30." },
                        "timeout_secs": { "type": "integer", "description": "Stop it after this long. Default 2 hours, max 8." }
                    },
                    "required": ["name"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "screenshot",
                "Take a picture of the Kognit window as it is right now and look at it. \
                 Use it to check how something you changed looks (a theme, the chat, a \
                 layout), or when the user mentions something on screen. The picture \
                 comes back in the result; a PNG copy is saved under .kognit/screenshots/.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            ToolSpec::new(
                "ask_user",
                "Pause and ask the user a question when the request is ambiguous or a \
                 decision is theirs to make. Offer short options when there are natural \
                 choices. Do not use it for routine edits; just make those.",
                json!({
                    "type": "object",
                    "properties": {
                        "question": { "type": "string" },
                        "options": { "type": "array", "items": { "type": "string" }, "description": "Optional suggested answers." }
                    },
                    "required": ["question"],
                    "additionalProperties": false
                }),
            ),
        ]
    }

    async fn execute(&mut self, name: &str, input: &Value) -> ToolOutcome {
        match name {
            "read_document" => self.read_document(),
            "edit_document" => self.edit_document(input),
            "write_document" => self.write_document(input),
            "list_files" => self.list_files(input),
            "read_file" => self.read_file(input),
            "open_file" => self.open_file(input),
            "search_files" => self.search_files(input),
            "get_selection" => self.get_selection(),
            "insert_at_cursor" => self.insert_at_cursor(input),
            "run_command" => self.run_command(input).await,
            "get_diagnostics" => self.get_diagnostics(input).await,
            "format_document" => self.format_document(input).await,
            "read_log" => self.read_log(input),
            "start_command" => self.start_command(input).await,
            "read_command_output" => self.read_command_output(input),
            "stop_command" => self.stop_command(input).await,
            "run_tests" => self.run_tests(input).await,
            "ask_user" => self.ask_user(input).await,
            "screenshot" => self.screenshot().await,
            "remember" => self.remember(input),
            "forget" => self.forget(input),
            "recall" => self.recall(),
            "code_map" => self.code_map(input).await,
            "go_to_definition" => {
                self.language_query(input, crate::lsp::QueryKind::Definition)
                    .await
            }
            "find_references" => {
                self.language_query(input, crate::lsp::QueryKind::References)
                    .await
            }
            "project_tools" => self.project_tools(input),
            "add_project_tool" => self.add_project_tool(input).await,
            "remove_project_tool" => self.remove_project_tool(input),
            "run_project_tool" => self.run_project_tool(input).await,
            "todo_add" => self.todo_add(input),
            "todo_done" => self.todo_done(input),
            "fetch_url" => self.fetch_url(input).await,
            "web_search" => self.web_search(input).await,
            "git_status" => self.git_status(input).await,
            "git_diff" => self.git_diff(input).await,
            "git_log" => self.git_log(input).await,
            "git_show" => self.git_show(input).await,
            "git_blame" => self.git_blame(input).await,
            "git_commit" => self.git_commit(input).await,
            "git_fetch" => self.git_fetch().await,
            "git_push" => self.git_push().await,
            "rename_file" => self.rename_file(input).await,
            "delete_file" => self.delete_file(input).await,
            other => ToolOutcome::Err(format!("unknown tool `{other}`")),
        }
    }
}

/// A fetched page as the model sees it: title, address, then the text,
/// cut at `MAX_PAGE_CHARS` with a note.
fn page_for_model(page: &crate::web::Page) -> String {
    let mut text = page.markdown.clone();
    let total = text.chars().count();
    if total > MAX_PAGE_CHARS {
        // Cut on a character boundary, not a byte count.
        let cut = text
            .char_indices()
            .nth(MAX_PAGE_CHARS)
            .map(|(i, _)| i)
            .unwrap_or(text.len());
        text.truncate(cut);
        text.push_str(&format!(
            "\n\n[Cut: {} more characters not shown.]",
            total - MAX_PAGE_CHARS
        ));
    }
    format!("# {}\n<{}>\n\n{text}", page.title, page.url)
}

/// Refuse a revision that git could read as an option (`--output=...`
/// writes a file) or that holds characters no revision needs. It is also
/// quoted for the shell; this check is about git, not the shell.
fn check_rev(rev: &str) -> Result<(), String> {
    if rev.is_empty() || rev.len() > 200 {
        return Err("rev is empty or too long".into());
    }
    if rev.starts_with('-') {
        return Err("rev cannot start with '-'".into());
    }
    // Hashes, names, HEAD~2, main^, @{1}, and REV:path/to/file.
    let ok = |c: char| c.is_ascii_alphanumeric() || "._-/~^@{}:+".contains(c);
    match rev.chars().find(|c| !ok(*c)) {
        Some(c) => Err(format!("rev has an unexpected character {c:?}")),
        None => Ok(()),
    }
}

/// Turn a parsed test run into the text the model sees. A free function
/// (not a method) so tests can call it with made-up results, no cargo needed.
fn format_test_report(
    command: &str,
    result: &CommandResult,
    report: &TestReport,
    filter: Option<&str>,
) -> String {
    let mut out = vec![format!("$ {command}"), format!("[{}]", result.status())];
    if !report.is_empty() {
        out.push(format!(
            "{} passed, {} failed, {} ignored ({} test binaries)",
            report.passed, report.failed, report.ignored, report.suites
        ));
        if let Some(f) = filter {
            if report.passed + report.failed + report.ignored == 0 {
                out.push(format!(
                    "No test matched the filter `{f}` ({} filtered out). The filter must be \
                     part of the test's full path, e.g. `tests::name`.",
                    report.filtered_out
                ));
            }
        }
    }

    if !report.failures.is_empty() {
        out.push(String::new());
        out.push("Failing tests:".to_owned());
        for f in report.failures.iter().take(MAX_TEST_FAILURES) {
            // `- name [suite] at file:line:col`, leaving out what is unknown.
            let mut head = format!("- {}", f.name);
            if let Some(suite) = &f.suite {
                head.push_str(&format!(" [{suite}]"));
            }
            if let Some(location) = &f.location {
                head.push_str(&format!(" at {location}"));
            }
            out.push(head);
            push_indented(&mut out, &f.message, "    ", MAX_FAILURE_LINES);
            if !f.output.is_empty() {
                out.push("    captured output:".to_owned());
                push_indented(&mut out, &f.output, "      ", MAX_CAPTURED_LINES);
            }
        }
        if report.failures.len() > MAX_TEST_FAILURES {
            out.push(format!(
                "... and {} more failing tests",
                report.failures.len() - MAX_TEST_FAILURES
            ));
        }
        out.push(String::new());
        out.push("Rerun one with run_tests and its name as the filter.".to_owned());
    }

    // The counts alone would mislead when nothing was parsed (a build error)
    // or when the run failed without a failing test (a test binary crashed,
    // a link error): show the end of the raw log so the model sees why.
    let failed_without_failures = result.exit_code != Some(0) && report.failures.is_empty();
    if report.is_empty() || failed_without_failures {
        out.push(String::new());
        out.push(if result.timed_out {
            "The run was stopped at the time limit (a hanging test?). Try a filter to \
             narrow it down, or a larger timeout_secs. Output:"
                .to_owned()
        } else if report.is_empty() {
            "No test results found in the output (did the tests compile? get_diagnostics \
             lists compile errors). Last lines of the output:"
                .to_owned()
        } else {
            "The run failed but no failing test was reported (a build error or a crashed \
             test binary?). Last lines of the output:"
                .to_owned()
        });
        out.push(tail_lines(&result.output, TEST_TAIL_LINES));
    }
    out.join("\n")
}

/// Append `text` to `out` line by line with `indent` in front, keeping at
/// most `max` lines and saying how many were left out.
fn push_indented(out: &mut Vec<String>, text: &str, indent: &str, max: usize) {
    let lines: Vec<&str> = text.lines().collect();
    for line in lines.iter().take(max) {
        out.push(format!("{indent}{line}"));
    }
    if lines.len() > max {
        out.push(format!("{indent}... ({} more lines)", lines.len() - max));
    }
}

/// `log_name`, if given: checked to be a plain file name for
/// `.kognit/logs/` (letters, digits, `.`, `-`, `_`).
fn log_name_arg(input: &Value) -> Result<Option<String>, String> {
    let name = input
        .get("log_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty());
    match name {
        Some(n) if !valid_log_name(n) => Err(format!(
            "`{n}` is not a valid log name (letters, digits, . - _ only; no folders)"
        )),
        other => Ok(other.map(str::to_owned)),
    }
}

/// `log_level` as the environment it sets: `RUST_LOG=<level>`, checked to
/// be a filter (`debug`, `myapp=trace,hyper=warn`) and nothing else.
/// How many installed programs `project_tools` lists for a `find`.
const MAX_PROGRAM_HITS: usize = 15;

/// Start `command` in the background as the task called `name`: a row in
/// the Tasks pane, its output logged to `.kognit/logs/<name>.log`, stopped
/// after `secs` at the latest. Used by `start_command` (after its card)
/// and by the Tools menu, where the user's click is the approval.
/// `handle` is the tokio runtime to run it on: a tool is inside one
/// already (`Handle::current()`), the app passes its own. `source` is who
/// started it, shown on the Tasks row.
#[allow(clippy::too_many_arguments)] // one call per kind of starter
pub fn start_background(
    handle: &tokio::runtime::Handle,
    source: crate::tasks::Source,
    root: &Path,
    tasks: &crate::tasks::Tasks,
    name: &str,
    command: &str,
    env: Vec<(String, String)>,
    secs: u64,
) -> Result<crate::tasks::TaskId, String> {
    if let Some(id) = tasks.named(name) {
        if matches!(
            tasks.status_of(id),
            Some((crate::tasks::State::Running, ..))
        ) {
            return Err(format!(
                "`{name}` is still running; stop it first (Tasks pane)"
            ));
        }
    }
    let log = log_path(root, name)?;
    // Listed (and named) before it starts, so a read straight after this
    // call finds it.
    let id = tasks.start(&shown_command(command, &env), source);
    tasks.set_name(id, name);
    publish_running_jobs(tasks);
    let task = (tasks.clone(), id);
    let snapshot_tasks = tasks.clone();
    // Owned copies to move into the task: it outlives this call.
    let (root, command) = (root.to_path_buf(), command.to_owned());
    // `spawn` runs the command on its own; the caller carries on.
    handle.spawn(async move {
        let _ = run_registered(
            &root,
            &command,
            Duration::from_secs(secs),
            &env,
            Some(&log),
            Some(task),
        )
        .await;
        publish_running_jobs(&snapshot_tasks);
    });
    Ok(id)
}

/// Tell `restart.rs` which background commands are running now. Done here
/// as each one starts and ends, and not only by the window each frame: a
/// window that is not drawing (a locked screen) would leave the list old.
fn publish_running_jobs(tasks: &crate::tasks::Tasks) {
    crate::restart::set_running_jobs(
        tasks
            .running_backgrounds()
            .into_iter()
            .map(|(name, _)| name)
            .collect(),
    );
}

/// How long a tool started from the Tools menu may run, in seconds: the
/// longest a background command is allowed.
pub const TOOL_TIMEOUT: u64 = MAX_BACKGROUND_TIMEOUT;

/// How long `git_fetch` and `git_push` may take, in seconds: a slow
/// network, not a hung prompt (prompts are off).
const GIT_REMOTE_TIMEOUT: u64 = 120;

/// One sentence on where `branch` stands against its upstream
/// (`upstream_state`'s answer), for the agent.
fn standing(branch: &str, state: Option<&(String, u64, u64)>) -> String {
    match state {
        None => format!("`{branch}` has no upstream branch."),
        Some((up, 0, 0)) => format!("`{branch}` is level with `{up}`."),
        Some((up, ahead, 0)) => format!("`{branch}` is {ahead} commit(s) ahead of `{up}`."),
        Some((up, 0, behind)) => {
            format!("`{branch}` is {behind} commit(s) behind `{up}`: the remote has new commits.")
        }
        Some((up, ahead, behind)) => format!(
            "`{branch}` and `{up}` have diverged: {ahead} commit(s) ahead, {behind} behind."
        ),
    }
}

/// The environment a command is given on top of Kognit's own: the
/// project's `[env]` from kognit.toml, then the call's own variables (a
/// log level), which win when both set the same name.
fn command_env(root: &Path, own: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut env = crate::workspace::project_env(root);
    env.extend(own);
    env
}

fn log_level_env(input: &Value) -> Result<Vec<(String, String)>, String> {
    let level = input
        .get("log_level")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|l| !l.is_empty());
    let Some(l) = level else {
        return Ok(Vec::new());
    };
    if !l
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ',' | '=' | '_' | ':' | '-'))
    {
        return Err(format!(
            "`{l}` is not a valid log_level (like `debug` or `myapp=trace,warn`)"
        ));
    }
    Ok(vec![("RUST_LOG".to_owned(), l.to_owned())])
}

/// "45s", "3m 12s", "2h 05m".
fn human_duration(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, (s % 3600) / 60),
    }
}

/// The error for a name `start_command` never gave out.
fn no_such_command(tasks: &crate::tasks::Tasks, name: &str) -> String {
    let names = tasks.names();
    if names.is_empty() {
        format!("no background command named `{name}` (none have been started)")
    } else {
        format!(
            "no background command named `{name}`; there are: {}",
            names.join(", ")
        )
    }
}

/// One line about a background command: running for how long, or how it
/// ended.
fn status_line(tasks: &crate::tasks::Tasks, name: &str) -> Result<String, String> {
    let id = tasks
        .named(name)
        .ok_or_else(|| no_such_command(tasks, name))?;
    Ok(match tasks.status_of(id) {
        Some((crate::tasks::State::Running, took, cmd)) => {
            format!("`{name}` (`{cmd}`): running for {}", human_duration(took))
        }
        Some((state, took, cmd)) => format!(
            "`{name}` (`{cmd}`): {} after {}",
            state.label(),
            human_duration(took)
        ),
        // Clear in the Tasks pane drops finished rows; the log stays.
        None => format!("`{name}`: ended (no longer in the Tasks pane)"),
    })
}

/// A background command's status line and its output: the lines after the
/// last read (or from line `from`), at most `MAX_OUTPUT_LINES` of them, the
/// newest kept. Marks them read.
fn output_report(
    root: &Path,
    tasks: &crate::tasks::Tasks,
    name: &str,
    from: Option<usize>,
) -> Result<String, String> {
    let status = status_line(tasks, name)?;
    let path = log_path(root, name)?;
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    // The log opens with `# command:`-style header lines; the program's own
    // lines follow, each stamped `[+seconds]`.
    let lines: Vec<&str> = text.lines().skip_while(|l| l.starts_with('#')).collect();
    let total = lines.len();
    let start = from
        .map(|n| n.saturating_sub(1))
        .unwrap_or_else(|| tasks.read_mark(name))
        .min(total);
    tasks.set_read_mark(name, total);
    if start == total {
        let what = if total == 0 {
            "No output yet.".to_owned()
        } else {
            format!("No new output ({total} lines in all; from_line to read again).")
        };
        return Ok(format!("{status}\n{what}"));
    }
    // Too many new lines: keep the newest, and say where the rest are.
    let shown_from = start.max(total.saturating_sub(MAX_OUTPUT_LINES));
    let mut out = format!("{status}\n");
    if shown_from > start {
        out.push_str(&format!(
            "({} earlier lines not shown: from_line {} reads them, read_log searches.)\n",
            shown_from - start,
            start + 1
        ));
    }
    for (i, l) in lines[shown_from..].iter().enumerate() {
        out.push_str(&format!("{:>5}| {l}\n", shown_from + i + 1));
    }
    Ok(out.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semantic_language_tools_are_available_to_both_agents() {
        let tools = WorkspaceTools::new(None, None, "", CaretInfo::default());
        let names: Vec<_> = tools.specs().into_iter().map(|spec| spec.name).collect();
        for name in ["go_to_definition", "find_references"] {
            assert!(names.iter().any(|candidate| candidate == name));
            assert!(crate::mcp::TOOLS.contains(&name));
        }
    }

    fn temp_ws() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kognit-tools-{}-{}",
            std::process::id(),
            rand_suffix()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("README.md"), "# Title\n\nbody\n").unwrap();
        dir
    }

    /// Unique per call: tests run in parallel threads, and two could read
    /// the same nanosecond, share a folder and delete it under each other.
    /// The counter rules that out; the time keeps names apart across runs.
    fn rand_suffix() -> u128 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        nanos * 1000 + u128::from(NEXT.fetch_add(1, Ordering::Relaxed) % 1000)
    }

    #[tokio::test]
    async fn edits_apply_to_snapshot_and_are_reported() {
        let mut t = WorkspaceTools::new(None, None, "fn main() {}\n", CaretInfo::default());
        let out = t
            .execute(
                "edit_document",
                &json!({"old_text": "{}", "new_text": "{ println!(\"hi\"); }"}),
            )
            .await;
        assert!(matches!(out, ToolOutcome::Ok(_)));
        let ToolOutcome::Ok(s) = t.execute("read_document", &json!({})).await else {
            panic!()
        };
        assert!(s.contains("println!"));
        let (changes, active) = t.into_changes();
        assert_eq!(active, None);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].before, "fn main() {}\n");
        assert!(changes[0].after.contains("println!"));
    }

    #[tokio::test]
    async fn ambiguous_edit_is_an_error_and_not_a_change() {
        let mut t = WorkspaceTools::new(None, None, "a\na\n", CaretInfo::default());
        let out = t
            .execute("edit_document", &json!({"old_text": "a", "new_text": "b"}))
            .await;
        assert!(matches!(out, ToolOutcome::Err(_)));
        assert!(t.into_changes().0.is_empty());
    }

    #[tokio::test]
    async fn format_document_tidies_a_file_for_review() {
        let ws = temp_ws();
        std::fs::write(ws.join("data.json"), "{\"a\":1,\n\"b\":[1,2]}\n").unwrap();
        std::fs::write(ws.join("notes.xyz"), "x\n").unwrap();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default());
        let out = t
            .execute("format_document", &json!({"path": "data.json"}))
            .await;
        let ToolOutcome::Ok(text) = out else {
            panic!("{out:?}")
        };
        assert!(text.starts_with("Formatted data.json"), "{text}");
        // Again: already done (in the snapshot, which is what is reviewed).
        let out = t.execute("format_document", &json!({})).await;
        assert!(
            matches!(&out, ToolOutcome::Ok(t) if t.contains("already formatted")),
            "{out:?}"
        );
        let out = t
            .execute("format_document", &json!({"path": "notes.xyz"}))
            .await;
        assert!(
            matches!(&out, ToolOutcome::Err(e) if e.starts_with("No formatter")),
            "{out:?}"
        );
        // The disk is untouched until the review; the change is there.
        assert_eq!(
            std::fs::read_to_string(ws.join("data.json")).unwrap(),
            "{\"a\":1,\n\"b\":[1,2]}\n"
        );
        let (changes, _) = t.into_changes();
        let change = changes
            .iter()
            .find(|c| c.path == Some(ws.join("data.json")))
            .expect("a change to data.json");
        assert!(change.after.contains("\"a\": 1"), "{}", change.after);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn open_file_switches_the_active_document() {
        let ws = temp_ws();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default());
        // Editing the untitled buffer first.
        t.execute("write_document", &json!({"content": "scratch\n"}))
            .await;
        // Switch to README and edit it.
        let out = t.execute("open_file", &json!({"path": "README.md"})).await;
        assert!(matches!(out, ToolOutcome::Ok(_)), "{out:?}");
        let out = t
            .execute(
                "edit_document",
                &json!({"old_text": "# Title", "new_text": "# New Title"}),
            )
            .await;
        assert!(matches!(out, ToolOutcome::Ok(_)), "{out:?}");

        let (changes, active) = t.into_changes();
        assert_eq!(active, Some(ws.join("README.md")));
        assert_eq!(
            changes.len(),
            2,
            "both the untitled buffer and README changed"
        );
        assert_eq!(changes[0].path, None);
        assert_eq!(changes[1].path, Some(ws.join("README.md")));
        assert!(changes[1].after.starts_with("# New Title"));
        // Nothing was written to disk: that's the GUI's job after review.
        assert_eq!(
            std::fs::read_to_string(ws.join("README.md")).unwrap(),
            "# Title\n\nbody\n"
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn open_file_refuses_escapes_and_missing_files() {
        let ws = temp_ws();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default());
        assert!(matches!(
            t.execute("open_file", &json!({"path": "../x"})).await,
            ToolOutcome::Err(_)
        ));
        assert!(matches!(
            t.execute("open_file", &json!({"path": "new.md"})).await,
            ToolOutcome::Err(_)
        ));
        assert!(matches!(
            t.execute("open_file", &json!({"path": "new.md", "create": true}))
                .await,
            ToolOutcome::Ok(_)
        ));
        t.execute("write_document", &json!({"content": "fresh\n"}))
            .await;
        let (changes, _) = t.into_changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].before, "");
        assert_eq!(changes[0].after, "fresh\n");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn search_sees_unsaved_edits_of_open_documents() {
        let ws = temp_ws();
        let readme = ws.join("README.md");
        let mut t = WorkspaceTools::new(
            Some(ws.clone()),
            Some(readme.clone()),
            "# Title\n\nbody with NEEDLE\n",
            CaretInfo::default(),
        );
        let ToolOutcome::Ok(out) = t
            .execute("search_files", &json!({"pattern": "NEEDLE"}))
            .await
        else {
            panic!()
        };
        assert!(out.contains("README.md:3:"), "{out}");
        let ToolOutcome::Ok(out) = t.execute("search_files", &json!({"pattern": "zzz"})).await
        else {
            panic!()
        };
        assert!(out.starts_with("No matches in"), "{out}");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn selection_and_insert_at_cursor() {
        let caret = CaretInfo {
            cursor: 4,
            cursor_line: 1,
            selection: Some(SelectionInfo {
                start: 0,
                end: 4,
                start_line: 1,
                end_line: 1,
                text: "abcd".into(),
            }),
        };
        let mut t = WorkspaceTools::new(None, None, "abcd\nefgh\n", caret);
        let ToolOutcome::Ok(out) = t.execute("get_selection", &json!({})).await else {
            panic!()
        };
        assert!(out.contains("lines 1-1") && out.contains("abcd"), "{out}");

        t.execute("insert_at_cursor", &json!({"text": "XY"})).await;
        t.execute("insert_at_cursor", &json!({"text": "Z"})).await;
        let (changes, _) = t.into_changes();
        assert_eq!(
            changes[0].after, "abcdXYZ\nefgh\n",
            "second insert follows the first"
        );
    }

    #[tokio::test]
    async fn logged_command_can_be_read_back_and_searched() {
        let ws = temp_ws();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default())
            .with_interact(auto_yes());
        // Nothing yet.
        let ToolOutcome::Ok(out) = t.execute("read_log", &json!({})).await else {
            panic!()
        };
        assert!(out.starts_with("No logs yet"), "{out}");
        // Bad names are refused before any card.
        let out = t
            .execute(
                "run_command",
                &json!({"command": "echo x", "log_name": "../x"}),
            )
            .await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("not a valid log name")),
            "{out:?}"
        );
        // A logged run, with RUST_LOG set.
        let ToolOutcome::Ok(out) = t
            .execute(
                "run_command",
                &json!({
                    "command": "for i in 1 2 3 4 5; do echo line $i; done; echo ERROR boom; echo level=$RUST_LOG",
                    "log_name": "run1",
                    "log_level": "debug"
                }),
            )
            .await
        else {
            panic!()
        };
        assert!(out.contains("saved as log `run1`"), "{out}");
        assert!(out.contains("level=debug"), "{out}");
        assert!(ws.join(".kognit/logs/run1.log").is_file());
        // Listing, tail, and a filtered search with context.
        let ToolOutcome::Ok(out) = t.execute("read_log", &json!({})).await else {
            panic!()
        };
        assert!(out.contains("run1"), "{out}");
        let ToolOutcome::Ok(out) = t
            .execute("read_log", &json!({"name": "run1", "last": 2}))
            .await
        else {
            panic!()
        };
        assert!(
            out.contains("level=debug") && out.contains("# ended: exit code 0"),
            "{out}"
        );
        assert!(!out.contains("line 1"), "{out}");
        let ToolOutcome::Ok(out) = t
            .execute(
                "read_log",
                &json!({"name": "run1", "filter": "error", "context": 1}),
            )
            .await
        else {
            panic!()
        };
        assert!(out.contains("1 match"), "{out}");
        assert!(out.contains("> [+") && out.contains("ERROR boom"), "{out}");
        assert!(
            out.contains("line 5") && out.contains("level=debug"),
            "context: {out}"
        );
        let ToolOutcome::Err(e) = t.execute("read_log", &json!({"name": "nope"})).await else {
            panic!()
        };
        assert!(e.contains("no log named"), "{e}");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn run_command_without_a_gui_is_denied() {
        let ws = temp_ws();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default());
        let out = t
            .execute("run_command", &json!({"command": "echo hi"}))
            .await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("did not allow")),
            "{out:?}"
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn run_command_runs_when_approved() {
        let ws = temp_ws();
        let (tx, mut rx) = interact::channel();
        let mut t =
            WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default()).with_interact(tx);
        // Play the GUI: approve whatever arrives.
        let approver = tokio::spawn(async move {
            if let Some(req) = rx.recv().await {
                assert!(
                    matches!(req.prompt, UserPrompt::Approve { ref detail, .. } if detail == "echo hi")
                );
                req.reply(UserReply::Approved(true));
            }
        });
        let out = t
            .execute("run_command", &json!({"command": "echo hi"}))
            .await;
        approver.await.unwrap();
        let ToolOutcome::Ok(out) = out else {
            panic!("{out:?}")
        };
        assert!(
            out.contains("[exit code 0]") && out.contains("hi\n"),
            "{out}"
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// A background command: started with approval, read while it runs
    /// (only new lines each time), and stopped.
    #[tokio::test]
    async fn background_commands_start_read_and_stop() {
        let ws = temp_ws();
        let (tx, mut rx) = interact::channel();
        let tasks = crate::tasks::Tasks::default();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default())
            .with_interact(tx)
            .with_tasks(tasks.clone());
        let approver = tokio::spawn(async move {
            while let Some(req) = rx.recv().await {
                req.reply(UserReply::Approved(true));
            }
        });
        // Prints one line, waits for a file, prints another, then sleeps.
        let cmd = "echo first; while [ ! -f go ]; do sleep 0.1; done; echo second; sleep 30";
        let out = t
            .execute(
                "start_command",
                &json!({"command": cmd, "name": "srv", "wait_secs": 1}),
            )
            .await;
        let ToolOutcome::Ok(out) = out else {
            panic!("{out:?}")
        };
        // (The status line quotes the command, which holds both words; the
        // output lines read `[+0.001s] first`.)
        assert!(
            out.contains("running for") && out.contains("] first"),
            "{out}"
        );

        // The same name cannot start twice while it runs.
        let again = t
            .execute("start_command", &json!({"command": "true", "name": "srv"}))
            .await;
        assert!(matches!(again, ToolOutcome::Err(ref e) if e.contains("still running")));

        // Only what is new comes back.
        std::fs::write(ws.join("go"), "").unwrap();
        let mut seen = String::new();
        for _ in 0..30 {
            if let ToolOutcome::Ok(o) = t
                .execute("read_command_output", &json!({"name": "srv"}))
                .await
            {
                seen = o;
                if seen.contains("] second") {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            seen.contains("] second") && !seen.contains("] first"),
            "{seen}"
        );

        let list = t.execute("read_command_output", &json!({})).await;
        assert!(matches!(list, ToolOutcome::Ok(ref o) if o.contains("`srv`")));

        let stopped = t.execute("stop_command", &json!({"name": "srv"})).await;
        let ToolOutcome::Ok(stopped) = stopped else {
            panic!("{stopped:?}")
        };
        assert!(
            stopped.contains("Stopped `srv`") && stopped.contains("stopped"),
            "{stopped}"
        );
        let missing = t.execute("stop_command", &json!({"name": "nope"})).await;
        assert!(matches!(missing, ToolOutcome::Err(ref e) if e.contains("srv")));
        approver.abort();
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// A real `cargo check` on a one-file crate with a type error: the
    /// diagnostics reach the Problems channel as well as the model.
    #[tokio::test]
    async fn diagnostics_are_published_to_the_problems_channel() {
        let ws = temp_ws();
        std::fs::write(
            ws.join("Cargo.toml"),
            "[package]\nname = \"diag_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(
            ws.join("src/main.rs"),
            "fn main() { let x: u32 = \"s\"; }\n",
        )
        .unwrap();
        let (ptx, mut prx) = tokio::sync::mpsc::unbounded_channel();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default())
            .with_interact(auto_yes())
            .with_problems(ptx);
        let ToolOutcome::Ok(out) = t.execute("get_diagnostics", &json!({})).await else {
            panic!("get_diagnostics failed")
        };
        assert!(out.contains("error"), "{out}");
        let (source, diags) = prx.try_recv().expect("problems published");
        assert!(source.starts_with("cargo check"), "{source}");
        assert!(
            diags
                .iter()
                .any(|d| d.level == "error" && d.file.ends_with("main.rs") && d.line == 1),
            "{diags:?}"
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn run_tests_needs_cargo_and_approval() {
        let ws = temp_ws();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default());
        // No Cargo.toml: explained, and nothing is asked of the user.
        let out = t.execute("run_tests", &json!({})).await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("No test command known")),
            "{out:?}"
        );
        // With one, the run still needs approval (none without a GUI).
        std::fs::write(ws.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        let out = t.execute("run_tests", &json!({"filter": "tests::a"})).await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("did not allow")),
            "{out:?}"
        );
        // A package that is not a crate name is refused before any card.
        let out = t
            .execute("run_tests", &json!({"package": "x; rm -rf /"}))
            .await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("not a crate name")),
            "{out:?}"
        );
        let out = t
            .execute("get_diagnostics", &json!({"package": "--all"}))
            .await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("not a crate name")),
            "{out:?}"
        );
        // A filter that is really a harness flag is refused before any card.
        let out = t
            .execute("run_tests", &json!({"filter": "--ignored"}))
            .await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("not a flag")),
            "{out:?}"
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// Builds and tests a real throwaway crate, so it is slow and needs cargo.
    /// Run it on purpose: `cargo test -p kognit-app -- --ignored run_tests_end_to_end`.
    /// (Adapted from the agent/acp branch.)
    #[tokio::test]
    #[ignore]
    async fn run_tests_end_to_end() {
        let ws = temp_ws();
        std::fs::write(
            ws.join("Cargo.toml"),
            "[package]\nname = \"rt_e2e\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(
            ws.join("src/lib.rs"),
            "#[test] fn passes() {}\n#[test] fn fails() { assert_eq!(1, 2, \"nope\"); }\n",
        )
        .unwrap();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default())
            .with_interact(auto_yes());
        let ToolOutcome::Ok(all) = t.execute("run_tests", &json!({})).await else {
            panic!("run_tests failed")
        };
        assert!(all.contains("1 passed, 1 failed"), "{all}");
        assert!(
            all.contains("- fails [unittests src/lib.rs] at src/lib.rs:2:"),
            "{all}"
        );
        assert!(all.contains("nope"), "{all}");
        let ToolOutcome::Ok(one) = t.execute("run_tests", &json!({"filter": "passes"})).await
        else {
            panic!("filtered run_tests failed")
        };
        assert!(one.contains("1 passed, 0 failed"), "{one}");

        // With log_name the whole run is kept for read_log.
        let ToolOutcome::Ok(logged) = t
            .execute(
                "run_tests",
                &json!({"filter": "passes", "log_name": "tests1"}),
            )
            .await
        else {
            panic!("logged run_tests failed")
        };
        assert!(logged.contains("saved as log `tests1`"), "{logged}");
        let ToolOutcome::Ok(log) = t.execute("read_log", &json!({"name": "tests1"})).await else {
            panic!("read_log failed")
        };
        assert!(log.contains("test passes ... ok"), "{log}");
        let bad = t.execute("run_tests", &json!({"log_name": "../x"})).await;
        assert!(matches!(bad, ToolOutcome::Err(ref e) if e.contains("not a valid log name")));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn test_report_text_lists_failures() {
        use crate::shell::TestFailure;
        let result = CommandResult {
            exit_code: Some(101),
            timed_out: false,
            stopped: false,
            output: "lots of log".into(),
        };
        let report = TestReport {
            passed: 5,
            failed: 1,
            ignored: 1,
            filtered_out: 0,
            suites: 2,
            failures: vec![TestFailure {
                name: "tests::adds".into(),
                suite: Some("unittests src/lib.rs".into()),
                location: Some("src/lib.rs:12:9".into()),
                message: "assertion `left == right` failed\n  left: 4\n right: 5".into(),
                output: "debug print".into(),
            }],
        };
        let text = format_test_report("cargo test", &result, &report, None);
        assert_eq!(
            text,
            "$ cargo test\n\
             [exit code 101]\n\
             5 passed, 1 failed, 1 ignored (2 test binaries)\n\
             \n\
             Failing tests:\n\
             - tests::adds [unittests src/lib.rs] at src/lib.rs:12:9\n\
             \x20   assertion `left == right` failed\n\
             \x20     left: 4\n\
             \x20    right: 5\n\
             \x20   captured output:\n\
             \x20     debug print\n\
             \n\
             Rerun one with run_tests and its name as the filter."
        );
        // A failure was found, so the raw log is not repeated.
        assert!(!text.contains("lots of log"));
    }

    #[test]
    fn test_report_text_falls_back_to_the_log_tail() {
        let result = CommandResult {
            exit_code: Some(101),
            timed_out: false,
            stopped: false,
            output: "Compiling x\nerror[E0308]: mismatched types\n --> src/lib.rs:2:5".into(),
        };
        let text = format_test_report("cargo test", &result, &TestReport::default(), None);
        assert!(text.contains("No test results found"), "{text}");
        assert!(text.ends_with("error[E0308]: mismatched types\n --> src/lib.rs:2:5"));

        // A filter that matched nothing says so.
        let ok = CommandResult {
            exit_code: Some(0),
            ..result
        };
        let report = TestReport {
            suites: 3,
            filtered_out: 40,
            ..TestReport::default()
        };
        let text = format_test_report("cargo test", &ok, &report, Some("nope"));
        assert!(
            text.contains("No test matched the filter `nope` (40 filtered out)"),
            "{text}"
        );
        assert!(!text.contains("Last lines"), "{text}");
    }

    #[tokio::test]
    async fn project_tools_are_listed_added_run_and_removed() {
        let ws = temp_ws();
        let tasks = crate::tasks::Tasks::default();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default())
            .with_interact(auto_yes())
            .with_tasks(tasks.clone());
        let ok = |out: ToolOutcome| match out {
            ToolOutcome::Ok(s) => s,
            other => panic!("{other:?}"),
        };
        // None yet; running one that does not exist says so.
        let out = ok(t.execute("project_tools", &json!({})).await);
        assert!(out.contains("no tools yet"), "{out}");
        let out = t
            .execute("run_project_tool", &json!({"name": "Say hi"}))
            .await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("no tools yet")),
            "{out:?}"
        );
        // Added (after the card), then listed with its command.
        let out = ok(t
            .execute(
                "add_project_tool",
                &json!({"name": "Say hi", "command": "echo hi from the tool"}),
            )
            .await);
        assert!(out.contains("Added `Say hi`"), "{out}");
        let out = ok(t.execute("project_tools", &json!({})).await);
        assert!(out.contains("- Say hi: `echo hi from the tool`"), "{out}");
        // Run by name (any case): a background command named by its slug,
        // whose output comes back and can be read again by that name.
        let out = ok(t
            .execute(
                "run_project_tool",
                &json!({"name": "say HI", "wait_secs": 5}),
            )
            .await);
        assert!(out.contains("Started `say-hi`"), "{out}");
        assert!(out.contains("hi from the tool"), "{out}");
        assert!(tasks.named("say-hi").is_some());
        // A bad name or command is refused before any card.
        let out = t
            .execute("add_project_tool", &json!({"name": " ", "command": "x"}))
            .await;
        assert!(matches!(out, ToolOutcome::Err(_)), "{out:?}");
        // Removed again.
        ok(t.execute("remove_project_tool", &json!({"name": "Say hi"}))
            .await);
        let out = ok(t.execute("project_tools", &json!({})).await);
        assert!(out.contains("no tools yet"), "{out}");
    }

    #[tokio::test]
    async fn code_map_answers_from_the_files_on_disk() {
        let ws = temp_ws();
        std::fs::write(ws.join("a.rs"), "pub fn helper() {}\nfn spare() {}\n").unwrap();
        std::fs::write(ws.join("b.rs"), "fn main() {\n    helper();\n}\n").unwrap();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default());
        let ask = |out: ToolOutcome| match out {
            ToolOutcome::Ok(s) => s,
            other => panic!("{other:?}"),
        };
        // No card: it only reads.
        let out = ask(t.execute("code_map", &json!({"name": "helper"})).await);
        assert!(out.contains("fn helper is defined at a.rs:1"), "{out}");
        assert!(out.contains("- b.rs: 1 (in main: 2)"), "{out}");
        let out = ask(t.execute("code_map", &json!({"unused": true})).await);
        assert!(out.contains("fn spare"), "{out}");
        assert!(!out.contains("fn helper"), "{out}");
        let out = ask(t.execute("code_map", &json!({"file": "b.rs"})).await);
        assert!(
            out.contains("Uses code from 1 file:\n- a.rs: 1 use"),
            "{out}"
        );
        let out = ask(t.execute("code_map", &json!({})).await);
        assert!(out.contains("3 definitions in 2 code files"), "{out}");
    }

    #[tokio::test]
    async fn commands_get_the_projects_env() {
        let ws = temp_ws();
        std::fs::write(
            ws.join("kognit.toml"),
            "[env]\nKOGNIT_TEST_DATA = \"${workspace}/data\"\n",
        )
        .unwrap();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default())
            .with_interact(auto_yes());
        let out = t
            .execute(
                "run_command",
                &json!({"command": "echo got=$KOGNIT_TEST_DATA"}),
            )
            .await;
        let want = format!("got={}/data", ws.display());
        assert!(
            matches!(out, ToolOutcome::Ok(ref s) if s.contains(&want)),
            "{out:?}"
        );
    }

    #[tokio::test]
    async fn run_tests_runs_the_projects_own_command() {
        let ws = temp_ws();
        // A stand-in for a project's runner: it prints the way a home-made
        // one does, and fails.
        std::fs::write(
            ws.join("kognit.toml"),
            "[test]\n\
             command = \"echo '  FAIL  the blade stays near   expected 2, got 5'; \
             echo '  3 passed, 1 failed'; exit 1\"\n\
             filter = \"echo ran {filter}; echo '1 passed'\"\n",
        )
        .unwrap();
        // The channel the Problems tab listens on.
        let (problems_tx, mut problems_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default())
            .with_interact(auto_yes())
            .with_problems(problems_tx);
        let ask = |out: ToolOutcome| match out {
            ToolOutcome::Ok(s) => s,
            other => panic!("{other:?}"),
        };
        let out = ask(t.execute("run_tests", &json!({})).await);
        assert!(out.contains("[exit code 1]\n3 passed, 1 failed"), "{out}");
        assert!(
            out.contains("Failing tests:\n- the blade stays near\n    expected 2, got 5"),
            "{out}"
        );
        // The failing test is in the Problems tab's list too.
        let (_, rows) = problems_rx.try_recv().expect("problems were published");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            rows[0].message,
            "test the blade stays near: expected 2, got 5"
        );
        // A filter goes into the project's filter command, quoted.
        let out = ask(t.execute("run_tests", &json!({"filter": "the door"})).await);
        assert!(
            out.contains("$ echo ran 'the door'; echo '1 passed'"),
            "{out}"
        );
        assert!(out.contains("[exit code 0]\n1 passed"), "{out}");
        // `package` is Cargo's.
        let out = t.execute("run_tests", &json!({"package": "core"})).await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("for Cargo workspaces")),
            "{out:?}"
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn git_fetch_and_push_report_where_the_branch_stands() {
        let ws = temp_ws();
        // A bare repository beside the workspace stands in for the remote.
        let remote = ws.with_extension("remote.git");
        let _ = std::fs::remove_dir_all(&remote);
        let sh = |dir: &Path, cmd: &str| {
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(cmd)
                .current_dir(dir)
                .output()
                .expect("sh runs");
            assert!(out.status.success(), "{cmd}: {out:?}");
        };
        sh(&ws, &format!("git init -q --bare {}", remote.display()));
        sh(
            &ws,
            "git init -q -b main && git config user.email t@t && git config user.name T \
             && git add README.md && git commit -qm one",
        );
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default())
            .with_interact(auto_yes());
        // No remote at all: nowhere to push.
        let out = t.execute("git_push", &json!({})).await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("no remote named `origin`")),
            "{out:?}"
        );
        // With a remote, the first push makes the branch there and sets
        // the upstream.
        sh(&ws, &format!("git remote add origin {}", remote.display()));
        let out = t.execute("git_push", &json!({})).await;
        assert!(
            matches!(out, ToolOutcome::Ok(ref s) if s.contains("Pushed 1 commit(s)")),
            "{out:?}"
        );
        let out = t.execute("git_push", &json!({})).await;
        assert!(
            matches!(out, ToolOutcome::Ok(ref s) if s.contains("Nothing to push")
                && s.contains("level with `origin/main`")),
            "{out:?}"
        );
        // A new commit here: one ahead after a fetch, then pushed.
        std::fs::write(ws.join("b.txt"), "b\n").unwrap();
        sh(&ws, "git add b.txt && git commit -qm two");
        let out = t.execute("git_fetch", &json!({})).await;
        assert!(
            matches!(out, ToolOutcome::Ok(ref s) if s.contains("1 commit(s) ahead of `origin/main`")),
            "{out:?}"
        );
        let out = t.execute("git_push", &json!({})).await;
        assert!(matches!(out, ToolOutcome::Ok(_)), "{out:?}");
        // The remote moves on (someone else pushed): fetch says behind,
        // and a push of a diverged branch fails without forcing.
        let other = ws.with_extension("other");
        let _ = std::fs::remove_dir_all(&other);
        sh(
            &ws,
            &format!(
                "git clone -q -b main {} {} && cd {} && git config user.email o@o \
                 && git config user.name O && echo c > c.txt && git add c.txt \
                 && git commit -qm three && git push -q",
                remote.display(),
                other.display(),
                other.display()
            ),
        );
        let out = t.execute("git_fetch", &json!({})).await;
        assert!(
            matches!(out, ToolOutcome::Ok(ref s) if s.contains("1 commit(s) behind")),
            "{out:?}"
        );
        std::fs::write(ws.join("d.txt"), "d\n").unwrap();
        sh(&ws, "git add d.txt && git commit -qm four");
        let out = t.execute("git_push", &json!({})).await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("Nothing was forced")),
            "{out:?}"
        );
        for dir in [&remote, &other] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[tokio::test]
    async fn git_commit_refuses_ai_credit_when_the_project_asks_for_none() {
        let ws = temp_ws();
        std::fs::write(ws.join("kognit.toml"), "attribution = false\n").unwrap();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default());
        let out = t
            .execute(
                "git_commit",
                &json!({
                    "message": "Tidy\n\nCo-Authored-By: Claude <noreply@anthropic.com>",
                    "paths": ["README.md"]
                }),
            )
            .await;
        assert!(
            matches!(&out, ToolOutcome::Err(e) if e.contains("asks for no attribution")),
            "{out:?}"
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn git_commit_commits_only_the_named_files_and_refuses_secrets() {
        let ws = temp_ws();
        let git = |args: &str| {
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("git {args}"))
                .current_dir(&ws)
                .output()
                .expect("git runs");
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        git("init -q && git config user.email t@t && git config user.name T");
        std::fs::write(ws.join(".gitignore"), "local.txt\n").unwrap();
        std::fs::write(ws.join("a.txt"), "a\n").unwrap();
        std::fs::write(ws.join("b.txt"), "b\n").unwrap();
        std::fs::write(ws.join("local.txt"), "s\n").unwrap();
        std::fs::write(ws.join("api.key"), "k\n").unwrap();
        git("add -- b.txt"); // staged, but not listed: must stay out
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default())
            .with_interact(auto_yes());
        // Ignored and secret-looking files are refused before any card.
        let out = t
            .execute(
                "git_commit",
                &json!({"message": "x", "paths": ["local.txt"]}),
            )
            .await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("ignored")),
            "{out:?}"
        );
        let out = t
            .execute("git_commit", &json!({"message": "x", "paths": ["api.key"]}))
            .await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("secrets")),
            "{out:?}"
        );
        // A real commit of one file.
        let ToolOutcome::Ok(out) = t
            .execute(
                "git_commit",
                &json!({"message": "Add a", "paths": ["a.txt", ".gitignore"]}),
            )
            .await
        else {
            panic!()
        };
        assert!(out.contains("Committed:") && out.contains("Add a"), "{out}");
        let shown = git("show --stat --oneline HEAD");
        assert!(
            shown.contains("a.txt") && shown.contains(".gitignore"),
            "{shown}"
        );
        assert!(
            !shown.contains("b.txt"),
            "staged-but-unlisted file leaked: {shown}"
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn fetch_url_asks_for_unknown_sites_and_never_reads_this_computer() {
        // No GUI to ask: an unknown site is declined before any request.
        let mut t = WorkspaceTools::new(None, None, "", CaretInfo::default());
        let out = t
            .execute("fetch_url", &json!({"url": "http://127.0.0.1:5719/"}))
            .await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("did not allow")),
            "{out:?}"
        );
        // Approved, the address is still refused: it is this computer.
        let mut t =
            WorkspaceTools::new(None, None, "", CaretInfo::default()).with_interact(auto_yes());
        let out = t
            .execute("fetch_url", &json!({"url": "http://localhost:5720/"}))
            .await;
        assert!(
            matches!(out, ToolOutcome::Err(ref e) if e.contains("local or private")),
            "{out:?}"
        );
        let out = t
            .execute("web_search", &json!({"query": "x", "site": "ftp"}))
            .await;
        assert!(matches!(out, ToolOutcome::Err(_)), "{out:?}");
        // A long page is cut, on a character boundary.
        let page = crate::web::Page {
            url: "https://docs.rs/x".into(),
            title: "x".into(),
            markdown: "é".repeat(MAX_PAGE_CHARS + 5),
            forms: Vec::new(),
        };
        let text = page_for_model(&page);
        assert!(
            text.starts_with("# x\n<https://docs.rs/x>"),
            "{}",
            &text[..40]
        );
        assert!(text.ends_with("[Cut: 5 more characters not shown.]"));
    }

    #[tokio::test]
    async fn git_show_and_blame_read_history() {
        let ws = temp_ws();
        let git = |args: &str| {
            std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("git {args}"))
                .current_dir(&ws)
                .output()
                .expect("git runs");
        };
        git("init -q && git config user.email t@t && git config user.name Tess");
        std::fs::write(ws.join("a.txt"), "one\ntwo\n").unwrap();
        git("add a.txt && git commit -qm 'First lines'");
        std::fs::write(ws.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        git("commit -qam 'Shout the second line'");
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default());

        // The newest commit: its message and its patch.
        let ToolOutcome::Ok(out) = t.execute("git_show", &json!({})).await else {
            panic!()
        };
        assert!(out.contains("Shout the second line"), "{out}");
        assert!(out.contains("+TWO") && out.contains("-two"), "{out}");
        // A file as it was one commit back.
        let ToolOutcome::Ok(out) = t.execute("git_show", &json!({"rev": "HEAD~1:a.txt"})).await
        else {
            panic!()
        };
        assert_eq!(out.trim(), "one\ntwo");
        // An option in disguise is refused before git runs.
        let out = t.execute("git_show", &json!({"rev": "--output=x"})).await;
        assert!(matches!(out, ToolOutcome::Err(_)), "{out:?}");
        assert!(!ws.join("x").exists());

        // Blame of line 2 names the second commit's author; line 1 the first.
        let ToolOutcome::Ok(out) = t
            .execute(
                "git_blame",
                &json!({"path": "a.txt", "start_line": 1, "end_line": 2}),
            )
            .await
        else {
            panic!()
        };
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2, "{out}");
        assert!(
            lines[0].contains("Tess") && lines[0].contains("one"),
            "{out}"
        );
        assert!(lines[1].contains("TWO"), "{out}");
        let out = t
            .execute("git_blame", &json!({"path": "a.txt", "start_line": 0}))
            .await;
        assert!(matches!(out, ToolOutcome::Err(_)), "{out:?}");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn rename_and_delete_need_approval_and_report_fs_events() {
        let ws = temp_ws();
        let readme = ws.join("README.md");
        // Without a GUI: denied, nothing happens.
        let mut t = WorkspaceTools::new(
            Some(ws.clone()),
            Some(readme.clone()),
            "# Title\n",
            CaretInfo::default(),
        );
        let out = t
            .execute(
                "rename_file",
                &json!({"from": "README.md", "to": "docs/intro.md"}),
            )
            .await;
        assert!(matches!(out, ToolOutcome::Err(_)));
        assert!(readme.exists());

        // With an approving GUI: renamed, snapshot follows, event recorded.
        let (tx, mut rx) = interact::channel();
        let mut t = WorkspaceTools::new(
            Some(ws.clone()),
            Some(readme.clone()),
            "# Title\n",
            CaretInfo::default(),
        )
        .with_interact(tx);
        let approver = tokio::spawn(async move {
            while let Some(req) = rx.recv().await {
                req.reply(UserReply::Approved(true));
            }
        });
        let out = t
            .execute(
                "rename_file",
                &json!({"from": "README.md", "to": "docs/intro.md"}),
            )
            .await;
        assert!(matches!(out, ToolOutcome::Ok(_)), "{out:?}");
        assert!(!readme.exists() && ws.join("docs/intro.md").exists());
        t.execute(
            "edit_document",
            &json!({"old_text": "Title", "new_text": "Intro"}),
        )
        .await;
        let out = t
            .execute("delete_file", &json!({"path": "docs/../README.md"}))
            .await;
        assert!(
            matches!(out, ToolOutcome::Err(_)),
            "path escape rejected: {out:?}"
        );
        let outcome = t.into_outcome();
        drop(approver);
        assert_eq!(outcome.active, Some(ws.join("docs/intro.md")));
        assert_eq!(outcome.changes.len(), 1);
        assert_eq!(outcome.changes[0].path, Some(ws.join("docs/intro.md")));
        assert!(matches!(outcome.fs_events[0], FsEvent::Renamed { .. }));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn search_finds_unsaved_buffers_and_untitled_can_be_reopened() {
        let ws = temp_ws();
        std::fs::write(ws.join("README.md"), "# Title\n").unwrap();
        let mut t = WorkspaceTools::new(
            Some(ws.clone()),
            None,
            "gamma line in untitled\n",
            CaretInfo::default(),
        );
        // A new file that only exists as a buffer.
        t.execute(
            "open_file",
            &json!({"path": "scratch/new.md", "create": true}),
        )
        .await;
        t.execute(
            "write_document",
            &json!({"content": "gamma line in new file\n"}),
        )
        .await;
        let ToolOutcome::Ok(out) = t
            .execute("search_files", &json!({"pattern": "gamma line"}))
            .await
        else {
            panic!()
        };
        assert!(out.contains("scratch/new.md:1:"), "{out}");
        assert!(out.contains("untitled:1:"), "{out}");
        // list_files mentions the unsaved buffers.
        let ToolOutcome::Ok(out) = t.execute("list_files", &json!({})).await else {
            panic!()
        };
        assert!(
            out.contains("not saved") && out.contains("scratch/new.md"),
            "{out}"
        );
        // insert_at_cursor names the way back, and open_file("untitled") is it.
        let ToolOutcome::Err(e) = t.execute("insert_at_cursor", &json!({"text": "x"})).await else {
            panic!()
        };
        assert!(e.contains("open_file(\"untitled\")"), "{e}");
        let out = t.execute("open_file", &json!({"path": "untitled"})).await;
        assert!(matches!(out, ToolOutcome::Ok(_)), "{out:?}");
        let out = t.execute("insert_at_cursor", &json!({"text": "x"})).await;
        assert!(matches!(out, ToolOutcome::Ok(_)), "{out:?}");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn replace_all_line_ranges_and_forget() {
        let ws = temp_ws();
        std::fs::write(ws.join("a.txt"), "l1\nl2\nl3\nl4\n").unwrap();
        let mut t = WorkspaceTools::new(
            Some(ws.clone()),
            None,
            "foo foo foo\n",
            CaretInfo::default(),
        );
        let out = t
            .execute(
                "edit_document",
                &json!({"old_text": "foo", "new_text": "bar", "replace_all": true}),
            )
            .await;
        assert!(
            matches!(out, ToolOutcome::Ok(ref s) if s.contains("3 occurrence")),
            "{out:?}"
        );
        let ToolOutcome::Ok(out) = t
            .execute(
                "read_file",
                &json!({"path": "a.txt", "start_line": 2, "end_line": 3}),
            )
            .await
        else {
            panic!()
        };
        assert!(
            out.contains("lines 2-3 of 4") && out.contains("2| l2") && !out.contains("l4"),
            "{out}"
        );
        t.execute("remember", &json!({"note": "the build uses fish"}))
            .await;
        t.execute("remember", &json!({"note": "tests live in tests/"}))
            .await;
        let ToolOutcome::Ok(out) = t.execute("forget", &json!({"contains": "FISH"})).await else {
            panic!()
        };
        assert!(out.starts_with("Removed 1"), "{out}");
        let ToolOutcome::Ok(mem) = t.execute("recall", &json!({})).await else {
            panic!()
        };
        assert!(!mem.contains("fish") && mem.contains("tests/"), "{mem}");
        // delete_file tells a missing file from a folder.
        std::fs::create_dir(ws.join("sub")).unwrap();
        let ToolOutcome::Err(e) = t.execute("delete_file", &json!({"path": "nope.txt"})).await
        else {
            panic!()
        };
        assert!(e.contains("does not exist"), "{e}");
        let ToolOutcome::Err(e) = t.execute("delete_file", &json!({"path": "sub"})).await else {
            panic!()
        };
        assert!(e.contains("folder"), "{e}");
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// Approve everything, like the auto-approve switch.
    fn auto_yes() -> InteractSender {
        let (tx, mut rx) = kognit_ai::interact::channel();
        tokio::spawn(async move {
            while let Some(req) = rx.recv().await {
                req.reply(UserReply::Approved(true));
            }
        });
        tx
    }

    #[tokio::test]
    async fn commands_see_pending_edits_and_the_review_is_keep_or_revert() {
        let ws = temp_ws();
        let path = ws.join("note.txt");
        std::fs::write(&path, "old\n").unwrap();
        let mut t = WorkspaceTools::new(
            Some(ws.clone()),
            Some(path.clone()),
            "old\n",
            CaretInfo::default(),
        )
        .with_interact(auto_yes());
        t.execute("write_document", &json!({"content": "new\n"}))
            .await;
        // Also a brand-new file in a folder that does not exist yet.
        t.execute(
            "open_file",
            &json!({"path": "scratch/x.txt", "create": true}),
        )
        .await;
        t.execute("write_document", &json!({"content": "x\n"}))
            .await;
        let ToolOutcome::Ok(out) = t
            .execute(
                "run_command",
                &json!({"command": "cat note.txt scratch/x.txt"}),
            )
            .await
        else {
            panic!()
        };
        assert!(
            out.starts_with("Wrote pending edits to disk first: note.txt, scratch/x.txt"),
            "{out}"
        );
        assert!(out.contains("new\nx\n"), "{out}");
        // Keep editing after the flush: the next command must see the newer
        // text (the bug an agent reported: only the first flush happened).
        t.execute("open_file", &json!({"path": "note.txt"})).await;
        t.execute("write_document", &json!({"content": "newer\n"}))
            .await;
        let ToolOutcome::Ok(out) = t
            .execute("run_command", &json!({"command": "cat note.txt"}))
            .await
        else {
            panic!()
        };
        assert!(
            out.contains("Wrote pending edits to disk first: note.txt"),
            "{out}"
        );
        assert!(
            out.contains("newer\n"),
            "second edit reached the disk: {out}"
        );
        // Unchanged since that flush: no write, no note.
        let ToolOutcome::Ok(out) = t
            .execute("run_command", &json!({"command": "cat note.txt"}))
            .await
        else {
            panic!()
        };
        assert!(!out.contains("Wrote pending edits"), "{out}");
        let (changes, _) = t.into_changes();
        assert!(changes.iter().all(|c| c.applied));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "newer\n");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn search_paging_and_brace_globs() {
        let ws = temp_ws();
        std::fs::write(ws.join("a.rs"), "hit\nhit\n").unwrap();
        std::fs::write(ws.join("b.rs"), "hit\n").unwrap();
        std::fs::write(ws.join("c.md"), "hit\n").unwrap();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "", CaretInfo::default());
        let ToolOutcome::Ok(out) = t
            .execute(
                "search_files",
                &json!({"pattern": "hit", "glob": "{a,b}.rs"}),
            )
            .await
        else {
            panic!()
        };
        assert_eq!(out.lines().count(), 3, "{out}");
        let ToolOutcome::Ok(out) = t
            .execute(
                "search_files",
                &json!({"pattern": "hit", "glob": "{a,b}.rs", "offset": 2}),
            )
            .await
        else {
            panic!()
        };
        assert_eq!(out, "b.rs:1: hit");
        let ToolOutcome::Ok(out) = t
            .execute("search_files", &json!({"pattern": "hit", "glob": "*.py"}))
            .await
        else {
            panic!()
        };
        assert!(out.starts_with("No files match the glob"), "{out}");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn list_and_read_without_a_root_explain_why() {
        let t = WorkspaceTools::new(None, None, "", CaretInfo::default());
        let ToolOutcome::Err(e) = t.list_files(&json!({})) else {
            panic!()
        };
        assert!(e.contains("Open Folder"));
    }
}
