//! Running commands for the AI, and turning compiler and test output into
//! structured diagnostics and test reports.
//!
//! Commands run through `sh -c` in the workspace folder with a timeout, and
//! with secrets stripped from the environment so a prompt-injected
//! `echo $ANTHROPIC_API_KEY` goes nowhere. Approval is handled by the caller
//! (`doc_tools.rs`); this module only knows how to run things.

use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::sync::oneshot;

use crate::tasks::{Source, State, TaskId, Tasks};

/// Environment variables whose names contain any of these are not passed to
/// child processes. Case-insensitive.
const SECRET_MARKERS: &[&str] = &["KEY", "TOKEN", "SECRET", "PASSWORD", "PASSWD", "ANTHROPIC"];

/// Keep the first and last part of very long output.
const HEAD_BYTES: usize = 12 * 1024;
const TAIL_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    /// `None` if killed by a signal or by the timeout.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// The user pressed Stop in the Tasks pane; `exit_code` is `None`.
    pub stopped: bool,
    /// stdout and stderr interleaved, possibly truncated in the middle.
    pub output: String,
}

impl CommandResult {
    /// A short status for humans and the model: "exit code 0", "timed out"...
    pub fn status(&self) -> String {
        match (self.stopped, self.timed_out, self.exit_code) {
            (true, _, _) => "stopped by the user".to_owned(),
            (_, true, _) => "timed out".to_owned(),
            (_, false, Some(c)) => format!("exit code {c}"),
            (_, false, None) => "killed by signal".to_owned(),
        }
    }
}

/// Run `command` and return its output, cut in the middle if it is long.
/// This is what most tools want: enough to read, never enough to flood the
/// model's context. `tasks` is the Tasks pane's registry; pass `None` to
/// run unwatched (tests do).
pub async fn run_shell(
    root: &Path,
    command: &str,
    timeout: Duration,
    tasks: Option<&Tasks>,
) -> Result<CommandResult, String> {
    let mut result = run_shell_full(root, command, timeout, tasks).await?;
    result.output = truncate_middle(&result.output);
    Ok(result)
}

/// Like `run_shell`, but keeps the whole output. For callers that parse the
/// output themselves (`run_tests`): a failing test reported in the middle of
/// a long log would otherwise be cut out before the parser ever saw it.
///
/// Return values, since they are easy to mix up (this applies to `run_shell`
/// too, which only adds the truncation):
/// - `Ok` with `timed_out: false` and `stopped: false`: the command ran. A
///   non-zero exit code is still `Ok`, so check `exit_code` to see whether
///   it succeeded.
/// - `Ok` with `timed_out: true`: the command was killed at the timeout,
///   `exit_code` is `None`, and `output` holds whatever it printed before
///   that, ending with a "(killed after Ns)" line.
/// - `Ok` with `stopped: true`: the user pressed Stop in the Tasks pane;
///   otherwise like a timeout, ending with "(stopped by the user)".
/// - `Err`: the command never ran (for example, `sh` could not be started).
pub async fn run_shell_full(
    root: &Path,
    command: &str,
    timeout: Duration,
    tasks: Option<&Tasks>,
) -> Result<CommandResult, String> {
    run_shell_with(root, command, timeout, &[], None, tasks).await
}

/// The runner behind `run_shell` / `run_shell_full`, with two extras used by
/// `run_command`'s logging option: `extra_env` is set for the command (e.g.
/// `RUST_LOG=debug`), and `log_file`, when given, receives every output line
/// as it arrives, prefixed with the seconds since the command started. The
/// file is written during the run, so a program that hangs or is killed
/// still leaves a complete log behind.
///
/// With `tasks`, the command is listed in the Tasks pane while it runs:
/// its output streams there too, and the pane's Stop button kills it.
pub async fn run_shell_with(
    root: &Path,
    command: &str,
    timeout: Duration,
    extra_env: &[(String, String)],
    log_file: Option<&Path>,
    tasks: Option<&Tasks>,
) -> Result<CommandResult, String> {
    // Register with the Tasks pane first, so even a command that fails to
    // start leaves a row saying why.
    let shown = shown_command(command, extra_env);
    let task = tasks.map(|t| (t.clone(), t.start(&shown, Source::Api)));
    run_registered(root, command, timeout, extra_env, log_file, task).await
}

/// A command as the Tasks pane shows it: its extra environment first, as
/// it would be typed (`RUST_LOG=debug cargo run`).
pub fn shown_command(command: &str, extra_env: &[(String, String)]) -> String {
    extra_env
        .iter()
        .map(|(k, v)| format!("{k}={v} "))
        .chain([command.to_owned()])
        .collect()
}

/// `run_shell_with` for a command already listed in the Tasks pane: the
/// caller registered it (`Tasks::start`) to know its id before it runs, as
/// `start_command` does to name it.
pub async fn run_registered(
    root: &Path,
    command: &str,
    timeout: Duration,
    extra_env: &[(String, String)],
    log_file: Option<&Path>,
    task: Option<(Tasks, TaskId)>,
) -> Result<CommandResult, String> {
    // Unwatched runs get a receiver that never fires. Its sender has to
    // stay alive until the end of this function: dropping a sender
    // completes the receiver at once (as an error), which would read as
    // an instant Stop.
    let (_idle_tx, idle_rx) = oneshot::channel::<()>();
    let mut stop_rx = match &task {
        Some((t, id)) => t.stop_signal(*id),
        None => idle_rx,
    };

    // `2>&1` inside the shell keeps stdout/stderr in their real order.
    let wrapped = format!("( {command} ) 2>&1");
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c")
        .arg(&wrapped)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Start from a clean environment and copy back only safe variables.
        .env_clear()
        .envs(std::env::vars().filter(|(k, _)| !is_secret_name(k)))
        .envs(extra_env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        // If the future is dropped (timeout), kill the child too.
        .kill_on_drop(true);
    // Its own process group, so Stop and the timeout can kill the whole
    // family at once (see `kill_all`).
    #[cfg(unix)]
    cmd.process_group(0);

    let sink = match log_file {
        Some(path) => match LogSink::create(path, command, root, extra_env) {
            Ok(s) => Some(Arc::new(Mutex::new(s))),
            Err(e) => {
                fail_task(&task, &e);
                return Err(e);
            }
        },
        None => None,
    };

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("could not start `sh`: {e}");
            fail_task(&task, &msg);
            return Err(msg);
        }
    };
    // On the list of what is running until this function returns, however
    // it returns (see `Running`).
    let _running = Running::note(child.id());

    // Read the output as it arrives into a shared buffer, instead of asking
    // for it all at once when the command ends. That way a command that is
    // killed at the timeout still hands back what it printed so far, which
    // is usually where the reason it hung can be seen.
    let buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let reader = tokio::spawn(pump(stdout, Arc::clone(&buf), sink.clone(), task.clone()));
    // `2>&1` above merges stderr into stdout, so this pipe is normally
    // empty; it is drained anyway so the child can never block on it.
    let err_reader = tokio::spawn(pump(stderr, Arc::clone(&buf), sink.clone(), task.clone()));

    // Three things can end the wait: the child exits, the timeout passes,
    // or the user presses Stop. `select!` runs whichever happens first and
    // drops the others.
    let (exit_code, timed_out, stopped) = tokio::select! {
        status = child.wait() => match status {
            Ok(status) => (status.code(), false, false),
            Err(e) => {
                let msg = format!("command failed to run: {e}");
                fail_task(&task, &msg);
                return Err(msg);
            }
        },
        _ = tokio::time::sleep(timeout) => {
            kill_all(&mut child).await;
            (None, true, false)
        }
        _ = &mut stop_rx => {
            kill_all(&mut child).await;
            (None, false, true)
        }
    };
    // Give the readers a moment to drain what is left in the pipes. A short
    // cap, because a background process the command left behind could keep
    // the pipe open forever (`sh -c 'server &'`).
    let drain = Duration::from_secs(2);
    let _ = tokio::time::timeout(drain, reader).await;
    let _ = tokio::time::timeout(drain, err_reader).await;

    let bytes = std::mem::take(&mut *buf.lock().expect("buffer lock"));
    let mut output = String::from_utf8_lossy(&bytes).into_owned();
    if timed_out || stopped {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        if timed_out {
            output.push_str(&format!("(killed after {}s)", timeout.as_secs()));
        } else {
            output.push_str("(stopped by the user)");
        }
    }
    let result = CommandResult {
        exit_code,
        timed_out,
        stopped,
        output,
    };
    if let Some(sink) = sink {
        sink.lock().expect("log lock").finish(&result.status());
    }
    if let Some((t, id)) = &task {
        let state = if stopped {
            State::Stopped
        } else if timed_out {
            State::TimedOut
        } else {
            State::Exited(exit_code)
        };
        t.finish(*id, state);
    }
    Ok(result)
}

