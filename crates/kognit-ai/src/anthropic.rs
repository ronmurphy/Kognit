//! Claude via the Anthropic Messages API, over raw HTTP with Server-Sent Events.
//!
//! There is no official Rust SDK, so this file *is* the SDK: it builds the
//! request body, sends it with `reqwest`, and parses the SSE stream by hand.
//! The wire format is documented at
//! <https://platform.claude.com/docs/en/api/messages>.

use async_trait::async_trait;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::agent::INVALID_JSON_KEY;
use crate::provider::{ChatRequest, ChatResponse, Provider, StreamEvent};
use crate::types::{ContentBlock, Message, ModelInfo, Role, StopReason};
use crate::{AiError, Result};

pub const DEFAULT_MODEL: &str = "claude-opus-5-5";
pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
const API_VERSION: &str = "2026-10-21";

#[derive(Debug, Clone)]
pub struct AnthropicConfig {
    pub api_key: String,
    pub model: String,
    pub base_url: String,
    /// Streaming requests can afford a large ceiling; hitting it truncates
    /// the reply mid-thought, so err high.
    pub max_tokens: u32,
    /// "low" | "medium" | "high" | "xhigh" | "max". Controls how hard the model
    /// thinks. Current Opus models default to "medium" when omitted.
    pub effort: String,
    /// Ask for a readable summary of the model's reasoning. Costs nothing
    /// extra (thinking happens either way); it only changes what is returned.
    pub show_thinking: bool,
    /// Opt in to server-side fallback: if a safety classifier declines the
    /// request, the API re-runs it on another model inside the same call.
    pub refusal_fallback: bool,
}

impl AnthropicConfig {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            model: DEFAULT_MODEL.to_owned(),
            base_url: DEFAULT_BASE_URL.to_owned(),
            max_tokens: 64_000,
            effort: "high".to_owned(),
            show_thinking: true,
            refusal_fallback: true,
        }
    }
}

pub struct AnthropicProvider {
    config: AnthropicConfig,
    http: reqwest::Client,
}

impl AnthropicProvider {
    pub fn new(config: AnthropicConfig) -> Result<Self> {
        if config.api_key.trim().is_empty() {
            return Err(AiError::MissingApiKey);
        }
        let http = reqwest::Client::builder()
            // No overall timeout: long replies legitimately take minutes.
            // Connect timeout keeps a dead network from hanging forever.
            .connect_timeout(std::time::Duration::from_secs(20))
            .build()?;
        Ok(Self { config, http })
    }

    fn build_body(&self, request: &ChatRequest) -> Value {
        let mut body = json!({
            "model": self.config.model,
            "max_tokens": self.config.max_tokens,
            "stream": true,
            "messages": request.messages,
            "output_config": { "effort": self.config.effort },
        });
        if let Some(system) = &request.system {
            // A cache breakpoint on the system prompt caches everything before
            // it in the request (tools + system), so later turns in the same
            // conversation re-read that prefix at a fraction of the price.
            // The prefix must be byte-identical between turns to hit.
            body["system"] = json!([{
                "type": "text",
                "text": system,
                "cache_control": { "type": "ephemeral" }
            }]);
        }
        if self.config.show_thinking {
            // Thinking is always on for current models; "adaptive" is the
            // only accepted shape. `display` just controls what we see.
            body["thinking"] = json!({ "type": "adaptive", "display": "summarized" });
        }
        if !request.tools.is_empty() {
            let tools: Vec<Value> = request
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.input_schema,
                        // Stream large tool inputs (file contents) as they are
                        // generated instead of after the server buffers them.
                        // The cost: the JSON may be invalid, so we validate.
                        "eager_input_streaming": true,
                    })
                })
                .collect();
            body["tools"] = json!(tools);
        }
        if self.config.refusal_fallback {
            body["fallbacks"] = json!("default");
        }
        body
    }
}

