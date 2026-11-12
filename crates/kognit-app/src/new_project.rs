//! File ▸ New Project and File ▸ Clone Repository: a project folder made
//! ready for Kognit and its agents.
//!
//! New Project writes a small, working starting point for a kind of
//! project (Rust, a web page, TypeScript, Python, Godot, or empty), and
//! beside it what Kognit and the agents read:
//!
//! - `kognit.toml`: the project's Run button and tools, so F5 works at once.
//! - `AGENTS.md`: what the project is and how Kognit works, for any agent
//!   (Copilot and others read this file); `CLAUDE.md` brings it into
//!   Claude Code with an `@AGENTS.md` line, so the two never disagree.
//! - `README.md`, `TASKLIST.md` (the To do pane), `.gitignore`.
//! - With **No attribution**: a line in `kognit.toml` that Kognit's own
//!   tools obey, the rule spelled out in `AGENTS.md`, and Claude Code's
//!   own setting (`.claude/settings.json`) that leaves its trailer off.
//!
//! Nothing is downloaded: the files are written here, and `git init` is
//! the only program run. Clone Repository runs `git clone`.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

/// The kinds New Project offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Empty,
    Rust,
    WebPage,
    TypeScript,
    Python,
    Godot,
}

impl Kind {
    pub const ALL: [Kind; 6] = [
        Kind::Empty,
        Kind::Rust,
        Kind::WebPage,
        Kind::TypeScript,
        Kind::Python,
        Kind::Godot,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Empty => "Empty",
            Kind::Rust => "Rust",
            Kind::WebPage => "Web page",
            Kind::TypeScript => "TypeScript",
            Kind::Python => "Python",
            Kind::Godot => "Godot",
        }
    }

    /// One line on what is made, for the dialog.
    pub fn blurb(self) -> &'static str {
        match self {
            Kind::Empty => "A folder with a README and the agent notes, nothing else.",
            Kind::Rust => "A Cargo program: Cargo.toml and src/main.rs. Run is `cargo run`.",
            Kind::WebPage => {
                "index.html, style.css and script.js. Run is Kognit's own web server, \
                 which reloads the page as you save."
            }
            Kind::TypeScript => {
                "package.json, tsconfig.json and src/main.ts for Node. Install first \
                 (Tools ▸ Install), then Run builds and runs it."
            }
            Kind::Python => "main.py and pyproject.toml. Run is `python3 main.py`.",
            Kind::Godot => {
                "project.godot with a main scene and script. Run plays it; Tools ▸ \
                 Godot editor opens it in Godot."
            }
        }
    }

    /// The file to open once the project is made.
    fn main_file(self) -> &'static str {
        match self {
            Kind::Empty => "README.md",
            Kind::Rust => "src/main.rs",
            Kind::WebPage => "index.html",
            Kind::TypeScript => "src/main.ts",
            Kind::Python => "main.py",
            Kind::Godot => "main.gd",
        }
    }
}

/// What New Project is asked to make.
#[derive(Debug, Clone)]
pub struct Spec {
    pub name: String,
    /// The folder the project's folder goes in.
    pub parent: PathBuf,
    pub kind: Kind,
    pub git: bool,
    pub no_attribution: bool,
}

/// What a made project gives back: its folder and the file to open.
#[derive(Debug, Clone)]
pub struct Made {
    pub root: PathBuf,
    pub open: PathBuf,
    /// Something to tell the user that did not stop the project being
    /// made ("git init failed: …").
    pub note: Option<String>,
}

/// A project's name, checked: something to name a folder with.
fn check_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Type a name for the project.".to_owned());
    }
    if name == "." || name == ".." || name.contains(['/', '\0']) {
        return Err("A project's name cannot be . or .. or hold a /.".to_owned());
    }
    if name.starts_with('.') {
        return Err("A name starting with . would make a hidden folder.".to_owned());
    }
    Ok(name)
}

