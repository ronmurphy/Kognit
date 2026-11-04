//! Safe file access inside the workspace folder, for the AI's file tools.
//!
//! Every path the model gives us is relative to the workspace root and must
//! stay inside it. `resolve_path` enforces that, so a prompt-injected
//! `../../.ssh/id_rsa` goes nowhere.

use std::path::{Component, Path, PathBuf};

use crate::file_tree::SKIP_DIRS;

/// Files bigger than this are not handed to the model (it would be a waste
/// of tokens and is almost always a binary or generated file).
pub const MAX_READ_BYTES: u64 = 256 * 1024;
pub const MAX_LIST_ENTRIES: usize = 400;

/// Turn a model-supplied relative path into an absolute one under `root`.
///
/// Rejects absolute paths and any `..` component. Does not require the file
/// to exist (so it also works for files the model wants to create).
pub fn resolve_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel = rel.trim();
    if rel.is_empty() {
        return Err("path is empty".into());
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return Err(format!(
            "`{rel}` is absolute; use a path relative to the workspace"
        ));
    }
    let mut out = root.to_path_buf();
    for c in p.components() {
        match c {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {} // "./foo" is just "foo"
            _ => return Err(format!("`{rel}` leaves the workspace folder")),
        }
    }
    Ok(out)
}

/// `path` relative to `root`, with forward slashes, for showing to the model.
pub fn display_rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Recursively list files under `root/subdir`, skipping the usual noise
/// directories and hidden entries. Sorted, capped at `MAX_LIST_ENTRIES`.
pub fn list_files(root: &Path, subdir: Option<&str>) -> Result<Vec<String>, String> {
    let start = match subdir {
        Some(s) if !s.trim().is_empty() && s.trim() != "." => resolve_path(root, s)?,
        _ => root.to_path_buf(),
    };
    if !start.is_dir() {
        return Err(format!(
            "`{}` is not a directory",
            display_rel(root, &start)
        ));
    }
    let mut out = Vec::new();
    let mut truncated = false;
    walk(&start, root, &mut out, &mut truncated);
    out.sort();
    if truncated {
        out.push(format!(
            "... (list capped at {MAX_LIST_ENTRIES} entries; ask for a subdirectory)"
        ));
    }
    Ok(out)
}

fn walk(dir: &Path, root: &Path, out: &mut Vec<String>, truncated: &mut bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= MAX_LIST_ENTRIES {
            *truncated = true;
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            if SKIP_DIRS.contains(&name.as_str()) {
                continue;
            }
            walk(&path, root, out, truncated);
        } else {
            out.push(display_rel(root, &path));
        }
    }
}

/// Read a text file for the model, refusing huge or binary files.
pub fn read_text_file(path: &Path) -> Result<String, String> {
    let meta =
        std::fs::metadata(path).map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
    if meta.is_dir() {
        return Err(format!(
            "`{}` is a directory; use list_files",
            path.display()
        ));
    }
    if meta.len() > MAX_READ_BYTES {
        return Err(format!(
            "`{}` is {} KB, larger than the {} KB limit",
            path.display(),
            meta.len() / 1024,
            MAX_READ_BYTES / 1024
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if bytes.iter().take(8000).any(|&b| b == 0) {
        return Err(format!("`{}` looks like a binary file", path.display()));
    }
    String::from_utf8(bytes).map_err(|_| format!("`{}` is not valid UTF-8", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_paths_that_escape_the_root() {
        let root = Path::new("/ws");
        assert!(resolve_path(root, "../etc/passwd").is_err());
        assert!(resolve_path(root, "a/../../b").is_err());
        assert!(resolve_path(root, "/etc/passwd").is_err());
        assert!(resolve_path(root, "").is_err());
        assert_eq!(
            resolve_path(root, "src/main.rs").unwrap(),
            PathBuf::from("/ws/src/main.rs")
        );
        assert_eq!(
            resolve_path(root, "./README.md").unwrap(),
            PathBuf::from("/ws/README.md")
        );
    }

    #[test]
    fn lists_files_relative_and_skips_noise() {
        let dir = std::env::temp_dir().join(format!("kognit-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main(){}").unwrap();
        std::fs::write(dir.join("README.md"), "# hi").unwrap();
        std::fs::write(dir.join("target/junk"), "x").unwrap();
        std::fs::write(dir.join(".git/HEAD"), "x").unwrap();

        let files = list_files(&dir, None).unwrap();
        assert_eq!(
            files,
            vec!["README.md".to_owned(), "src/main.rs".to_owned()]
        );
        let files = list_files(&dir, Some("src")).unwrap();
        assert_eq!(files, vec!["src/main.rs".to_owned()]);
        assert!(list_files(&dir, Some("nope")).is_err());

        assert_eq!(read_text_file(&dir.join("README.md")).unwrap(), "# hi");
        std::fs::write(dir.join("bin.dat"), [0u8, 1, 2]).unwrap();
        assert!(read_text_file(&dir.join("bin.dat")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
