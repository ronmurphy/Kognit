//! Questions the model's tools need a human to answer mid-run.
//!
//! Two kinds today: "may I run this?" (approval) and "which do you mean?"
//! (a question with options). The tool sends a [`UserRequest`] through a
//! channel and `await`s the reply on a one-shot channel. The GUI drains the
//! channel each frame, shows a card, and calls [`UserRequest::reply`] when
//! the user clicks. Because the wait is an `await`, the tokio worker thread
//! is free to do other work meanwhile.

use tokio::sync::{mpsc, oneshot};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserPrompt {
    /// Ask permission for an action with side effects.
    Approve {
        /// Short label, e.g. "Run command".
        action: String,
        /// The exact thing that will happen, e.g. the command line.
        detail: String,
        /// Key for "always allow this exact thing this session".
        remember_key: String,
    },
    /// The model wants the user to choose or clarify.
    Ask {
        question: String,
        /// Suggested answers; the user may also type their own.
        options: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserReply {
    Approved(bool),
    Answer(String),
}

#[derive(Debug)]
pub struct UserRequest {
    pub prompt: UserPrompt,
    reply: oneshot::Sender<UserReply>,
}

impl UserRequest {
    /// Build a request and the receiver its answer will arrive on. For code
    /// that wants to await the reply itself rather than go through
    /// [`request`] (e.g. the ACP bridge, which has its own channel to the GUI).
    pub fn new(prompt: UserPrompt) -> (Self, oneshot::Receiver<UserReply>) {
        let (reply, rx) = oneshot::channel();
        (Self { prompt, reply }, rx)
    }

    pub fn reply(self, reply: UserReply) {
        // The tool may have been cancelled meanwhile; nothing to do then.
        let _ = self.reply.send(reply);
    }

    /// Whether the asker has stopped waiting: the tool was cancelled, or an
    /// ACP agent withdrew the question because the user answered it on
    /// another device. The card for it can go. (The asker holds the other
    /// end of the one-shot channel; dropping it closes this end.)
    pub fn is_withdrawn(&self) -> bool {
        self.reply.is_closed()
    }
}

pub type InteractSender = mpsc::UnboundedSender<UserRequest>;
pub type InteractReceiver = mpsc::UnboundedReceiver<UserRequest>;

pub fn channel() -> (InteractSender, InteractReceiver) {
    mpsc::unbounded_channel()
}

/// Send `prompt` and wait for the answer. `None` if the GUI went away.
pub async fn request(tx: &InteractSender, prompt: UserPrompt) -> Option<UserReply> {
    let (reply_tx, reply_rx) = oneshot::channel();
    tx.send(UserRequest {
        prompt,
        reply: reply_tx,
    })
    .ok()?;
    reply_rx.await.ok()
}

/// Convenience: ask for approval, `false` if denied or the GUI is gone.
pub async fn approve(tx: &InteractSender, action: &str, detail: &str, remember_key: &str) -> bool {
    matches!(
        request(
            tx,
            UserPrompt::Approve {
                action: action.to_owned(),
                detail: detail.to_owned(),
                remember_key: remember_key.to_owned(),
            },
        )
        .await,
        Some(UserReply::Approved(true))
    )
}
