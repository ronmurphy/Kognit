//! The command palette: one box that opens files by name (Ctrl+P) or runs
//! commands (Ctrl+Shift+P, or type `>` first).
//!
//! It is the keyboard route to anything in Kognit: type a few letters of a
//! file name and press Enter, or `>save all`. It also lives in the middle
//! of the title bar, where clicking the window title opens it.
//!
//! Matching is a small fuzzy match written here rather than a crate: the
//! query's characters must appear in order, and matches that are
//! consecutive or start a word (after `/`, `_`, `-`, `.`) score higher.

use std::path::{Path, PathBuf};

use crate::theme::Palette as Colors;
use crate::workspace::{display_rel, walk_files};

/// Everything the palette can do, besides opening a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandId {
    NewFile,
    OpenFileDialog,
    OpenFolderDialog,
    CloseFolder,
    Save,
    SaveAs,
    SaveAll,
    CloseFile,
    CloseOthers,
    CloseSaved,
    CloseAll,
    NextTab,
    PrevTab,
    Find,
    FindInFiles,
    FormatDocument,
    ToggleFormatOnSave,
    GoToLine,
    GoBack,
    GoForward,
    LookUp,
    GoToDefinition,
    WhoUses,
    SelectAll,
    ToggleTerminal,
    ToggleFiles,
    ToggleChat,
    ToggleOpen,
    ToggleEditorTabs,
    ToggleKognitNotes,
    ShowOutline,
    ShowCodeMap,
    ShowTasks,
    ShowGit,
    ShowWeb,
    ResetLayout,
    LayoutCodeFirst,
    LayoutAgentFirst,
    AttachScreenshot,
    AttachImageFile,
    NewChat,
    RemoteControlOn,
    RemoteControlOff,
    RefreshFolder,
    Settings,
    HowTo,
    NewProject,
    CloneRepository,
    ShowWelcome,
    AddTool,
    RunProject,
    StopProject,
    ThemeDark,
    ThemeLight,
    ThemeSystem,
    Restart,
    Quit,
}

