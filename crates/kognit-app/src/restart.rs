//! File ▸ Restart Kognit: quit as usual, then start Kognit again.
//!
//! The app closes its window the normal way (asking about unsaved files,
//! saving the chat, the open tabs and the settings in `on_exit`). Once the
//! window is gone and `eframe::run_native` has returned, `main` starts a new
//! Kognit and this one exits. The new one opens the last folder and tabs
//! from the saved session, as it would when started from the menu.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set by the app as it exits for a restart, read by `main` afterwards. A
/// `static` because the app is gone by the time `main` looks; an
/// `AtomicBool` because a plain `static mut` would need `unsafe` to change.
static REQUESTED: AtomicBool = AtomicBool::new(false);

/// Ask `main` to start a new Kognit once this one has closed.
pub fn request() {
    REQUESTED.store(true, Ordering::Relaxed);
}

/// Whether `request` was called.
pub fn requested() -> bool {
    REQUESTED.load(Ordering::Relaxed)
}

/// The Kognit program file to start, or why there is none.
pub fn program() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Cannot restart: {e}"))?;
    let exe = program_path(exe);
    if exe.is_file() {
        Ok(exe)
    } else {
        Err(format!(
            "Cannot restart: the Kognit program is gone from {}",
            exe.display()
        ))
    }
}

/// The program file Kognit was started from, as it is now.
///
/// On Linux, when the file is replaced while Kognit runs (a rebuild, or
/// `tools/install-desktop.sh`), the running program's path reads
/// `…/kognit (deleted)`: the old file is deleted, and the new one is at the
/// path without that suffix. That new one is the one to start, which is the
/// point of restarting after an install.
fn program_path(exe: PathBuf) -> PathBuf {
    if !exe.exists() {
        if let Some(path) = exe.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
            return PathBuf::from(path);
        }
    }
    exe
}

/// Start a new Kognit with no arguments, so it reopens the saved session
/// rather than the folder this one may have been started with. The
/// environment is passed on as it is. Dropping the `Child` handle neither
/// waits for nor stops the new process; it carries on after this one exits.
pub fn start_again() {
    let exe = match program() {
        Ok(exe) => exe,
        Err(e) => {
            tracing::error!("{e}");
            return;
        }
    };
    match std::process::Command::new(&exe).spawn() {
        Ok(child) => tracing::info!("restart: started {} (pid {})", exe.display(), child.id()),
        Err(e) => tracing::error!("restart: could not start {}: {e}", exe.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_program_is_started_from_its_new_file() {
        // The suffix Linux adds is dropped when the path itself is gone.
        let gone = PathBuf::from("/no/such/dir/kognit (deleted)");
        assert_eq!(program_path(gone), PathBuf::from("/no/such/dir/kognit"));
        // Other paths are left alone, existing or not.
        let missing = PathBuf::from("/no/such/dir/kognit");
        assert_eq!(program_path(missing.clone()), missing);
        let here = std::env::current_exe().unwrap();
        assert_eq!(program_path(here.clone()), here);
    }
}
