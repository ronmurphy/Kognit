//! Kognit entry point.
//!
//! Usage: `kognit [FILE_OR_FOLDER]`

mod acp;
mod app;
mod bookmarks;
mod bottom;
mod bullets;
mod changes;
mod chat;
mod chats;
mod claude_sessions;
mod code_theme;
mod codemap;
mod codemap_pane;
mod config;
mod connect;
mod doc_tools;
mod editor;
mod file_tree;
mod fonts;
mod git_pane;
mod gitwatch;
mod imports;
mod keep_awake;
mod layout;
mod mcp;
mod mcp_pane;
mod memory;
mod nav;
mod outline;
mod palette;
mod phone;
mod project_tools;
mod restart;
mod review;
mod screenshot;
mod session;
mod shell;
mod tabs;
mod tasks;
mod terminal;
mod theme;
mod timefmt;
mod todo;
mod usage;
mod usage_pane;
mod web;
mod web_pane;
mod window_state;
mod workspace;

use std::path::PathBuf;

/// The Node K from `assets/icons`, decoded for winit. An unreadable PNG
/// (it cannot happen with the committed file) falls back to no icon.
fn window_icon() -> egui::IconData {
    let png = include_bytes!("../../../assets/icons/png/kognit_256.png");
    match image::load_from_memory(png) {
        Ok(img) => {
            let rgba = img.into_rgba8();
            let (width, height) = rgba.dimensions();
            egui::IconData {
                rgba: rgba.into_raw(),
                width,
                height,
            }
        }
        Err(e) => {
            tracing::warn!("window icon: {e}");
            egui::IconData::default()
        }
    }
}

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
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // Started by File ▸ Restart (or the agent's restart_kognit): let the
    // old Kognit finish closing first.
    restart::wait_for_previous(&mut args);
    if args.first().map(String::as_str) == Some("--check-theme") {
        let Some(path) = args.get(1) else {
            eprintln!("usage: kognit --check-theme <theme.toml>");
            std::process::exit(2);
        };
        std::process::exit(theme::check_theme_file(std::path::Path::new(path)));
    }

    // `kognit --code-map <folder> [unused | name <name> | file <path>]`:
    // print the code map (what the agent's `code_map` tool answers) and
    // exit, no window. For a look at a project from a terminal.
    if args.first().map(String::as_str) == Some("--code-map") {
        let Some(folder) = args.get(1) else {
            eprintln!("usage: kognit --code-map <folder> [unused | name <name> | file <path>]");
            std::process::exit(2);
        };
        let map = codemap::CodeMap::build(std::path::Path::new(folder));
        let answer = match (args.get(2).map(String::as_str), args.get(3)) {
            (Some("unused"), under) => map.unused_report(under.map(String::as_str)),
            (Some("name"), Some(name)) => map.about_name(name),
            (Some("file"), Some(file)) => map.about_file(file),
            _ => map.summary(),
        };
        println!("{answer}");
        return Ok(());
    }

    let start_path: Option<PathBuf> = args.first().map(PathBuf::from);

    // Whether the window gets a system title bar is decided before it is
    // created, so the setting is read here as well as in the app.
    let saved = config::Settings::load();
    let size = saved.window_size.unwrap_or([1400.0, 900.0]);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Kognit")
            // Window icon (taskbar, alt-tab on X11). The 256px PNG is
            // compiled in; winit wants raw RGBA, so decode it here.
            .with_icon(std::sync::Arc::new(window_icon()))
            // On Wayland the compositor finds the icon by app id, which
            // must match the desktop file name (`kognit.desktop`).
            .with_app_id("kognit")
            .with_inner_size(size)
            .with_min_inner_size([800.0, 500.0])
            .with_maximized(saved.window_maximized)
            // A frameless window can otherwise be created larger than the
            // screen, with its right-hand panels off the edge.
            .with_clamp_size_to_monitor_size(true)
            .with_decorations(!saved.custom_title_bar),
        ..Default::default()
    };

    let result = eframe::run_native(
        "Kognit",
        options,
        Box::new(move |cc| Ok(Box::new(app::KognitApp::new(cc, start_path)))),
    );
    // File ▸ Restart Kognit: the window has closed and everything is saved
    // (`on_exit` ran), so start a new Kognit before this one exits.
    restart::window_closed();
    if restart::requested() {
        restart::start_again();
    }
    result
}
