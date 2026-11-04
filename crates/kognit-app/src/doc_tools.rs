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
use kognit_ai::{require_str, ToolExecutor, ToolOutcome, ToolSpec};
use kognit_core::{Document, Edit};
use serde_json::{json, Value};

use crate::shell::{detect_checker, parse_diagnostics, run_shell, shell_quote};

use crate::workspace::{
    append_memory, display_rel, list_files, load_memory, read_text_file, resolve_path,
    search_files, MAX_HITS_PER_FILE, MAX_SEARCH_HITS, MEMORY_FILE,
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
}

const MAX_GIT_LOG: u64 = 50;

const DEFAULT_COMMAND_TIMEOUT: u64 = 120;
const MAX_COMMAND_TIMEOUT: u64 = 600;
const MAX_DIAGNOSTICS: usize = 60;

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
        }
    }

    /// Mirror command output to the GUI's terminal panel.
    pub fn with_output_log(mut self, tx: tokio::sync::mpsc::UnboundedSender<String>) -> Self {
        self.output_log = Some(tx);
        self
    }

    fn log_output(&self, text: String) {
        if let Some(tx) = &self.output_log {
            let _ = tx.send(text);
        }
    }

    /// Connect the GUI channel used for approvals and questions.
    pub fn with_interact(mut self, tx: InteractSender) -> Self {
        self.interact = Some(tx);
        self
    }

    async fn approved(&self, action: &str, detail: &str) -> bool {
        match &self.interact {
            Some(tx) => interact::approve(tx, action, detail, detail).await,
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
                    changes.push(FileChange {
                        path: key,
                        before: wd.original,
                        after: wd.doc.text().to_owned(),
                        applied: false,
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

    /// Run a read-only git command in the workspace. No approval needed.
    async fn git(&self, args: &str) -> ToolOutcome {
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        match run_shell(&root, &format!("git {args}"), Duration::from_secs(60)).await {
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
        let wd = self.active_doc();
        let edit = match wd.doc.find_replace_edit(old, new) {
            Ok(e) => e,
            Err(e) => {
                return ToolOutcome::Err(format!(
                    "{e}. Call read_document to see the current text, then pass a \
                     larger, unique old_text."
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
        match list_files(root, subdir) {
            Ok(files) if files.is_empty() => ToolOutcome::Ok("(no files)".into()),
            Ok(files) => ToolOutcome::Ok(files.join("\n")),
            Err(e) => ToolOutcome::Err(e),
        }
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
        if let Some(wd) = self.docs.get(&Some(path.clone())) {
            return ToolOutcome::Ok(format!(
                "File: {rel} (open, may include your unsaved edits)\n-----\n{}",
                wd.doc.text()
            ));
        }
        match read_text_file(&path) {
            Ok(text) => ToolOutcome::Ok(format!("File: {rel}\n-----\n{text}")),
            Err(e) => ToolOutcome::Err(e),
        }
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
                    "`{rel}` does not exist. Pass create: true to start a new file."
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
        ToolOutcome::Ok(format!(
            "Now editing {rel} ({} lines). read_document / edit_document / \
             write_document apply to it.",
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
        // Open documents are searched from memory so unsaved edits count.
        let override_text = |p: &Path| {
            self.docs
                .get(&Some(p.to_path_buf()))
                .map(|wd| wd.doc.text().to_owned())
        };
        match search_files(root, pattern, glob, ci, &override_text) {
            Ok((hits, _)) if hits.is_empty() => ToolOutcome::Ok("No matches.".into()),
            Ok((hits, truncated)) => {
                let mut out: Vec<String> = hits
                    .iter()
                    .map(|h| format!("{}:{}: {}", h.path, h.line, h.text))
                    .collect();
                if truncated {
                    out.push(format!(
                        "... (capped at {MAX_HITS_PER_FILE} per file / {MAX_SEARCH_HITS} total; \
                         narrow the pattern or add a glob)"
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
            return ToolOutcome::Err(
                "The cursor is in the editor's original document, but the active document \
                 is a different file. Use edit_document, or open_file the original first."
                    .into(),
            );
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

        if !self.approved("Run command", &command).await {
            return ToolOutcome::Err(
                "The user did not allow this command. Ask them, or try another approach.".into(),
            );
        }
        self.fs_events.push(FsEvent::CommandRan);
        match run_shell(&root, &command, Duration::from_secs(secs)).await {
            Ok(r) => {
                let status = match (r.timed_out, r.exit_code) {
                    (true, _) => "timed out".to_owned(),
                    (false, Some(c)) => format!("exit code {c}"),
                    (false, None) => "killed by signal".to_owned(),
                };
                self.log_output(format!("$ {command}\n{}\n[{status}]\n\n", r.output));
                ToolOutcome::Ok(format!("$ {command}\n[{status}]\n{}", r.output))
            }
            Err(e) => ToolOutcome::Err(e),
        }
    }

    async fn get_diagnostics(&mut self) -> ToolOutcome {
        let root = match self.root() {
            Ok(r) => r.to_path_buf(),
            Err(e) => return ToolOutcome::Err(e),
        };
        let Some((kind, command)) = detect_checker(&root) else {
            return ToolOutcome::Err(
                "No supported project found (looked for Cargo.toml or tsconfig.json). \
                 Use run_command with the project's own checker."
                    .into(),
            );
        };
        if !self.approved("Check the project", &command).await {
            return ToolOutcome::Err("The user did not allow running the checker.".into());
        }
        let result =
            match run_shell(&root, &command, Duration::from_secs(MAX_COMMAND_TIMEOUT)).await {
                Ok(r) => r,
                Err(e) => return ToolOutcome::Err(e),
            };
        self.log_output(format!(
            "$ {command}\n{}\n[exit code {:?}]\n\n",
            result.output, result.exit_code
        ));
        let diags = parse_diagnostics(&result.output);
        let errors = diags.iter().filter(|d| d.level == "error").count();
        let warnings = diags.len() - errors;
        if diags.is_empty() {
            return ToolOutcome::Ok(match result.exit_code {
                Some(0) => format!("{kind}: no errors or warnings."),
                _ => format!(
                    "{kind} exited with {:?} but produced no parseable diagnostics. Raw output:\n{}",
                    result.exit_code, result.output
                ),
            });
        }
        let mut lines = vec![format!("{kind}: {errors} error(s), {warnings} warning(s)")];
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

    async fn git_status(&self) -> ToolOutcome {
        self.git("status --porcelain=v1 --branch").await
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
        if !path.is_file() {
            return ToolOutcome::Err(format!("`{rel}` is not a file (folders cannot be deleted)"));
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
                        "old_text": { "type": "string", "description": "Exact text to find. Must occur exactly once." },
                        "new_text": { "type": "string", "description": "Replacement text. May be empty to delete." }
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
                 file, use open_file instead.",
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path relative to the workspace root, e.g. src/main.rs" }
                    },
                    "required": ["path"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "open_file",
                "Make a workspace file the active document so you can read and edit it; \
                 the editor will switch to it. Call this when the user asks you to \
                 change a file other than the one currently open. Set create: true to \
                 start a new file that does not exist yet.",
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
                 with their unsaved edits.",
                json!({
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Rust-flavoured regex, e.g. fn\\s+main or TODO" },
                        "glob": { "type": "string", "description": "Optional file filter like *.rs or src/**/*.md" },
                        "case_insensitive": { "type": "boolean", "description": "Default false." }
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
                 similar.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            ToolSpec::new(
                "insert_at_cursor",
                "Insert text at the user's cursor position in the editor's document. Use \
                 it when the user asks to add something 'here'. For changes elsewhere \
                 use edit_document.",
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
                 commands purposeful (build, test, list, grep). Never use it to read or \
                 send secrets. Prefer get_diagnostics for compile errors.",
                json!({
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "The command line, run with sh -c in the workspace root." },
                        "timeout_secs": { "type": "integer", "description": "Default 120, max 600." }
                    },
                    "required": ["command"],
                    "additionalProperties": false
                }),
            ),
            ToolSpec::new(
                "get_diagnostics",
                "Compile-check the project and return errors and warnings as \
                 file:line:col: level: message. Detects Cargo (cargo check) or \
                 TypeScript (tsc) projects. Call it after making code changes to \
                 confirm they compile, and when the user asks to fix the build.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            ToolSpec::new(
                "git_status",
                "Show the git status of the workspace (branch and changed files, \
                 porcelain format). Read-only.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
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
                 cannot be deleted.",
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
                "recall",
                "Read the project memory file (.kognit/memory.md). It is also included \
                 in your instructions at the start of a conversation; call this if you \
                 need to re-read it after saving notes.",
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
            "get_diagnostics" => self.get_diagnostics().await,
            "ask_user" => self.ask_user(input).await,
            "remember" => self.remember(input),
            "recall" => self.recall(),
            "git_status" => self.git_status().await,
            "git_diff" => self.git_diff(input).await,
            "git_log" => self.git_log(input).await,
            "rename_file" => self.rename_file(input).await,
            "delete_file" => self.delete_file(input).await,
            other => ToolOutcome::Err(format!("unknown tool `{other}`")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn rand_suffix() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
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
        assert_eq!(out, "No matches.");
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

    #[test]
    fn list_and_read_without_a_root_explain_why() {
        let t = WorkspaceTools::new(None, None, "", CaretInfo::default());
        let ToolOutcome::Err(e) = t.list_files(&json!({})) else {
            panic!()
        };
        assert!(e.contains("Open Folder"));
    }
}
