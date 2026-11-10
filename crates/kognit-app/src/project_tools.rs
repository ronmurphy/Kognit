//! A project's own programs: the Tools menu.
//!
//! A project lists the programs that belong to its work ("Godot editor",
//! "Run game", "Docs server") by name, each with the command that starts
//! it. Kognit shows them in the Tools menu and the command palette, and
//! the agent can list, add and start them (`project_tools`,
//! `add_project_tool`, `run_project_tool`), so "start the game" means the
//! same command whoever says it. This is what makes Kognit useful to a
//! project in any toolkit without knowing the toolkit.
//!
//! Where the list lives, later files winning for a name they share:
//!
//! 1. `kognit.toml` in the project folder: the team's, committed.
//! 2. `.kognit/kognit.toml`: personal settings, written by hand.
//! 3. `.kognit/tools.toml`: the one Kognit writes (Tools ▸ Add a tool…,
//!    the agent's `add_project_tool`). It has the same `[tools]` table,
//!    so an entry can be moved into `kognit.toml` to share it.
//!
//! ```toml
//! [tools]
//! "Godot editor" = "godot --editor --path ."
//! "Run game" = "godot --path ."
//! ```
//!
//! A tool runs in the project folder, in the background, as a row in the
//! Tasks pane with its output logged, like `start_command`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::workspace::{ProjectConfig, PERSONAL_CONFIG, PROJECT_CONFIG};

/// The file Kognit itself writes tools to, inside the project folder.
pub const TOOLS_FILE: &str = ".kognit/tools.toml";

/// The comment at the top of `TOOLS_FILE`.
const HEADER: &str = "\
# Programs this project uses, shown in Kognit's Tools menu. Kognit writes
# this file (Tools > Add a tool, or the agent's add_project_tool); you can
# edit it too. Each line is: \"Name in the menu\" = \"command to run\".
# Commands run in the project folder. To share a tool with everyone who
# works on the project, move its line into kognit.toml's [tools] table.
";

/// Longest name and command taken, so a menu row and a card stay readable.
const MAX_NAME: usize = 60;
const MAX_COMMAND: usize = 2000;

/// One entry of the Tools menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectTool {
    /// As shown in the menu ("Godot editor").
    pub name: String,
    /// Run with `sh -c` in the project folder.
    pub command: String,
    /// Whether it comes from the file Kognit writes, and so can be removed
    /// from the menu; the others are changed by editing their file.
    pub removable: bool,
}

impl ProjectTool {
    /// The tool's name as a background command's name and log file:
    /// `Godot editor` becomes `godot-editor` (letters, digits, `-`).
    pub fn slug(&self) -> String {
        slug(&self.name)
    }
}

/// `name` in lower case with every run of other characters as one `-`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_owned();
    if out.is_empty() {
        "tool".to_owned()
    } else {
        out
    }
}

/// One file's settings; empty if the file is missing or malformed (a
/// malformed one is reported in the log).
fn read_file(path: &Path) -> ProjectConfig {
    let Ok(text) = std::fs::read_to_string(path) else {
        return ProjectConfig::default();
    };
    toml::from_str::<ProjectConfig>(&text).unwrap_or_else(|e| {
        tracing::warn!("{}: {e}", path.display());
        ProjectConfig::default()
    })
}

/// The `[tools]` table of one file.
fn read_tools(path: &Path) -> BTreeMap<String, String> {
    read_file(path).tools
}

/// The project's tools, by name (a `BTreeMap` keeps them in name order).
pub fn load(root: &Path) -> Vec<ProjectTool> {
    let mut all: BTreeMap<String, ProjectTool> = BTreeMap::new();
    for (rel, removable) in [
        (PROJECT_CONFIG, false),
        (PERSONAL_CONFIG, false),
        (TOOLS_FILE, true),
    ] {
        for (name, command) in read_tools(&root.join(rel)) {
            if name.trim().is_empty() || command.trim().is_empty() {
                continue;
            }
            // A later file's entry replaces an earlier one of that name.
            all.insert(
                name.clone(),
                ProjectTool {
                    name,
                    command,
                    removable,
                },
            );
        }
    }
    all.into_values().collect()
}