/// Parse the body of `GET /v1/models`: `{"data": [{"id": .., "display_name": ..}, ..]}`.
pub fn parse_models(body: &Value) -> Vec<ModelInfo> {
    body["data"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|m| serde_json::from_value::<ModelInfo>(m.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

#[async_trait]
impl Provider for AnthropicProvider {
    fn display_name(&self) -> String {
        format!("Claude ({})", self.config.model)
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let url = format!(
            "{}/v1/models?limit=100",
            self.config.base_url.trim_end_matches('/')
        );
        let resp = self
            .http
            .get(&url)
            .header("x-api-key", &self.config.api_key)
            .header("anthropic-version", API_VERSION)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(AiError::Api {
                status: status.as_u16(),
                body: resp.text().await.unwrap_or_default(),
            });
        }
        let body: Value = resp.json().await?;
        Ok(parse_models(&body))
    }

    async fn stream(
        &self,
        request: ChatRequest,
        events: Option<mpsc::UnboundedSender<StreamEvent>>,
    ) -> Result<ChatResponse> {
        let body = self.build_body(&request);
        let url = format!("{}/v1/messages", self.config.base_url.trim_end_matches('/'));

        let mut req = self
            .http
            .post(&url)
            .header("content-type", "application/json")
            .header("x-api-key", &self.config.api_key)
            .header("anthropic-version", API_VERSION)
            .json(&body);
        if self.config.refusal_fallback {
            req = req.header("anthropic-beta", "server-side-fallback-2026-07-01");
        }

        let resp = req.send().await?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(AiError::Api {
                status: status.as_u16(),
                body: text,
            });
        }

        // --- Read the SSE stream -------------------------------------------
        // SSE is newline-delimited text: `event: name` / `data: json` lines,
        // with a blank line between events. Chunks from the network can split
        // anywhere (even inside a UTF-8 character), so we buffer raw bytes and
        // only parse once we see the "\n\n" that ends an event.
        let mut assembler = MessageAssembler::new(events);
        let mut buf: Vec<u8> = Vec::new();
        let mut byte_stream = resp.bytes_stream();

        while let Some(chunk) = byte_stream.next().await {
            let chunk = chunk?;
            buf.extend_from_slice(&chunk);
            while let Some(pos) = find_event_end(&buf) {
                let event_bytes: Vec<u8> = buf.drain(..pos + 2).collect();
                let event_text = String::from_utf8_lossy(&event_bytes);
                for line in event_text.lines() {
                    if let Some(data) = line.strip_prefix("data:") {
                        let data = data.trim_start();
                        if data.is_empty() {
                            continue;
                        }
                        let value: Value = serde_json::from_str(data)?;
                        assembler.handle(value)?;
                    }
                }
            }
            if assembler.finished {
                break;
            }
        }

        assembler.finish()
    }
}

/// Index just past the first `\n\n` in `buf`, if any. (`\r\n\r\n` is also valid
/// SSE but the Anthropic API uses bare `\n`.)
fn find_event_end(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|w| w == b"\n\n")
}

/// Rebuilds a complete `Message` from the stream of deltas.
///
/// Content blocks arrive by index: `content_block_start` opens one,
/// `content_block_delta` appends to it, `content_block_stop` closes it.
struct MessageAssembler {
    events: Option<mpsc::UnboundedSender<StreamEvent>>,
    blocks: Vec<PartialBlock>,
    stop_reason: Option<StopReason>,
    stop_category: Option<String>,
    model: String,
    input_tokens: u64,
    output_tokens: u64,
    finished: bool,
}

#[derive(Debug)]
enum PartialBlock {
    Text(String),
    ToolUse {
        id: String,
        name: String,
        json: String,
    },
    Thinking {
        text: String,
        signature: String,
    },
    Other(Value),
}

// Small typed views of the pieces of the SSE payload we care about. Using
// `#[derive(Deserialize)]` structs for the *shape* and `Value` for the parts we
// pass through untouched is a common Rust pattern for talking to JSON APIs.
#[derive(Deserialize)]
struct Delta {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    partial_json: String,
    #[serde(default)]
    thinking: String,
    #[serde(default)]
    signature: String,
}

impl MessageAssembler {
    fn new(events: Option<mpsc::UnboundedSender<StreamEvent>>) -> Self {
        Self {
            events,
            blocks: Vec::new(),
            stop_reason: None,
            stop_category: None,
            model: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            finished: false,
        }
    }