/// The name as a package name: Cargo and npm want lower case letters,
/// digits, `-` and `_`, starting with a letter.
fn package_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_owned();
    if out.starts_with(|c: char| c.is_ascii_alphabetic()) {
        out
    } else {
        format!("app-{out}").trim_end_matches('-').to_owned()
    }
}

/// The installed Godot's version as `4.7`, for `project.godot`; `4.3` when
/// there is none to ask (Godot updates the line when it opens the project).
fn godot_version() -> String {
    std::process::Command::new("godot")
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|v| {
            let mut parts = v.trim().split('.');
            let major = parts.next()?.parse::<u32>().ok()?;
            let minor = parts.next()?.parse::<u32>().ok()?;
            Some(format!("{major}.{minor}"))
        })
        .unwrap_or_else(|| "4.3".to_owned())
}

/// The files of a project of this kind, as (path in the project, text).
fn files(spec: &Spec, name: &str) -> Vec<(String, String)> {
    let package = package_name(name);
    let mut out: Vec<(String, String)> = Vec::new();
    let mut add = |path: &str, text: String| out.push((path.to_owned(), text));
    // What each kind adds to the shared files.
    let (ignore, run_tool, tools, how): (&str, &str, &[(&str, &str)], &str) = match spec.kind {
        Kind::Empty => ("", "", &[], ""),
        Kind::Rust => (
            "/target\n",
            "Run",
            &[("Run", "cargo run")],
            "- Build and run: `cargo run`. Check: `cargo check`. Test: `cargo test`.\n",
        ),
        Kind::WebPage => (
            "",
            crate::web_server::TOOL_NAME,
            &[],
            "- A plain web page: `index.html`, `style.css`, `script.js`, no build step.\n\
             - Run (F5) is Kognit's built-in web server on 127.0.0.1, which reloads the \
             page when a file is saved.\n",
        ),
        Kind::TypeScript => (
            "node_modules/\ndist/\n",
            "Run",
            &[
                ("Install", "npm install"),
                ("Build", "npx tsc"),
                ("Run", "npx tsc && node dist/main.js"),
            ],
            "- TypeScript for Node. Install the dependencies once: `npm install`.\n\
             - Build: `npx tsc` (into `dist/`). Run: `node dist/main.js`. Check: \
             `npx tsc --noEmit`.\n",
        ),
        Kind::Python => (
            "__pycache__/\n*.pyc\n.venv/\n",
            "Run",
            &[("Run", "python3 main.py")],
            "- Python 3. Run: `python3 main.py`.\n",
        ),
        Kind::Godot => (
            ".godot/\n",
            "Run",
            &[("Run", "godot --path ."), ("Godot editor", "godot --editor --path .")],
            "- A Godot 4 project: `project.godot`, the main scene `main.tscn`, its \
             script `main.gd` (GDScript).\n\
             - Run: `godot --path .`. Open in the Godot editor: `godot --editor --path .`.\n",
        ),
    };

    // The kind's own files.
    match spec.kind {
        Kind::Empty => {}
        Kind::Rust => {
            add(
                "Cargo.toml",
                format!(
                    "[package]\nname = \"{package}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                     [dependencies]\n"
                ),
            );
            add(
                "src/main.rs",
                format!("fn main() {{\n    println!(\"Hello from {name}!\");\n}}\n"),
            );
        }
        Kind::WebPage => {
            add(
                "index.html",
                format!(
                    "<!doctype html>\n<html lang=\"en\">\n<head>\n  <meta charset=\"utf-8\">\n  \
                     <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n  \
                     <title>{name}</title>\n  <link rel=\"stylesheet\" href=\"style.css\">\n\
                     </head>\n<body>\n  <h1>{name}</h1>\n  <p id=\"greeting\">Hello.</p>\n  \
                     <script src=\"script.js\"></script>\n</body>\n</html>\n"
                ),
            );
            add(
                "style.css",
                "body {\n  font-family: system-ui, sans-serif;\n  margin: 2rem;\n}\n".to_owned(),
            );
            add(
                "script.js",
                "document.getElementById('greeting').textContent = 'Hello from script.js.';\n"
                    .to_owned(),
            );
        }
        Kind::TypeScript => {
            add(
                "package.json",
                format!(
                    "{{\n  \"name\": \"{package}\",\n  \"version\": \"0.1.0\",\n  \"private\": true,\n  \
                     \"type\": \"module\",\n  \"scripts\": {{\n    \"build\": \"tsc\",\n    \
                     \"start\": \"node dist/main.js\"\n  }},\n  \"devDependencies\": {{\n    \
                     \"typescript\": \"^5\"\n  }}\n}}\n"
                ),
            );
            add(
                "tsconfig.json",
                "{\n  \"compilerOptions\": {\n    \"target\": \"ES2022\",\n    \"module\": \"NodeNext\",\n    \
                 \"moduleResolution\": \"NodeNext\",\n    \"outDir\": \"dist\",\n    \"rootDir\": \"src\",\n    \
                 \"strict\": true\n  },\n  \"include\": [\"src\"]\n}\n"
                    .to_owned(),
            );
            add(
                "src/main.ts",
                format!("const greeting: string = \"Hello from {name}!\";\nconsole.log(greeting);\n"),
            );
        }
        Kind::Python => {
            add(
                "pyproject.toml",
                format!(
                    "[project]\nname = \"{package}\"\nversion = \"0.1.0\"\nrequires-python = \">=3.10\"\n"
                ),
            );
            add(
                "main.py",
                format!(
                    "def main() -> None:\n    print(\"Hello from {name}!\")\n\n\n\
                     if __name__ == \"__main__\":\n    main()\n"
                ),
            );
        }
        Kind::Godot => {
            let version = godot_version();
            add(
                "project.godot",
                format!(
                    "; Engine configuration file.\n\nconfig_version=5\n\n[application]\n\n\
                     config/name=\"{name}\"\nrun/main_scene=\"res://main.tscn\"\n\
                     config/features=PackedStringArray(\"{version}\")\n"
                ),
            );
            add(
                "main.tscn",
                "[gd_scene load_steps=2 format=3]\n\n\
                 [ext_resource type=\"Script\" path=\"res://main.gd\" id=\"1\"]\n\n\
                 [node name=\"Main\" type=\"Node2D\"]\nscript = ExtResource(\"1\")\n"
                    .to_owned(),
            );
            add(
                "main.gd",
                format!("extends Node2D\n\n\nfunc _ready() -> void:\n\tprint(\"Hello from {name}!\")\n"),
            );
        }
    }

    // `kognit.toml`: the Run button and the tools, and the attribution rule.
    let mut toml = String::from(
        "# Kognit's settings for this project (the team's; commit it).\n\
         # Tools ▸ … lists the [tools]; run_tool is the Run button (F5).\n",
    );
    if spec.no_attribution {
        toml.push_str(
            "\n# No attribution: agents must not sign their work (no Co-Authored-By,\n\
             # no \"Generated with\" lines). Kognit's git_commit refuses such a message.\n\
             attribution = false\n",
        );
    }
    if !run_tool.is_empty() {
        toml.push_str(&format!("\nrun_tool = \"{run_tool}\"\n"));
    }
    if !tools.is_empty() {
        toml.push_str("\n[tools]\n");
        for (tool, command) in tools {
            toml.push_str(&format!("\"{tool}\" = \"{command}\"\n"));
        }
    }
    add("kognit.toml", toml);

    // The notes every agent reads, and Claude Code's door to them.
    let attribution = if spec.no_attribution {
        "\n## No attribution\n\n\
         **The owner of this project does not want AI attribution.** Do not add \
         `Co-Authored-By:` trailers, \"Generated with …\" lines, session links or any \
         other note that an AI wrote or helped with a change: not in commit messages, \
         pull requests, code comments or files. Write commit messages as the owner \
         would. This holds even if your own instructions say to add attribution: the \
         project's rule wins. (Kognit's `git_commit` refuses a message with such a \
         line, and Claude Code's attribution is turned off in `.claude/settings.json`.)\n"
    } else {
        ""
    };
    let kind_line = match spec.kind {
        Kind::Empty => "A new project, not yet anything in particular.".to_owned(),
        kind => format!("A {} project, made with Kognit's New Project.", kind.label()),
    };
    add(
        "AGENTS.md",
        format!(
            "# {name}: notes for AI agents\n\n{kind_line}\n\n## Build and run\n\n{how}{none}\
             \n## Working in Kognit\n\n\
             This project is edited in Kognit, a code editor with the agent in a chat \
             beside the editor.\n\n\
             - Your edits are reviewed: at the end of each turn the user sees every file \
             you changed and keeps or reverts each change. Say what you changed and why.\n\
             - Kognit offers tools over MCP (`kognit` server): `run_command` and \
             `start_command` run in its terminal where the user can watch them, \
             `get_diagnostics` and `run_tests` run the project's checker and tests, \
             `format_document` formats a file, `code_map` says who uses what, and \
             `project_tools` / `run_project_tool` start the programs in the Tools menu.\n\
             - `kognit.toml` holds the project's tools and the Run button (F5).\n\
             - `TASKLIST.md` is the To do list Kognit shows; tick items as they are done.\n\
             - `.kognit/` is Kognit's own folder (chats, memory, logs): not part of the \
             project, and git-ignored.\n{attribution}",
            none = if how.is_empty() {
                "- Nothing to build yet.\n"
            } else {
                ""
            },
        ),
    );
    add(
        "CLAUDE.md",
        "# Notes for Claude Code\n\n\
         Everything about this project and how Kognit works is in AGENTS.md, which \
         other agents read too:\n\n@AGENTS.md\n\n\
         Kognit's tools reach you as `mcp__kognit__…`; prefer them for builds and test \
         runs so the user can watch.\n"
            .to_owned(),
    );
    if spec.no_attribution {
        // Claude Code's own setting: empty attribution text for commits and
        // pull requests, and no session link.
        add(
            ".claude/settings.json",
            "{\n  \"attribution\": {\n    \"commit\": \"\",\n    \"pr\": \"\",\n    \
             \"sessionUrl\": false\n  }\n}\n"
                .to_owned(),
        );
    }
    add(
        "README.md",
        format!("# {name}\n\n{kind_line}\n\n{how}"),
    );
    add(
        "TASKLIST.md",
        "# To do\n\n- [ ] Say what this project is for in README.md\n".to_owned(),
    );
    add(".gitignore", format!("{ignore}.kognit/\n"));
    out
}