/// The process groups of the commands running now, by their leader's
/// process id: what `stop_everything` ends when Kognit closes.
static RUNNING: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// A command's place on the `RUNNING` list. Holding one keeps the command
/// listed; dropping it (the command ended, or the task waiting for it was
/// cancelled) takes it off. That is the whole point of making it a value
/// with a `Drop`: no way out of the function can forget to tidy up.
pub(crate) struct Running(Option<u32>);

impl Running {
    pub(crate) fn note(pid: Option<u32>) -> Running {
        if let Some(pid) = pid {
            RUNNING.lock().unwrap_or_else(|e| e.into_inner()).push(pid);
        }
        Running(pid)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            RUNNING
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|running| *running != pid);
        }
    }
}

/// Stop every command Kognit is running, with everything each started.
/// Called when Kognit closes (to quit, or to restart).
///
/// Without it they would be orphans: a command is a child of `sh`, and
/// when Kognit goes only `sh` is killed, if anything is. A job that
/// prints dies soon after, writing to a pipe nobody reads; a quiet one (a
/// server, a game, `sleep`) runs on with nobody knowing it is there.
/// Tried on 2026-11-10: a `sleep` started with `start_command` outlived a
/// File ▸ Restart.
pub fn stop_everything() -> usize {
    let running = std::mem::take(&mut *RUNNING.lock().unwrap_or_else(|e| e.into_inner()));
    for pid in &running {
        kill_group(*pid);
    }
    running.len()
}

/// End the process group led by `pid`: a command and everything it
/// started.
pub(crate) fn kill_group(pid: u32) {
    // SAFETY: a plain syscall taking two integers; no memory is shared.
    // The negative pid means "the whole process group", which each
    // command was given for itself when it was started.
    #[cfg(unix)]
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// Kill the command and everything it started. `sh -c` runs the command
/// in a subshell, so killing `sh` alone would leave `cargo`, `sleep` and
/// friends running as orphans, still holding the output pipe open. The
/// child was started in its own process group, so the group is the whole
/// family: a negative pid tells `kill` to signal the group.
async fn kill_all(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: a plain syscall taking two integers; no memory is shared.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    let _ = child.kill().await;
}

/// Mark the task as never having run.
fn fail_task(task: &Option<(Tasks, TaskId)>, why: &str) {
    if let Some((t, id)) = task {
        t.finish(*id, State::Failed(why.to_owned()));
    }
}

/// Copy everything from `pipe` into `buf` (and the log and the Tasks pane,
/// if any), chunk by chunk, until it closes.
async fn pump<R: AsyncReadExt + Unpin>(
    mut pipe: R,
    buf: Arc<Mutex<Vec<u8>>>,
    sink: Option<Arc<Mutex<LogSink>>>,
    task: Option<(Tasks, TaskId)>,
) {
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) | Err(_) => break, // closed, or the child is gone
            Ok(n) => {
                buf.lock()
                    .expect("buffer lock")
                    .extend_from_slice(&chunk[..n]);
                if let Some(s) = &sink {
                    s.lock().expect("log lock").feed(&chunk[..n]);
                }
                if let Some((t, id)) = &task {
                    t.feed(*id, &chunk[..n]);
                }
            }
        }
    }
}

/// Writes a command's output to a log file line by line, each line prefixed
/// with `[+12.345s]`: the seconds since the command started. Timestamps are
/// what make a log useful for debugging ("the hang starts after the third
/// request"), and most programs do not print their own.
pub struct LogSink {
    file: std::fs::File,
    start: std::time::Instant,
    /// Bytes of a line whose newline has not arrived yet.
    partial: Vec<u8>,
}

impl LogSink {
    fn create(
        path: &Path,
        command: &str,
        root: &Path,
        extra_env: &[(String, String)],
    ) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut file = std::fs::File::create(path)
            .map_err(|e| format!("could not create log {}: {e}", path.display()))?;
        let env = if extra_env.is_empty() {
            String::new()
        } else {
            let pairs: Vec<String> = extra_env.iter().map(|(k, v)| format!("{k}={v}")).collect();
            format!("# env: {}\n", pairs.join(" "))
        };
        writeln!(
            file,
            "# command: {command}\n# cwd: {}\n# started: {} UTC\n{env}# [+seconds since start] line",
            root.display(),
            crate::workspace::now_utc(),
        )
        .map_err(|e| e.to_string())?;
        Ok(Self {
            file,
            start: std::time::Instant::now(),
            partial: Vec::new(),
        })
    }

    fn stamp(&self) -> String {
        format!("[+{:.3}s] ", self.start.elapsed().as_secs_f64())
    }

    /// Add raw output bytes; complete lines are written at once, the
    /// unfinished tail waits for its newline.
    fn feed(&mut self, bytes: &[u8]) {
        self.partial.extend_from_slice(bytes);
        while let Some(nl) = self.partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=nl).collect();
            let text = String::from_utf8_lossy(&line[..nl]);
            let _ = writeln!(self.file, "{}{}", self.stamp(), text);
        }
    }

    /// Flush a last unterminated line and record how the command ended.
    fn finish(&mut self, status: &str) {
        if !self.partial.is_empty() {
            let text = String::from_utf8_lossy(&self.partial).into_owned();
            let _ = writeln!(self.file, "{}{}", self.stamp(), text);
            self.partial.clear();
        }
        let _ = writeln!(self.file, "{}# ended: {status}", self.stamp());
        let _ = self.file.flush();
    }
}

/// Quote a string for `sh` so a path with spaces or quotes stays one word.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn is_secret_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    // `GIT_CONFIG_KEY_0` / `GIT_CONFIG_VALUE_0` / `GIT_CONFIG_COUNT` carry
    // git config entries (CI and sandboxes set them). The KEY one is a
    // config *name*, not a secret, and dropping it alone leaves git with a
    // half-set that it refuses to run with.
    if upper.starts_with("GIT_CONFIG_") {
        return false;
    }
    SECRET_MARKERS.iter().any(|m| upper.contains(m))
}

/// Keep the start and end of long text so both the first error and the final
/// summary survive.
pub fn truncate_middle(text: &str) -> String {
    if text.len() <= HEAD_BYTES + TAIL_BYTES {
        return text.to_owned();
    }
    // Cut on char boundaries so we never split a UTF-8 sequence.
    let head_end = floor_char_boundary(text, HEAD_BYTES);
    let tail_start = floor_char_boundary(text, text.len() - TAIL_BYTES);
    format!(
        "{}\n... [{} bytes omitted] ...\n{}",
        &text[..head_end],
        tail_start - head_end,
        &text[tail_start..]
    )
}

