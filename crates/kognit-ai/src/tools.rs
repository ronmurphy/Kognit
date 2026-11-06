//! How the model reaches into the editor.
//!
//! `kognit-ai` does not know what a document is. The *app* implements
//! [`ToolExecutor`] and hands it to the agent loop, which calls
//! [`ToolExecutor::execute`] whenever the model asks for a tool. The results go
//! straight back to the model. This keeps the AI crate free of editor concerns
//! and lets tests use a fake executor.

use async_trait::async_trait;
use serde_json::Value;

use crate::types::{ImageSource, ToolSpec};

/// What happened when a tool ran. Errors are *reported to the model* (as a
/// `tool_result` with `is_error: true`) rather than aborting the loop, so the
/// model gets a chance to correct itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolOutcome {
    Ok(String),
    Err(String),
    /// Success with a picture the model should look at, plus a line of text
    /// about it. `file` is a copy on disk, if the tool kept one, so the GUI
    /// can show the same picture to the user.
    Image {
        text: String,
        image: ImageSource,
        file: Option<std::path::PathBuf>,
    },
}

/// `async` so a tool can wait on things (a subprocess, the user's Allow
/// click) without blocking the runtime. Purely in-memory tools just return
/// immediately; the `async` costs nothing.
#[async_trait]
pub trait ToolExecutor: Send {
    /// The tools to advertise to the model.
    fn specs(&self) -> Vec<ToolSpec>;

    /// Run `name` with the model-supplied `input`. The input has already been
    /// parsed as JSON but *not* validated against the schema, so check fields
    /// defensively and return `ToolOutcome::Err` on anything unexpected.
    async fn execute(&mut self, name: &str, input: &Value) -> ToolOutcome;
}

/// Pull a required string field out of tool input, with a helpful error.
pub fn require_str<'a>(input: &'a Value, field: &str) -> Result<&'a str, String> {
    input
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing required string field `{field}`"))
}