/// The catalogue: id, name as shown, shortcut as shown.
pub const COMMANDS: &[(CommandId, &str, &str)] = &[
    (CommandId::NewFile, "New File", "Ctrl+N"),
    (CommandId::OpenFileDialog, "Open File…", ""),
    (CommandId::OpenFolderDialog, "Open Folder…", ""),
    (CommandId::CloseFolder, "Close Folder and Chat", ""),
    (CommandId::Save, "Save", "Ctrl+S"),
    (CommandId::SaveAs, "Save As…", ""),
    (CommandId::SaveAll, "Save All", ""),
    (CommandId::CloseFile, "Close File", "Ctrl+W"),
    (CommandId::CloseOthers, "Close Other Files", ""),
    (CommandId::CloseSaved, "Close Saved Files", ""),
    (CommandId::CloseAll, "Close All Files", ""),
    (CommandId::NextTab, "Next File", "Ctrl+Tab"),
    (CommandId::PrevTab, "Previous File", "Ctrl+Shift+Tab"),
        (CommandId::Find, "Find", "Ctrl+F"),
    (
        CommandId::FindInFiles,
        "Find in Files (Search pane)",
        "Ctrl+Shift+F",
    ),
        (CommandId::FormatDocument, "Format Document", "Ctrl+Shift+I"),
    (CommandId::ToggleFormatOnSave, "Toggle Format on Save", ""),
    (CommandId::GoToLine, "Go to Line", "Ctrl+G"),
    (CommandId::GoBack, "Go Back", "Alt+Left"),
    (CommandId::GoForward, "Go Forward", "Alt+Right"),
    (
        CommandId::LookUp,
        "Look Up the Word at the Cursor (Web pane)",
        "F1",
    ),
    (
        CommandId::GoToDefinition,
        "Go to the Definition of the Word at the Cursor",
        "F12",
    ),
    (
        CommandId::WhoUses,
        "Who Uses the Word at the Cursor (Code map pane)",
        "Shift+F12",
    ),
    (CommandId::SelectAll, "Select All", "Ctrl+A"),
    (
        CommandId::ToggleTerminal,
        "Toggle Panel (Terminal, Tasks, Changes, Problems, Logs, Memory, To do, MCP, Usage, Code map, Search)",
        "Ctrl+`",
    ),
    (CommandId::ToggleFiles, "Toggle Files Sidebar", "Ctrl+B"),
    (CommandId::ToggleChat, "Toggle Chat", "Ctrl+Shift+B"),
    (
        CommandId::ShowOutline,
        "Show Outline (functions, types, headings)",
        "",
    ),
    (
        CommandId::ToggleOpen,
        "Toggle Open Files (the list of open documents)",
        "",
    ),
    (
        CommandId::ToggleEditorTabs,
        "Toggle Editor Tabs (a tab per open file above the editor)",
        "",
    ),
    (
        CommandId::ToggleKognitNotes,
        "Toggle Kognit's Notes in Chat (its own lines, not the agent's)",
        "",
    ),
    (
        CommandId::ShowCodeMap,
        "Show Code Map (who uses what, what looks unused)",
        "",
    ),
    (CommandId::ShowTasks, "Show Tasks", ""),
    (CommandId::ShowGit, "Show Git", ""),
    (CommandId::ShowWeb, "Show Web", ""),
    (CommandId::ResetLayout, "Reset Layout", ""),
    (CommandId::LayoutCodeFirst, "Layout: Code First", ""),
    (CommandId::LayoutAgentFirst, "Layout: Agent First", ""),
    (CommandId::NewChat, "New Chat", ""),
    (CommandId::AttachScreenshot, "Chat: Attach Screenshot", ""),
    (CommandId::AttachImageFile, "Chat: Attach Image File…", ""),
    // Only one of these is listed at a time (see `set_hidden`).
    (CommandId::RemoteControlOn, "Remote Control: Turn On", ""),
    (CommandId::RemoteControlOff, "Remote Control: Turn Off", ""),
    (CommandId::RefreshFolder, "Refresh Folder", ""),
    (CommandId::Settings, "Settings", ""),
    (CommandId::HowTo, "Help: How to…", ""),
    (
        CommandId::NewProject,
        "New Project… (starter files, the Run button, notes for the agents)",
        "",
    ),
    (
        CommandId::CloneRepository,
        "Clone Repository… (copy a git repository and open it)",
        "",
    ),
    (
        CommandId::ShowWelcome,
        "Show Welcome (recent projects, new ones, learning Kognit)",
        "",
    ),
    (CommandId::AddTool, "Tools: Add a tool…", ""),
    (
        CommandId::RunProject,
        "Run the project (the Run button's tool)",
        "F5",
    ),
    (CommandId::StopProject, "Stop the project's run", "Shift+F5"),
    (CommandId::ThemeDark, "Theme: Dark", ""),
    (CommandId::ThemeLight, "Theme: Light", ""),
    (CommandId::ThemeSystem, "Theme: Follow System", ""),
    (CommandId::Restart, "Restart Kognit", ""),
    (CommandId::Quit, "Quit", ""),
];

/// What the user picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    OpenFile(PathBuf),
    Run(CommandId),
    /// Start the project tool of this name (the Tools menu's entries are
    /// listed after the commands, as "Tool: <name>").
    RunTool(String),
}

#[derive(Debug, Clone)]
struct Hit {
    /// Index into `files`, or into `COMMANDS` followed by `tools` (an
    /// index past the end of `COMMANDS` is a tool: see `tool_at`).
    index: usize,
    score: i32,
}

#[derive(Default)]
pub struct CommandPalette {
    open: bool,
    query: String,
    selected: usize,
    /// Give the text box focus on the next frame (just opened).
    focus: bool,
    /// Opened this frame: the click that opened it must not count as a
    /// click outside.
    just_opened: bool,
    /// Workspace files as shown (relative, forward slashes), with the root
    /// they were listed for, so a changed root re-lists.
    files: Vec<(PathBuf, String)>,
    files_root: Option<PathBuf>,
    hits: Vec<Hit>,
    /// Whether `hits` index `COMMANDS` (true) or `files` (false). Kept with
    /// the hits so a mode switch mid-frame cannot mix the two.
    hits_are_commands: bool,
    last_query: Option<String>,
    /// Commands left out of the list for now, such as the "turn on" of
    /// something already on. Set by the app each frame.
    hidden: Vec<CommandId>,
    /// The open project's tools by name, listed after the commands. Set
    /// by the app each frame.
    tools: Vec<String>,
}