/// The last `max_lines` lines of `text` (and at most about `TAIL_BYTES`
/// bytes), for showing the end of a log when nothing in it could be parsed.
pub fn tail_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    // `saturating_sub` stops at 0 instead of underflowing when the text has
    // fewer lines than `max_lines`.
    let start = lines.len().saturating_sub(max_lines);
    let tail = lines[start..].join("\n");
    if tail.len() <= TAIL_BYTES {
        return tail;
    }
    // A few very long lines: keep only the end, cut on a char boundary.
    let cut = floor_char_boundary(&tail, tail.len() - TAIL_BYTES);
    format!("...{}", &tail[cut..])
}

fn floor_char_boundary(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

// ---- Diagnostics -----------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub file: String,
    pub line: usize,
    pub col: usize,
    /// "error" or "warning".
    pub level: String,
    pub message: String,
}

/// Which checker fits this workspace, and the command to run it.
/// Is `name` something cargo accepts after `-p`? Crate names are letters,
/// digits, `-` and `_`, so anything else (spaces, `;`, `..`) is refused
/// before it can reach the shell or be mistaken for a flag.
pub fn valid_package_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `-p <package>` for cargo, or nothing. The caller has validated `package`.
fn cargo_package_flag(package: Option<&str>) -> String {
    package.map(|p| format!(" -p {p}")).unwrap_or_default()
}

/// Which checker fits this workspace, and the command to run it. `package`
/// narrows a Cargo workspace to one crate (`-p`), which keeps the
/// edit-check loop fast when only one crate changed.
///
/// A web or Python project may have more than one: TypeScript's compiler
/// and ESLint, or ruff and mypy. Then they run one after the other in one
/// command (one approval card), and the name says all of them: "tsc +
/// eslint".
pub fn detect_checker(root: &Path, package: Option<&str>) -> Option<(String, String)> {
    // A project that names its own checker (kognit.toml) wins: a Godot or
    // Python repo has no Cargo.toml, and a Rust repo may want clippy.
    if let Some(cmd) = crate::workspace::load_project_config(root).check.command {
        if !cmd.trim().is_empty() {
            return Some(("project".to_owned(), cmd));
        }
    }
    if root.join("Cargo.toml").exists() {
        // `--message-format=short` prints one `file:line:col: level: msg` per
        // diagnostic, which is trivial to parse and cheap in tokens.
        return Some((
            "cargo".to_owned(),
            format!(
                "cargo check{} --all-targets --message-format=short",
                cargo_package_flag(package)
            ),
        ));
    }
    let checkers: Vec<(&str, String)> = web_checkers(root)
        .into_iter()
        .chain(python_checkers(root))
        .collect();
    match checkers.len() {
        0 => None,
        1 => checkers.into_iter().next().map(|(k, c)| (k.to_owned(), c)),
        _ => {
            let kinds: Vec<&str> = checkers.iter().map(|(k, _)| *k).collect();
            // Each runs whatever the one before found; the command fails
            // if any of them did (`s` remembers it).
            let mut command = String::from("s=0");
            for (_, c) in &checkers {
                command.push_str(&format!("; {c} || s=1"));
            }
            command.push_str("; exit $s");
            Some((kinds.join(" + "), command))
        }
    }
}

/// The program `name` from the project's own packages (`node_modules/.bin`),
/// or failing that from `PATH`, as a command; else `None`.
fn node_program(root: &Path, name: &str) -> Option<String> {
    if root.join("node_modules/.bin").join(name).is_file() {
        Some(format!("npx {name}"))
    } else if crate::format::installed(name) {
        Some(name.to_owned())
    } else {
        None
    }
}

/// The files that say a project uses ESLint (its old and new settings
/// files; `package.json` may hold them too, as `eslintConfig`).
const ESLINT_CONFIGS: &[&str] = &[
    "eslint.config.js",
    "eslint.config.mjs",
    "eslint.config.cjs",
    "eslint.config.ts",
    "eslint.config.mts",
    "eslint.config.cts",
    ".eslintrc",
    ".eslintrc.js",
    ".eslintrc.cjs",
    ".eslintrc.json",
    ".eslintrc.yml",
    ".eslintrc.yaml",
];

/// TypeScript's compiler (with a `tsconfig.json`) and ESLint (when the
/// project sets it up).
fn web_checkers(root: &Path) -> Vec<(&'static str, String)> {
    let mut found = Vec::new();
    if root.join("tsconfig.json").exists() {
        // `npx tsc` with no TypeScript installed would fetch a package
        // called `tsc` that is not the compiler, so prefer one that is
        // there; with neither, `npx tsc` says what is missing.
        let tsc = node_program(root, "tsc").unwrap_or_else(|| "npx tsc".to_owned());
        found.push(("tsc", format!("{tsc} --noEmit --pretty false")));
    }
    let configured = ESLINT_CONFIGS.iter().any(|f| root.join(f).exists())
        || std::fs::read_to_string(root.join("package.json"))
            .is_ok_and(|p| p.contains("\"eslintConfig\""));
    if configured {
        if let Some(eslint) = node_program(root, "eslint") {
            // Its usual output ("stylish"): ESLint 9 dropped the one-line
            // formats, and this one reads the same in every version.
            found.push(("eslint", format!("{eslint} .")));
        }
    }
    found
}

/// ruff for a Python project (from its `.venv`, or `PATH`), and mypy too
/// when the project has settings for it.
fn python_checkers(root: &Path) -> Vec<(&'static str, String)> {
    let markers = ["pyproject.toml", "setup.py", "setup.cfg", "requirements.txt"];
    let has_python = markers.iter().any(|m| root.join(m).exists())
        || std::fs::read_dir(root).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|e| e.path().extension().is_some_and(|x| x == "py"))
        });
    if !has_python {
        return Vec::new();
    }
    // A program from the project's virtual environment, else from `PATH`.
    let program = |name: &str| {
        for venv in [".venv", "venv"] {
            let path = root.join(venv).join("bin").join(name);
            if path.is_file() {
                return Some(format!("{venv}/bin/{name}"));
            }
        }
        crate::format::installed(name).then(|| name.to_owned())
    };
    let mut found = Vec::new();
    if let Some(ruff) = program("ruff") {
        found.push(("ruff", format!("{ruff} check --output-format concise .")));
    }
    let pyproject = std::fs::read_to_string(root.join("pyproject.toml")).unwrap_or_default();
    let mypy_set_up = pyproject.contains("[tool.mypy")
        || root.join("mypy.ini").exists()
        || root.join(".mypy.ini").exists();
    if mypy_set_up {
        if let Some(mypy) = program("mypy") {
            found.push(("mypy", format!("{mypy} --no-error-summary --no-pretty .")));
        }
    }
    found
}

/// Why no checker was found, for a project that looks like one of the
/// kinds `detect_checker` knows but lacks the program.
pub fn missing_checker_hint(root: &Path) -> Option<&'static str> {
    let python = ["pyproject.toml", "setup.py", "requirements.txt"]
        .iter()
        .any(|m| root.join(m).exists());
    if python {
        return Some(
            "This looks like a Python project, but ruff is not installed (pacman -S ruff, \
             or pip install ruff in the project's .venv).",
        );
    }
    if root.join("package.json").exists() {
        return Some(
            "This looks like a JavaScript project with no tsconfig.json and no ESLint \
             set up (eslint.config.js, with eslint in node_modules).",
        );
    }
    None
}

/// Make the diagnostics' paths relative to `root` where they are inside
/// it: ESLint names files by their full path.
pub fn relative_to(root: &Path, diags: &mut [Diagnostic]) {
    for d in diags {
        if let Ok(rel) = Path::new(&d.file).strip_prefix(root) {
            d.file = rel.to_string_lossy().into_owned();
        }
    }
}


