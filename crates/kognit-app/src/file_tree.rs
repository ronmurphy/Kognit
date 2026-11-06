//! Workspace file tree: a folder shown as collapsible nodes.

use std::path::{Path, PathBuf};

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
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<(PathBuf, bool)> {
        let Some(tree) = &self.tree else {
            ui.weak("No folder open.\nFile ▸ Open Folder…");
            return None;
        };
        let mut clicked = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(children) = &tree.children {
                    for child in children {
                        show_node(ui, child, &mut clicked);
                    }
                }
            });
        clicked
    }
}

fn show_node(ui: &mut egui::Ui, node: &Node, clicked: &mut Option<(PathBuf, bool)>) {
    match &node.children {
        Some(children) => {
            // `id_salt` keeps two folders with the same name from sharing
            // open/closed state: egui identifies widgets by a hash.
            egui::CollapsingHeader::new(format!("🗀 {}", node.name))
                .id_salt(&node.path)
                .show(ui, |ui| {
                    for child in children {
                        show_node(ui, child, clicked);
                    }
                });
        }
        None => {
            let r = ui.selectable_label(false, format!("🗋 {}", node.name));
            if r.double_clicked() || r.middle_clicked() {
                *clicked = Some((node.path.clone(), true));
            } else if r.clicked() {
                *clicked = Some((node.path.clone(), false));
            }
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