/// Files beyond this are not listed; a palette over a huge tree is useless
/// anyway and the walk would stall the frame.
const MAX_FILES: usize = 20_000;
const MAX_HITS: usize = 60;

impl CommandPalette {
    /// Open in file mode (Ctrl+P).
    pub fn open_files(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
        self.focus = true;
        self.just_opened = true;
        self.last_query = None;
    }

    /// Open in command mode (Ctrl+Shift+P): the query starts with `>`.
    pub fn open_commands(&mut self) {
        self.open_files();
        self.query = ">".to_owned();
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    /// Leave these commands out of the list (the rest come back).
    pub fn set_hidden(&mut self, ids: Vec<CommandId>) {
        if ids != self.hidden {
            self.hidden = ids;
            self.last_query = None; // list again
        }
    }

    /// The project's tools to offer as commands (the rest come back).
    pub fn set_tools(&mut self, names: Vec<String>) {
        if names != self.tools {
            self.tools = names;
            self.last_query = None; // list again
        }
    }

    /// The tool a command-mode index stands for, if it is past the end of
    /// `COMMANDS`. `checked_sub` gives `None` when the index is a command's.
    fn tool_at(&self, index: usize) -> Option<&str> {
        let i = index.checked_sub(COMMANDS.len())?;
        self.tools.get(i).map(String::as_str)
    }

    fn command_mode(&self) -> bool {
        self.query.starts_with('>')
    }

    /// (Re)list the workspace when the palette opens on a new root.
    fn refresh_files(&mut self, root: Option<&Path>) {
        if self.files_root.as_deref() == root && !self.files.is_empty() {
            return;
        }
        self.files_root = root.map(Path::to_path_buf);
        self.files = match root {
            Some(r) => {
                let mut v: Vec<(PathBuf, String)> = walk_files(r)
                    .into_iter()
                    .take(MAX_FILES)
                    .map(|p| {
                        let rel = display_rel(r, &p);
                        (p, rel)
                    })
                    .collect();
                v.sort_by(|a, b| a.1.cmp(&b.1));
                v
            }
            None => Vec::new(),
        };
        self.last_query = None;
    }

    fn recompute_hits(&mut self) {
        if self.last_query.as_deref() == Some(self.query.as_str()) {
            return;
        }
        // The project's tools as they are listed: "Tool: Run game".
        let tool_rows: Vec<String> = self.tools.iter().map(|t| tool_row(t)).collect();
        let (needle, candidates): (String, Vec<&str>) = if self.command_mode() {
            (
                self.query[1..].trim().to_owned(),
                COMMANDS
                    .iter()
                    .map(|(_, name, _)| *name)
                    .chain(tool_rows.iter().map(String::as_str))
                    .collect(),
            )
        } else {
            (
                self.query.trim().to_owned(),
                self.files.iter().map(|(_, rel)| rel.as_str()).collect(),
            )
        };
        // In command mode an index is also one into `COMMANDS`, whose id
        // says whether it is hidden.
        let command_mode = self.command_mode();
        let hidden = |index: usize| {
            command_mode
                && COMMANDS
                    .get(index)
                    .is_some_and(|(id, _, _)| self.hidden.contains(id))
        };
        let mut hits: Vec<Hit> = candidates
            .iter()
            .enumerate()
            .filter(|(index, _)| !hidden(*index))
            .filter_map(|(index, c)| fuzzy_score(&needle, c).map(|score| Hit { index, score }))
            .collect();
        // Best first; ties keep the (alphabetical) listing order.
        hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.index.cmp(&b.index)));
        hits.truncate(MAX_HITS);
        self.hits = hits;
        self.hits_are_commands = self.command_mode();
        self.selected = 0;
        self.last_query = Some(self.query.clone());
    }

    /// Draw the palette if it is open. Returns what the user picked.
    pub fn ui(&mut self, ctx: &egui::Context, c: &Colors, root: Option<&Path>) -> Option<Action> {
        if !self.open {
            return None;
        }
        self.refresh_files(root);

        // Keys first, so the text box does not swallow them.
        let (down, up, enter, esc) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
            )
        });
        if esc {
            self.close();
            return None;
        }
        let mut picked: Option<usize> = None;
        let moved = down || up;

        let mut area_rect = egui::Rect::NOTHING;
        egui::Area::new(egui::Id::unique("kognit_palette"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 44.0])
            .show(ctx, |ui| {
                let frame = egui::Frame::NONE
                    .fill(c.raised)
                    .stroke(egui::Stroke::new(1.0, c.border))
                    .corner_radius(6)
                    .shadow(ui.visuals().window_shadow)
                    .inner_margin(8);
                let r = frame.show(ui, |ui| {
                    ui.set_width(560.0);
                    let hint = if self.command_mode() {
                        "Type a command"
                    } else {
                        "Type a file name, or > for commands"
                    };
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text(hint)
                            .desired_width(f32::INFINITY)
                            .frame(
                                egui::Frame::NONE
                                    .fill(c.base)
                                    .inner_margin(6)
                                    .corner_radius(4),
                            ),
                    );
                    if self.focus {
                        edit.request_focus();
                        self.focus = false;
                    }
                    // The query may have just changed (or switched mode):
                    // rebuild the list now, before anything indexes it.
                    self.recompute_hits();
                    let n = self.hits.len();
                    if down && n > 0 {
                        self.selected = (self.selected + 1) % n;
                    }
                    if up && n > 0 {
                        self.selected = (self.selected + n - 1) % n;
                    }
                    if enter && n > 0 {
                        picked = Some(self.selected);
                    }
                    ui.add_space(6.0);
                    if n == 0 {
                        ui.label(egui::RichText::new("No matches").color(c.muted));
                    }
                    egui::ScrollArea::vertical()
                        .max_height(360.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for (row, hit) in self.hits.iter().enumerate() {
                                let selected = row == self.selected;
                                let (primary, secondary) = if let (true, Some(tool)) =
                                    (self.hits_are_commands, self.tool_at(hit.index))
                                {
                                    (tool_row(tool), String::new())
                                } else if self.hits_are_commands {
                                    let Some((_, name, key)) = COMMANDS.get(hit.index) else {
                                        continue;
                                    };
                                    ((*name).to_owned(), (*key).to_owned())
                                } else {
                                    let Some((_, rel)) = self.files.get(hit.index) else {
                                        continue;
                                    };
                                    match rel.rsplit_once('/') {
                                        Some((dir, name)) => (name.to_owned(), dir.to_owned()),
                                        None => (rel.clone(), String::new()),
                                    }
                                };
                                let resp = row_ui(ui, c, selected, &primary, &secondary);
                                if selected && moved {
                                    resp.scroll_to_me(Some(egui::Align::Center));
                                }
                                if resp.clicked() {
                                    picked = Some(row);
                                }
                            }
                        });
                });
                area_rect = r.response.rect;
            });

        // A click outside closes it (not the click that opened it).
        let clicked_outside = !self.just_opened
            && ctx.input(|i| {
                i.pointer.any_pressed()
                    && i.pointer
                        .interact_pos()
                        .is_some_and(|pos| !area_rect.contains(pos))
            });
        self.just_opened = false;
        if clicked_outside {
            self.close();
            return None;
        }

        let row = picked?;
        let hit = self.hits.get(row)?.index;
        let action = if let (true, Some(tool)) = (self.hits_are_commands, self.tool_at(hit)) {
            Action::RunTool(tool.to_owned())
        } else if self.hits_are_commands {
            Action::Run(COMMANDS.get(hit)?.0)
        } else {
            Action::OpenFile(self.files.get(hit)?.0.clone())
        };
        self.close();
        Some(action)
    }
}

