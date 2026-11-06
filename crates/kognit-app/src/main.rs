//! Kognit entry point.
//!
//! Usage: `kognit [FILE_OR_FOLDER]`

mod acp;
mod app;
mod chat;
mod chats;
mod config;
mod doc_tools;
mod editor;
mod file_tree;
mod fonts;
mod review;
mod shell;
mod tabs;
mod terminal;
mod theme;
mod workspace;

use std::path::PathBuf;

fn main() -> eframe::Result {
    // `RUST_LOG=kognit=debug,kognit_ai=trace cargo run` to see logs. (The
    // binary is named `kognit`, so that is the log target, not `kognit_app`.)
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "kognit=info,kognit_ai=info".into()),
        )
        .init();

    let start_path: Option<PathBuf> = std::env::args().nth(1).map(PathBuf::from);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Kognit")
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([800.0, 500.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Kognit",
        options,
        Box::new(move |cc| Ok(Box::new(app::KognitApp::new(cc, start_path)))),
    )
}
