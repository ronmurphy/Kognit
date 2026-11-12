//! Kognit's own record of the projects and files you have worked on: what
//! the Welcome pane lists. Kept in `~/.config/kognit/history.toml`, apart
//! from the settings, because it is a log that Kognit writes as you work
//! and not something you set.
//!
//! For each project: where it is, when it was last open, and how it began
//! (opened, made with New Project, or cloned, with the address it came
//! from). Recent files are a plain list, newest first.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How many projects and files are kept. Older ones fall off the end.
const MAX_PROJECTS: usize = 60;
const MAX_FILES: usize = 30;

/// How a project came to be in the list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Began {
    /// Opened as it was (File ▸ Open Folder, `kognit <folder>`).
    #[default]
    Opened,
    /// Made by File ▸ New Project.
    Created,
    /// Cloned from a git address (File ▸ Clone Repository).
    Cloned,
}

/// One project in the record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub path: PathBuf,
    /// When it was last opened, in seconds since 1970 (0: not known, for
    /// a folder taken over from the older Open Recent list).
    #[serde(default)]
    pub last_opened: u64,
    #[serde(default)]
    pub began: Began,
    /// The kind New Project made it as ("Rust", "Web page"...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The address it was cloned from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl Project {
    /// The folder's own name, for the list.
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }

    /// One line on how it began: "made as a Rust project", "cloned from …".
    pub fn origin(&self) -> Option<String> {
        match self.began {
            Began::Opened => None,
            Began::Created => Some(match &self.kind {
                Some(kind) => format!("made as a {kind} project"),
                None => "made with New Project".to_owned(),
            }),
            Began::Cloned => Some(match &self.source {
                Some(url) => format!("cloned from {url}"),
                None => "cloned".to_owned(),
            }),
        }
    }
}

/// The whole record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct History {
    /// Newest first.
    #[serde(default)]
    pub projects: Vec<Project>,
    /// Newest first.
    #[serde(default)]
    pub files: Vec<PathBuf>,
}

impl History {
    fn path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("kognit").join("history.toml"))
    }

    /// The record on disk, or an empty one. `recent` is the settings' older
    /// Open Recent list: folders there that the record lacks are added at
    /// the end, so the first Welcome pane is not empty.
    pub fn load(recent: &[PathBuf]) -> History {
        let mut history: History = Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default();
        for folder in recent {
            if !history.projects.iter().any(|p| &p.path == folder) {
                history.projects.push(Project {
                    path: folder.clone(),
                    last_opened: 0,
                    began: Began::Opened,
                    kind: None,
                    source: None,
                });
            }
        }
        history.projects.truncate(MAX_PROJECTS);
        history
    }

    /// Write it back. A failure is logged and otherwise ignored: losing
    /// the record is no reason to stop work.
    pub fn save(&self) {
        let Some(path) = Self::path() else {
            return;
        };
        let written = toml::to_string(self)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                }
                std::fs::write(&path, text).map_err(|e| e.to_string())
            });
        if let Err(e) = written {
            tracing::warn!("could not save the project history: {e}");
        }
    }

    /// A project was opened: to the top, with the time. One not seen
    /// before is added as opened.
    pub fn opened(&mut self, path: &Path, now: u64) {
        let mut project = match self.projects.iter().position(|p| p.path == path) {
            Some(i) => self.projects.remove(i),
            None => Project {
                path: path.to_path_buf(),
                last_opened: now,
                began: Began::Opened,
                kind: None,
                source: None,
            },
        };
        project.last_opened = now;
        self.projects.insert(0, project);
        self.projects.truncate(MAX_PROJECTS);
    }

    /// A project was made (New Project) or cloned: noted before it is
    /// opened, so the opening keeps how it began.
    pub fn began(&mut self, path: &Path, began: Began, kind: Option<&str>, source: Option<&str>) {
        self.forget(path);
        self.projects.insert(
            0,
            Project {
                path: path.to_path_buf(),
                last_opened: 0,
                began,
                kind: kind.map(str::to_owned),
                source: source.map(str::to_owned),
            },
        );
        self.projects.truncate(MAX_PROJECTS);
    }

    /// A file was opened in the editor.
    pub fn opened_file(&mut self, path: &Path) {
        self.files.retain(|f| f != path);
        self.files.insert(0, path.to_path_buf());
        self.files.truncate(MAX_FILES);
    }

    /// Take a project off the list (the × on its row). The folder is not
    /// touched.
    pub fn forget(&mut self, path: &Path) {
        self.projects.retain(|p| p.path != path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_keep_how_they_began_and_come_back_to_the_top() {
        let a = PathBuf::from("/p/a");
        let b = PathBuf::from("/p/b");
        let mut h = History::default();
        h.began(&a, Began::Created, Some("Rust"), None);
        h.opened(&a, 10);
        h.opened(&b, 20);
        assert_eq!(h.projects[0].path, b);
        h.opened(&a, 30);
        assert_eq!(h.projects[0].path, a);
        assert_eq!(h.projects[0].last_opened, 30);
        assert_eq!(h.projects[0].began, Began::Created);
        assert_eq!(
            h.projects[0].origin().as_deref(),
            Some("made as a Rust project")
        );
        assert_eq!(h.projects[1].origin(), None);
        h.forget(&a);
        assert_eq!(h.projects.len(), 1);
        // Through TOML and back.
        h.began(&a, Began::Cloned, None, Some("https://example.com/x.git"));
        let text = toml::to_string(&h).unwrap();
        let back: History = toml::from_str(&text).unwrap();
        assert_eq!(back, h);
    }

    #[test]
    fn recent_files_are_newest_first_and_kept_once() {
        let mut h = History::default();
        for f in ["/a", "/b", "/a"] {
            h.opened_file(Path::new(f));
        }
        assert_eq!(h.files, [PathBuf::from("/a"), PathBuf::from("/b")]);
    }
}
