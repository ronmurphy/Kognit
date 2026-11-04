//! The chat panel: conversation with Claude, streaming replies, tool activity.
//!
//! Threading model:
//! - egui runs on the main thread and redraws many times a second.
//! - The agent loop runs on a tokio runtime in the background.
//! - They talk through a channel. The background task sends [`UiEvent`]s; each
//!   frame, `poll_events` drains whatever has arrived (`try_recv` never blocks).

use std::sync::Arc;

use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use kognit_ai::{AgentConfig, AgentEvent, Message, Provider, StreamEvent};
use kognit_core::Edit;
use tokio::sync::mpsc;

use crate::doc_tools::DocumentTools;

/// Everything the background task can tell the UI.
pub enum UiEvent {
    Agent(AgentEvent),
    /// The task is completely finished (success or not); here are the edits
    /// the model made to its snapshot, to replay on the real document.
    Finished {
        edits: Vec<Edit>,
    },
}

// This `From` impl is what lets `run_agent` send straight into our channel.
impl From<AgentEvent> for UiEvent {
    fn from(ev: AgentEvent) -> Self {
        UiEvent::Agent(ev)
    }
}

/// One visible item in the transcript.
enum Entry {
    User(String),
    Assistant {
        text: String,
        thinking: String,
    },
    Tool {
        name: String,
        summary: String,
        result: Option<(String, bool)>,
    },
    Info(String),
    Error(String),
}

/// What the chat asks the rest of the app to do after polling.
#[derive(Default)]
pub struct ChatActions {
    pub apply_edits: Vec<Edit>,
}

pub struct ChatPanel {
    entries: Vec<Entry>,
    /// The wire-format conversation, replayed to the API on every turn.
    history: Vec<Message>,
    input: String,
    busy: bool,
    streaming_text: String,
    streaming_thinking: String,
    rx: Option<mpsc::UnboundedReceiver<UiEvent>>,
    md_cache: CommonMarkCache,
    last_usage: Option<(u64, u64)>,
    show_thinking: bool,
}

impl ChatPanel {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            history: Vec::new(),
            input: String::new(),
            busy: false,
            streaming_text: String::new(),
            streaming_thinking: String::new(),
            rx: None,
            md_cache: CommonMarkCache::default(),
            last_usage: None,
            show_thinking: true,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn last_usage(&self) -> Option<(u64, u64)> {
        self.last_usage
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.history.clear();
        self.streaming_text.clear();
        self.streaming_thinking.clear();
    }