    fn emit(&self, ev: StreamEvent) {
        if let Some(tx) = &self.events {
            let _ = tx.send(ev);
        }
    }

    fn block_mut(&mut self, index: usize) -> Result<&mut PartialBlock> {
        self.blocks
            .get_mut(index)
            .ok_or_else(|| AiError::Stream(format!("delta for unknown block index {index}")))
    }

    fn handle(&mut self, v: Value) -> Result<()> {
        let kind = v["type"].as_str().unwrap_or_default();
        match kind {
            "message_start" => {
                let msg = &v["message"];
                self.model = msg["model"].as_str().unwrap_or_default().to_owned();
                self.input_tokens = msg["usage"]["input_tokens"].as_u64().unwrap_or(0);
            }
            "content_block_start" => {
                let index = v["index"].as_u64().unwrap_or(0) as usize;
                let cb = &v["content_block"];
                let block = match cb["type"].as_str().unwrap_or_default() {
                    "text" => {
                        PartialBlock::Text(cb["text"].as_str().unwrap_or_default().to_owned())
                    }
                    "tool_use" => {
                        let id = cb["id"].as_str().unwrap_or_default().to_owned();
                        let name = cb["name"].as_str().unwrap_or_default().to_owned();
                        self.emit(StreamEvent::ToolUseStart {
                            id: id.clone(),
                            name: name.clone(),
                        });
                        PartialBlock::ToolUse {
                            id,
                            name,
                            json: String::new(),
                        }
                    }
                    "thinking" => PartialBlock::Thinking {
                        text: cb["thinking"].as_str().unwrap_or_default().to_owned(),
                        signature: String::new(),
                    },
                    _ => PartialBlock::Other(cb.clone()),
                };
                // Blocks normally arrive in order, but be tolerant of gaps.
                while self.blocks.len() < index {
                    self.blocks.push(PartialBlock::Other(Value::Null));
                }
                if index < self.blocks.len() {
                    self.blocks[index] = block;
                } else {
                    self.blocks.push(block);
                }
            }
            "content_block_delta" => {
                let index = v["index"].as_u64().unwrap_or(0) as usize;
                let delta: Delta = serde_json::from_value(v["delta"].clone())?;
                let ev = match (self.block_mut(index)?, delta.kind.as_str()) {
                    (PartialBlock::Text(s), "text_delta") => {
                        s.push_str(&delta.text);
                        Some(StreamEvent::TextDelta(delta.text))
                    }
                    (PartialBlock::ToolUse { json, .. }, "input_json_delta") => {
                        json.push_str(&delta.partial_json);
                        Some(StreamEvent::ToolInputDelta(delta.partial_json))
                    }
                    (PartialBlock::Thinking { text, .. }, "thinking_delta") => {
                        text.push_str(&delta.thinking);
                        Some(StreamEvent::ThinkingDelta(delta.thinking))
                    }
                    (PartialBlock::Thinking { signature, .. }, "signature_delta") => {
                        signature.push_str(&delta.signature);
                        None
                    }
                    _ => None,
                };
                if let Some(ev) = ev {
                    self.emit(ev);
                }
            }
            "content_block_stop" => {}
            "message_delta" => {
                if let Some(sr) = v["delta"]["stop_reason"].as_str() {
                    self.stop_reason = serde_json::from_value(json!(sr)).ok();
                }
                if let Some(cat) = v["delta"]["stop_details"]["category"].as_str() {
                    self.stop_category = Some(cat.to_owned());
                }
                if let Some(out) = v["usage"]["output_tokens"].as_u64() {
                    self.output_tokens = out;
                }
            }
            "message_stop" => {
                self.finished = true;
                self.emit(StreamEvent::Usage {
                    input_tokens: self.input_tokens,
                    output_tokens: self.output_tokens,
                });
            }
            "error" => {
                return Err(AiError::Api {
                    status: 0,
                    body: v["error"].to_string(),
                });
            }
            // "ping" and anything new: ignore.
            _ => {}
        }
        Ok(())
    }

