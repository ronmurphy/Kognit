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
mod called_for_you;
mod codemap;
mod codemap_pane;
mod config;
mod desktop;
mod connect;
mod doc_tools;
mod editor;
mod file_tree;
mod files_menu;
mod fonts;
mod format;
mod git_pane;
mod gitwatch;
mod history;
mod imports;
mod keep_awake;
mod layout;
mod lsp;
mod lsp_assist;
mod auto_lsp;
mod mcp;
mod mcp_pane;
mod memory;
mod nav;
mod new_project;
mod notify;
mod outline;
mod palette;
mod pop_editor;
mod phone;
mod project_tools;
mod restart;
mod search_pane;

mod review;
mod screenshot;
mod session;
mod shell;
mod tabs;
mod tasks;
mod terminal;
mod testrun;
mod theme;
mod timefmt;
mod todo;
mod usage;
mod welcome;
mod usage_card;
mod usage_pane;
mod web_server;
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

/// What `kognit --help` prints.
const USAGE: &str = "\
Kognit, an editor with Claude built in.

  kognit [FOLDER or FILE]     open the window (on that folder or file)

Without a window:
  kognit --code-map FOLDER [unused | name NAME | file PATH]
                              who uses what in a project's code
    kognit --run-tests FOLDER [FILTER]
                              run the project's tests and print a summary
  kognit --definition FOLDER FILE LINE NAME
  kognit --references FOLDER FILE LINE NAME
                              ask the project's language server where NAME
                              (as written on that line) is defined or used
  kognit --check-theme FILE   check a theme file's contrast
  kognit --version
  kognit --help

To open a folder whose name starts with a dash, write it as ./-name.";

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

    // `kognit --run-tests <folder> [filter]`: run the project's tests the
    // way the agent's `run_tests` tool does (the `[test]` command in its
    // kognit.toml, or the usual one for what the folder holds) and print
    // the same report; no window, and no card, since you typed it. For
    // trying a project's `[test]` settings from a terminal.
    if args.first().map(String::as_str) == Some("--run-tests") {
        let Some(folder) = args.get(1) else {
            eprintln!("usage: kognit --run-tests <folder> [filter]");
            std::process::exit(2);
        };
        std::process::exit(run_tests_once(
            std::path::Path::new(folder),
            args.get(2).map(String::as_str),
        ));
    }

    // `kognit --definition <folder> <file> <line> <name>` and
    // `kognit --references …`: ask the project's language server what
    // the agent's `go_to_definition` and `find_references` tools ask, and
    // print the answer; no window, and no card, since you typed it. For
    // trying a project's `[language_servers]` settings from a terminal.
    if let Some(kind) = match args.first().map(String::as_str) {
        Some("--definition") => Some(lsp::QueryKind::Definition),
        Some("--references") => Some(lsp::QueryKind::References),
        _ => None,
    } {
        let (Some(folder), Some(file), Some(line), Some(name)) = (
            args.get(1),
            args.get(2),
            args.get(3).and_then(|l| l.parse::<usize>().ok()),
            args.get(4),
        ) else {
            eprintln!("usage: kognit {} <folder> <file> <line> <name>", args[0]);
            std::process::exit(2);
        };
        std::process::exit(ask_language_server(
            std::path::Path::new(folder),
            file,
            line,
            name,
            kind,
        ));
    }

    // Anything else that starts with a dash is not a folder to open.
    // Say what Kognit takes and stop here, before any window, port or
    // agent is started: someone asking for `--help` must not get a second
    // Kognit instead.
    if let Some(first) = args.first() {
        match first.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--version" | "-V" => {
                println!("kognit {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            option if option.starts_with('-') => {
                eprintln!("kognit: unknown option `{option}`\n\n{USAGE}");
                std::process::exit(2);
            }
            _ => {}
        }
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

/// `kognit --run-tests`: run the tests of the project in `root` and print
/// the report. Returns the process's exit code: 0 if the tests passed.
fn run_tests_once(root: &std::path::Path, filter: Option<&str>) -> i32 {
    // The folder's full path, as the app has it: runners that print full
    // paths are then matched against it.
    let root = &std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let Some(plan) = testrun::plan(root) else {
        eprintln!(
            "No test command known for {}: add `[test]` with `command = \"...\"` to its \
             kognit.toml.",
            root.display()
        );
        return 2;
    };
    let command = match testrun::command_for(&plan, filter, None) {
        Ok(command) => command,
        Err(why) => {
            eprintln!("{why}");
            return 2;
        }
    };
    eprintln!("Running `{command}` (from {})...", plan.source);
    // The command runs on Kognit's async runtime, as it does in the app;
    // here one is made just for it. `block_on` waits for the result.
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("could not start: {e}");
            return 2;
        }
    };
    let env = workspace::project_env(root);
    let hour = std::time::Duration::from_secs(3600);
    let run = shell::run_shell_with(root, &command, hour, &env, None, None);
    let result = match runtime.block_on(run) {
        Ok(result) => result,
        Err(why) => {
            eprintln!("{why}");
            return 2;
        }
    };
    let passed = result.exit_code == Some(0);
    let cargo = shell::parse_cargo_test(&result.output);
    if cargo.is_empty() {
        let outcome = testrun::read_output(&result.output)
            .watching(&plan.watch, &result.output)
            .showing(&plan.show, &result.output)
            .under(root);
        let filter = plan.filter.as_deref();
        println!(
            "{}",
            testrun::report(
                &command,
                &result.status(),
                passed,
                &outcome,
                &result.output,
                filter
            )
        );
    } else {
        // Cargo's own output: its counts, and the failing tests by name.
        println!("$ {command}\n[{}]", result.status());
        println!(
            "{} passed, {} failed, {} ignored",
            cargo.passed, cargo.failed, cargo.ignored
        );
        for failed in &cargo.failures {
            let at = failed.location.as_deref().unwrap_or("?");
            println!("- {} at {at}", failed.name);
        }
    }
    if passed {
        0
    } else {
        1
    }
}

/// `kognit --definition` and `--references`: one question for the
/// project's language server, answered on the terminal. Returns the
/// process's exit code.
fn ask_language_server(
    root: &std::path::Path,
    rel: &str,
    line: usize,
    name: &str,
    kind: lsp::QueryKind,
) -> i32 {
    let root = match std::fs::canonicalize(root) {
        Ok(root) => root,
        Err(e) => {
            eprintln!("{}: {e}", root.display());
            return 2;
        }
    };
    let file = root.join(rel);
    let config = workspace::load_project_config(&root);
    let (language_id, server) = match lsp::server_for_file(&config.language_servers, &file) {
        Ok(found) => found,
        Err(why) => {
            eprintln!("{why}");
            return 2;
        }
    };
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) => {
            eprintln!("{}: {e}", file.display());
            return 2;
        }
    };
    let column = match lsp::column_of(&text, line, name) {
        Ok(column) => column,
        Err(why) => {
            eprintln!("{why}");
            return 2;
        }
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("could not start: {e}");
            return 2;
        }
    };
    eprintln!(
        "Asking `{}` (it loads the project first: a few seconds to a minute)...",
        server.label()
    );
    let question = lsp::Question {
        file: &file,
        text: &text,
        position: lsp::SourcePosition { line, column },
        kind,
    };
    let asked = lsp::query(&root, language_id, server, question, None);
    let answer = runtime.block_on(asked);
    // The server was started for this one question: end it with it.
    shell::stop_everything();
    match answer {
        Ok(answer) => {
            println!("{answer}");
            0
        }
        Err(why) => {
            eprintln!("{why}");
            1
        }
    }
}