    /// Drain events from the background task. Call once per frame.
    pub fn poll_events(&mut self) -> ChatActions {
        let mut actions = ChatActions::default();
        // Temporarily take the receiver out of `self` so we can call other
        // `&mut self` methods inside the loop without a double borrow.
        let Some(mut rx) = self.rx.take() else {
            return actions;
        };
        let mut finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                UiEvent::Agent(ev) => self.handle_agent_event(ev),
                UiEvent::Finished { edits } => {
                    if !edits.is_empty() {
                        self.entries.push(Entry::Info(format!(
                            "Applied {} edit(s) to the document.",
                            edits.len()
                        )));
                    }
                    actions.apply_edits = edits;
                    self.busy = false;
                    finished = true;
                    break;
                }
            }
        }
        if !finished {
            self.rx = Some(rx);
        }
        actions
    }

    fn handle_agent_event(&mut self, ev: AgentEvent) {
        match ev {
            AgentEvent::Stream(StreamEvent::TextDelta(t)) => self.streaming_text.push_str(&t),
            AgentEvent::Stream(StreamEvent::ThinkingDelta(t)) => {
                self.streaming_thinking.push_str(&t)
            }
            AgentEvent::Stream(StreamEvent::Usage {
                input_tokens,
                output_tokens,
            }) => {
                self.last_usage = Some((input_tokens, output_tokens));
            }
            AgentEvent::Stream(_) => {}
            AgentEvent::AssistantMessage(msg) => {
                let text = msg.text();
                if !text.trim().is_empty() || !self.streaming_thinking.is_empty() {
                    self.entries.push(Entry::Assistant {
                        text,
                        thinking: std::mem::take(&mut self.streaming_thinking),
                    });
                }
                self.streaming_text.clear();
            }
            AgentEvent::ToolCall { name, input, .. } => {
                self.entries.push(Entry::Tool {
                    summary: summarize_tool_input(&name, &input),
                    name,
                    result: None,
                });
            }
            AgentEvent::ToolResult {
                output, is_error, ..
            } => {
                // Attach to the most recent tool entry still waiting for a result.
                if let Some(Entry::Tool { result, .. }) = self
                    .entries
                    .iter_mut()
                    .rev()
                    .find(|e| matches!(e, Entry::Tool { result: None, .. }))
                {
                    *result = Some((output, is_error));
                }
            }
            AgentEvent::Done { history, .. } => {
                self.history = history;
            }
            AgentEvent::Failed { error, history } => {
                self.entries.push(Entry::Error(error));
                self.history = history;
                // A conversation that ends with an unanswered tool call is
                // invalid to send again, so roll back to the last thing you typed.
                truncate_to_last_user_text(&mut self.history);
                self.streaming_text.clear();
                self.streaming_thinking.clear();
            }
        }
    }

    /// Kick off a request. `provider` is `None` when no API key is configured.
    fn send(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Runtime,
        provider: Option<Arc<dyn Provider>>,
        doc_text: &str,
        doc_title: &str,
        show_thinking: bool,
    ) {
        let prompt = self.input.trim().to_owned();
        if prompt.is_empty() || self.busy {
            return;
        }
        let Some(provider) = provider else {
            self.entries.push(Entry::Error(
                "No API key. Set ANTHROPIC_API_KEY or add one in Settings.".into(),
            ));
            return;
        };
        self.input.clear();
        self.show_thinking = show_thinking;
        self.entries.push(Entry::User(prompt.clone()));
        self.history.push(Message::user_text(prompt));
        self.busy = true;

        let (tx, rx) = mpsc::unbounded_channel::<UiEvent>();
        self.rx = Some(rx);

        let config = AgentConfig {
            system: Some(system_prompt(doc_title)),
            max_turns: 24,
        };
        let history = self.history.clone();
        let mut executor = DocumentTools::new(doc_text, doc_title);
        let ctx = ctx.clone();

        // The whole agent run happens inside this task. `move` hands ownership
        // of everything it needs to the background thread.
        rt.spawn(async move {
            let result =
                kognit_ai::run_agent(provider, config, history, &mut executor, tx.clone()).await;
            if let Err(e) = &result {
                tracing::warn!("agent run failed: {e}");
            }
            let _ = tx.send(UiEvent::Finished {
                edits: executor.into_edits(),
            });
            // Wake the UI so it redraws even if the mouse is still.
            ctx.request_repaint();
        });
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Runtime,
        provider: Option<Arc<dyn Provider>>,
        doc_text: &str,
        doc_title: &str,
        show_thinking: bool,
    ) {
        ui.horizontal(|ui| {
            ui.heading("Chat");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!self.busy, egui::Button::new("New chat"))
                    .clicked()
                {
                    self.clear();
                }
                if let Some(p) = &provider {
                    ui.weak(p.display_name());
                }
            });
        });
        ui.separator();

        // Input box at the bottom; transcript fills the rest.
        egui::Panel::bottom("chat_input")
            .resizable(false)
            .show(ui, |ui| {
                ui.add_space(4.0);
                let edit = egui::TextEdit::multiline(&mut self.input)
                    .hint_text("Ask Claude about this document… (Ctrl+Enter to send)")
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .interactive(!self.busy);
                let response = ui.add(edit);
                let ctrl_enter = response.has_focus()
                    && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter));
                ui.horizontal(|ui| {
                    let send = ui
                        .add_enabled(
                            !self.busy && !self.input.trim().is_empty(),
                            egui::Button::new("Send"),
                        )
                        .clicked();
                    if self.busy {
                        ui.spinner();
                        ui.weak("working…");
                    }
                    if send || ctrl_enter {
                        let ctx = ui.ctx().clone();
                        self.send(
                            &ctx,
                            rt,
                            provider.clone(),
                            doc_text,
                            doc_title,
                            show_thinking,
                        );
                    }
                });
                ui.add_space(4.0);
            });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    self.transcript(ui);
                });
        });

        if self.busy {
            // Keep frames coming so streamed text shows up promptly.
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    fn transcript(&mut self, ui: &mut egui::Ui) {
        let show_thinking = self.show_thinking;
        for (i, entry) in self.entries.iter().enumerate() {
            match entry {
                Entry::User(text) => {
                    egui::Frame::group(ui.style())
                        .fill(ui.visuals().faint_bg_color)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(egui::RichText::new("You").strong().small());
                            ui.label(text);
                        });
                }
                Entry::Assistant { text, thinking } => {
                    ui.label(egui::RichText::new("Claude").strong().small());
                    if show_thinking && !thinking.trim().is_empty() {
                        egui::CollapsingHeader::new(egui::RichText::new("thinking").weak().small())
                            .id_salt(("thinking", i))
                            .show(ui, |ui| ui.weak(thinking));
                    }
                    CommonMarkViewer::new().show(ui, &mut self.md_cache, text);
                }
                Entry::Tool {
                    name,
                    summary,
                    result,
                } => {
                    let (icon, color) = match result {
                        None => ("…", ui.visuals().weak_text_color()),
                        Some((_, false)) => ("✓", egui::Color32::from_rgb(90, 170, 90)),
                        Some((_, true)) => ("✗", ui.visuals().error_fg_color),
                    };
                    egui::CollapsingHeader::new(
                        egui::RichText::new(format!("{icon} {name} {summary}"))
                            .color(color)
                            .small(),
                    )
                    .id_salt(("tool", i))
                    .show(ui, |ui| {
                        if let Some((out, _)) = result {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(truncate(out, 2000)).monospace().small(),
                                )
                                .wrap(),
                            );
                        }
                    });
                }
                Entry::Info(text) => {
                    ui.weak(text);
                }
                Entry::Error(text) => {
                    ui.colored_label(ui.visuals().error_fg_color, format!("Error: {text}"));
                }
            }
            ui.add_space(6.0);
        }

        if self.busy {
            if show_thinking
                && !self.streaming_thinking.is_empty()
                && self.streaming_text.is_empty()
            {
                ui.weak(
                    egui::RichText::new(truncate(&self.streaming_thinking, 600))
                        .small()
                        .italics(),
                );
            }
            if !self.streaming_text.is_empty() {
                ui.label(egui::RichText::new("Claude").strong().small());
                CommonMarkViewer::new().show(ui, &mut self.md_cache, &self.streaming_text);
            }
        }
    }
}

