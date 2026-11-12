//! The Files pane's right-click menu: new file and folder, rename, delete
//! (to the trash), copy the path, open elsewhere, add to `.gitignore`.
//!
//! Three parts. `menu_items` draws the menu and says what was picked (a
//! [`MenuAction`]); the app carries out the quick ones itself (copying a
//! path, opening a terminal). The ones that need a name or a yes start a
//! [`Prompt`], a small dialog drawn by [`prompt_ui`], which does the work
//! on the disk and reports it as a [`Done`] so the app can follow it
//! (open the new file, move a renamed file's tab). The disk work is in
//! plain functions at the bottom, which the tests call directly.

use std::path::{Path, PathBuf};

/// What the user picked in the menu.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuAction {
    /// A new file in this folder.
    NewFile(PathBuf),
    /// A new folder in this folder.
    NewFolder(PathBuf),
    Rename(PathBuf),
    /// Move to the trash, after a yes.
    Delete(PathBuf),
    CopyPath(PathBuf),
    CopyRelativePath(PathBuf),
    OpenWithDefault(PathBuf),
    ShowInFileManager(PathBuf),
    /// A new terminal tab, started in this folder.
    OpenTerminal(PathBuf),
    /// Add to the workspace's `.gitignore` (the flag: it is a folder).
    GitIgnore(PathBuf, bool),
}

/// The folder new things go in: the folder itself, or a file's folder.
fn folder_of(path: &Path, is_dir: bool) -> PathBuf {
    if is_dir {
        path.to_path_buf()
    } else {
        path.parent().map(Path::to_path_buf).unwrap_or_default()
    }
}

/// The menu for one row of the tree (`is_dir`: a folder's row). Sets
/// `out` to what was picked.
pub fn menu_items(ui: &mut egui::Ui, path: &Path, is_dir: bool, out: &mut Option<MenuAction>) {
    let mut pick = |ui: &mut egui::Ui, text: &str, action: MenuAction| {
        if ui.button(text).clicked() {
            *out = Some(action);
            ui.close();
        }
    };
    let folder = folder_of(path, is_dir);
    pick(ui, "New file…", MenuAction::NewFile(folder.clone()));
    pick(ui, "New folder…", MenuAction::NewFolder(folder.clone()));
    ui.separator();
    pick(ui, "Rename…", MenuAction::Rename(path.to_path_buf()));
    pick(ui, "Move to trash…", MenuAction::Delete(path.to_path_buf()));
    ui.separator();
    pick(ui, "Copy path", MenuAction::CopyPath(path.to_path_buf()));
    pick(
        ui,
        "Copy relative path",
        MenuAction::CopyRelativePath(path.to_path_buf()),
    );
    ui.separator();
    if !is_dir {
        pick(
            ui,
            "Open with the default program",
            MenuAction::OpenWithDefault(path.to_path_buf()),
        );
    }
    pick(
        ui,
        "Show in the file manager",
        MenuAction::ShowInFileManager(path.to_path_buf()),
    );
    pick(ui, "Open a terminal here", MenuAction::OpenTerminal(folder));
    ui.separator();
    pick(
        ui,
        "Add to .gitignore",
        MenuAction::GitIgnore(path.to_path_buf(), is_dir),
    );
}

/// The menu for the empty space under the tree: things for the
/// workspace's own folder.
pub fn root_menu_items(ui: &mut egui::Ui, root: &Path, out: &mut Option<MenuAction>) {
    let mut pick = |ui: &mut egui::Ui, text: &str, action: MenuAction| {
        if ui.button(text).clicked() {
            *out = Some(action);
            ui.close();
        }
    };
    pick(ui, "New file…", MenuAction::NewFile(root.to_path_buf()));
    pick(ui, "New folder…", MenuAction::NewFolder(root.to_path_buf()));
    ui.separator();
    pick(
        ui,
        "Show in the file manager",
        MenuAction::ShowInFileManager(root.to_path_buf()),
    );
    pick(
        ui,
        "Open a terminal here",
        MenuAction::OpenTerminal(root.to_path_buf()),
    );
}

/// Which name a [`Prompt::Name`] asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameKind {
    NewFile,
    NewFolder,
    Rename,
}

/// A dialog waiting for the user.
#[derive(Debug)]
pub enum Prompt {
    /// A name for a new file or folder (`at`: the folder it goes in), or a
    /// new name for `at`.
    Name {
        kind: NameKind,
        at: PathBuf,
        text: String,
        /// Why the last try failed, shown under the box.
        error: Option<String>,
        /// The first frame: give the box the focus (and, for a rename,
        /// select the name without its extension).
        fresh: bool,
    },
    /// "Move this to the trash?"
    Delete {
        path: PathBuf,
        error: Option<String>,
    },
}

impl Prompt {
    pub fn name(kind: NameKind, at: PathBuf) -> Self {
        // A rename starts from the old name, ready to edit.
        let text = match kind {
            NameKind::Rename => at
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            _ => String::new(),
        };
        Prompt::Name {
            kind,
            at,
            text,
            error: None,
            fresh: true,
        }
    }