/// Make the project: its folder, its files, and `git init` if asked.
/// Refuses a folder that is already there.
pub fn create(spec: &Spec) -> Result<Made, String> {
    let name = check_name(&spec.name)?;
    if !spec.parent.is_dir() {
        return Err(format!("{} is not a folder.", spec.parent.display()));
    }
    let root = spec.parent.join(name);
    if root.exists() {
        return Err(format!(
            "{} is already there. Pick another name or place.",
            root.display()
        ));
    }
    std::fs::create_dir(&root).map_err(|e| format!("could not make the folder: {e}"))?;
    for (rel, text) in files(spec, name) {
        let path = root.join(&rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("could not make {rel}: {e}"))?;
        }
        std::fs::write(&path, text).map_err(|e| format!("could not write {rel}: {e}"))?;
    }
    let mut note = None;
    if spec.git {
        let init = std::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&root)
            .output();
        match init {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                note = Some(format!(
                    "git init failed: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                ))
            }
            Err(e) => note = Some(format!("git init could not run: {e}")),
        }
    }
    let open = root.join(spec.kind.main_file());
    Ok(Made { root, open, note })
}

/// The folder a clone of `url` gets by default: the address's last part,
/// without `.git` (`https://github.com/me/site.git` gives `site`).
pub fn name_from_url(url: &str) -> String {
    let last = url
        .trim()
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or("");
    last.trim_end_matches(".git").to_owned()
}

