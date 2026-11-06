//! # kognit-ai
//!
//! Everything that talks to a language model.
//!
//! - [`types`]     - provider-neutral message/content/tool types (serde-serialisable).
//! - [`provider`]  - the [`Provider`] trait: "stream a reply to these messages".
//! - [`anthropic`] - the Claude implementation over the Messages API (raw HTTP + SSE).
//! - [`agent`]     - the tool loop: call model -> run tools -> call model again...
//! - [`tools`]     - the [`ToolExecutor`] trait the app implements to expose editor
//!   operations (read document, edit document) to the model.
//! - [`interact`]  - mid-run questions to the user (approvals, clarifications).
//!
//! Design rule: this crate never touches the GUI. It reports progress through
//! a channel of [`AgentEvent`]s and the GUI decides how to draw them.

pub mod agent;
pub mod anthropic;
pub mod interact;
pub mod provider;
pub mod tools;
pub mod types;

pub use agent::{run_agent, AgentConfig, AgentEvent};
pub use anthropic::{AnthropicConfig, AnthropicProvider};
pub use interact::{InteractReceiver, InteractSender, UserPrompt, UserReply, UserRequest};
pub use provider::{Provider, StreamEvent};
pub use tools::{require_str, ToolExecutor, ToolOutcome};
pub use types::{
    ContentBlock, ImageSource, Message, ModelInfo, Role, StopReason, ToolResultContent, ToolSpec,
};

/// Errors from the AI layer. `thiserror` writes the `Display` and `Error`
/// impls for us from the `#[error(...)]` attributes.
#[derive(Debug, thiserror::Error)]
pub enum AiError {
    #[error("no API key configured (set ANTHROPIC_API_KEY or add one in Settings)")]
    MissingApiKey,
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("API returned {status}: {body}")]
    Api { status: u16, body: String },
    #[error("bad JSON from API: {0}")]
    Json(#[from] serde_json::Error),
    #[error("stream ended unexpectedly: {0}")]
    Stream(String),
    #[error("the model declined this request ({category})")]
    Refusal { category: String },
    #[error("tool `{name}` returned invalid input JSON: {raw}")]
    BadToolInput { name: String, raw: String },
}

pub type Result<T> = std::result::Result<T, AiError>;