    pub fn delete(path: PathBuf) -> Self {
        Prompt::Delete { path, error: None }
    }
}

/// What a dialog did on the disk.
#[derive(Debug, Clone, PartialEq)]
pub enum Done {
    /// A new file (`false`) or folder (`true`) at this path.
    Created(PathBuf, bool),
    Renamed {
        from: PathBuf,
        to: PathBuf,
    },
    Trashed(PathBuf),
}

/// Draw the dialog in `prompt`, if any. Closes it (sets `None`) when the
/// user is done, and returns what was done on the disk.
pub fn prompt_ui(ctx: &egui::Context, prompt: &mut Option<Prompt>) -> Option<Done> {
    // `close`: the dialog is finished (done or cancelled).
    let (done, close) = match prompt.as_mut()? {
        Prompt::Name {
            kind,
            at,
            text,
            error,
            fresh,
        } => name_dialog(ctx, *kind, at, text, error, fresh),
        Prompt::Delete { path, error } => delete_dialog(ctx, path, error),
    };
    if close {
        *prompt = None;
    }
    done
}

fn name_dialog(
    ctx: &egui::Context,
    kind: NameKind,
    at: &Path,
    text: &mut String,
    error: &mut Option<String>,
    fresh: &mut bool,
) -> (Option<Done>, bool) {
    let title = match kind {
        NameKind::NewFile => "New file",
        NameKind::NewFolder => "New folder",
        NameKind::Rename => "Rename",
    };
    let (mut ok, mut cancel) = (false, false);
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let place = match kind {
                NameKind::Rename => at.parent(),
                _ => Some(at),
            };
            if let Some(folder) = place {
                ui.weak(format!("In {}", folder.display()));
            }
            let output = egui::TextEdit::singleline(text)
                .desired_width(320.0)
                .show(ui);
            if *fresh {
                *fresh = false;
                output.response.request_focus();
                // For a rename, select the name up to its extension
                // ("main" of "main.rs"), the part usually changed.
                if kind == NameKind::Rename {
                    let stem = Path::new(text.as_str())
                        .file_stem()
                        .map(|s| s.to_string_lossy().chars().count())
                        .unwrap_or(0);
                    let mut state = output.state;
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(stem),
                        )));
                    state.store(ui.ctx(), output.response.id);
                }
            }
            // Enter in a single-line box ends its focus: that is "OK".
            if output.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                ok = true;
            }
            if let Some(e) = error.as_deref() {
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
            ui.horizontal(|ui| {
                let verb = if kind == NameKind::Rename {
                    "Rename"
                } else {
                    "Create"
                };
                ok |= ui.button(verb).clicked();
                cancel |= ui.button("Cancel").clicked();
            });
        });
    if cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        return (None, true);
    }
    if !ok {
        return (None, false);
    }
    let result = match kind {
        NameKind::NewFile => create_file(at, text).map(|p| Done::Created(p, false)),
        NameKind::NewFolder => create_folder(at, text).map(|p| Done::Created(p, true)),
        NameKind::Rename => rename(at, text).map(|to| Done::Renamed {
            from: at.to_path_buf(),
            to,
        }),
    };
    match result {
        Ok(done) => (Some(done), true),
        Err(e) => {
            // Stay open with the reason, so the name can be fixed.
            *error = Some(e);
            (None, false)
        }
    }
}

fn delete_dialog(
    ctx: &egui::Context,
    path: &Path,
    error: &mut Option<String>,
) -> (Option<Done>, bool) {
    let (mut yes, mut cancel) = (false, false);
    egui::Window::new("Move to trash")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let what = if path.is_dir() {
                "the folder and everything in it"
            } else {
                "the file"
            };
            ui.label(format!("Move {what} to the trash?"));
            ui.weak(path.display().to_string());
            ui.weak("It can be put back from the file manager's Trash.");
            if let Some(e) = error.as_deref() {
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
            ui.horizontal(|ui| {
                yes = ui.button("Move to trash").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
    if cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        return (None, true);
    }
    if !yes {
        return (None, false);
    }
    match trash::delete(path) {
        Ok(()) => (Some(Done::Trashed(path.to_path_buf())), true),
        Err(e) => {
            *error = Some(format!("Could not move it to the trash: {e}"));
            (None, false)
        }
    }
}

// ---- The disk work -------------------------------------------------------

/// A name for a new file or folder: one path part, not empty, not `.` or
/// `..`. Returns it trimmed.
fn check_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Type a name.".to_owned());
    }
    if name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        return Err("A name cannot be . or .. or hold a /.".to_owned());
    }
    Ok(name)
}

/// Make an empty file `name` in `dir`. Never replaces one that is there.
pub fn create_file(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let path = dir.join(check_name(name)?);
    // `create_new` fails if the file exists, instead of emptying it.
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => format!("{} is already there.", path.display()),
            _ => e.to_string(),
        })?;
    Ok(path)
}