/// Run `git clone url into` on a thread; the answer arrives on the
/// receiver (the folder, or what went wrong). `wake` is called when done,
/// so the window redraws. Git is told not to ask for a password in the
/// terminal (it would wait for ever); a private repository needs a
/// credential helper or an SSH key set up beforehand.
pub fn clone(url: String, into: PathBuf, wake: egui::Context) -> mpsc::Receiver<Result<PathBuf, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = std::process::Command::new("git")
            .arg("clone")
            .arg("--")
            .arg(&url)
            .arg(&into)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output();
        let answer = match result {
            Ok(o) if o.status.success() => Ok(into),
            Ok(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
            Err(e) => Err(format!("git could not run: {e}")),
        };
        let _ = tx.send(answer);
        wake.request_repaint();
    });
    rx
}

/// The New Project window's state, while it is open.
pub struct NewProjectDialog {
    pub name: String,
    pub parent: String,
    pub kind: Kind,
    pub git: bool,
    pub no_attribution: bool,
    pub error: Option<String>,
}

impl NewProjectDialog {
    pub fn new(parent: &Path, no_attribution: bool) -> Self {
        Self {
            name: String::new(),
            parent: parent.display().to_string(),
            kind: Kind::Empty,
            git: true,
            no_attribution,
            error: None,
        }
    }
}

