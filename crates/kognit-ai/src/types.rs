//! Provider-neutral conversation types.
//!
//! These mirror the Anthropic Messages API closely because that is the primary
//! target, but they are *our* types. A second provider (OpenAI-compatible,
//! Ollama, ...) would translate to and from these at its boundary, and the rest
//! of the app never has to know.
//!
//! `#[serde(tag = "type", rename_all = "snake_case")]` makes the enum serialise
//! as `{"type": "text", "text": "..."}` etc, which happens to be exactly the
//! wire format Claude uses, so no translation layer is needed for it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

/// One piece of a message. A message is a list of these.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    /// The model asked us to run a tool.
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    /// Our answer to a `ToolUse`, sent back in the next *user* message.
    ToolResult {
        tool_use_id: String,
        content: ToolResultContent,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_error: bool,
    },
    /// A picture for the model to look at (a screenshot, a diagram). Allowed
    /// in user messages and inside tool results.
    Image {
        source: ImageSource,
    },
    /// Model reasoning. We must echo these back unchanged on later turns,
    /// so we keep the whole block as raw JSON (including its signature).
    Thinking {
        #[serde(default)]
        thinking: String,
        #[serde(flatten)]
        rest: Value,
    },
    /// Anything we don't model explicitly. Preserved verbatim so a round-trip
    /// through our types never drops server data.
    #[serde(other)]
    Unknown,
}

/// The body of a tool result. The API takes either a plain string or a list
/// of blocks (text plus images). `#[serde(untagged)]` means "try each shape
/// in order with no type tag": a JSON string becomes `Text`, an array
/// becomes `Blocks`. Saved chats from before images existed are strings, so
/// they still load.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolResultContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

impl ToolResultContent {
    /// The text part, for display and logs. Images are left out.
    pub fn text(&self) -> String {
        match self {
            Self::Text(t) => t.clone(),
            Self::Blocks(blocks) => blocks
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(""),
        }
    }
}

// `From<&str>` / `From<String>` let the many places that build a plain text
// result keep writing `content: "ok".into()`.
impl From<&str> for ToolResultContent {
    fn from(s: &str) -> Self {
        Self::Text(s.to_owned())
    }
}

impl From<String> for ToolResultContent {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}

/// Where an image's bytes come from. Only inline base64 for now; the API
/// also accepts URLs, which would be another variant here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageSource {
    Base64 { media_type: String, data: String },
}

impl ImageSource {
    /// Inline PNG bytes as the API wants them (base64 text).
    pub fn png(bytes: &[u8]) -> Self {
        use base64::Engine as _;
        Self::Base64 {
            media_type: "image/png".to_owned(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }

    /// The base64 text and its media type, for protocols that want the
    /// same encoding (ACP image blocks do).
    pub fn parts(&self) -> (&str, &str) {
        match self {
            Self::Base64 { media_type, data } => (media_type, data),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<ContentBlock>,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![ContentBlock::Text { text: text.into() }],
        }
    }

    /// A user turn with pictures before the text, the order the API
    /// documentation recommends ("look at this; now, my question").
    pub fn user_with_images(text: impl Into<String>, images: Vec<ImageSource>) -> Self {
        let mut content: Vec<ContentBlock> = images
            .into_iter()
            .map(|source| ContentBlock::Image { source })
            .collect();
        content.push(ContentBlock::Text { text: text.into() });
        Self {
            role: Role::User,
            content,
        }
    }

    pub fn assistant(content: Vec<ContentBlock>) -> Self {
        Self {
            role: Role::Assistant,
            content,
        }
    }

    /// All the text blocks joined together, for display.
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }

    pub fn tool_uses(&self) -> impl Iterator<Item = (&str, &str, &Value)> {
        self.content.iter().filter_map(|b| match b {
            ContentBlock::ToolUse { id, name, input } => Some((id.as_str(), name.as_str(), input)),
            _ => None,
        })
    }
}

/// Why the model stopped generating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    StopSequence,
    ToolUse,
    PauseTurn,
    Refusal,
    #[serde(other)]
    Other,
}

/// One entry from the provider's model list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    #[serde(default)]
    pub display_name: String,
}

/// A tool the model may call. `input_schema` is JSON Schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

impl ToolSpec {
    pub fn new(name: &str, description: &str, input_schema: Value) -> Self {
        Self {
            name: name.to_owned(),
            description: description.to_owned(),
            input_schema,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_blocks_serialise_to_wire_format() {
        let b = ContentBlock::ToolResult {
            tool_use_id: "toolu_1".into(),
            content: "ok".into(),
            is_error: false,
        };
        let json = serde_json::to_value(&b).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"type": "tool_result", "tool_use_id": "toolu_1", "content": "ok"})
        );
    }

    #[test]
    fn tool_result_content_is_a_string_or_blocks() {
        // Old shape: a plain string, as every saved chat so far has it.
        let old = serde_json::json!({"type": "tool_result", "tool_use_id": "t", "content": "ok"});
        let b: ContentBlock = serde_json::from_value(old).unwrap();
        let ContentBlock::ToolResult { content, .. } = &b else {
            panic!("not a tool result");
        };
        assert_eq!(content.text(), "ok");

        // New shape: text plus an image, serialised as a block list.
        let with_image = ContentBlock::ToolResult {
            tool_use_id: "t".into(),
            content: ToolResultContent::Blocks(vec![
                ContentBlock::Text {
                    text: "shot".into(),
                },
                ContentBlock::Image {
                    source: ImageSource::png(b"\x89PNG"),
                },
            ]),
            is_error: false,
        };
        let json = serde_json::to_value(&with_image).unwrap();
        assert_eq!(json["content"][0]["type"], "text");
        assert_eq!(json["content"][1]["type"], "image");
        assert_eq!(json["content"][1]["source"]["type"], "base64");
        assert_eq!(json["content"][1]["source"]["media_type"], "image/png");
        assert_eq!(json["content"][1]["source"]["data"], "iVBORw==");
        let back: ContentBlock = serde_json::from_value(json).unwrap();
        assert_eq!(back, with_image);
        if let ContentBlock::ToolResult { content, .. } = back {
            assert_eq!(content.text(), "shot");
        }
    }

    #[test]
    fn user_with_images_puts_the_picture_first() {
        let m = Message::user_with_images("what is this?", vec![ImageSource::png(b"x")]);
        assert!(matches!(m.content[0], ContentBlock::Image { .. }));
        assert_eq!(m.text(), "what is this?");
    }

    #[test]
    fn unknown_block_types_do_not_break_parsing() {
        let v = serde_json::json!({"type": "something_new", "foo": 1});
        let b: ContentBlock = serde_json::from_value(v).unwrap();
        assert_eq!(b, ContentBlock::Unknown);
    }
}
