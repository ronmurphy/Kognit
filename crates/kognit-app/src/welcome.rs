//! The Welcome pane: where to start. A tab beside the Editor and Web that
//! lists ways to begin (a new file, a new project, a clone), the projects
//! and files worked on before (from `history.rs`), and where to learn
//! Kognit. With **Show at start-up** ticked, Kognit opens on it instead of
//! the last project.
//!
//! Each project row shows the title of its last chat. Reading that means
//! opening the project's saved chat, which can be large, so it is done on
//! a thread when the pane is first drawn and the rows fill in as it ends.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use crate::history::History;
use crate::theme::Palette;

/// How many projects and files are listed before "Show all".
const SHOWN_PROJECTS: usize = 10;
const SHOWN_FILES: usize = 8;

/// What a click on the pane asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    NewFile,
    OpenFile,
    OpenFolder,
    NewProject,
    CloneRepository,
    OpenProject(PathBuf),
    /// Take a project off the list (the folder is not touched).
    Forget(PathBuf),
    OpenRecentFile(PathBuf),
    HowTo,
    Commands,
    Settings,
    About,
    /// The "Show at start-up" tick changed.
    ShowAtStartup(bool),
}

#[derive(Default)]
pub struct WelcomePane {
    /// The title of each project's last chat, once read.
    chat_titles: HashMap<PathBuf, String>,
    /// The reading under way.
    reading: Option<mpsc::Receiver<(PathBuf, String)>>,
    /// The projects the titles were read for: read again when the list
    /// changes.
    read_for: Vec<PathBuf>,
    /// Every project listed, not only the first few.
    show_all: bool,
}

/// The title of the chat a project had open last, from its session file
/// and its saved chats, or `None` when it has none.
fn last_chat_title(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join(".kognit").join("session.toml")).ok()?;
    let session: crate::session::FolderSession = toml::from_str(&text).ok()?;
    let id = session.chat_id?;
    let dir = crate::chats::store_dir(Some(root))?;
    crate::chats::title(&dir, &id)
}