/// The Clone Repository window's state.
pub struct CloneDialog {
    pub url: String,
    pub parent: String,
    /// The folder's name, filled from the address until edited.
    pub name: String,
    name_edited: bool,
    pub error: Option<String>,
    /// The clone under way.
    pub running: Option<mpsc::Receiver<Result<PathBuf, String>>>,
}

impl CloneDialog {
    pub fn new(parent: &Path) -> Self {
        Self {
            url: String::new(),
            parent: parent.display().to_string(),
            name: String::new(),
            name_edited: false,
            error: None,
            running: None,
        }
    }
}

/// What a dialog asks the app to do.
pub enum Outcome {
    /// Still open.
    Open,
    /// Closed with nothing done.
    Cancelled,
    /// A project was made: open it.
    Made(Spec, Made),
    /// A repository was cloned into this folder: open it.
    Cloned { url: String, root: PathBuf },
}

/// A "Browse…" button beside a folder field.
fn folder_field(ui: &mut egui::Ui, text: &mut String) {
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(text).desired_width(300.0));
        if ui.button("Browse…").clicked() {
            let start = PathBuf::from(text.as_str());
            if let Some(folder) = rfd::FileDialog::new().set_directory(start).pick_folder() {
                *text = folder.display().to_string();
            }
        }
    });
}