/// Parse `cargo check --message-format=short` and `tsc --pretty false`
/// lines, the common `file:line: level: message` shape (gcc, clang, eslint
/// compact, ruff, many linters), and Godot's two-line script errors.
pub fn parse_diagnostics(output: &str) -> Vec<Diagnostic> {
    // cargo:  src/main.rs:12:5: error[E0308]: mismatched types
    // tsc:    src/app.ts(12,5): error TS2322: Type 'x' is not assignable
    // generic: src/x.py:12: error: no such name   (column optional)
    // godot:  SCRIPT ERROR: Parse Error: Expected ")" after ...
    //                   at: GDScript::reload (res://src/main.gd:12)
    let cargo = regex::Regex::new(r"^(.+?):(\d+):(\d+): (error|warning)(?:\[[^\]]*\])?: (.*)$")
        .expect("valid regex");
    let tsc = regex::Regex::new(r"^(.+?)\((\d+),(\d+)\): (error|warning) (TS\d+): (.*)$")
        .expect("valid regex");
    let generic = regex::Regex::new(
        r"^(?i)([^\s:][^:]*?):(\d+)(?::(\d+))?:?\s+(error|warning)\b[: -]*\s*(.*)$",
    )
    .expect("valid regex");
    let godot_msg =
        regex::Regex::new(r"^\s*(?:SCRIPT ERROR|ERROR|WARNING):\s*(.*)$").expect("valid regex");
    let godot_at =
        regex::Regex::new(r"^\s*at:\s.*\((?:res://)?([^():]+):(\d+)\)\s*$").expect("valid regex");
    // eslint: /home/me/site/app.js
    //           3:7  error  'x' is assigned a value but never used  no-unused-vars
    let eslint = regex::Regex::new(
        r"^\s+(\d+):(\d+)\s+(error|warning)\s+(.*?)(?:\s{2,}([@\w/-]+))?\s*$",
    )
    .expect("valid regex");
    let mut eslint_file: Option<String> = None;
    // ruff:   app/x.py:3:8: F401 [*] `os` imported but unused
    //         app/x.py:5:1: SyntaxError: Expected an expression   (older)
    //         app/x.py:5:1: invalid-syntax: Expected an expression (newer)
    let ruff = regex::Regex::new(
        r"^(.+?):(\d+):(\d+): ([A-Z]+[0-9]+|SyntaxError:|invalid-syntax:)\s+(?:\[\*\]\s+)?(.*)$",
    )
    .expect("valid regex");

    let mut out = Vec::new();
    let mut pending_godot: Option<(String, String)> = None; // (level, message)
    for line in output.lines() {
        if let Some((level, message)) = pending_godot.take() {
            if let Some(c) = godot_at.captures(line) {
                out.push(Diagnostic {
                    file: c[1].to_owned(),
                    line: c[2].parse().unwrap_or(0),
                    col: 0,
                    level,
                    message,
                });
                continue;
            }
        }
        // ESLint: a file's full path on a line of its own, then its
        // problems indented below it.
        if line.starts_with('/') && !line.contains(':') {
            eslint_file = Some(line.trim_end().to_owned());
            continue;
        }
        if let (Some(file), Some(c)) = (&eslint_file, eslint.captures(line)) {
            let rule = c.get(5).map(|r| format!(" ({})", r.as_str())).unwrap_or_default();
            out.push(Diagnostic {
                file: file.clone(),
                line: c[1].parse().unwrap_or(0),
                col: c[2].parse().unwrap_or(0),
                level: c[3].to_owned(),
                message: format!("{}{rule}", c[4].trim()),
            });
            continue;
        }
        if !line.starts_with(char::is_whitespace) {
            eslint_file = None;
        }
        if let Some(c) = cargo.captures(line) {
            out.push(Diagnostic {
                file: c[1].to_owned(),
                line: c[2].parse().unwrap_or(0),
                col: c[3].parse().unwrap_or(0),
                level: c[4].to_owned(),
                message: c[5].to_owned(),
            });
        } else if let Some(c) = tsc.captures(line) {
            out.push(Diagnostic {
                file: c[1].to_owned(),
                line: c[2].parse().unwrap_or(0),
                col: c[3].parse().unwrap_or(0),
                level: c[4].to_owned(),
                message: format!("{} {}", &c[5], &c[6]),
            });
        } else if let Some(c) = ruff.captures(line) {
            let code = c[4].trim_end_matches(':');
            // Code that cannot run: a syntax error (`E999` in older
            // ruff), a name that is not defined. The rest is style.
            let syntax = code == "SyntaxError" || code == "invalid-syntax";
            let broken = syntax || code == "E999" || code.starts_with("F82");
            let message = if syntax {
                format!("Syntax error: {}", &c[5])
            } else {
                format!("{code} {}", &c[5])
            };
            out.push(Diagnostic {
                file: c[1].to_owned(),
                line: c[2].parse().unwrap_or(0),
                col: c[3].parse().unwrap_or(0),
                level: if broken { "error" } else { "warning" }.to_owned(),
                message,
            });
        } else if let Some(c) = generic.captures(line) {
            out.push(Diagnostic {
                file: c[1].trim().to_owned(),
                line: c[2].parse().unwrap_or(0),
                col: c.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(0),
                level: c[4].to_lowercase(),
                message: c[5].to_owned(),
            });
        } else if let Some(c) = godot_msg.captures(line) {
            let level = if line.trim_start().starts_with("WARNING") {
                "warning"
            } else {
                "error"
            };
            // The location is on the next line ("at: ... (res://x.gd:12)").
            pending_godot = Some((level.to_owned(), c[1].trim().to_owned()));
        }
    }
    out
}

// ---- Test results ----------------------------------------------------------

/// One failing test, as far as it could be read from the output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestFailure {
    /// The test's full path, e.g. `tests::parses_lines`. libtest's filter
    /// matches on this, so it doubles as the way to rerun just this test.
    pub name: String,
    /// The test binary it ran in, from cargo's `Running ...` / `Doc-tests`
    /// line, e.g. `unittests src/lib.rs`. `None` if the output did not say.
    pub suite: Option<String>,
    /// `file:line:col` of the panic, when one was printed.
    pub location: Option<String>,
    /// The assertion or panic message. When there was no panic line at all
    /// (a `should_panic` test that did not panic, say) this is the whole
    /// failure section instead.
    pub message: String,
    /// What the test printed before it panicked (captured stdout). Often
    /// empty; useful when the test does its own debug printing.
    pub output: String,
}

/// The result of a whole `cargo test` run, summed over every test binary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TestReport {
    pub passed: usize,
    pub failed: usize,
    pub ignored: usize,
    /// Tests skipped because they did not match the filter.
    pub filtered_out: usize,
    /// How many test binaries printed a `test result:` summary.
    pub suites: usize,
    pub failures: Vec<TestFailure>,
}

impl TestReport {
    /// True when the output contained nothing recognisable as test results,
    /// e.g. because the tests did not compile.
    pub fn is_empty(&self) -> bool {
        self.suites == 0 && self.passed + self.failed + self.ignored == 0
    }
}

/// The `cargo test` command line, optionally limited to tests whose name
/// contains `filter`.
pub fn cargo_test_command(filter: Option<&str>, package: Option<&str>) -> String {
    // `--workspace`: test every crate, not only the one in the root folder;
    // with a `package`, `-p` tests just that crate instead.
    // `--no-fail-fast`: keep going after a test binary fails, so one run
    // reports every failure instead of stopping at the first crate.
    let mut command = match package {
        Some(p) => format!("cargo test -p {p} --no-fail-fast"),
        None => String::from("cargo test --workspace --no-fail-fast"),
    };
    if let Some(filter) = filter {
        // Arguments after `--` go to the test binaries themselves; libtest
        // then runs only the tests whose full path contains the filter.
        command.push_str(" -- ");
        command.push_str(&shell_quote(filter));
    }
    command
}

