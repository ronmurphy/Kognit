//! The `Provider` trait: the one seam between Kognit and any particular LLM.

use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::types::{Message, ModelInfo, StopReason, ToolSpec};
use crate::Result;

/// Fine-grained events emitted while a response streams in.
///
/// The GUI uses these to show text as it arrives. The agent loop uses the
/// final [`Message`] returned by [`Provider::stream`] to decide what to do
/// next, so consumers can ignore events entirely if they only want the result.
#[derive(Debug, Clone)]
pub enum StreamEvent {
    /// A chunk of assistant text.
    TextDelta(String),
    /// A chunk of (summarised) model reasoning, if the provider exposes it.
    ThinkingDelta(String),
    /// The model started a tool call. Input arrives later as JSON fragments.
    ToolUseStart { id: String, name: String },
    /// A fragment of the tool call's JSON input.
    ToolInputDelta(String),
    /// Token accounting, when the provider reports it.
    Usage {
        input_tokens: u64,
        output_tokens: u64,
    },
}

/// A request to the model.
#[derive(Debug, Clone, Default)]
pub struct ChatRequest {
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
}

/// The completed response.
#[derive(Debug, Clone)]
pub struct ChatResponse {
    pub message: Message,
    pub stop_reason: StopReason,
    /// Which model actually answered (can differ from the one requested if the
    /// provider fell back to another model).
    pub model: String,
}

/// Anything that can turn a conversation into a streamed reply.
///
/// `Send + Sync` because the provider is shared across a background task.
/// `async_trait` rewrites `async fn` into a boxed future so this trait can be
/// used as `Arc<dyn Provider>`.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Human-readable name for the UI, e.g. "Claude (claude-opus-5-5)".
    fn display_name(&self) -> String;

    /// Send `request`, forwarding events to `events` as they arrive, and return
    /// the full message when the stream ends.
    ///
    /// `events` may be `None` when the caller only wants the final message.
    async fn stream(
        &self,
        request: ChatRequest,
        events: Option<mpsc::UnboundedSender<StreamEvent>>,
    ) -> Result<ChatResponse>;

    /// Models this provider can run. Default: none known (the UI then shows
    /// only the configured model). A default method body in a trait is how
    /// Rust lets implementors opt out of a feature.
    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        Ok(Vec::new())
    }
}