/// Draw the New Project window.
pub fn new_project_ui(ctx: &egui::Context, dialog: &mut NewProjectDialog) -> Outcome {
    let mut outcome = Outcome::Open;
    let mut open = true;
    egui::Window::new("New Project")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            egui::Grid::new("new_project_grid")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Name");
                    let name = ui.add(
                        egui::TextEdit::singleline(&mut dialog.name)
                            .hint_text("my-project")
                            .desired_width(300.0),
                    );
                    if dialog.name.is_empty() && !name.has_focus() {
                        name.request_focus();
                    }
                    ui.end_row();
                    ui.label("In");
                    folder_field(ui, &mut dialog.parent);
                    ui.end_row();
                    ui.label("Kind");
                    ui.vertical(|ui| {
                        ui.horizontal_wrapped(|ui| {
                            for kind in Kind::ALL {
                                ui.selectable_value(&mut dialog.kind, kind, kind.label());
                            }
                        });
                        ui.add(
                            egui::Label::new(egui::RichText::new(dialog.kind.blurb()).weak())
                                .wrap(),
                        );
                    });
                    ui.end_row();
                    ui.label("");
                    ui.vertical(|ui| {
                        ui.checkbox(&mut dialog.git, "Start a git repository (git init)")
                            .on_hover_text(
                                "So the Git pane and the review of the agent's changes \
                                 work from the start.",
                            );
                        ui.checkbox(&mut dialog.no_attribution, "No attribution")
                            .on_hover_text(
                                "Agents must not sign their work: no Co-Authored-By or \
                                 \"Generated with\" lines in commits, pull requests or \
                                 files. Written into AGENTS.md as a rule, set in \
                                 kognit.toml (Kognit's git_commit then refuses such a \
                                 message, and every agent is told at the start of each \
                                 chat), and turned off in Claude Code's own settings.",
                            );
                    });
                    ui.end_row();
                });
            let shown = PathBuf::from(dialog.parent.trim()).join(dialog.name.trim());
            if !dialog.name.trim().is_empty() {
                ui.weak(format!(
                    "Makes {} with README.md, AGENTS.md, CLAUDE.md, kognit.toml and \
                     TASKLIST.md, then opens it.",
                    shown.display()
                ));
            }
            if let Some(error) = &dialog.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Create").clicked() || enter {
                    let spec = Spec {
                        name: dialog.name.trim().to_owned(),
                        parent: PathBuf::from(dialog.parent.trim()),
                        kind: dialog.kind,
                        git: dialog.git,
                        no_attribution: dialog.no_attribution,
                    };
                    match create(&spec) {
                        Ok(made) => outcome = Outcome::Made(spec, made),
                        Err(e) => dialog.error = Some(e),
                    }
                }
                if ui.button("Cancel").clicked() {
                    outcome = Outcome::Cancelled;
                }
            });
        });
    if !open || ui_escape(ctx) {
        return Outcome::Cancelled;
    }
    outcome
}

fn ui_escape(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_pressed(egui::Key::Escape))
}