/// One result row: name on the left, folder or shortcut on the right.
fn row_ui(
    ui: &mut egui::Ui,
    c: &Colors,
    selected: bool,
    primary: &str,
    secondary: &str,
) -> egui::Response {
    let height = 26.0;
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    if selected || resp.hovered() {
        ui.painter()
            .rect_filled(rect, 4.0, if selected { c.active } else { c.hover });
    }
    if selected {
        let bar = egui::Rect::from_min_size(rect.min, egui::vec2(2.0, height));
        ui.painter().rect_filled(bar, 0.0, c.accent);
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    ui.painter().text(
        egui::pos2(rect.left() + 10.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        primary,
        font.clone(),
        c.text,
    );
    if !secondary.is_empty() {
        ui.painter().text(
            egui::pos2(rect.right() - 10.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            secondary,
            font,
            c.muted,
        );
    }
    resp
}

/// Fuzzy score of `query` against `candidate`, higher is better; `None`
/// when the query's characters do not all appear in order. An empty query
/// matches everything with a score of 0 (so the list shows as is).
/// A project tool as the palette lists it.
fn tool_row(name: &str) -> String {
    format!("Tool: {name}")
}

pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    let q: Vec<char> = query.to_lowercase().chars().collect();
    if q.is_empty() {
        return Some(0);
    }
    let cand: Vec<char> = candidate.to_lowercase().chars().collect();
    let mut score = 0;
    let mut qi = 0;
    let mut prev_matched = false;
    for (i, &ch) in cand.iter().enumerate() {
        if qi < q.len() && ch == q[qi] {
            score += 10;
            if prev_matched {
                score += 8; // consecutive letters, e.g. "app" in "app.rs"
            }
            let word_start = i == 0 || matches!(cand[i - 1], '/' | '_' | '-' | '.' | ' ');
            if word_start {
                score += 6; // "mr" matches "main.rs" at m and r
            }
            qi += 1;
            prev_matched = true;
        } else {
            prev_matched = false;
            if qi > 0 {
                score -= 1; // every skipped character after the first match
            }
        }
    }
    (qi == q.len()).then(|| score - (cand.len() as i32) / 8) // prefer short candidates a little
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_prefers_consecutive_and_word_starts() {
        assert!(fuzzy_score("xyz", "main.rs").is_none());
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        let exact = fuzzy_score("main", "src/main.rs").unwrap();
        let spread = fuzzy_score("main", "src/mxaxixn.rs").unwrap();
        assert!(exact > spread, "{exact} vs {spread}");
        // Case-insensitive, and initials match word starts.
        assert!(fuzzy_score("MR", "main.rs").is_some());
        let initials = fuzzy_score("dt", "doc_tools.rs").unwrap();
        let other = fuzzy_score("dt", "editor.rs").unwrap();
        assert!(initials > other, "{initials} vs {other}");
    }

    #[test]
    fn command_mode_lists_commands_and_file_mode_lists_files() {
        let mut p = CommandPalette {
            files: vec![
                (PathBuf::from("/w/a.rs"), "a.rs".into()),
                (PathBuf::from("/w/src/b.rs"), "src/b.rs".into()),
            ],
            files_root: Some(PathBuf::from("/w")),
            ..Default::default()
        };
        p.open_files();
        p.query = "b".into();
        p.recompute_hits();
        assert_eq!(p.hits.len(), 1);
        assert_eq!(p.files[p.hits[0].index].1, "src/b.rs");
        p.open_commands();
        p.query = ">save al".into();
        p.recompute_hits();
        assert_eq!(COMMANDS[p.hits[0].index].0, CommandId::SaveAll);
        // A hidden command is not offered; the other of the pair is.
        p.set_hidden(vec![CommandId::RemoteControlOn]);
        p.query = ">remote control".to_owned();
        p.recompute_hits();
        let ids: Vec<CommandId> = p.hits.iter().map(|h| COMMANDS[h.index].0).collect();
        assert!(ids.contains(&CommandId::RemoteControlOff), "{ids:?}");
        assert!(!ids.contains(&CommandId::RemoteControlOn), "{ids:?}");
        assert!(p.command_mode());
        assert!(p.hits_are_commands);
        // The project's tools are listed after the commands.
        p.set_tools(vec!["Run game".into(), "Godot editor".into()]);
        p.query = ">godot".into();
        p.recompute_hits();
        assert_eq!(p.tool_at(p.hits[0].index), Some("Godot editor"));
        assert_eq!(p.tool_at(0), None, "a command's index is not a tool");
        // Back to files: the hits say which table they belong to.
        p.query = "a".into();
        p.recompute_hits();
        assert!(!p.hits_are_commands);
        assert!(p.hits.iter().all(|h| h.index < p.files.len()));
    }
}