/// The tool called `name`, compared without regard to case, or by its
/// slug (so the agent may say `godot-editor` for "Godot editor").
pub fn find<'a>(tools: &'a [ProjectTool], name: &str) -> Option<&'a ProjectTool> {
    let wanted = name.trim();
    tools
        .iter()
        .find(|t| t.name.eq_ignore_ascii_case(wanted))
        .or_else(|| tools.iter().find(|t| t.slug() == slug(wanted)))
}

/// Check a name and command before they are saved: the reason, if they
/// cannot be.
pub fn check(name: &str, command: &str) -> Result<(), String> {
    let (name, command) = (name.trim(), command.trim());
    if name.is_empty() {
        return Err("the tool needs a name".into());
    }
    if command.is_empty() {
        return Err("the tool needs a command".into());
    }
    if name.chars().count() > MAX_NAME {
        return Err(format!("the name is longer than {MAX_NAME} characters"));
    }
    if command.chars().count() > MAX_COMMAND {
        return Err(format!(
            "the command is longer than {MAX_COMMAND} characters"
        ));
    }
    // One line each: a menu row, and one command on the approval card.
    if name.contains('\n') || command.contains('\n') {
        return Err("the name and the command are one line each".into());
    }
    Ok(())
}

/// What `TOOLS_FILE` holds: the Run button's tool, if one was picked
/// here, and the table. The plain key is first, as TOML needs.
#[derive(serde::Serialize)]
struct ToolsFile<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    run_tool: Option<&'a str>,
    tools: &'a BTreeMap<String, String>,
}

/// Write the file Kognit owns, whole.
fn write_own(
    root: &Path,
    run_tool: Option<&str>,
    tools: &BTreeMap<String, String>,
) -> Result<(), String> {
    let body = toml::to_string_pretty(&ToolsFile { run_tool, tools }).map_err(|e| e.to_string())?;
    crate::workspace::write_file(&root.join(TOOLS_FILE), &format!("{HEADER}\n{body}"))
}

/// Write the file's tools, keeping its Run button choice.
fn write_tools(root: &Path, tools: &BTreeMap<String, String>) -> Result<(), String> {
    let run_tool = read_file(&root.join(TOOLS_FILE)).run_tool;
    write_own(root, run_tool.as_deref(), tools)
}

/// The tool behind the Run button (F5): the name the project's files
/// give as `run_tool`, the later file winning, if a tool of that name
/// exists. An empty name means none.
pub fn run_tool(root: &Path, tools: &[ProjectTool]) -> Option<ProjectTool> {
    let mut name = None;
    for rel in [PROJECT_CONFIG, PERSONAL_CONFIG, TOOLS_FILE] {
        if let Some(n) = read_file(&root.join(rel)).run_tool {
            name = Some(n);
        }
    }
    find(tools, &name?).cloned()
}

/// Pick the tool behind the Run button, or none. Saved in the file Kognit
/// writes; "none" is saved as an empty name, so that it also overrides a
/// choice made in `kognit.toml`.
pub fn set_run_tool(root: &Path, name: Option<&str>) -> Result<(), String> {
    let tools = read_tools(&root.join(TOOLS_FILE));
    write_own(root, Some(name.unwrap_or("").trim()), &tools)
}

/// Add a tool to the file Kognit writes, or change the command of one
/// already there. Returns whether a tool of that name was replaced.
pub fn add(root: &Path, name: &str, command: &str) -> Result<bool, String> {
    check(name, command)?;
    let mut tools = read_tools(&root.join(TOOLS_FILE));
    let replaced = tools
        .insert(name.trim().to_owned(), command.trim().to_owned())
        .is_some();
    write_tools(root, &tools)?;
    Ok(replaced)
}

/// Take a tool out of the file Kognit writes. A tool that comes from
/// `kognit.toml` is not Kognit's to remove: the error says where it is.
pub fn remove(root: &Path, name: &str) -> Result<(), String> {
    let all = load(root);
    let Some(tool) = find(&all, name) else {
        return Err(format!("there is no tool called `{}`", name.trim()));
    };
    if !tool.removable {
        return Err(format!(
            "`{}` is listed in kognit.toml (or .kognit/kognit.toml), which Kognit \
             does not rewrite: remove its line from the [tools] table there",
            tool.name
        ));
    }
    let mut tools = read_tools(&root.join(TOOLS_FILE));
    tools.remove(&tool.name);
    write_tools(root, &tools)
}