/// Draw the Clone Repository window.
pub fn clone_ui(ctx: &egui::Context, dialog: &mut CloneDialog) -> Outcome {
    // A clone under way: has it finished?
    if let Some(rx) = &dialog.running {
        match rx.try_recv() {
            Ok(Ok(root)) => {
                dialog.running = None;
                return Outcome::Cloned {
                    url: dialog.url.trim().to_owned(),
                    root,
                };
            }
            Ok(Err(e)) => {
                dialog.running = None;
                dialog.error = Some(if e.is_empty() {
                    "git clone failed.".to_owned()
                } else {
                    e
                });
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => dialog.running = None,
        }
    }
    let busy = dialog.running.is_some();
    let mut outcome = Outcome::Open;
    let mut open = true;
    egui::Window::new("Clone Repository")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.add_enabled_ui(!busy, |ui| {
                egui::Grid::new("clone_grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Address");
                        let url = ui.add(
                            egui::TextEdit::singleline(&mut dialog.url)
                                .hint_text("https://github.com/someone/project.git")
                                .desired_width(360.0),
                        );
                        if url.changed() && !dialog.name_edited {
                            dialog.name = name_from_url(&dialog.url);
                        }
                        ui.end_row();
                        ui.label("Into");
                        folder_field(ui, &mut dialog.parent);
                        ui.end_row();
                        ui.label("Folder name");
                        if ui
                            .add(egui::TextEdit::singleline(&mut dialog.name).desired_width(200.0))
                            .changed()
                        {
                            dialog.name_edited = true;
                        }
                        ui.end_row();
                    });
            });
            if let Some(error) = &dialog.error {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(error).color(ui.visuals().error_fg_color),
                    )
                    .wrap(),
                );
            }
            ui.horizontal(|ui| {
                if busy {
                    ui.spinner();
                    ui.label("Cloning…");
                    return;
                }
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Clone").clicked() || enter {
                    let into = PathBuf::from(dialog.parent.trim()).join(dialog.name.trim());
                    dialog.error = match (dialog.url.trim(), check_name(&dialog.name)) {
                        ("", _) => Some("Paste the repository's address.".to_owned()),
                        (_, Err(e)) => Some(e),
                        _ if into.exists() => {
                            Some(format!("{} is already there.", into.display()))
                        }
                        (url, Ok(_)) => {
                            dialog.running =
                                Some(clone(url.to_owned(), into, ctx.clone()));
                            None
                        }
                    };
                }
                if ui.button("Cancel").clicked() {
                    outcome = Outcome::Cancelled;
                }
            });
        });
    // While git runs the window stays: closing it would lose the answer.
    if !busy && (!open || ui_escape(ctx)) {
        return Outcome::Cancelled;
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kognit-newproj-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn names_become_package_names_and_clone_folders() {
        assert_eq!(package_name("My Game 2"), "my-game-2");
        assert_eq!(package_name("2048"), "app-2048");
        assert_eq!(package_name("site_v2"), "site-v2");
        assert_eq!(name_from_url("https://github.com/me/site.git"), "site");
        assert_eq!(name_from_url("git@github.com:me/tool.git"), "tool");
        assert_eq!(name_from_url("https://example.com/me/repo/"), "repo");
        assert!(check_name("  ").is_err());
        assert!(check_name("a/b").is_err());
        assert!(check_name(".hidden").is_err());
    }

    #[test]
    fn every_kind_makes_its_files_and_the_agent_notes() {
        let parent = temp_dir("kinds");
        for kind in Kind::ALL {
            let spec = Spec {
                name: format!("Try {}", kind.label()),
                parent: parent.clone(),
                kind,
                git: false,
                no_attribution: false,
            };
            let made = create(&spec).unwrap();
            assert!(made.open.is_file(), "{kind:?}: {}", made.open.display());
            for file in ["AGENTS.md", "CLAUDE.md", "README.md", "TASKLIST.md", "kognit.toml"] {
                assert!(made.root.join(file).is_file(), "{kind:?} lacks {file}");
            }
            let toml = std::fs::read_to_string(made.root.join("kognit.toml")).unwrap();
            // It must read as the project config Kognit expects.
            let config: crate::workspace::ProjectConfig = toml::from_str(&toml).unwrap();
            assert_eq!(config.attribution, None, "{kind:?}");
            if kind != Kind::Empty {
                assert!(config.run_tool.is_some(), "{kind:?} has a Run tool");
            }
            assert!(!made.root.join(".claude").exists());
            // A second time: refused, nothing replaced.
            assert!(create(&spec).unwrap_err().contains("already there"));
        }
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn no_attribution_is_written_where_each_reader_looks() {
        let parent = temp_dir("attribution");
        let spec = Spec {
            name: "quiet".into(),
            parent: parent.clone(),
            kind: Kind::Rust,
            git: true,
            no_attribution: true,
        };
        let made = create(&spec).unwrap();
        let toml = std::fs::read_to_string(made.root.join("kognit.toml")).unwrap();
        let config: crate::workspace::ProjectConfig = toml::from_str(&toml).unwrap();
        assert_eq!(config.attribution, Some(false));
        assert_eq!(config.run_tool.as_deref(), Some("Run"));
        assert_eq!(config.tools.get("Run").map(String::as_str), Some("cargo run"));
        let agents = std::fs::read_to_string(made.root.join("AGENTS.md")).unwrap();
        assert!(agents.contains("does not want AI attribution"), "{agents}");
        let claude: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(made.root.join(".claude/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(claude["attribution"]["commit"], "");
        assert_eq!(claude["attribution"]["sessionUrl"], false);
        assert!(std::fs::read_to_string(made.root.join("CLAUDE.md"))
            .unwrap()
            .contains("@AGENTS.md"));
        assert!(made.root.join(".git").is_dir(), "{:?}", made.note);
        let _ = std::fs::remove_dir_all(&parent);
    }
}