    fn finish(self) -> Result<ChatResponse> {
        if !self.finished {
            return Err(AiError::Stream(
                "connection closed before message_stop".into(),
            ));
        }
        let stop_reason = self.stop_reason.unwrap_or(StopReason::Other);
        if stop_reason == StopReason::Refusal {
            return Err(AiError::Refusal {
                category: self.stop_category.unwrap_or_else(|| "unknown".into()),
            });
        }

        let content = self
            .blocks
            .into_iter()
            .filter_map(|b| match b {
                PartialBlock::Text(text) => Some(ContentBlock::Text { text }),
                PartialBlock::ToolUse {
                    id,
                    name,
                    json: raw,
                } => {
                    // Empty input means a tool with no arguments.
                    let input = if raw.trim().is_empty() {
                        json!({})
                    } else {
                        // Strict parse. With eager streaming the server did
                        // not validate this for us; if it is broken we hand
                        // the model an error result rather than guessing.
                        serde_json::from_str::<Value>(&raw)
                            .unwrap_or_else(|_| json!({ INVALID_JSON_KEY: raw }))
                    };
                    Some(ContentBlock::ToolUse { id, name, input })
                }
                PartialBlock::Thinking { text, signature } => Some(ContentBlock::Thinking {
                    thinking: text,
                    rest: json!({ "signature": signature }),
                }),
                PartialBlock::Other(Value::Null) => None,
                PartialBlock::Other(_) => Some(ContentBlock::Unknown),
            })
            // Unknown blocks can't be echoed back faithfully; drop them.
            .filter(|b| *b != ContentBlock::Unknown)
            .collect();

        Ok(ChatResponse {
            message: Message {
                role: Role::Assistant,
                content,
            },
            stop_reason,
            model: self.model,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(assembler: &mut MessageAssembler, lines: &[&str]) {
        for l in lines {
            assembler.handle(serde_json::from_str(l).unwrap()).unwrap();
        }
    }

    #[test]
    fn assembles_text_and_tool_use() {
        let mut a = MessageAssembler::new(None);
        feed(
            &mut a,
            &[
                r#"{"type":"message_start","message":{"model":"claude-opus-5-5","usage":{"input_tokens":10}}}"#,
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}}"#,
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}}"#,
                r#"{"type":"content_block_stop","index":0}"#,
                r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"t1","name":"edit","input":{}}}"#,
                r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"a\":"}}"#,
                r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"1}"}}"#,
                r#"{"type":"content_block_stop","index":1}"#,
                r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
                r#"{"type":"message_stop"}"#,
            ],
        );
        let resp = a.finish().unwrap();
        assert_eq!(resp.stop_reason, StopReason::ToolUse);
        assert_eq!(resp.model, "claude-opus-5-5");
        assert_eq!(
            resp.message.content,
            vec![
                ContentBlock::Text {
                    text: "Hello".into()
                },
                ContentBlock::ToolUse {
                    id: "t1".into(),
                    name: "edit".into(),
                    input: json!({"a": 1})
                },
            ]
        );
    }

    #[test]
    fn broken_tool_json_is_flagged_not_guessed() {
        let mut a = MessageAssembler::new(None);
        feed(
            &mut a,
            &[
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t1","name":"edit","input":{}}}"#,
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"a\": oops"}}"#,
                r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{}}"#,
                r#"{"type":"message_stop"}"#,
            ],
        );
        let resp = a.finish().unwrap();
        let (_, _, input) = resp.message.tool_uses().next().unwrap();
        assert!(input.get(INVALID_JSON_KEY).is_some());
    }

    #[test]
    fn parses_model_list() {
        let body = json!({"data": [
            {"id": "claude-opus-5-5", "display_name": "Claude Opus 5.5", "type": "model"},
            {"id": "claude-haiku-5-5"}
        ], "has_more": false});
        let models = parse_models(&body);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].display_name, "Claude Opus 5.5");
        assert_eq!(models[1].id, "claude-haiku-5-5");
        assert!(parse_models(&json!({})).is_empty());
    }

    #[test]
    fn sse_event_boundary() {
        assert_eq!(find_event_end(b"data: x\n\nrest"), Some(7));
        assert_eq!(find_event_end(b"data: x\n"), None);
    }
}