/// A program found on this computer, offered when adding a tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// Its name in the applications menu, or the program file's name.
    pub name: String,
    /// The command that starts it.
    pub command: String,
}

/// The folders desktop entries (`*.desktop`, one per installed
/// application) are kept in: the user's own, the system's, Flatpak's.
fn application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(data) = dirs::data_dir() {
        dirs.push(data.join("applications"));
        dirs.push(data.join("flatpak/exports/share/applications"));
    }
    // `XDG_DATA_DIRS` lists the system's data folders, `:` between them.
    let system =
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".to_owned());
    for dir in system.split(':').filter(|d| !d.is_empty()) {
        dirs.push(Path::new(dir).join("applications"));
    }
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs
}

/// The name and command in a desktop entry's text, if it is an
/// application meant to be shown. `Exec` may carry placeholders for files
/// to open (`%U`, `%f`): they are dropped, since a tool is started bare.
pub fn parse_desktop_entry(text: &str) -> Option<Program> {
    let (mut name, mut exec) = (None, None);
    let mut in_main = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            // Only the main section; the others are extra actions.
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match (key.trim(), value.trim()) {
            ("Name", v) => name = Some(v.to_owned()),
            ("Exec", v) => exec = Some(v.to_owned()),
            ("NoDisplay" | "Hidden", "true") => return None,
            ("Type", v) if v != "Application" => return None,
            _ => {}
        }
    }
    let exec = exec?;
    // Drop the two-character placeholders (`%U`, `%f`...), keep the rest.
    let words: Vec<&str> = exec
        .split_whitespace()
        .filter(|word| !(word.len() == 2 && word.starts_with('%')))
        .collect();
    let command = words.join(" ").replace("%%", "%");
    if command.is_empty() {
        return None;
    }
    Some(Program {
        name: name?,
        command,
    })
}

/// Every program found: the installed applications by their menu name,
/// then the program files on `PATH` (`godot`, `blender`, `python3`).
/// Read once when the Add a tool window opens; a few thousand entries.
pub fn installed_programs() -> Vec<Program> {
    let mut found: BTreeMap<String, Program> = BTreeMap::new();
    for dir in application_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "desktop") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if let Some(p) = parse_desktop_entry(&text) {
                // The first folder listed wins (the user's own).
                found.entry(p.name.to_lowercase()).or_insert(p);
            }
        }
    }
    let mut programs: Vec<Program> = found.into_values().collect();
    let mut on_path: BTreeMap<String, Program> = BTreeMap::new();
    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(':').filter(|d| !d.is_empty()) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let file = entry.file_name().to_string_lossy().into_owned();
                on_path.entry(file.clone()).or_insert(Program {
                    name: file.clone(),
                    command: file,
                });
            }
        }
    }
    programs.extend(on_path.into_values());
    programs
}