/// A path as people write it: the home folder as `~`.
fn short_path(path: &Path) -> String {
    match dirs::home_dir().and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

impl WelcomePane {
    /// Start reading the chat titles of the projects listed, if the list
    /// is not the one they were read for.
    fn read_titles(&mut self, projects: &[PathBuf], ctx: &egui::Context) {
        if self.read_for == projects {
            return;
        }
        self.read_for = projects.to_vec();
        let (tx, rx) = mpsc::channel();
        let wanted = projects.to_vec();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for root in wanted {
                if let Some(title) = last_chat_title(&root) {
                    if tx.send((root, title)).is_err() {
                        return; // the pane moved on
                    }
                    ctx.request_repaint();
                }
            }
        });
        self.reading = Some(rx);
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        history: &History,
        show_at_startup: bool,
    ) -> Option<Action> {
        let mut action = None;
        // Titles read so far.
        if let Some(rx) = &self.reading {
            while let Ok((root, title)) = rx.try_recv() {
                self.chat_titles.insert(root, title);
            }
        }
        let shown_count = if self.show_all {
            history.projects.len()
        } else {
            SHOWN_PROJECTS
        };
        let listed: Vec<PathBuf> = history
            .projects
            .iter()
            .take(shown_count)
            .map(|p| p.path.clone())
            .collect();
        self.read_titles(&listed, ui.ctx());

        egui::ScrollArea::vertical()
            .id_salt("welcome")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // A column of readable width, centred in a wide pane.
                let width = ui.available_width().min(1000.0);
                let side = ((ui.available_width() - width) / 2.0).max(0.0);
                ui.horizontal(|ui| {
                    ui.add_space(side);
                    ui.vertical(|ui| {
                        ui.set_width(width - 24.0);
                        ui.add_space(28.0);
                        ui.label(egui::RichText::new("Kognit").size(30.0).color(p.text));
                        ui.label(
                            egui::RichText::new(format!(
                                "version {}: an editor with the agent beside it",
                                env!("CARGO_PKG_VERSION")
                            ))
                            .color(p.muted),
                        );
                        ui.add_space(22.0);
                        let wide = width > 720.0;
                        if wide {
                            ui.columns(2, |cols| {
                                self.left_column(&mut cols[0], p, history, &mut action);
                                Self::right_column(&mut cols[1], p, history, &mut action);
                            });
                        } else {
                            self.left_column(ui, p, history, &mut action);
                            ui.add_space(16.0);
                            Self::right_column(ui, p, history, &mut action);
                        }
                        ui.add_space(26.0);
                        let mut tick = show_at_startup;
                        if ui
                            .checkbox(&mut tick, "Show Welcome at start-up")
                            .on_hover_text(
                                "Kognit opens on this pane, with no project open, and you \
                                 pick one. Untick to have it reopen the last project \
                                 instead. Also in Settings ▸ Appearance.",
                            )
                            .changed()
                        {
                            action = Some(Action::ShowAtStartup(tick));
                        }
                        ui.add_space(20.0);
                    });
                });
            });
        action
    }

    /// A heading for one part of the page.
    fn heading(ui: &mut egui::Ui, p: &Palette, text: &str) {
        ui.label(egui::RichText::new(text).size(18.0).color(p.text));
        ui.add_space(4.0);
    }

    /// A row that reads as a link: an icon, then the words in the accent
    /// colour. Returns whether it was clicked.
    fn link(ui: &mut egui::Ui, p: &Palette, icon: &str, text: &str, hint: &str) -> bool {
        // The icon in a box of its own width, so the words line up and do
        // not touch it (Nerd Font icons are wider than a space allows for).
        let r = ui
            .horizontal(|ui| {
                ui.add_sized(
                    [20.0, 18.0],
                    egui::Label::new(egui::RichText::new(icon).color(p.accent).size(14.5)),
                );
                ui.add(
                    egui::Label::new(egui::RichText::new(text).color(p.accent).size(14.5))
                        .sense(egui::Sense::click()),
                )
            })
            .inner;
        let r = if hint.is_empty() { r } else { r.on_hover_text(hint) };
        if r.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        r.clicked()
    }

    fn left_column(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        history: &History,
        action: &mut Option<Action>,
    ) {
        Self::heading(ui, p, "Start");
        // Nerd Font icons (the font is built in).
        let starts = [
            ("\u{f15b}", "New File", "Ctrl+N: an untitled document", Action::NewFile),
            (
                "\u{f07b}",
                "New Project…",
                "A folder made ready to work in: starter files for Rust, a web page, \
                 TypeScript, Python or Godot, the Run button set up, and notes for the \
                 agents (AGENTS.md, CLAUDE.md)",
                Action::NewProject,
            ),
            ("\u{f15c}", "Open File…", "", Action::OpenFile),
            ("\u{f07c}", "Open Folder…", "", Action::OpenFolder),
            (
                "\u{e702}",
                "Clone Repository…",
                "Copy a git repository from its address (GitHub and the like) and open it",
                Action::CloneRepository,
            ),
        ];
        for (icon, text, hint, act) in starts {
            if Self::link(ui, p, icon, text, hint) {
                *action = Some(act);
            }
            ui.add_space(2.0);
        }

        ui.add_space(18.0);
        Self::heading(ui, p, "Recent projects");
        if history.projects.is_empty() {
            ui.label(egui::RichText::new("None yet: open or make one above.").color(p.muted));
        }
        let limit = if self.show_all {
            usize::MAX
        } else {
            SHOWN_PROJECTS
        };
        for project in history.projects.iter().take(limit) {
            let exists = project.path.is_dir();
            ui.horizontal(|ui| {
                let name = egui::RichText::new(project.name()).size(14.5);
                let name = if exists {
                    name.color(p.accent)
                } else {
                    name.color(p.muted).strikethrough()
                };
                let r = ui
                    .add(egui::Label::new(name).sense(egui::Sense::click()))
                    .on_hover_text(if exists {
                        format!(
                            "Open {} with its tabs and its last chat",
                            project.path.display()
                        )
                    } else {
                        format!("{} is not there any more", project.path.display())
                    });
                if exists && r.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if exists && r.clicked() {
                    *action = Some(Action::OpenProject(project.path.clone()));
                }
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(short_path(
                            project.path.parent().unwrap_or(&project.path),
                        ))
                        .color(p.muted),
                    )
                    .truncate(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("×")
                        .on_hover_text("Take it off this list (the folder is not touched)")
                        .clicked()
                    {
                        *action = Some(Action::Forget(project.path.clone()));
                    }
                });
            });
            // When, how it began, and where its chat left off.
            let mut about: Vec<String> = Vec::new();
            if project.last_opened > 0 {
                about.push(crate::timefmt::from_unix(project.last_opened));
            }
            if let Some(origin) = project.origin() {
                about.push(origin);
            }
            if let Some(title) = self.chat_titles.get(&project.path) {
                about.push(format!("chat: “{title}”"));
            }
            if !about.is_empty() {
                ui.add(
                    egui::Label::new(egui::RichText::new(about.join(" · ")).small().color(p.muted))
                        .truncate(),
                );
            }
            ui.add_space(5.0);
        }
        if history.projects.len() > SHOWN_PROJECTS {
            let text = if self.show_all {
                "Show fewer".to_owned()
            } else {
                format!("Show all {}", history.projects.len())
            };
            if ui.small_button(text).clicked() {
                self.show_all = !self.show_all;
            }
        }
    }

    fn right_column(ui: &mut egui::Ui, p: &Palette, history: &History, action: &mut Option<Action>) {
        Self::heading(ui, p, "Learn");
        let learn = [
            (
                "\u{f059}",
                "How to…",
                "Short answers: folders, chats, reviews, the phone (Help ▸ How to…)",
                Action::HowTo,
            ),
            (
                "\u{f120}",
                "All commands",
                "Everything Kognit can do, searchable (Ctrl+Shift+P)",
                Action::Commands,
            ),
            ("\u{f013}", "Settings", "The agent, the theme, start-up", Action::Settings),
            ("\u{f05a}", "About Kognit", "", Action::About),
        ];
        for (icon, text, hint, act) in learn {
            if Self::link(ui, p, icon, text, hint) {
                *action = Some(act);
            }
            ui.add_space(2.0);
        }
        let files: Vec<&PathBuf> = history
            .files
            .iter()
            .filter(|f| f.is_file())
            .take(SHOWN_FILES)
            .collect();
        if !files.is_empty() {
            ui.add_space(18.0);
            Self::heading(ui, p, "Recent files");
            for file in files {
                let name = file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                ui.horizontal(|ui| {
                    let r = ui
                        .add(
                            egui::Label::new(egui::RichText::new(name).color(p.accent))
                                .sense(egui::Sense::click()),
                        )
                        .on_hover_text(file.display().to_string());
                    if r.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if r.clicked() {
                        *action = Some(Action::OpenRecentFile(file.clone()));
                    }
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(short_path(file.parent().unwrap_or(file)))
                                .small()
                                .color(p.muted),
                        )
                        .truncate(),
                    );
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_is_written_as_a_tilde() {
        if let Some(home) = dirs::home_dir() {
            assert_eq!(short_path(&home), "~");
            assert_eq!(short_path(&home.join("Documents")), "~/Documents");
        }
        assert_eq!(short_path(Path::new("/opt/x")), "/opt/x");
    }
}