/// A test binary and a test name: `(suite, name)`. Two binaries can each
/// have a `tests::it_works`, so the name alone is not unique.
type TestKey = (Option<String>, String);

/// Counts from the individual `test x ... ok` lines of the current binary.
/// Normally the binary's own `test result:` line replaces them; they only
/// matter when a binary crashes before printing its summary.
#[derive(Default)]
struct Tally {
    passed: usize,
    failed: usize,
    ignored: usize,
}

impl Tally {
    fn add_to(&self, report: &mut TestReport) {
        report.passed += self.passed;
        report.failed += self.failed;
        report.ignored += self.ignored;
    }
}

/// Parse the plain (human-readable) output of `cargo test`.
///
/// The interesting lines look like this (one block per test binary):
///
/// ```text
///      Running unittests src/lib.rs (target/debug/deps/demo-1a2b3c)
/// test tests::adds ... FAILED
/// test tests::slow ... ignored, needs network
///
/// ---- tests::adds stdout ----
/// thread 'tests::adds' (1234) panicked at src/lib.rs:12:9:
/// assertion `left == right` failed
///   left: 4
///  right: 5
///
/// failures:
///     tests::adds
///
/// test result: FAILED. 3 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s
/// ```
pub fn parse_cargo_test(output: &str) -> TestReport {
    // The name is everything up to ` ... `; anything after the status word
    // (an ignore reason) is not needed.
    let test_line =
        regex::Regex::new(r"^test (.+?) \.\.\. (ok|FAILED|ignored)").expect("valid regex");
    let summary = regex::Regex::new(
        r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored; \d+ measured; (\d+) filtered out",
    )
    .expect("valid regex");
    let section = regex::Regex::new(r"^---- (.+) std(?:out|err) ----$").expect("valid regex");

    let mut report = TestReport::default();
    let mut suite: Option<String> = None;
    let mut tally = Tally::default();
    // Failing tests, in the order their `... FAILED` line appeared.
    let mut failed: Vec<TestKey> = Vec::new();
    // Each `---- name stdout ----` section and the lines inside it.
    let mut sections: Vec<(TestKey, Vec<&str>)> = Vec::new();
    // True while the lines we read belong to the last section.
    let mut in_section = false;

    for line in output.lines() {
        if let Some(c) = section.captures(line) {
            sections.push(((suite.clone(), c[1].to_owned()), Vec::new()));
            in_section = true;
            continue;
        }
        if in_section {
            // Sections end at the `failures:` list that follows them all, or
            // at the summary line.
            if line == "failures:" || line.starts_with("test result:") {
                in_section = false;
            } else {
                // `if let Some(..) = x.last_mut()` gives a mutable reference
                // to the last element, so we can push into its line list.
                if let Some((_, body)) = sections.last_mut() {
                    body.push(line);
                }
                continue;
            }
        }

        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Running ") {
            // A new test binary starts. If the previous one never printed its
            // summary (it crashed), keep what its own lines told us.
            tally.add_to(&mut report);
            tally = Tally::default();
            suite = Some(strip_binary_path(rest).to_owned());
        } else if trimmed.starts_with("Doc-tests ") {
            tally.add_to(&mut report);
            tally = Tally::default();
            suite = Some(trimmed.to_owned());
        } else if let Some(c) = test_line.captures(line) {
            match &c[2] {
                "ok" => tally.passed += 1,
                "FAILED" => {
                    tally.failed += 1;
                    // `test x - should panic ... FAILED` has a section header
                    // that says just `x`, so drop the suffix to match them.
                    let name = c[1].trim_end_matches(" - should panic");
                    failed.push((suite.clone(), name.to_owned()));
                }
                _ => tally.ignored += 1,
            }
        } else if let Some(c) = summary.captures(line) {
            // The regex guarantees digits, so the parse cannot really fail.
            // `::<usize>` (the "turbofish") tells `parse` what to produce.
            let n = |i: usize| c[i].parse::<usize>().unwrap_or(0);
            report.passed += n(1);
            report.failed += n(2);
            report.ignored += n(3);
            report.filtered_out += n(4);
            report.suites += 1;
            // The summary is authoritative; forget the per-line counts.
            tally = Tally::default();
        }
    }
    // A binary that crashed at the very end of the output.
    tally.add_to(&mut report);

    for key in &failed {
        let body = sections
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, body)| body.as_slice())
            .unwrap_or(&[]);
        report.failures.push(make_failure(key, body));
    }
    // A section whose `FAILED` line we missed (another test's output landed
    // in the middle of it) is still a failure worth reporting.
    for (key, body) in &sections {
        if !failed.contains(key) {
            report.failures.push(make_failure(key, body));
        }
    }
    report
}

/// `unittests src/lib.rs (target/debug/deps/demo-1a2b3c)` becomes
/// `unittests src/lib.rs`: the hashed binary path is noise.
fn strip_binary_path(running: &str) -> &str {
    match running.rfind(" (") {
        Some(i) if running.ends_with(')') => &running[..i],
        _ => running,
    }
}

fn make_failure(key: &TestKey, body: &[&str]) -> TestFailure {
    let (location, message, output) = panic_details(body);
    TestFailure {
        name: key.1.clone(),
        suite: key.0.clone(),
        location,
        message,
        output,
    }
}

