//! File ▸ Restart Kognit: quit as usual, then start Kognit again.
//!
//! The app closes its window the normal way (asking about unsaved files,
//! saving the chat, the open tabs and the settings in `on_exit`). Once the
//! window is gone and `eframe::run_native` has returned, `main` starts a new
//! Kognit and this one exits. The new one is told this window's folder
//! and opens it with its tabs and its chat, from the folder's session file
//! (`session.rs`).
//!
//! An agent can ask for a restart too, with the `restart_kognit` tool (the
//! user, away from the computer, wants a new build running): see
//! `from_tool`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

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

/// The window has closed (`main` is past `run_native`).
static CLOSED: AtomicBool = AtomicBool::new(false);

/// `main`, once the window has closed: a restart the agent asked for must
/// now be left to `main` (see `from_tool`).
pub fn window_closed() {
    CLOSED.store(true, Ordering::Relaxed);
}

/// The agent asked for a restart; the app checks each frame.
static TOOL_ASKED: AtomicBool = AtomicBool::new(false);

/// The titles of the documents with unsaved changes, as the window last
/// drew them. Kept here, outside the app, so `restart_kognit` can check
/// them from the tools' thread even while the window is not drawing (a
/// locked screen), when nothing can be typed, so the list is still true.
/// `Mutex::new` and `Vec::new` work in a `static` because they are `const`.
static UNSAVED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// How many changed files wait in the review (the one on screen and those
/// queued behind it), as the window last drew. Kept here like `UNSAVED`,
/// so `restart_kognit` can tell the agent which reviews will be restored.
static REVIEW_WAITING: AtomicUsize = AtomicUsize::new(0);

/// The names of the background commands that are running (the agent's
/// and the user's own), so `restart_kognit` can refuse while a restart
/// would stop them. Written when one starts or ends, and by the app each
/// frame.
static RUNNING_JOBS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The background commands that are running now, by name.
pub fn set_running_jobs(jobs: Vec<String>) {
    *RUNNING_JOBS.lock().unwrap_or_else(|e| e.into_inner()) = jobs;
}