/// Make a folder `name` in `dir`.
pub fn create_folder(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let path = dir.join(check_name(name)?);
    std::fs::create_dir(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => format!("{} is already there.", path.display()),
        _ => e.to_string(),
    })?;
    Ok(path)
}

/// Give `path` the name `new_name`, in the same folder. Never replaces
/// something already there.
pub fn rename(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let name = check_name(new_name)?;
    let to = path.with_file_name(name);
    if to == path {
        return Ok(to);
    }
    // `fs::rename` would silently replace a file at `to`; refuse instead.
    // (`exists` follows links; `symlink_metadata` also sees a broken one.)
    if std::fs::symlink_metadata(&to).is_ok() {
        return Err(format!("{} is already there.", to.display()));
    }
    std::fs::rename(path, &to).map_err(|e| e.to_string())?;
    Ok(to)
}

/// `path` relative to `root`, with `/` between parts; the whole path when
/// it is not under `root`.
pub fn relative(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().replace('\\', "/"),
        _ => path.display().to_string(),
    }
}

/// Add a line for `path` to `root/.gitignore`, made if missing. The line
/// starts with `/` so it means this one path, not any file of that name
/// anywhere; a folder's ends with `/`. Returns what it did, in words.
pub fn gitignore_add(root: &Path, path: &Path, is_dir: bool) -> Result<String, String> {
    let rel = path
        .strip_prefix(root)
        .map_err(|_| "Only files inside the workspace can be ignored.".to_owned())?;
    if rel.as_os_str().is_empty() {
        return Err("The workspace folder itself cannot be ignored.".to_owned());
    }
    let mut line = format!("/{}", rel.to_string_lossy().replace('\\', "/"));
    if is_dir {
        line.push('/');
    }
    let file = root.join(".gitignore");
    let old = std::fs::read_to_string(&file).unwrap_or_default();
    if old.lines().any(|l| l.trim() == line) {
        return Ok(format!("{line} is already in .gitignore"));
    }
    let mut new = old;
    // Keep the old last line whole: add the newline it may be missing.
    if !new.is_empty() && !new.ends_with('\n') {
        new.push('\n');
    }
    new.push_str(&line);
    new.push('\n');
    std::fs::write(&file, new).map_err(|e| e.to_string())?;
    Ok(format!("Added {line} to .gitignore"))
}

/// Does git track `path` already? Then `.gitignore` will not stop it; git
/// keeps it until `git rm --cached`. False outside a repository.
pub fn is_tracked(root: &Path, path: &Path) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "--"])
        .arg(path)
        .output()
        .is_ok_and(|o| o.status.success() && !o.stdout.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kognit-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn new_files_and_folders_never_replace_anything() {
        let dir = temp_dir("new");
        let f = create_file(&dir, " notes.md ").unwrap();
        assert_eq!(f, dir.join("notes.md"), "the name is trimmed");
        std::fs::write(&f, "keep me").unwrap();
        assert!(create_file(&dir, "notes.md").is_err());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "keep me");
        assert!(create_folder(&dir, "src").unwrap().is_dir());
        assert!(create_folder(&dir, "src").is_err());
        for bad in ["", "  ", ".", "..", "a/b"] {
            assert!(create_file(&dir, bad).is_err(), "{bad:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_keeps_the_folder_and_refuses_to_overwrite() {
        let dir = temp_dir("rename");
        let a = create_file(&dir, "a.txt").unwrap();
        let b = create_file(&dir, "b.txt").unwrap();
        assert!(rename(&a, "b.txt").is_err(), "b.txt is there");
        let c = rename(&a, "c.txt").unwrap();
        assert_eq!(c, dir.join("c.txt"));
        assert!(!a.exists() && c.exists() && b.exists());
        assert_eq!(rename(&c, "c.txt").unwrap(), c, "same name: nothing to do");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gitignore_lines_are_anchored_and_added_once() {
        let dir = temp_dir("ignore");
        std::fs::write(dir.join(".gitignore"), "target").unwrap();
        let said = gitignore_add(&dir, &dir.join("notes/draft.md"), false).unwrap();
        assert_eq!(said, "Added /notes/draft.md to .gitignore");
        gitignore_add(&dir, &dir.join("scratch"), true).unwrap();
        let again = gitignore_add(&dir, &dir.join("scratch"), true).unwrap();
        assert!(again.contains("already"), "{again}");
        assert_eq!(
            std::fs::read_to_string(dir.join(".gitignore")).unwrap(),
            "target\n/notes/draft.md\n/scratch/\n"
        );
        assert!(gitignore_add(&dir, &dir, true).is_err());
        assert!(gitignore_add(&dir, Path::new("/elsewhere/x"), false).is_err());
        assert_eq!(relative(&dir, &dir.join("a/b.rs")), "a/b.rs");
        assert_eq!(relative(&dir, Path::new("/x/y")), "/x/y");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
