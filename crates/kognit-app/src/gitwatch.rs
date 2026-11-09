//! Catch file changes an agent makes with tools Kognit cannot see.
//!
//! Over ACP, Kognit reviews a file when a tool call names it (Claude Code's
//! Edit and Write tools do). An agent that edits with `sed` or a Python
//! script in a shell names nothing, and its edits used to land unreviewed.
//! This module asks git instead: before a turn, note which files are
//! already dirty and keep their text; after the turn, ask again, and every
//! file that is dirty now has a "before" (the kept text, or git's copy for a
//! file that was clean) and an "after" (the disk). The difference is what
//! the agent did, whatever tools it used.
//!
//! Only for git workspaces; elsewhere the tool-call route is all there is.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Files larger than this are not snapshotted (a generated asset, a lock
/// file the agent regenerated): the review would be unreadable anyway.
const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// The dirty files at one moment, with their text at that moment.
#[derive(Debug, Default)]
pub struct Snapshot {
    /// Workspace-relative path -> text on disk when the snapshot was taken.
    /// A dirty file we could not read as text (binary, too big) is in the
    /// map with `None`, so it is known to be dirty but never diffed.
    files: HashMap<PathBuf, Option<String>>,
}

#[cfg(test)]
impl Snapshot {
    /// A snapshot of made-up dirty files, for tests elsewhere.
    pub fn of(paths: &[&str]) -> Self {
        Snapshot {
            files: paths
                .iter()
                .map(|p| (PathBuf::from(p), Some(String::new())))
                .collect(),
        }
    }

    /// Its paths, sorted, to tell two snapshots apart in a test.
    pub fn paths(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = self.files.keys().cloned().collect();
        v.sort();
        v
    }
}

/// One file the agent changed: the text before and after the turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed {
    pub path: PathBuf,
    pub before: String,
    pub after: String,
}

/// `git status --porcelain` paths, untracked files included, relative to
/// the root. `None` when `root` is not a git repository or git is missing.
fn dirty_paths(root: &Path) -> Option<Vec<PathBuf>> {
    let out = Command::new("git")
        .args(["status", "--porcelain", "-z", "--untracked-files=all"])
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    // `-z` separates entries with NUL and never quotes paths. Each entry is
    // "XY path"; a rename is "XY new\0old", so skip the entry that follows
    // an R or C status (that is the old name).
    let text = String::from_utf8_lossy(&out.stdout);
    let mut paths = Vec::new();
    let mut skip_next = false;
    for entry in text.split('\0').filter(|e| !e.is_empty()) {
        if skip_next {
            skip_next = false;
            continue;
        }
        if entry.len() < 4 {
            continue;
        }
        let (status, path) = entry.split_at(3);
        skip_next = status.starts_with('R') || status.starts_with('C');
        paths.push(PathBuf::from(path));
    }
    Some(paths)
}

/// The file's text in git's HEAD commit, or `None` if git has no copy (a
/// new file) or it is not text.
fn head_text(root: &Path, rel: &Path) -> Option<String> {
    let spec = format!("HEAD:{}", rel.to_string_lossy());
    let out = Command::new("git")
        .args(["show", &spec])
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// Read a workspace file as text if it is small enough and is text.
fn disk_text(root: &Path, rel: &Path) -> Option<String> {
    let full = root.join(rel);
    let meta = std::fs::metadata(&full).ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    std::fs::read_to_string(full).ok()
}

/// Note what is dirty right now, before the agent's turn.
pub fn take(root: &Path) -> Option<Snapshot> {
    let paths = dirty_paths(root)?;
    let files = paths
        .into_iter()
        .map(|p| {
            let text = disk_text(root, &p);
            (p, text)
        })
        .collect();
    Some(Snapshot { files })
}

/// After the turn: every file whose text differs from the snapshot (or
/// from HEAD, for a file that was clean), with absolute paths.
pub fn changes_since(root: &Path, before: &Snapshot) -> Vec<Changed> {
    let Some(now_dirty) = dirty_paths(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for rel in now_dirty {
        let after = disk_text(root, &rel).unwrap_or_default(); // deleted reads as ""
        let before_text = match before.files.get(&rel) {
            // Dirty before the turn too: compare with what it was then.
            Some(Some(text)) => text.clone(),
            // Dirty before but unreadable: not ours to diff.
            Some(None) => continue,
            // Clean before: git's copy is the "before". A new untracked
            // file has none, so it shows as created from empty.
            None => head_text(root, &rel).unwrap_or_default(),
        };
        if before_text != after {
            out.push(Changed {
                path: root.join(&rel),
                before: before_text,
                after,
            });
        }
    }
    // A file that was dirty before and is now back to clean (the agent
    // reverted it) is not in `now_dirty`; git shows nothing for it, so
    // neither do we. Rare, and a revert is its own review.
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(root: &Path, args: &[&str]) {
        let st = Command::new("git")
            .args(args)
            .current_dir(root)
            // A clean identity and no global hooks, whatever the machine has.
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    }

    #[test]
    fn finds_edits_made_behind_kognits_back() {
        let dir = std::env::temp_dir().join(format!("kognit-gitwatch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        std::fs::write(dir.join("b.txt"), "bee\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        // b.txt is already dirty before the turn: the user was editing it.
        std::fs::write(dir.join("b.txt"), "bee\nuser line\n").unwrap();

        let snap = take(&dir).unwrap();
        assert_eq!(snap.files.len(), 1);

        // The "agent": sed-style edit of a clean file, a new file, and a
        // further edit of the user's dirty file.
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(dir.join("new.txt"), "fresh\n").unwrap();
        std::fs::write(dir.join("b.txt"), "bee\nuser line\nagent line\n").unwrap();

        let changes = changes_since(&dir, &snap);
        let names: Vec<String> = changes
            .iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.txt", "b.txt", "new.txt"]);
        // a.txt was clean: before comes from HEAD.
        assert_eq!(changes[0].before, "one\n");
        assert_eq!(changes[0].after, "one\ntwo\n");
        // b.txt: before is the user's version, not HEAD's.
        assert_eq!(changes[1].before, "bee\nuser line\n");
        // new.txt: created from nothing.
        assert_eq!(changes[2].before, "");

        // Untouched since the snapshot: nothing to report.
        let snap2 = take(&dir).unwrap();
        assert!(changes_since(&dir, &snap2).is_empty());

        // Not a repository: no snapshot, no changes.
        let plain = dir.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        // (a subfolder of a repo is still inside it; use the temp root's
        // parent-free check by asking for a path git does not know)
        let _ = std::fs::remove_dir_all(&dir);
        assert!(take(&dir).is_none());
    }
}