/// The names last given to `set_running_jobs`.
pub fn running_jobs() -> Vec<String> {
    RUNNING_JOBS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// The app, each frame: how many files wait for review.
pub fn set_review_waiting(files: usize) {
    REVIEW_WAITING.store(files, Ordering::Relaxed);
}

/// How many files wait for review (see `REVIEW_WAITING`).
pub fn review_waiting() -> usize {
    REVIEW_WAITING.load(Ordering::Relaxed)
}

/// The folder open in this window, as it last drew. `start_again` names
/// it to the new Kognit, so a restart comes back to this window's folder
/// even when another Kognit, with another folder, was the last to write
/// the settings' "last folder".
static FOLDER: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The app, each frame: the open folder, if any.
pub fn set_folder(root: Option<&std::path::Path>) {
    // A poisoned lock (a thread panicked holding it) still has the value.
    let mut folder = FOLDER.lock().unwrap_or_else(|e| e.into_inner());
    if folder.as_deref() != root {
        *folder = root.map(PathBuf::from);
    }
}

/// How long the `restart_kognit` tool's answer has to reach the agent
/// before Kognit closes.
const ANSWER_FIRST: Duration = Duration::from_secs(2);

/// The argument `start_again` passes the new Kognit, with this one's
/// process id: wait for that process to end first.
const WAIT_FOR: &str = "--wait-for";

/// The app, each frame: which documents have unsaved changes.
pub fn set_unsaved(titles: Vec<String>) {
    // A poisoned lock (a thread panicked holding it) still has a usable
    // list inside; `into_inner` takes it rather than panicking too.
    let mut list = UNSAVED.lock().unwrap_or_else(|e| e.into_inner());
    if *list != titles {
        *list = titles;
    }
}

/// The documents with unsaved changes (see `UNSAVED`).
pub fn unsaved() -> Vec<String> {
    UNSAVED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The app, each frame: whether the agent asked for a restart. Reading it
/// clears it (`swap` stores `false` and returns what was there).
pub fn take_tool_request() -> bool {
    TOOL_ASKED.swap(false, Ordering::Relaxed)
}

/// `restart_kognit`, called on the tools' thread once the tool has decided
/// to restart. Waits a moment so the tool's answer reaches the agent, then:
///
/// - a window that draws restarts the usual way, as File ▸ Restart does
///   (the app sees `take_tool_request`), saving everything on the way out;
/// - a window that does not draw (the screen is locked) would not act until
///   the user is back, so the new Kognit is started from here and this one
///   exits at once. What the next start needs is on disk already: the
///   folder, the tabs and the open chat are saved as they change, and the
///   agent keeps its own record of the conversation.
pub fn from_tool(window: egui::Context) {
    tokio::spawn(async move {
        tokio::time::sleep(ANSWER_FIRST).await;
        TOOL_ASKED.store(true, Ordering::Relaxed);
        if crate::window_state::window_drawing(&window, Duration::from_secs(2)).await {
            return; // the window has it from here
        }
        if CLOSED.load(Ordering::Relaxed) {
            return; // it closed after all; `main` restarts it
        }
        tracing::info!("restart: the window is not drawing, so restarting from here");
        // This way out skips the window's own goodbye (`on_exit`), so
        // what that would stop is stopped here.
        crate::shell::stop_everything();
        start_again();
        std::process::exit(0);
    });
}

/// `main`, first thing: when this Kognit was started by a restart, wait
/// (ten seconds at most) for the old one to end, so the two never run at
/// once (both would want the inspector's port, say), and take the
/// argument out of `args`.
pub fn wait_for_previous(args: &mut Vec<String>) {
    if args.first().map(String::as_str) != Some(WAIT_FOR) {
        return;
    }
    let pid = args.get(1).and_then(|p| p.parse::<u32>().ok());
    // `drain` removes the range; `min` keeps it inside a short list.
    args.drain(..args.len().min(2));
    let Some(pid) = pid else {
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while is_running(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Whether process `pid` is still running: it has an entry in `/proc` that
/// is not a zombie (a process that has ended and waits for its parent to
/// notice, which `/proc` shows as state `Z`).
fn is_running(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => process_state(&stat) != Some('Z'),
        Err(_) => false,
    }
}

/// The state letter in a `/proc/<pid>/stat` line, `1234 (kognit) S 1 ...`.
/// The name in brackets may hold spaces and brackets itself, so the state
/// is read after the last `)`.
fn process_state(stat: &str) -> Option<char> {
    stat.rsplit_once(')')?.1.trim_start().chars().next()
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

/// Start a new Kognit with no folder or file, so it reopens the saved
/// session rather than the folder this one may have been started with,
/// told to wait until this one has ended. The environment is passed on as
/// it is. Dropping the `Child` handle neither waits for nor stops the new
/// process; it carries on after this one exits.
pub fn start_again() {
    let exe = match program() {
        Ok(exe) => exe,
        Err(e) => {
            tracing::error!("{e}");
            return;
        }
    };
    let me = std::process::id().to_string();
    let folder = FOLDER.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut command = std::process::Command::new(&exe);
    command.args([WAIT_FOR, &me]);
    // After the wait argument, which the new Kognit takes off first, the
    // folder is its first argument: the folder to open.
    if let Some(folder) = folder {
        command.arg(folder);
    }
    match command.spawn() {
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

    #[test]
    fn a_restarted_kognit_waits_for_the_old_one_then_drops_the_argument() {
        // A process that has ended: the wait is over at once.
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap();
        let mut args = vec![WAIT_FOR.to_owned(), gone.to_string()];
        let started = Instant::now();
        wait_for_previous(&mut args);
        assert!(args.is_empty());
        assert!(started.elapsed() < Duration::from_secs(1));
        // This test's own process is running; other arguments are left alone.
        assert!(is_running(std::process::id()));
        let mut args = vec!["/some/folder".to_owned()];
        wait_for_previous(&mut args);
        assert_eq!(args, ["/some/folder"]);
    }

    #[test]
    fn the_state_is_read_after_the_name() {
        assert_eq!(process_state("42 (kognit) S 1 42"), Some('S'));
        assert_eq!(process_state("42 (odd) name)) Z 1"), Some('Z'));
        assert_eq!(process_state("garbage"), None);
    }

    #[test]
    fn agent_job_snapshot_can_be_read_by_restart_check() {
        set_running_jobs(vec!["server".into()]);
        assert_eq!(running_jobs(), ["server"]);
        set_running_jobs(Vec::new());
    }
}