fn system_prompt(doc_title: &str) -> String {
    format!(
        "You are the assistant inside Kognit, a desktop text and code editor. \
         The user has a document open: `{doc_title}`. You can read it with \
         read_document and change it with edit_document (preferred: small, exact, \
         unique replacements) or write_document (whole-file replacement, only for \
         new or tiny documents or when asked for a full rewrite). Edits apply \
         immediately to the user's editor and can be undone, so just make them \
         rather than asking for permission for routine changes. If the user's \
         request is about the document, read it first unless you have already \
         seen the current text this conversation. Keep chat replies short; the \
         work should land in the document, not in the chat. Use Markdown in replies."
    )
}

fn summarize_tool_input(name: &str, input: &serde_json::Value) -> String {
    match name {
        "edit_document" => {
            let old = input["old_text"].as_str().unwrap_or("");
            let new = input["new_text"].as_str().unwrap_or("");
            format!("({} → {} chars)", old.chars().count(), new.chars().count())
        }
        "write_document" => {
            let n = input["content"]
                .as_str()
                .map(|s| s.lines().count())
                .unwrap_or(0);
            format!("({n} lines)")
        }
        _ => String::new(),
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let cut: String = s.chars().take(max_chars).collect();
        format!("{cut}…")
    }
}

/// Drop trailing messages until the history ends with a plain user text
/// message, which is always a valid place to resume from.
fn truncate_to_last_user_text(history: &mut Vec<Message>) {
    while let Some(last) = history.last() {
        let is_user_text = last.role == kognit_ai::Role::User
            && last
                .content
                .iter()
                .all(|b| matches!(b, kognit_ai::ContentBlock::Text { .. }));
        if is_user_text {
            break;
        }
        history.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kognit_ai::{ContentBlock, StopReason};

    /// Feed a scripted sequence of events through `poll_events`, exactly as
    /// the background task would, and check what the panel does with them.
    #[test]
    fn poll_events_builds_transcript_and_returns_edits() {
        let mut panel = ChatPanel::new();
        let (tx, rx) = mpsc::unbounded_channel::<UiEvent>();
        panel.rx = Some(rx);
        panel.busy = true;

        let assistant = Message::assistant(vec![
            ContentBlock::Text {
                text: "Adding it.".into(),
            },
            ContentBlock::ToolUse {
                id: "t1".into(),
                name: "edit_document".into(),
                input: serde_json::json!({"old_text": "a", "new_text": "ab"}),
            },
        ]);
        for ev in [
            AgentEvent::Stream(StreamEvent::TextDelta("Adding".into())),
            AgentEvent::Stream(StreamEvent::TextDelta(" it.".into())),
            AgentEvent::AssistantMessage(assistant.clone()),
            AgentEvent::ToolCall {
                id: "t1".into(),
                name: "edit_document".into(),
                input: serde_json::json!({"old_text": "a", "new_text": "ab"}),
            },
            AgentEvent::ToolResult {
                id: "t1".into(),
                name: "edit_document".into(),
                output: "Replaced 1 chars with 2 chars.".into(),
                is_error: false,
            },
            AgentEvent::Done {
                history: vec![Message::user_text("go"), assistant],
                stop_reason: StopReason::EndTurn,
            },
        ] {
            tx.send(UiEvent::Agent(ev)).unwrap();
        }
        tx.send(UiEvent::Finished {
            edits: vec![Edit::new(0, 1, "ab")],
        })
        .unwrap();

        let actions = panel.poll_events();

        assert_eq!(actions.apply_edits, vec![Edit::new(0, 1, "ab")]);
        assert!(!panel.busy);
        assert!(panel.rx.is_none(), "receiver is dropped once finished");
        assert_eq!(panel.history.len(), 2);
        assert!(
            panel.streaming_text.is_empty(),
            "streamed text was folded into an entry"
        );

        let kinds: Vec<&str> = panel
            .entries
            .iter()
            .map(|e| match e {
                Entry::User(_) => "user",
                Entry::Assistant { .. } => "assistant",
                Entry::Tool {
                    result: Some((_, false)),
                    ..
                } => "tool_ok",
                Entry::Tool { .. } => "tool_pending",
                Entry::Info(_) => "info",
                Entry::Error(_) => "error",
            })
            .collect();
        assert_eq!(kinds, vec!["assistant", "tool_ok", "info"]);
    }

    #[test]
    fn failure_rolls_history_back_to_last_user_text() {
        let mut panel = ChatPanel::new();
        let (tx, rx) = mpsc::unbounded_channel::<UiEvent>();
        panel.rx = Some(rx);
        panel.busy = true;

        let dangling = vec![
            Message::user_text("first"),
            Message::assistant(vec![ContentBlock::ToolUse {
                id: "t1".into(),
                name: "read_document".into(),
                input: serde_json::json!({}),
            }]),
        ];
        tx.send(UiEvent::Agent(AgentEvent::Failed {
            error: "boom".into(),
            history: dangling,
        }))
        .unwrap();
        tx.send(UiEvent::Finished { edits: vec![] }).unwrap();

        panel.poll_events();

        assert_eq!(panel.history, vec![Message::user_text("first")]);
        assert!(matches!(panel.entries.last(), Some(Entry::Error(e)) if e == "boom"));
    }
}
