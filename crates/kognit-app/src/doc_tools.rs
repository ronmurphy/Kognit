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

use kognit_ai::{require_str, ToolExecutor, ToolOutcome, ToolSpec};
use kognit_core::{Document, Edit};
use serde_json::{json, Value};

use crate::workspace::{display_rel, list_files, read_text_file, resolve_path};

/// `None` means the untitled buffer.
pub type DocKey = Option<PathBuf>;

/// A document the model changed, for the GUI to diff and review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: DocKey,
    pub before: String,
    pub after: String,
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
}

impl WorkspaceTools {
    /// `editor_doc` is the text and path of the document open in the editor.
    pub fn new(root: Option<PathBuf>, editor_path: DocKey, editor_text: &str) -> Self {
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
            order: vec![editor_path],
        }
    }

    /// Everything that changed, plus which document should be active in the
    /// editor afterwards.
    pub fn into_changes(mut self) -> (Vec<FileChange>, DocKey) {
        let mut changes = Vec::new();
        for key in self.order {
            if let Some(wd) = self.docs.remove(&key) {
                if wd.doc.text() != wd.original {
                    changes.push(FileChange {
                        path: key,
                        before: wd.original,
                        after: wd.doc.text().to_owned(),
                    });
                }
            }
        }
        (changes, self.active)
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
        ]
    }

    fn execute(&mut self, name: &str, input: &Value) -> ToolOutcome {
        match name {
            "read_document" => self.read_document(),
            "edit_document" => self.edit_document(input),
            "write_document" => self.write_document(input),
            "list_files" => self.list_files(input),
            "read_file" => self.read_file(input),
            "open_file" => self.open_file(input),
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

    #[test]
    fn edits_apply_to_snapshot_and_are_reported() {
        let mut t = WorkspaceTools::new(None, None, "fn main() {}\n");
        let out = t.execute(
            "edit_document",
            &json!({"old_text": "{}", "new_text": "{ println!(\"hi\"); }"}),
        );
        assert!(matches!(out, ToolOutcome::Ok(_)));
        let ToolOutcome::Ok(s) = t.execute("read_document", &json!({})) else {
            panic!()
        };
        assert!(s.contains("println!"));
        let (changes, active) = t.into_changes();
        assert_eq!(active, None);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].before, "fn main() {}\n");
        assert!(changes[0].after.contains("println!"));
    }

    #[test]
    fn ambiguous_edit_is_an_error_and_not_a_change() {
        let mut t = WorkspaceTools::new(None, None, "a\na\n");
        let out = t.execute("edit_document", &json!({"old_text": "a", "new_text": "b"}));
        assert!(matches!(out, ToolOutcome::Err(_)));
        assert!(t.into_changes().0.is_empty());
    }

    #[test]
    fn open_file_switches_the_active_document() {
        let ws = temp_ws();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "");
        // Editing the untitled buffer first.
        t.execute("write_document", &json!({"content": "scratch\n"}));
        // Switch to README and edit it.
        let out = t.execute("open_file", &json!({"path": "README.md"}));
        assert!(matches!(out, ToolOutcome::Ok(_)), "{out:?}");
        let out = t.execute(
            "edit_document",
            &json!({"old_text": "# Title", "new_text": "# New Title"}),
        );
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

    #[test]
    fn open_file_refuses_escapes_and_missing_files() {
        let ws = temp_ws();
        let mut t = WorkspaceTools::new(Some(ws.clone()), None, "");
        assert!(matches!(
            t.execute("open_file", &json!({"path": "../x"})),
            ToolOutcome::Err(_)
        ));
        assert!(matches!(
            t.execute("open_file", &json!({"path": "new.md"})),
            ToolOutcome::Err(_)
        ));
        assert!(matches!(
            t.execute("open_file", &json!({"path": "new.md", "create": true})),
            ToolOutcome::Ok(_)
        ));
        t.execute("write_document", &json!({"content": "fresh\n"}));
        let (changes, _) = t.into_changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].before, "");
        assert_eq!(changes[0].after, "fresh\n");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn list_and_read_without_a_root_explain_why() {
        let t = WorkspaceTools::new(None, None, "");
        let ToolOutcome::Err(e) = t.list_files(&json!({})) else {
            panic!()
        };
        assert!(e.contains("Open Folder"));
    }
}
