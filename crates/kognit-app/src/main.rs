//! Kognit entry point.
//!
//! Usage: `kognit [FILE_OR_FOLDER]`

mod acp;
mod app;
mod bottom;
mod chat;
mod chats;
mod claude_sessions;
mod code_theme;
mod config;
mod doc_tools;
mod editor;
mod file_tree;
mod fonts;
mod palette;
mod review;
mod screenshot;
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

    // `kognit --check-theme assets/themes/x.toml`: print the contrast
    // report for a theme file and exit, no window. For theme authors and
    // for agents that cannot see the GUI.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--check-theme") {
        let Some(path) = args.get(1) else {
            eprintln!("usage: kognit --check-theme <theme.toml>");
            std::process::exit(2);
        };
        std::process::exit(theme::check_theme_file(std::path::Path::new(path)));
    }

    let start_path: Option<PathBuf> = args.first().map(PathBuf::from);

    // Whether the window gets a system title bar is decided before it is
    // created, so the setting is read here as well as in the app.
    let saved = config::Settings::load();
    let size = saved.window_size.unwrap_or([1400.0, 900.0]);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Kognit")
            .with_inner_size(size)
            .with_min_inner_size([800.0, 500.0])
            .with_maximized(saved.window_maximized)
            // A frameless window can otherwise be created larger than the
            // screen, with its right-hand panels off the edge.
            .with_clamp_size_to_monitor_size(true)
            .with_decorations(!saved.custom_title_bar),
        ..Default::default()
    };

    eframe::run_native(
        "Kognit",
        options,
        Box::new(move |cc| Ok(Box::new(app::KognitApp::new(cc, start_path)))),
    )
}
