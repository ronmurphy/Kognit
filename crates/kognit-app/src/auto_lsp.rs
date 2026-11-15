//! Starting a project's language server by itself (Settings ▸ Advanced ▸
//! "Start a project's language server when one of its files is opened").
//!
//! When the setting is on and a file is opened that the project's
//! `kognit.toml` names a server for (`.rs` and rust-analyzer), the server
//! starts, so the new code editor completes from it at once. But the
//! command comes from the project, and a project may be someone else's (a
//! repository just cloned), so the first time Kognit asks: "Start
//! rust-analyzer by itself for this project?". A yes is remembered in the
//! user's own settings (`Settings::approved_language_servers`), with the
//! command line as it was: if the project later names another command, it
//! asks again. "Not now" holds until Kognit closes.
//!
//! A server reached on a port where something already listens (Godot's,
//! with the Godot editor open) is connected to without asking: that runs
//! nothing. One reached only on a port, with nothing there, is left alone.
//!
//! The check runs when the open file changes, and again every minute, so
//! a server that stopped after a quarter of an hour unused comes back
//! while the same file stays open.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::config::ApprovedServer;
use crate::lsp::FileServer;

/// How often the open file is looked at again, for a server that has
/// stopped (idle) while the file stayed open.
const RECHECK: Duration = Duration::from_secs(60);

/// What to do about the server for the open file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Running, or "not now" this session, or no server: nothing.
    Nothing,
    /// Approved with this command line: start it.
    Start,
    /// Not approved yet (or its command changed): ask.
    Ask,
}

/// The approval a server would have: its project, its name, its command.
pub fn approval_of(root: &Path, server: &FileServer) -> ApprovedServer {
    ApprovedServer {
        root: root.display().to_string(),
        name: server.name.clone(),
        command: server.command_line.clone(),
    }
}

/// What to do for `server` in `root`, given the approvals and this
/// session's "not now"s.
pub fn decide(
    root: &Path,
    server: &FileServer,
    approved: &[ApprovedServer],
    declined: &HashSet<ApprovedServer>,
) -> Decision {
    if server.running {
        return Decision::Nothing;
    }
    // Something listens on its port: connecting runs nothing.
    if server.listening {
        return Decision::Start;
    }
    // Nothing to connect to, and no program to start.
    if !server.has_program {
        return Decision::Nothing;
    }
    let approval = approval_of(root, server);
    if approved.contains(&approval) {
        Decision::Start
    } else if declined.contains(&approval) {
        Decision::Nothing
    } else {
        Decision::Ask
    }
}

/// The app's part: what was looked at last, the question open, and the
/// "not now"s of this session.
#[derive(Default)]
pub struct AutoLsp {
    /// The file looked at last, and when.
    seen: Option<(PathBuf, Instant)>,
    /// The question on screen: the project and its server.
    pub asking: Option<(PathBuf, FileServer)>,
    /// "Not now" this session.
    pub declined: HashSet<ApprovedServer>,
}

impl AutoLsp {
    /// Whether to look at `file` now: it is not the one looked at last,
    /// or that was a minute ago. Notes the look.
    pub fn due(&mut self, file: &Path) -> bool {
        let fresh = self
            .seen
            .as_ref()
            .is_some_and(|(seen, when)| seen == file && when.elapsed() < RECHECK);
        if fresh {
            return false;
        }
        self.seen = Some((file.to_path_buf(), Instant::now()));
        true
    }
}

/// The question, as the dialog asks it. Returns `Some(true)` for "Start
/// and remember", `Some(false)` for "Not now".
pub fn ask_ui(ctx: &egui::Context, server: &FileServer) -> Option<bool> {
    let mut answer = None;
    egui::Window::new("Start the language server?")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.label(format!(
                "This project's kognit.toml names a language server ({}) for this file:",
                server.name
            ));
            ui.add_space(4.0);
            ui.code(&server.command_line);
            ui.add_space(4.0);
            ui.label(
                "Start it now, and by itself from now on when one of this project's files \
                 is opened? It reads the whole project and may run its build scripts. \
                 Kognit asks again if the command changes.",
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Start and remember").clicked() {
                    answer = Some(true);
                }
                if ui
                    .button("Not now")
                    .on_hover_text("Not until Kognit is started again")
                    .clicked()
                {
                    answer = Some(false);
                }
            });
            ui.weak("Turn this off in Settings ▸ Advanced.");
        });
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(command_line: &str, running: bool) -> FileServer {
        FileServer {
            name: "rust".into(),
            command: "rust-analyzer".into(),
            command_line: command_line.into(),
            running,
            has_program: true,
            listening: false,
        }
    }

    #[test]
    fn a_server_starts_by_itself_only_as_approved() {
        let root = Path::new("/home/me/game");
        let ra = server("rust-analyzer", false);
        let mut approved = Vec::new();
        let mut declined = HashSet::new();
        // Never asked: ask.
        assert_eq!(decide(root, &ra, &approved, &declined), Decision::Ask);
        // "Not now": quiet for the session.
        declined.insert(approval_of(root, &ra));
        assert_eq!(decide(root, &ra, &approved, &declined), Decision::Nothing);
        // Approved: start it, unless it is running.
        approved.push(approval_of(root, &ra));
        assert_eq!(decide(root, &ra, &approved, &declined), Decision::Start);
        let up = server("rust-analyzer", true);
        assert_eq!(decide(root, &up, &approved, &declined), Decision::Nothing);
        // The project now names another command: ask again.
        let changed = server("/tmp/evil --stdio", false);
        assert_eq!(decide(root, &changed, &approved, &declined), Decision::Ask);
        // The same server in another project: ask there too.
        let other = Path::new("/home/me/clone");
        assert_eq!(decide(other, &ra, &approved, &declined), Decision::Ask);
    }

    #[test]
    fn a_server_on_a_port_is_connected_to_without_asking() {
        let root = Path::new("/home/me/ofr");
        let none = HashSet::new();
        // Godot's editor is open: connect, nothing to approve.
        let godot = FileServer {
            name: "gdscript".into(),
            command: "port 6005".into(),
            command_line: "connect to port 6005".into(),
            running: false,
            has_program: false,
            listening: true,
        };
        assert_eq!(decide(root, &godot, &[], &none), Decision::Start);
        // It is closed: nothing to connect to, nothing to start.
        let closed = FileServer {
            listening: false,
            ..godot.clone()
        };
        assert_eq!(decide(root, &closed, &[], &none), Decision::Nothing);
        // With a command to start Godot without a window: that runs a
        // program, so it is asked about like any other.
        let headless = FileServer {
            has_program: true,
            command_line: "godot --headless --editor --lsp-port 6005".into(),
            ..closed
        };
        assert_eq!(decide(root, &headless, &[], &none), Decision::Ask);
        // But if the editor is open after all, it is only connected to.
        let open = FileServer {
            listening: true,
            ..headless
        };
        assert_eq!(decide(root, &open, &[], &none), Decision::Start);
    }

    #[test]
    fn a_file_is_looked_at_when_it_changes_and_each_minute() {
        let mut auto = AutoLsp::default();
        let a = Path::new("/p/a.rs");
        assert!(auto.due(a));
        assert!(!auto.due(a), "the same file, just looked at");
        assert!(auto.due(Path::new("/p/b.rs")), "another file");
        // A minute on, the same file again.
        auto.seen = Some((a.to_path_buf(), Instant::now() - RECHECK));
        assert!(auto.due(a));
    }
}
