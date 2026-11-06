//! The agent loop: ask the model, run whatever tools it asks for, ask again,
//! until it stops asking.
//!
//! ```text
//!   messages ──► provider.stream() ──► assistant message
//!                      ▲                      │
//!                      │            stop_reason == tool_use?
//!                      │                      │ yes
//!                      └── tool_result(s) ◄── executor.execute(...)
//! ```
//!
//! The loop is generic over the event type `E` so the GUI can receive its own
//! enum (`impl From<AgentEvent> for MyUiEvent`) without a forwarding task.

use std::sync::Arc;

use serde_json::Value;
use tokio::sync::mpsc;

use crate::provider::{ChatRequest, Provider, StreamEvent};
use crate::tools::{ToolExecutor, ToolOutcome};
use crate::types::{ContentBlock, Message, Role, StopReason, ToolResultContent};
use crate::{AiError, Result};

/// Marker key the provider puts in a tool input when the streamed JSON could
/// not be parsed. The loop turns it into an error result instead of running
/// the tool. See `anthropic.rs`.
pub const INVALID_JSON_KEY: &str = "INVALID_JSON";

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub system: Option<String>,
    /// Safety valve: how many model calls one user message may trigger.
    pub max_turns: usize,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            system: None,
            max_turns: 16,
        }
    }
}

/// Progress reports from the loop, in order.
#[derive(Debug, Clone)]
pub enum AgentEvent {
    /// Low-level streaming chunk (text as it is typed out, etc).
    Stream(StreamEvent),
    /// One model turn finished. The message is already appended to history.
    AssistantMessage(Message),
    /// About to run a tool.
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    /// A tool finished.
    ToolResult {
        id: String,
        name: String,
        output: String,
        is_error: bool,
        /// A picture the tool produced, saved on disk, for the transcript.
        image: Option<std::path::PathBuf>,
    },
    /// The loop is over. `history` is the full conversation to keep for next time.
    Done {
        history: Vec<Message>,
        stop_reason: StopReason,
    },
    /// The loop aborted. `history` is whatever was accumulated before the error.
    Failed {
        error: String,
        history: Vec<Message>,
    },
}

/// Drive one user request to completion.
///
/// `history` must end with a user message. Returns the full updated history on
/// success. Every event is also sent to `tx`, including the final `Done` or
/// `Failed`, so a GUI can rely on the channel alone.
pub async fn run_agent<E>(
    provider: Arc<dyn Provider>,
    config: AgentConfig,
    mut history: Vec<Message>,
    executor: &mut dyn ToolExecutor,
    tx: mpsc::UnboundedSender<E>,
) -> Result<Vec<Message>>
where
    E: From<AgentEvent> + Send + 'static,
{
    // `tx.send` only fails if the receiver was dropped (the UI went away).
    // Nothing useful to do about that, so we ignore the result everywhere.
    let emit = |ev: AgentEvent| {
        let _ = tx.send(E::from(ev));
    };

    let tools = executor.specs();

    match run_inner(&provider, &config, &mut history, executor, &tools, &emit).await {
        Ok(stop_reason) => {
            emit(AgentEvent::Done {
                history: history.clone(),
                stop_reason,
            });
            Ok(history)
        }
        Err(err) => {
            emit(AgentEvent::Failed {
                error: err.to_string(),
                history: history.clone(),
            });
            Err(err)
        }
    }
}

