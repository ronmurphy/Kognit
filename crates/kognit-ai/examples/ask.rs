//! Minimal command-line check of the Claude client, no GUI.
//!
//! ```bash
//! ANTHROPIC_API_KEY=... cargo run -p kognit-ai --example ask -- "Say hi in five words"
//! ```

use kognit_ai::provider::ChatRequest;
use kognit_ai::{AnthropicConfig, AnthropicProvider, Message, Provider, StreamEvent};
use std::io::Write;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let prompt = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "Say hello in five words.".into());
    let key = std::env::var("ANTHROPIC_API_KEY")?;
    let mut cfg = AnthropicConfig::new(key);
    cfg.effort = "low".into();
    let provider = AnthropicProvider::new(cfg)?;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let printer = tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if let StreamEvent::TextDelta(t) = ev {
                print!("{t}");
                let _ = std::io::stdout().flush();
            }
        }
    });

    let request = ChatRequest {
        system: None,
        messages: vec![Message::user_text(prompt)],
        tools: vec![],
    };
    let resp = provider.stream(request, Some(tx)).await?;
    let _ = printer.await;
    println!(
        "\n--- stop_reason={:?} model={}",
        resp.stop_reason, resp.model
    );
    Ok(())
}
