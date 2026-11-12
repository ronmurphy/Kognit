//! Workspace file tree: a folder shown as collapsible nodes.

use std::path::{Path, PathBuf};

use crate::files_menu::MenuAction;

/// Directories that are noise in almost every project.
pub const SKIP_DIRS: &[&str] = &[
    "target",
    "node_modules",
    ".git",
    "dist",
    "build",
    "__pycache__",
];
const MAX_DEPTH: usize = 12;

#[derive(Debug)]
struct Node {
    name: String,
    path: PathBuf,
    /// `Some` for a directory (possibly empty), `None` for a file.
    children: Option<Vec<Node>>,
}

#[derive(Debug, Default)]
pub struct FileTree {
    root: Option<PathBuf>,
    tree: Option<Node>,
    /// The git branch of the root, read from `.git/HEAD` (no git process).
    branch: Option<String>,
}

/// `main` from a `.git/HEAD` of `ref: refs/heads/main`; a short hash when
/// detached; `None` outside a repository.
fn read_branch(root: &Path) -> Option<String> {
    let head = std::fs::read_to_string(root.join(".git/HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref: refs/heads/") {
        Some(name) => Some(name.to_owned()),
        None => Some(head.chars().take(7).collect()),
    }
}

impl FileTree {
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub fn set_root(&mut self, root: PathBuf) {
        self.tree = Some(read_dir_tree(&root, 0));
        self.branch = read_branch(&root);
        self.root = Some(root);
    }

    /// Show no folder at all (File ▸ Close Folder and Chat).
    pub fn clear_root(&mut self) {
        self.root = None;
        self.tree = None;
        self.branch = None;
    }

    pub fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }

    pub fn refresh(&mut self) {
        if let Some(root) = self.root.clone() {
            self.set_root(root);
        }
    }

    /// Draw the tree. Returns the file the user clicked and whether they
    /// asked for a real tab (double or middle click) rather than a preview.
    /// `mark` says how to mark a path (git's status, from the Git pane):
    /// a letter, its colour and a tooltip. A pick in a right-click menu
    /// goes in `menu`.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        mark: &MarkFn,
        menu: &mut Option<MenuAction>,
    ) -> Option<(PathBuf, bool)> {
        let (Some(tree), Some(root)) = (&self.tree, &self.root) else {
            ui.weak("No folder open.\nFile ▸ Open Folder…");
            return None;
        };
        let mut clicked = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(children) = &tree.children {
                    for child in children {
                        show_node(ui, child, mark, &mut clicked, menu);
                    }
                }
                // The empty space below the rows: a right-click there is
                // about the workspace folder itself. `clip_rect` is the
                // visible part, so this fills down to the pane's bottom.
                let height = (ui.clip_rect().bottom() - ui.cursor().top()).max(24.0);
                let rest = ui.allocate_response(
                    egui::vec2(ui.available_width(), height),
                    egui::Sense::click(),
                );
                rest.context_menu(|ui| crate::files_menu::root_menu_items(ui, root, menu));
            });
        clicked
    }
}

/// How the tree asks what to mark a path with: `None`, or a letter, its
/// colour and a tooltip. A closure, so the tree knows nothing of git.
pub type MarkFn<'a> = dyn Fn(&Path) -> Option<(&'static str, egui::Color32, &'static str)> + 'a;

fn show_node(
    ui: &mut egui::Ui,
    node: &Node,
    mark: &MarkFn,
    clicked: &mut Option<(PathBuf, bool)>,
    menu: &mut Option<MenuAction>,
) {
    let marked = mark(&node.path);
    match &node.children {
        Some(children) => {
            // A folder holding changes takes their colour.
            let mut title = egui::RichText::new(format!("🗀 {}", node.name));
            if let Some((_, colour, _)) = marked {
                title = title.color(colour);
            }
            // `id_salt` keeps two folders with the same name from sharing
            // open/closed state: egui identifies widgets by a hash.
            let folder = egui::CollapsingHeader::new(title)
                .id_salt(&node.path)
                .show(ui, |ui| {
                    for child in children {
                        show_node(ui, child, mark, clicked, menu);
                    }
                });
            folder
                .header_response
                .context_menu(|ui| crate::files_menu::menu_items(ui, &node.path, true, menu));
        }
        None => {
            // A changed file: its name in the mark's colour, the letter
            // after it.
            let text = match marked {
                Some((letter, colour, _)) => {
                    let mut job = egui::text::LayoutJob::default();
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    job.append(
                        &format!("🗋 {}", node.name),
                        0.0,
                        egui::TextFormat::simple(font.clone(), colour),
                    );
                    let small = egui::TextStyle::Small.resolve(ui.style());
                    job.append(
                        &format!("  {letter}"),
                        0.0,
                        egui::TextFormat::simple(small, colour),
                    );
                    egui::WidgetText::from(job)
                }
                None => egui::WidgetText::from(format!("🗋 {}", node.name)),
            };
            let mut r = ui.selectable_label(false, text);
            if let Some((_, _, tip)) = marked {
                r = r.on_hover_text(tip);
            }
            if r.double_clicked() || r.middle_clicked() {
                *clicked = Some((node.path.clone(), true));
            } else if r.clicked() {
                *clicked = Some((node.path.clone(), false));
            }
            r.context_menu(|ui| crate::files_menu::menu_items(ui, &node.path, false, menu));
        }
    }
}

fn read_dir_tree(dir: &Path, depth: usize) -> Node {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.display().to_string());

    let mut children = Vec::new();
    if depth < MAX_DEPTH {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let fname = entry.file_name().to_string_lossy().into_owned();
                let is_dir = path.is_dir();
                if is_dir && (SKIP_DIRS.contains(&fname.as_str()) || fname.starts_with('.')) {
                    continue;
                }
                if is_dir {
                    children.push(read_dir_tree(&path, depth + 1));
                } else {
                    children.push(Node {
                        name: fname,
                        path,
                        children: None,
                    });
                }
            }
        }
    }
    // Folders first, then files, each alphabetical (case-insensitive).
    children.sort_by(|a, b| {
        b.children
            .is_some()
            .cmp(&a.children.is_some())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Node {
        name,
        path: dir.to_path_buf(),
        children: Some(children),
    }
}