/// Pull the panic location, the message and any captured output out of a
/// failing test's section. Returns `(location, message, output)`.
///
/// Rust 1.73 and later print the location first and the message after it:
///
/// ```text
/// thread 'tests::adds' (1234) panicked at src/lib.rs:12:9:
/// assertion `left == right` failed
/// ```
///
/// Older versions put the message first, in quotes, possibly over several
/// lines:
///
/// ```text
/// thread 'tests::adds' panicked at 'assertion failed: x', src/lib.rs:12:9
/// ```
fn panic_details(body: &[&str]) -> (Option<String>, String, String) {
    const MARKER: &str = "panicked at ";
    // The old-style pattern (see below). Compiled once, outside the loop.
    // `(?ms)`: `.` also matches newlines, and `$` matches at any line end.
    let old_style = regex::Regex::new(r"(?ms)^'(.*?)', (\S+:\d+:\d+)$").expect("valid regex");
    for (i, line) in body.iter().enumerate() {
        // `let ... else` : bind the value or run the `else` block, which
        // must leave the current iteration (here with `continue`).
        let Some(pos) = line.find(MARKER) else {
            continue;
        };
        let rest = &line[pos + MARKER.len()..];
        // Whatever the test printed before panicking.
        let output = body[..i].join("\n").trim().to_owned();

        // Check the old style first: its first line can also end in `:`
        // (`panicked at 'assertion failed:`), while a new-style location, a
        // file path, never starts with a quote.
        if rest.starts_with('\'') {
            // Old style. The quoted message can span lines, so search the
            // rest of the section as one string.
            let joined: Vec<&str> = std::iter::once(rest)
                .chain(body[i + 1..].iter().copied())
                .collect();
            let joined = joined.join("\n");
            if let Some(c) = old_style.captures(&joined) {
                return (Some(c[2].to_owned()), c[1].trim().to_owned(), output);
            }
        } else if let Some(location) = rest.strip_suffix(':') {
            // New style: the message is on the following lines, up to the
            // backtrace hint or another panic.
            let message: Vec<&str> = body[i + 1..]
                .iter()
                .copied()
                .take_while(|l| {
                    !l.starts_with("note: ")
                        && !l.starts_with("stack backtrace:")
                        && !l.contains(MARKER)
                })
                .collect();
            return (
                Some(location.to_owned()),
                message.join("\n").trim().to_owned(),
                output,
            );
        }
    }
    // No panic line: the section itself is the best explanation we have.
    (None, body.join("\n").trim().to_owned(), String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A quiet job, the kind that used to outlive Kognit: `sh` with a
    /// child that prints nothing. Ending its process group ends both.
    /// (`kill_group` is tried here on a command of the test's own, not
    /// `stop_everything`: that would end the commands other tests are
    /// running at the same moment.)
    #[cfg(unix)]
    #[test]
    fn a_commands_process_group_is_ended_whole() {
        use std::os::unix::process::CommandExt;
        // A number of its own, so another test's `sleep` is not taken
        // for this one.
        let seconds = 86_400 + std::process::id() % 1000;
        let alive = || {
            let listed = std::process::Command::new("pgrep")
                .args(["-f", &format!("^sleep {seconds}$")])
                .output()
                .expect("pgrep runs");
            listed.status.success()
        };
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("sleep {seconds} & wait"))
            // Its own group, as `run_shell_with` gives every command.
            .process_group(0)
            .spawn()
            .expect("sh starts");
        // On the list while it runs, and off it once `listed` is dropped.
        let listed = Running::note(Some(child.id()));
        let on_list = |pid: u32| RUNNING.lock().unwrap().contains(&pid);
        assert!(on_list(child.id()));
        // Give `sh` a moment to start its child.
        for _ in 0..100 {
            if alive() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(alive(), "the command started");
        kill_group(child.id());
        let status = child.wait().expect("sh is reaped");
        assert!(!status.success());
        std::thread::sleep(Duration::from_millis(100));
        assert!(!alive(), "the child of `sh` is gone too");
        drop(listed);
        assert!(!on_list(child.id()));
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("plain"), "'plain'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote("a b"), "'a b'");
    }

    #[test]
    fn secret_names_are_filtered() {
        assert!(is_secret_name("ANTHROPIC_API_KEY"));
        assert!(is_secret_name("github_token"));
        assert!(is_secret_name("DB_PASSWORD"));
        assert!(!is_secret_name("PATH"));
        assert!(!is_secret_name("HOME"));
    }

    #[test]
    fn long_output_keeps_head_and_tail() {
        let text = "a".repeat(HEAD_BYTES) + &"b".repeat(10_000) + &"c".repeat(TAIL_BYTES);
        let t = truncate_middle(&text);
        assert!(t.starts_with(&"a".repeat(100)));
        assert!(t.ends_with(&"c".repeat(100)));
        assert!(t.contains("bytes omitted"));
        assert_eq!(truncate_middle("short"), "short");
    }

    #[test]
    fn parses_generic_and_godot_lines() {
        let out = "src/x.py:12: error: no such name\n\
                   lib/a.c:3:9: warning: unused variable 'q'\n\
                   SCRIPT ERROR: Parse Error: Expected closing \")\"\n\
                   \t  at: GDScript::reload (res://src/render/view.gd:2723)\n\
                   WARNING: Shadowed variable\n\
                   at: _ready (res://src/main.gd:4)\n\
                   just some text with a colon: nope\n";
        let d = parse_diagnostics(out);
        assert_eq!(d.len(), 4, "{d:?}");
        assert_eq!(
            (d[0].file.as_str(), d[0].line, d[0].level.as_str()),
            ("src/x.py", 12, "error")
        );
        assert_eq!((d[1].file.as_str(), d[1].line, d[1].col), ("lib/a.c", 3, 9));
        assert_eq!(d[2].file, "src/render/view.gd");
        assert_eq!(d[2].line, 2723);
        assert!(d[2].message.starts_with("Parse Error"), "{}", d[2].message);
        assert_eq!(
            (d[3].file.as_str(), d[3].level.as_str()),
            ("src/main.gd", "warning")
        );
    }

    #[test]
    fn parses_cargo_and_tsc_lines() {
        let out = "\
   Checking kognit v0.1.0
src/main.rs:12:5: error[E0308]: mismatched types
src/lib.rs:3:1: warning: unused import: `foo`
src/app.ts(7,3): error TS2322: Type 'string' is not assignable to type 'number'.
error: could not compile `kognit` due to 1 previous error
";
        let d = parse_diagnostics(out);
        assert_eq!(d.len(), 3);
        assert_eq!(d[0].file, "src/main.rs");
        assert_eq!((d[0].line, d[0].col), (12, 5));
        assert_eq!(d[0].level, "error");
        assert_eq!(d[0].message, "mismatched types");
        assert_eq!(d[1].level, "warning");
        assert_eq!(d[2].file, "src/app.ts");
        assert!(d[2].message.starts_with("TS2322"));
    }

    /// Real output of `cargo test --workspace --no-fail-fast` (Rust 1.99) on
    /// a small crate with unit tests, an integration test and a doc test.
    const CARGO_TEST_OUTPUT: &str = "\
   Compiling demo v0.1.0 (/tmp/demo)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.21s
     Running unittests src/lib.rs (target/debug/deps/demo-ad4d69ea7a7074c3)

running 6 tests
test tests::eq_fails ... FAILED
test tests::custom_msg ... FAILED
test tests::no_panic - should panic ... FAILED
test tests::skipped ... ignored, slow
test tests::prints_then_panics ... FAILED
test tests::passes ... ok

failures:

---- tests::eq_fails stdout ----

thread 'tests::eq_fails' (104219) panicked at src/lib.rs:12:29:
assertion `left == right` failed
  left: 4
 right: 5

---- tests::custom_msg stdout ----

thread 'tests::custom_msg' (104218) panicked at src/lib.rs:13:31:
math is broken: 2
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace

---- tests::no_panic stdout ----
note: test did not panic as expected at src/lib.rs:16:32
---- tests::prints_then_panics stdout ----
some captured output

thread 'tests::prints_then_panics' (104222) panicked at src/lib.rs:14:73:
boom


failures:
    tests::custom_msg
    tests::eq_fails
    tests::no_panic
    tests::prints_then_panics

test result: FAILED. 1 passed; 4 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s

error: test failed, to rerun pass `--lib`
     Running tests/integ.rs (target/debug/deps/integ-7d3308c60006065d)

running 2 tests
test integ_fail ... FAILED
test integ_ok ... ok

failures:

---- integ_fail stdout ----

thread 'integ_fail' (104224) panicked at tests/integ.rs:2:27:
assertion `left != right` failed: should differ
  left: 1
 right: 1
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace


failures:
    integ_fail

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

error: test failed, to rerun pass `--test integ`
   Doc-tests demo

running 1 test
test src/lib.rs - add (line 3) ... FAILED

failures:

---- src/lib.rs - add (line 3) stdout ----
Test executable failed (exit status: 101).

stderr:

thread 'main' (104253) panicked at /tmp/rustdoctestxCvKFy/doctest_bundle_2024.rs:6:1:
assertion `left == right` failed
  left: 2
 right: 3
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace



failures:
    src/lib.rs - add (line 3)

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

error: 3 targets failed:
    `--lib`
    `--test integ`
    `--doc`
";

    #[test]
    fn test_report_counts_sum_over_binaries() {
        let r = parse_cargo_test(CARGO_TEST_OUTPUT);
        assert_eq!((r.passed, r.failed, r.ignored), (2, 6, 1));
        assert_eq!(r.suites, 3);
        assert_eq!(r.filtered_out, 0);
        assert!(!r.is_empty());
        let names: Vec<&str> = r.failures.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "tests::eq_fails",
                "tests::custom_msg",
                "tests::no_panic",
                "tests::prints_then_panics",
                "integ_fail",
                "src/lib.rs - add (line 3)",
            ]
        );
    }

    #[test]
    fn test_report_reads_assertions_and_locations() {
        let r = parse_cargo_test(CARGO_TEST_OUTPUT);
        let f = &r.failures;

        // assert_eq!: the message keeps the left/right lines.
        assert_eq!(f[0].suite.as_deref(), Some("unittests src/lib.rs"));
        assert_eq!(f[0].location.as_deref(), Some("src/lib.rs:12:29"));
        assert_eq!(
            f[0].message,
            "assertion `left == right` failed\n  left: 4\n right: 5"
        );
        assert_eq!(f[0].output, "");

        // A custom message; the backtrace hint is not part of it.
        assert_eq!(f[1].message, "math is broken: 2");

        // should_panic without a panic: no panic line, so the note is the message.
        assert_eq!(f[2].location, None);
        assert_eq!(
            f[2].message,
            "note: test did not panic as expected at src/lib.rs:16:32"
        );

        // Printed output before the panic is kept separately.
        assert_eq!(f[3].message, "boom");
        assert_eq!(f[3].output, "some captured output");

        // Integration test binary and doc tests get their own suite names.
        assert_eq!(f[4].suite.as_deref(), Some("tests/integ.rs"));
        assert_eq!(f[4].location.as_deref(), Some("tests/integ.rs:2:27"));
        assert!(f[4]
            .message
            .starts_with("assertion `left != right` failed: should differ"));
        assert_eq!(f[5].suite.as_deref(), Some("Doc-tests demo"));
        assert!(f[5].message.ends_with("right: 3"), "{}", f[5].message);
    }

    #[test]
    fn test_report_reads_old_style_panics() {
        // Rust before 1.73 quoted the message before the location.
        let out = "\
running 2 tests
test a ... FAILED
test b ... FAILED

failures:

---- a stdout ----
thread 'a' panicked at 'called `Option::unwrap()` on a `None` value', src/lib.rs:3:5

---- b stdout ----
thread 'b' panicked at 'assertion failed: `(left == right)`
  left: `1`,
 right: `2`', src/lib.rs:8:5
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace


failures:
    a
    b

test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out
";
        let r = parse_cargo_test(out);
        assert_eq!(r.failed, 2);
        assert_eq!(r.failures[0].location.as_deref(), Some("src/lib.rs:3:5"));
        assert_eq!(
            r.failures[0].message,
            "called `Option::unwrap()` on a `None` value"
        );
        assert_eq!(r.failures[1].location.as_deref(), Some("src/lib.rs:8:5"));
        assert_eq!(
            r.failures[1].message,
            "assertion failed: `(left == right)`\n  left: `1`,\n right: `2`"
        );
        // A test binary without a `Running` line has no suite name.
        assert_eq!(r.failures[0].suite, None);
    }

    #[test]
    fn test_report_with_a_filter_that_matches_nothing() {
        let out = "\
     Running unittests src/lib.rs (target/debug/deps/demo-ad4d69ea7a7074c3)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 6 filtered out; finished in 0.00s

   Doc-tests demo

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 0.00s
";
        let r = parse_cargo_test(out);
        assert_eq!((r.passed, r.failed, r.suites, r.filtered_out), (0, 0, 2, 7));
        // Something was parsed (two summaries), so this is not "empty".
        assert!(!r.is_empty());
    }

    #[test]
    fn test_report_is_empty_when_the_build_fails() {
        let out = "\
   Compiling demo v0.1.0 (/tmp/demo)
error[E0308]: mismatched types
 --> src/lib.rs:2:5
  |
2 |     \"x\"
  |     ^^^ expected `i32`, found `&str`

error: could not compile `demo` (lib test) due to 1 previous error
";
        let r = parse_cargo_test(out);
        assert!(r.is_empty());
        assert!(r.failures.is_empty());
    }

    #[test]
    fn test_report_counts_a_binary_that_crashed_before_its_summary() {
        // The second binary died (a segfault, say) after two tests: there is
        // no `test result:` line, so its own `test ...` lines are counted.
        let out = "\
     Running unittests src/lib.rs (target/debug/deps/a-1)
test x ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running unittests src/main.rs (target/debug/deps/b-2)
test y ... ok
test z ... FAILED
error: test failed, to rerun pass `--bin b`
Caused by:
  process didn't exit successfully: `target/debug/deps/b-2` (signal: 11, SIGSEGV)
";
        let r = parse_cargo_test(out);
        assert_eq!((r.passed, r.failed, r.suites), (2, 1, 1));
        assert_eq!(r.failures.len(), 1);
        assert_eq!(r.failures[0].name, "z");
        assert_eq!(
            r.failures[0].suite.as_deref(),
            Some("unittests src/main.rs")
        );
        assert_eq!(r.failures[0].message, "");
    }

    #[test]
    fn test_command_quotes_the_filter() {
        assert_eq!(
            cargo_test_command(None, None),
            "cargo test --workspace --no-fail-fast"
        );
        assert_eq!(
            cargo_test_command(Some("tests::it's"), None),
            "cargo test --workspace --no-fail-fast -- 'tests::it'\\''s'"
        );
        assert_eq!(
            cargo_test_command(Some("parses"), Some("kognit-core")),
            "cargo test -p kognit-core --no-fail-fast -- 'parses'"
        );
    }

    #[test]
    fn eslint_ruff_and_mypy_output_is_read() {
        let out = "\
/home/me/site/app.js
  3:7   error    'x' is assigned a value but never used  no-unused-vars
  9:1   warning  Unexpected console statement            no-console
  12:4  error    Parsing error: Unexpected token )

