//! The tools Claude gets while it works on your document.
//!
//! The agent loop runs on a background thread, so it cannot touch the live
//! `Document` the GUI owns. Instead it works on a *snapshot*: a private
//! `Document` built from the editor text at the moment you pressed Send.
//! Every edit the model makes is applied to the snapshot, so the model sees its
//! own changes on the next `read_document`. When the loop ends, the GUI gets
//! the original and final texts, diffs them, and lets you accept or reject
//! each change. The editor is read-only while the agent runs, so the snapshot
//! and the real document cannot drift apart.

use kognit_ai::{require_str, ToolExecutor, ToolOutcome, ToolSpec};
use kognit_core::{Document, Edit};
use serde_json::{json, Value};

pub struct DocumentTools {
    original: String,
    doc: Document,
    title: String,
    edits: Vec<Edit>,
}

impl DocumentTools {
    pub fn new(text: &str, title: &str) -> Self {
        Self {
            original: text.to_owned(),
            doc: Document::from_text(text),
            title: title.to_owned(),
            edits: Vec::new(),
        }
    }

    /// `(before, after)` if the model changed anything, else `None`.
    pub fn into_change(self) -> Option<(String, String)> {
        if self.edits.is_empty() || self.doc.text() == self.original {
            None
        } else {
            Some((self.original, self.doc.text().to_owned()))
        }
    }

    fn read_document(&self) -> ToolOutcome {
        let text = self.doc.text();
        ToolOutcome::Ok(format!(
            "File: {}\nLines: {}\nChars: {}\n-----\n{}",
            self.title,
            text.lines().count(),
            self.doc.char_len(),
            text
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
        let edit = match self.doc.find_replace_edit(old, new) {
            Ok(e) => e,
            Err(e) => {
                return ToolOutcome::Err(format!(
                    "{e}. Call read_document to see the current text, then pass a \
                     larger, unique old_text."
                ))
            }
        };
        if let Err(e) = self.doc.apply(&edit) {
            return ToolOutcome::Err(e.to_string());
        }
        self.edits.push(edit);
        ToolOutcome::Ok(format!(
            "Replaced {} chars with {} chars. Document is now {} lines.",
            old.chars().count(),
            new.chars().count(),
            self.doc.text().lines().count()
        ))
    }

    fn write_document(&mut self, input: &Value) -> ToolOutcome {
        let content = match require_str(input, "content") {
            Ok(s) => s,
            Err(e) => return ToolOutcome::Err(e),
        };
        let edit = Edit::replace_all(self.doc.char_len(), content);
        if let Err(e) = self.doc.apply(&edit) {
            return ToolOutcome::Err(e.to_string());
        }
        self.edits.push(edit);
        ToolOutcome::Ok(format!(
            "Document replaced. It is now {} lines.",
            content.lines().count()
        ))
    }
}

impl ToolExecutor for DocumentTools {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![
            ToolSpec::new(
                "read_document",
                "Read the full current text of the document open in the editor. \
                 Call this before editing whenever you have not seen the text yet, \
                 or after your own edits if you need to see the result.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            ToolSpec::new(
                "edit_document",
                "Replace one exact occurrence of `old_text` with `new_text` in the \
                 document. `old_text` must match exactly once; include a few lines of \
                 surrounding context to make it unique. Prefer several small edits \
                 over one huge one. Use this for all changes to existing text.",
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
                "Replace the ENTIRE document with `content`. Only use this for an \
                 empty/new document or when the user asks for a complete rewrite. \
                 For anything else use edit_document.",
                json!({
                    "type": "object",
                    "properties": {
                        "content": { "type": "string", "description": "The complete new document text." }
                    },
                    "required": ["content"],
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
            other => ToolOutcome::Err(format!("unknown tool `{other}`")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_apply_to_snapshot_and_are_recorded() {
        let mut t = DocumentTools::new("fn main() {}\n", "main.rs");
        let out = t.execute(
            "edit_document",
            &json!({"old_text": "{}", "new_text": "{ println!(\"hi\"); }"}),
        );
        assert!(matches!(out, ToolOutcome::Ok(_)));
        let out = t.execute("read_document", &json!({}));
        let ToolOutcome::Ok(s) = out else { panic!() };
        assert!(s.contains("println!"));
        let (before, after) = t.into_change().expect("there was a change");
        assert_eq!(before, "fn main() {}\n");
        assert!(after.contains("println!"));
    }

    #[test]
    fn ambiguous_edit_is_an_error_for_the_model() {
        let mut t = DocumentTools::new("a\na\n", "x.txt");
        let out = t.execute("edit_document", &json!({"old_text": "a", "new_text": "b"}));
        assert!(matches!(out, ToolOutcome::Err(_)));
        assert!(t.into_change().is_none(), "a failed edit is not a change");
    }
}