async fn run_inner(
    provider: &Arc<dyn Provider>,
    config: &AgentConfig,
    history: &mut Vec<Message>,
    executor: &mut dyn ToolExecutor,
    tools: &[crate::types::ToolSpec],
    emit: &(dyn Fn(AgentEvent) + Sync),
) -> Result<StopReason> {
    for _turn in 0..config.max_turns {
        // Bridge the provider's StreamEvent channel into our AgentEvent channel.
        // (A small forwarding task; it ends when the provider drops its sender.)
        let (stream_tx, mut stream_rx) = mpsc::unbounded_channel::<StreamEvent>();
        let (fwd_tx, mut fwd_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let forwarder = tokio::spawn(async move {
            while let Some(ev) = stream_rx.recv().await {
                let _ = fwd_tx.send(AgentEvent::Stream(ev));
            }
        });

        let request = ChatRequest {
            system: config.system.clone(),
            messages: history.clone(),
            tools: tools.to_vec(),
        };

        // Drive the provider and drain forwarded events concurrently.
        let response = {
            let call = provider.stream(request, Some(stream_tx));
            tokio::pin!(call);
            loop {
                tokio::select! {
                    Some(ev) = fwd_rx.recv() => emit(ev),
                    res = &mut call => break res,
                }
            }
        };
        // Flush any stragglers the select loop didn't get to.
        let _ = forwarder.await;
        while let Ok(ev) = fwd_rx.try_recv() {
            emit(ev);
        }

        let response = response?;
        history.push(response.message.clone());
        emit(AgentEvent::AssistantMessage(response.message.clone()));

        match response.stop_reason {
            StopReason::ToolUse => {}
            StopReason::Refusal => {
                return Err(AiError::Refusal {
                    category: "see stop_details".into(),
                });
            }
            StopReason::MaxTokens if response.message.tool_uses().next().is_some() => {
                // A tool call cut off mid-input would run with truncated
                // arguments. Never execute those.
                return Err(AiError::Stream(
                    "response hit max_tokens in the middle of a tool call".into(),
                ));
            }
            other => return Ok(other),
        }

        // Run every tool the model asked for and answer them all in ONE user
        // message. Splitting results across messages is a protocol error.
        let mut results = Vec::new();
        for (id, name, input) in response.message.tool_uses() {
            emit(AgentEvent::ToolCall {
                id: id.to_owned(),
                name: name.to_owned(),
                input: input.clone(),
            });

            tracing::debug!(tool = name, %input, "tool call");
            let outcome = if input.get(INVALID_JSON_KEY).is_some() {
                ToolOutcome::Err(input.to_string())
            } else {
                executor.execute(name, input).await
            };

            // `content` is what the model sees; `output` and `image` are the
            // transcript's copy (text only, plus a file path for a picture).
            let (content, output, is_error, image) = match outcome {
                ToolOutcome::Ok(s) => (ToolResultContent::Text(s.clone()), s, false, None),
                ToolOutcome::Err(s) => (ToolResultContent::Text(s.clone()), s, true, None),
                ToolOutcome::Image { text, image, file } => (
                    ToolResultContent::Blocks(vec![
                        ContentBlock::Text { text: text.clone() },
                        ContentBlock::Image { source: image },
                    ]),
                    text,
                    false,
                    file,
                ),
            };
            // Log a bounded preview; tool output can be a whole file.
            let preview: String = output.chars().take(400).collect();
            tracing::debug!(tool = name, is_error, %preview, "tool result");
            emit(AgentEvent::ToolResult {
                id: id.to_owned(),
                name: name.to_owned(),
                output,
                is_error,
                image,
            });
            results.push(ContentBlock::ToolResult {
                tool_use_id: id.to_owned(),
                content,
                is_error,
            });
        }
        history.push(Message {
            role: Role::User,
            content: results,
        });
    }

    Err(AiError::Stream(format!(
        "agent exceeded {} turns without finishing",
        config.max_turns
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ChatResponse;
    use crate::types::ToolSpec;
    use async_trait::async_trait;
    use std::sync::Mutex;

    /// A fake provider that replays scripted responses. This is how you test
    /// an agent loop without spending money.
    struct Scripted(Mutex<Vec<ChatResponse>>);

    #[async_trait]
    impl Provider for Scripted {
        fn display_name(&self) -> String {
            "scripted".into()
        }
        async fn stream(
            &self,
            _req: ChatRequest,
            _events: Option<mpsc::UnboundedSender<StreamEvent>>,
        ) -> Result<ChatResponse> {
            Ok(self.0.lock().unwrap().remove(0))
        }
    }

    struct Echo;
    #[async_trait]
    impl ToolExecutor for Echo {
        fn specs(&self) -> Vec<ToolSpec> {
            vec![ToolSpec::new(
                "echo",
                "echo",
                serde_json::json!({"type":"object"}),
            )]
        }
        async fn execute(&mut self, _name: &str, input: &Value) -> ToolOutcome {
            ToolOutcome::Ok(format!("echo:{}", input["s"].as_str().unwrap_or("")))
        }
    }

    #[tokio::test]
    async fn runs_tools_then_finishes() {
        let provider = Arc::new(Scripted(Mutex::new(vec![
            ChatResponse {
                message: Message::assistant(vec![ContentBlock::ToolUse {
                    id: "t1".into(),
                    name: "echo".into(),
                    input: serde_json::json!({"s": "hi"}),
                }]),
                stop_reason: StopReason::ToolUse,
                model: "m".into(),
            },
            ChatResponse {
                message: Message::assistant(vec![ContentBlock::Text {
                    text: "done".into(),
                }]),
                stop_reason: StopReason::EndTurn,
                model: "m".into(),
            },
        ])));
        let (tx, mut rx) = mpsc::unbounded_channel::<AgentEvent>();
        let history = run_agent(
            provider,
            AgentConfig::default(),
            vec![Message::user_text("go")],
            &mut Echo,
            tx,
        )
        .await
        .unwrap();

        // user, assistant(tool_use), user(tool_result), assistant(text)
        assert_eq!(history.len(), 4);
        assert_eq!(
            history[2].content,
            vec![ContentBlock::ToolResult {
                tool_use_id: "t1".into(),
                content: "echo:hi".into(),
                is_error: false
            }]
        );
        let mut saw_done = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, AgentEvent::Done { .. }) {
                saw_done = true;
            }
        }
        assert!(saw_done);
    }
}