/// The programs whose name or command contains `query` (any case), names
/// that start with it first, at most `limit`.
pub fn search<'a>(programs: &'a [Program], query: &str, limit: usize) -> Vec<&'a Program> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(bool, &Program)> = programs
        .iter()
        .filter_map(|p| {
            let name = p.name.to_lowercase();
            let starts = name.starts_with(&q);
            (starts || name.contains(&q) || p.command.to_lowercase().contains(&q))
                .then_some((starts, p))
        })
        .collect();
    // `sort_by_key` is stable: within each group the listing order stays.
    // `!starts` puts the names that start with the query first.
    hits.sort_by_key(|(starts, _)| !starts);
    hits.into_iter().take(limit).map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kognit-ptools-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".kognit")).unwrap();
        dir
    }

    #[test]
    fn tools_come_from_three_files_and_kognit_writes_only_its_own() {
        let root = temp_root("files");
        assert!(load(&root).is_empty());
        std::fs::write(
            root.join("kognit.toml"),
            "[tools]\n\"Run game\" = \"godot --path .\"\n\"Docs\" = \"mdbook serve\"\n",
        )
        .unwrap();
        // Adding makes Kognit's own file; a name already in kognit.toml
        // is overridden by it.
        assert!(!add(&root, "Godot editor", " godot --editor --path . ").unwrap());
        assert!(!add(&root, "Docs", "mdbook serve --open").unwrap());
        assert!(
            add(&root, "Docs", "mdbook serve -p 4000").unwrap(),
            "replaced"
        );
        let tools = load(&root);
        let listed: Vec<(&str, &str, bool)> = tools
            .iter()
            .map(|t| (t.name.as_str(), t.command.as_str(), t.removable))
            .collect();
        assert_eq!(
            listed,
            [
                ("Docs", "mdbook serve -p 4000", true),
                ("Godot editor", "godot --editor --path .", true),
                ("Run game", "godot --path .", false),
            ]
        );
        // Found by name in any case, or by slug.
        assert_eq!(find(&tools, "godot EDITOR").unwrap().slug(), "godot-editor");
        assert_eq!(find(&tools, "run-game").unwrap().name, "Run game");
        assert!(find(&tools, "nope").is_none());
        // The file says what it is, and is still valid TOML.
        let text = std::fs::read_to_string(root.join(TOOLS_FILE)).unwrap();
        assert!(text.starts_with("# Programs this project uses"), "{text}");
        // Removing: Kognit's own entries only. Docs then shows the team's.
        remove(&root, "Docs").unwrap();
        assert_eq!(find(&load(&root), "Docs").unwrap().command, "mdbook serve");
        // The Run button: none until picked; kept when tools are rewritten;
        // "none" overrides a choice made in kognit.toml.
        assert_eq!(run_tool(&root, &load(&root)), None);
        set_run_tool(&root, Some("run game")).unwrap();
        add(&root, "Extra", "true").unwrap();
        let pinned = run_tool(&root, &load(&root)).unwrap();
        assert_eq!(pinned.name, "Run game");
        set_run_tool(&root, None).unwrap();
        assert_eq!(run_tool(&root, &load(&root)), None);
        remove(&root, "Extra").unwrap();
        let err = remove(&root, "Run game").unwrap_err();
        assert!(err.contains("kognit.toml"), "{err}");
        assert!(remove(&root, "nope").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn names_and_commands_are_checked_and_slugged() {
        assert!(check("Run", "make run").is_ok());
        assert!(check(" ", "x").is_err());
        assert!(check("x", " ").is_err());
        assert!(check("two\nlines", "x").is_err());
        assert!(check(&"n".repeat(61), "x").is_err());
        assert_eq!(slug("  Godot  Editor (4.3)! "), "godot-editor-4-3");
        assert_eq!(slug("***"), "tool");
    }

    #[test]
    fn desktop_entries_give_a_name_and_a_bare_command() {
        let entry = "[Desktop Entry]\nType=Application\nName=Godot Engine\n\
                     Exec=godot %f\nIcon=godot\n\n[Desktop Action New]\nName=New\nExec=godot --new\n";
        assert_eq!(
            parse_desktop_entry(entry),
            Some(Program {
                name: "Godot Engine".into(),
                command: "godot".into()
            })
        );
        // Hidden entries, links and entries without a command are not programs.
        assert_eq!(
            parse_desktop_entry("[Desktop Entry]\nName=X\nExec=x\nNoDisplay=true\n"),
            None
        );
        assert_eq!(
            parse_desktop_entry("[Desktop Entry]\nType=Link\nName=X\nExec=x\n"),
            None
        );
        assert_eq!(parse_desktop_entry("[Desktop Entry]\nName=X\n"), None);
        // Searching: names that start with the query come first.
        let programs = vec![
            Program {
                name: "Blender".into(),
                command: "blender".into(),
            },
            Program {
                name: "The Godot thing".into(),
                command: "tgt".into(),
            },
            Program {
                name: "Godot Engine".into(),
                command: "godot".into(),
            },
        ];
        let names: Vec<&str> = search(&programs, "GODOT", 5)
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, ["Godot Engine", "The Godot thing"]);
        assert!(search(&programs, " ", 5).is_empty());
        assert_eq!(search(&programs, "e", 1).len(), 1);
    }
}