/home/me/site/lib/util.ts
  1:1  warning  Missing return type  @typescript-eslint/explicit-function-return-type

✖ 4 problems (2 errors, 2 warnings)
app/models.py:3:8: F401 [*] `os` imported but unused
app/views.py:5:1: SyntaxError: Expected an expression
b.py:1:7: invalid-syntax: Expected a parameter or the end of the parameter list
app/views.py:7:5: F821 Undefined name `nope`
app/main.py:12: error: Incompatible return value type  [return-value]
app/main.py:13: note: See https://mypy.rtfd.io
";
        let mut d = parse_diagnostics(out);
        relative_to(Path::new("/home/me/site"), &mut d);
        let got: Vec<(&str, usize, usize, &str, &str)> = d
            .iter()
            .map(|d| {
                (
                    d.file.as_str(),
                    d.line,
                    d.col,
                    d.level.as_str(),
                    d.message.as_str(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (
                    "app.js",
                    3,
                    7,
                    "error",
                    "'x' is assigned a value but never used (no-unused-vars)"
                ),
                (
                    "app.js",
                    9,
                    1,
                    "warning",
                    "Unexpected console statement (no-console)"
                ),
                ("app.js", 12, 4, "error", "Parsing error: Unexpected token )"),
                (
                    "lib/util.ts",
                    1,
                    1,
                    "warning",
                    "Missing return type (@typescript-eslint/explicit-function-return-type)"
                ),
                ("app/models.py", 3, 8, "warning", "F401 `os` imported but unused"),
                (
                    "app/views.py",
                    5,
                    1,
                    "error",
                    "Syntax error: Expected an expression"
                ),
                (
                    "b.py",
                    1,
                    7,
                    "error",
                    "Syntax error: Expected a parameter or the end of the parameter list"
                ),
                ("app/views.py", 7, 5, "error", "F821 Undefined name `nope`"),
                (
                    "app/main.py",
                    12,
                    0,
                    "error",
                    "Incompatible return value type  [return-value]"
                ),
            ]
        );
    }

    #[test]
    fn web_and_python_checkers_are_found_and_run_together() {
        let root =
            std::env::temp_dir().join(format!("kognit-checkers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("node_modules/.bin")).unwrap();
        std::fs::write(root.join("tsconfig.json"), "{}").unwrap();
        std::fs::write(root.join("node_modules/.bin/tsc"), "").unwrap();
        // ESLint's settings, but no ESLint installed: not run.
        std::fs::write(root.join("eslint.config.js"), "export default [];").unwrap();
        let (kind, cmd) = detect_checker(&root, None).unwrap();
        assert_eq!((kind.as_str(), cmd.as_str()), ("tsc", "npx tsc --noEmit --pretty false"));
        std::fs::write(root.join("node_modules/.bin/eslint"), "").unwrap();
        let (kind, cmd) = detect_checker(&root, None).unwrap();
        assert_eq!(kind, "tsc + eslint");
        assert_eq!(
            cmd,
            "s=0; npx tsc --noEmit --pretty false || s=1; npx eslint . || s=1; exit $s"
        );
        // Python, with ruff and mypy in the project's .venv.
        let py = root.join("py");
        std::fs::create_dir_all(py.join(".venv/bin")).unwrap();
        std::fs::write(py.join("pyproject.toml"), "[tool.mypy]\nstrict = true\n").unwrap();
        assert!(missing_checker_hint(&py).unwrap().contains("ruff"));
        std::fs::write(py.join(".venv/bin/ruff"), "").unwrap();
        std::fs::write(py.join(".venv/bin/mypy"), "").unwrap();
        let (kind, cmd) = detect_checker(&py, None).unwrap();
        assert_eq!(kind, "ruff + mypy");
        assert!(
            cmd.contains(".venv/bin/ruff check --output-format concise .")
                && cmd.contains(".venv/bin/mypy --no-error-summary --no-pretty ."),
            "{cmd}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn package_names_and_checker_scope() {
        assert!(valid_package_name("kognit-core"));
        assert!(valid_package_name("my_crate2"));
        assert!(!valid_package_name(""));
        assert!(!valid_package_name("--release"));
        assert!(!valid_package_name("a b"));
        assert!(!valid_package_name("x; rm -rf /"));
        let root = std::env::temp_dir().join(format!("kognit-checker-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        let (_, cmd) = detect_checker(&root, Some("kognit-app")).unwrap();
        assert_eq!(
            cmd,
            "cargo check -p kognit-app --all-targets --message-format=short"
        );
        let (_, cmd) = detect_checker(&root, None).unwrap();
        assert!(cmd.starts_with("cargo check --all-targets"), "{cmd}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tail_keeps_the_last_lines() {
        let text = (1..=100)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(tail_lines(&text, 3), "98\n99\n100");
        assert_eq!(tail_lines("one\ntwo", 10), "one\ntwo");
        let long = "x".repeat(TAIL_BYTES * 2);
        let t = tail_lines(&long, 5);
        assert!(t.starts_with("...") && t.len() <= TAIL_BYTES + 3);
    }

    #[test]
    fn command_status_text() {
        let mut r = CommandResult {
            exit_code: Some(101),
            timed_out: false,
            stopped: false,
            output: String::new(),
        };
        assert_eq!(r.status(), "exit code 101");
        r.exit_code = None;
        assert_eq!(r.status(), "killed by signal");
        r.timed_out = true;
        assert_eq!(r.status(), "timed out");
        r.stopped = true;
        assert_eq!(r.status(), "stopped by the user");
    }

    #[test]
    fn secret_names_but_not_git_config_entries() {
        assert!(is_secret_name("ANTHROPIC_API_KEY"));
        assert!(is_secret_name("github_token"));
        assert!(is_secret_name("DB_PASSWORD"));
        assert!(!is_secret_name("PATH"));
        assert!(!is_secret_name("GIT_CONFIG_KEY_0"));
        assert!(!is_secret_name("GIT_CONFIG_COUNT"));
    }

    #[tokio::test]
    async fn runs_a_command_in_the_root_and_strips_secrets() {
        let root = std::env::temp_dir();
        std::env::set_var("KOGNIT_TEST_SECRET_TOKEN", "hunter2");
        let r = run_shell(
            &root,
            "pwd; echo tok=$KOGNIT_TEST_SECRET_TOKEN; exit 3",
            Duration::from_secs(10),
            None,
        )
        .await
        .unwrap();
        assert_eq!(r.exit_code, Some(3));
        assert!(!r.timed_out);
        assert!(
            r.output.contains("tok=\n"),
            "secret was not passed: {}",
            r.output
        );
        assert!(r.output.contains(root.to_str().unwrap()));
    }

    #[tokio::test]
    async fn times_out_but_keeps_what_was_printed() {
        let r = run_shell(
            &std::env::temp_dir(),
            "echo started; echo oops >&2; sleep 5; echo never",
            Duration::from_millis(300),
            None,
        )
        .await
        .unwrap();
        assert!(r.timed_out);
        assert_eq!(r.exit_code, None);
        assert!(r.output.starts_with("started\noops\n"), "{}", r.output);
        assert!(r.output.ends_with("(killed after 0s)"), "{}", r.output);
        assert!(!r.output.contains("never"));
    }

    #[tokio::test]
    async fn logged_run_writes_timestamped_lines_during_the_run() {
        let dir = std::env::temp_dir().join(format!("kognit-logrun-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("logs").join("demo.log");
        let env = vec![("RUST_LOG".to_owned(), "debug".to_owned())];
        // Prints, sleeps past the timeout, never finishes: the log must
        // still hold the first line and say it was killed.
        let r = run_shell_with(
            &dir,
            "echo first $RUST_LOG; printf partial; sleep 5",
            Duration::from_millis(400),
            &env,
            Some(&log),
            None,
        )
        .await
        .unwrap();
        assert!(r.timed_out);
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.starts_with("# command: echo first"), "{text}");
        assert!(text.contains("# env: RUST_LOG=debug"), "{text}");
        assert!(text.contains("s] first debug\n"), "{text}");
        assert!(
            text.contains("s] partial\n"),
            "unterminated line flushed: {text}"
        );
        assert!(text.trim_end().ends_with("# ended: timed out"), "{text}");
        // Every output line carries a `[+N.NNNs]` stamp.
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            assert!(line.starts_with("[+") && line.contains("s] "), "{line}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stop_from_the_tasks_pane_kills_the_command() {
        let tasks = Tasks::default();
        let t2 = tasks.clone();
        // Press Stop once the command has shown up as running.
        tokio::spawn(async move {
            loop {
                let id = t2.with(|l| l.iter().find(|t| t.is_running()).map(|t| t.id));
                if let Some(id) = id {
                    // Give it a moment to print its first line.
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    assert_eq!(t2.stop(id), crate::tasks::Stop::Signalled);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let started = std::time::Instant::now();
        let r = run_shell(
            &std::env::temp_dir(),
            "echo going; sleep 5; echo never",
            Duration::from_secs(10),
            Some(&tasks),
        )
        .await
        .unwrap();
        assert!(r.stopped && !r.timed_out && r.exit_code.is_none(), "{r:?}");
        // The whole process group died, so the pipe closed at once; had
        // `sleep` survived as an orphan, the drain would have waited 2s.
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(r.status(), "stopped by the user");
        assert!(r.output.starts_with("going\n"), "{}", r.output);
        assert!(r.output.ends_with("(stopped by the user)"));
        assert!(!r.output.contains("never"));
        tasks.with(|l| {
            assert_eq!(l.len(), 1);
            assert_eq!(l[0].state, crate::tasks::State::Stopped);
            assert_eq!(l[0].command, "echo going; sleep 5; echo never");
            assert_eq!(l[0].output, "going\n", "the pane saw the output too");
        });
    }

    #[tokio::test]
    async fn does_not_wait_for_a_background_child_forever() {
        // The command exits at once but leaves a child holding the pipe.
        let start = std::time::Instant::now();
        let r = run_shell(
            &std::env::temp_dir(),
            "echo hi; sleep 30 >/dev/null 2>&1 & true",
            Duration::from_secs(10),
            None,
        )
        .await
        .unwrap();
        assert!(!r.timed_out);
        assert_eq!(r.exit_code, Some(0));
        assert!(r.output.starts_with("hi"), "{}", r.output);
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "{:?}",
            start.elapsed()
        );
    }
}
