//! The Git pane: the workspace's git state and the everyday commands, run
//! with the system `git` program (no git library is compiled in).
//!
//! It shows the branch and how far it is ahead of or behind its upstream,
//! the staged files and the other changes, a diff of the selected file or
//! commit, a commit message box, recent commits, and Fetch, Pull and Push.
//!
//! Every git command runs on a thread of its own, so a slow repository or
//! a push waiting on the network never stalls the window. A thread sends
//! its result back over a channel, which the pane reads each frame.
//!
//! While an agent turn runs the pane only reads: discarding a change or
//! pulling then would show up in the agent's end-of-turn review as if the
//! agent had made it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use crate::theme::Palette;

/// Status is read again this often while the pane is on screen.
const REFRESH: Duration = Duration::from_secs(3);
/// Diff lines shown; the rest is cut with a note.
const MAX_DIFF_LINES: usize = 3000;
/// Commits listed under History.
const HISTORY: usize = 30;
/// An untracked file larger than this is not shown as a diff.
const MAX_NEW_FILE_BYTES: u64 = 512 * 1024;

/// One changed path, from `git status --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Relative to the repository's top folder (git always reports it so).
    pub path: String,
    /// The index column (what is staged): ' ' for nothing, or M, A, D, R,
    /// C; '?' for an untracked file; 'U' for a merge conflict.
    pub staged: char,
    /// The work tree column (changes not staged yet): ' ', M, D, '?', 'U'.
    pub unstaged: char,
}

impl Entry {
    fn untracked(&self) -> bool {
        self.staged == '?'
    }
    fn conflict(&self) -> bool {
        self.staged == 'U'
    }
    /// Listed under Staged.
    fn in_index(&self) -> bool {
        !matches!(self.staged, ' ' | '?' | '!' | 'U')
    }
    /// Listed under Changes.
    fn in_worktree(&self) -> bool {
        self.unstaged != ' '
    }
}

/// How a file (or a folder holding one) differs from the last commit, for
/// the file tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Modified,
    Added,
    Untracked,
    Conflict,
}

impl Mark {
    /// Which mark a folder shows when it holds several kinds.
    fn rank(self) -> u8 {
        match self {
            Mark::Untracked => 0,
            Mark::Added => 1,
            Mark::Modified => 2,
            Mark::Conflict => 3,
        }
    }

    /// The letter shown after a file's name, as in most editors.
    pub fn letter(self) -> &'static str {
        match self {
            Mark::Modified => "M",
            Mark::Added => "A",
            Mark::Untracked => "U",
            Mark::Conflict => "!",
        }
    }

    pub fn colour(self, p: &Palette) -> egui::Color32 {
        match self {
            Mark::Modified => p.accent,
            Mark::Added | Mark::Untracked => p.ok,
            Mark::Conflict => p.err,
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            Mark::Modified => "Changed since the last commit",
            Mark::Added => "New, staged",
            Mark::Untracked => "New, not in git yet",
            Mark::Conflict => "Merge conflict",
        }
    }
}

/// The parsed output of `git status`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub branch: String,
    /// The branch it tracks, e.g. `origin/main`, if any.
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// A new repository: the branch has no commit yet.
    pub no_commits: bool,
    pub entries: Vec<Entry>,
}

/// Parse `git status --porcelain=v1 -z --branch`. Fields are separated by
/// NUL bytes (so no path needs quoting). The first is the branch line; a
/// rename or copy is followed by an extra field, the old path.
pub fn parse_status(out: &str) -> Status {
    let mut st = Status::default();
    let mut fields = out.split('\0');
    while let Some(f) = fields.next() {
        if let Some(head) = f.strip_prefix("## ") {
            parse_branch(head, &mut st);
            continue;
        }
        // "XY path": two status letters, a space, the path.
        if f.len() < 4 || !f.is_char_boundary(3) {
            continue;
        }
        let mut letters = f.chars();
        let mut x = letters.next().unwrap_or(' ');
        let mut y = letters.next().unwrap_or(' ');
        if matches!(x, 'R' | 'C') {
            fields.next(); // the old path, not needed here
        }
        // Conflicts come as UU, AA, DD, AU, UA, DU, UD; one marker will do.
        if x == 'U' || y == 'U' || (x == 'A' && y == 'A') || (x == 'D' && y == 'D') {
            x = 'U';
            y = 'U';
        }
        st.entries.push(Entry {
            path: f[3..].to_owned(),
            staged: x,
            unstaged: y,
        });
    }
    st
}

/// The text after `## `: `main...origin/main [ahead 1, behind 2]`, or
/// `main`, or `No commits yet on main`, or `HEAD (no branch)`.
fn parse_branch(head: &str, st: &mut Status) {
    for prefix in ["No commits yet on ", "Initial commit on "] {
        if let Some(b) = head.strip_prefix(prefix) {
            st.branch = b.to_owned();
            st.no_commits = true;
            return;
        }
    }
    let (names, counts) = match head.split_once(" [") {
        Some((n, c)) => (n, c.trim_end_matches(']')),
        None => (head, ""),
    };
    match names.split_once("...") {
        Some((b, up)) => {
            st.branch = b.to_owned();
            st.upstream = Some(up.to_owned());
        }
        None => st.branch = names.to_owned(),
    }
    for part in counts.split(", ") {
        if let Some(n) = part.strip_prefix("ahead ") {
            st.ahead = n.parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            st.behind = n.parse().unwrap_or(0);
        }
    }
}

/// The branches a repository has, for the branch menu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Branches {
    /// Local branches, e.g. `main`.
    pub local: Vec<String>,
    /// Remote branches with no local branch of the same name yet, e.g.
    /// `origin/feature`. Switching to one makes that local branch.
    pub remote: Vec<String>,
}

/// Parse `git for-each-ref --format=%(refname) refs/heads refs/remotes`:
/// one full ref name a line. Full names, because a short name alone cannot
/// tell a local branch called `origin/x` from a remote one.
fn parse_branches(out: &str) -> Branches {
    let mut b = Branches::default();
    let mut remote = Vec::new();
    for line in out.lines() {
        if let Some(name) = line.strip_prefix("refs/heads/") {
            b.local.push(name.to_owned());
        } else if let Some(name) = line.strip_prefix("refs/remotes/") {
            // `origin/HEAD` only points at the remote's default branch.
            if !name.ends_with("/HEAD") {
                remote.push(name.to_owned());
            }
        }
    }
    // `origin/main` is left out when `main` exists here already: switching
    // to `main` is the way to it.
    b.remote = remote
        .into_iter()
        .filter(|r| {
            let local_part = r.split_once('/').map_or(r.as_str(), |(_, l)| l);
            !b.local.iter().any(|l| l == local_part)
        })
        .collect();
    b
}

/// Whether git would take `name` as a new branch's name. Git checks fully
/// (`check-ref-format`) and says why it refuses; this catches what can be
/// told at once, so the Create button can stay greyed out instead.
fn plausible_branch_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-') // would read as an option
        && !name.starts_with('/')
        && !name.ends_with('/')
        && !name.ends_with(".lock")
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c))
}

/// A git command stopped part-way, waiting for the user: conflicts to
/// resolve, then to carry on or give up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

impl Operation {
    /// Its git command, which also takes `--abort` and `--continue`.
    fn name(self) -> &'static str {
        match self {
            Operation::Merge => "merge",
            Operation::Rebase => "rebase",
            Operation::CherryPick => "cherry-pick",
            Operation::Revert => "revert",
        }
    }

    /// The `git checkout` flag for "my branch's version" of a conflicted
    /// file. A rebase swaps the sides: it replays your commits on top of
    /// the other branch, so there `--ours` is the other branch and
    /// `--theirs` is your commit.
    fn mine_flag(self) -> &'static str {
        match self {
            Operation::Rebase => "--theirs",
            _ => "--ours",
        }
    }

    fn their_flag(self) -> &'static str {
        match self {
            Operation::Rebase => "--ours",
            _ => "--theirs",
        }
    }

    /// A merge is finished with a commit (the Commit button); the others
    /// with `--continue`.
    fn continues(self) -> bool {
        self != Operation::Merge
    }
}

/// Which operation is under way, from the files git keeps in its folder
/// (`.git`) while one is.
fn read_operation(git_dir: &Path) -> Option<Operation> {
    if git_dir.join("rebase-merge").is_dir() || git_dir.join("rebase-apply").is_dir() {
        Some(Operation::Rebase)
    } else if git_dir.join("MERGE_HEAD").is_file() {
        Some(Operation::Merge)
    } else if git_dir.join("CHERRY_PICK_HEAD").is_file() {
        Some(Operation::CherryPick)
    } else if git_dir.join("REVERT_HEAD").is_file() {
        Some(Operation::Revert)
    } else {
        None
    }
}

/// The message git wrote for a merge's commit (`MERGE_MSG`), without its
/// `#` comment lines.
fn merge_message(git_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(git_dir.join("MERGE_MSG")).ok()?;
    let kept: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
    let msg = kept.join("\n").trim().to_owned();
    (!msg.is_empty()).then_some(msg)
}

/// What "Ask the agent" puts in the chat box for a conflicted file.
fn conflict_prompt(path: &str, op: Option<Operation>) -> String {
    let during = op
        .map(|o| format!(" (during a {})", o.name()))
        .unwrap_or_default();
    format!(
        "`{path}` has a git conflict{during}. Please resolve it: read both sides \
         between the <<<<<<< and >>>>>>> markers, keep what each side meant, \
         remove the markers, and tell me what you chose. Don't stage or commit \
         it; I will check it first."
    )
}

/// One line of History.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub hash: String,
    pub subject: String,
    pub author: String,
    pub when: String,
}

/// The fields are split by the unit separator (0x1f), which no subject
/// or name contains.
const LOG_FORMAT: &str = "--format=%h%x1f%s%x1f%an%x1f%ar";

fn parse_log(out: &str) -> Vec<Commit> {
    out.lines()
        .filter_map(|line| {
            let mut f = line.split('\x1f');
            Some(Commit {
                hash: f.next()?.to_owned(),
                subject: f.next()?.to_owned(),
                author: f.next()?.to_owned(),
                when: f.next()?.to_owned(),
            })
        })
        .collect()
}

/// Run git in `dir`. `Ok` holds stdout and stderr (push and fetch report
/// on stderr even when all went well); `Err` holds git's complaint.
/// Nothing can prompt: there is no terminal, so a push that needs a
/// password fails with git's message instead of waiting for ever.
fn git(dir: &Path, args: &[&str]) -> Result<(String, String), String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        // A commit never opens an editor: the message comes from the box.
        .env("GIT_EDITOR", "true")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if out.status.success() {
        Ok((stdout, stderr))
    } else {
        let why = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        Err(if why.is_empty() {
            format!("git {} failed", args.first().unwrap_or(&""))
        } else {
            why.to_owned()
        })
    }
}

/// What is selected: its diff shows below the lists.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Selected {
    /// A changed file; `staged` picks which of its two diffs.
    File {
        path: String,
        staged: bool,
    },
    Commit(String),
}

/// A git state read on a worker thread.
struct Snapshot {
    top: PathBuf,
    status: Status,
    commits: Vec<Commit>,
    branches: Branches,
    operation: Option<Operation>,
    /// A merge's prepared commit message.
    merge_msg: Option<String>,
}

/// What a worker thread sends back.
enum Reply {
    /// `Ok(None)`: the folder is not in a git repository.
    Status(Result<Option<Snapshot>, String>),
    Diff {
        of: Selected,
        text: String,
    },
    /// A command the user ran: its name and git's answer.
    Done {
        what: String,
        result: Result<String, String>,
        /// It may have changed files on disk (discard, pull).
        touched_files: bool,
    },
}

/// What the pane asks the app to do.
pub enum Action {
    OpenFile(PathBuf),
    /// Files changed on disk (a discard or a pull): reload clean tabs and
    /// the file tree.
    FilesChanged,
    /// Put this text in the chat box (not sent: the user sends it).
    AskAgent(String),
}

/// A change the user asked for, gathered while the lists are drawn (they
/// are borrowed then) and started after.
enum Request {
    Stage(Vec<String>),
    Unstage(Vec<String>),
    Discard(String),
    Commit,
    Fetch,
    Pull,
    Push,
    Init,
    Select(Selected),
    Open(String),
    /// Switch to a local branch, or make a local one from a remote branch.
    Switch(String),
    /// Make a new branch here and switch to it.
    NewBranch(String),
    /// Give up the operation under way (asks twice).
    Abort,
    /// Carry on with a rebase, cherry-pick or revert once resolved.
    Continue,
    /// Resolve a conflicted file by keeping one side whole, and stage it.
    TakeSide {
        path: String,
        mine: bool,
    },
    AskAgent(String),
}

pub struct GitPane {
    /// The workspace folder this state belongs to.
    root: Option<PathBuf>,
    /// The repository's top folder: paths in `status` are relative to it.
    top: Option<PathBuf>,
    status: Option<Status>,
    not_repo: bool,
    commits: Vec<Commit>,
    branches: Branches,
    /// The branch menu's "new branch" box.
    new_branch: String,
    /// A merge, rebase, cherry-pick or revert stopped for the user.
    operation: Option<Operation>,
    /// What was put in the message box for a merge (`Some` once offered,
    /// so clearing the box does not bring it back). If the merge is
    /// aborted, the box is emptied again unless the user changed it.
    merge_msg_offered: Option<String>,
    /// Abort waiting for its second click.
    confirm_abort: bool,
    checked_at: Option<Instant>,
    /// A status read is out; another is not started meanwhile.
    loading: bool,
    /// A command is out: its name, for "Pushing…".
    running: Option<String>,
    /// The last command's outcome, shown until the next one.
    report: Option<Result<String, String>>,
    message: String,
    selected: Option<Selected>,
    diff: String,
    /// A Discard waiting for its second click.
    confirm_discard: Option<String>,
    /// File tree marks by absolute path (files and the folders above them).
    marks: std::collections::HashMap<PathBuf, Mark>,
    /// Untracked folders (git lists the folder, not what is in it).
    untracked_dirs: Vec<PathBuf>,
    tx: Sender<Reply>,
    rx: Receiver<Reply>,
}

impl Default for GitPane {
    // Written out because a channel has no `Default`: each pane gets its
    // own, and a pane that is replaced drops it, so replies to an old
    // folder go nowhere.
    fn default() -> Self {
        let (tx, rx) = channel();
        GitPane {
            root: None,
            top: None,
            status: None,
            not_repo: false,
            commits: Vec::new(),
            branches: Branches::default(),
            new_branch: String::new(),
            operation: None,
            merge_msg_offered: None,
            confirm_abort: false,
            checked_at: None,
            loading: false,
            running: None,
            report: None,
            message: String::new(),
            selected: None,
            diff: String::new(),
            confirm_discard: None,
            marks: Default::default(),
            untracked_dirs: Vec::new(),
            tx,
            rx,
        }
    }
}

impl GitPane {
    /// Run `job` on a thread of its own; its reply wakes the window.
    fn spawn(&self, ctx: &egui::Context, job: impl FnOnce() -> Reply + Send + 'static) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // The pane may be gone (another folder opened); then nobody
            // is listening, and that is fine.
            let _ = tx.send(job());
            ctx.request_repaint();
        });
    }

    /// Start a status read unless one is out or the last is recent.
    fn refresh(&mut self, ctx: &egui::Context, root: &Path, force: bool) {
        if self.root.as_deref() != Some(root) {
            *self = GitPane::default();
            self.root = Some(root.to_path_buf());
        }
        let due = force || self.checked_at.is_none_or(|t| t.elapsed() >= REFRESH);
        if self.loading || !due {
            return;
        }
        self.loading = true;
        self.checked_at = Some(Instant::now());
        let root = root.to_path_buf();
        self.spawn(ctx, move || Reply::Status(read_state(&root)));
    }

    /// Fetch the diff of what is selected.
    fn load_diff(&mut self, ctx: &egui::Context) {
        let (Some(sel), Some(top)) = (self.selected.clone(), self.top.clone()) else {
            self.diff.clear();
            return;
        };
        let untracked = match &sel {
            Selected::File { path, .. } => self
                .status
                .as_ref()
                .and_then(|s| s.entries.iter().find(|e| &e.path == path))
                .is_some_and(Entry::untracked),
            Selected::Commit(_) => false,
        };
        self.spawn(ctx, move || {
            let text = diff_text(&top, &sel, untracked);
            Reply::Diff { of: sel, text }
        });
    }

    /// Run a command that changes something, then read the state again.
    fn run(&mut self, ctx: &egui::Context, what: &str, args: Vec<String>, touched_files: bool) {
        self.run_steps(ctx, what, vec![args], touched_files);
    }

    /// Run git commands one after another, stopping at the first that
    /// fails; their texts are reported together.
    fn run_steps(
        &mut self,
        ctx: &egui::Context,
        what: &str,
        steps: Vec<Vec<String>>,
        touched_files: bool,
    ) {
        let Some(top) = self.top.clone().or_else(|| self.root.clone()) else {
            return;
        };
        self.running = Some(what.to_owned());
        self.report = None;
        let what = what.to_owned();
        self.spawn(ctx, move || {
            // `try_fold` walks the steps carrying the text so far, and
            // stops at the first `Err` (the `?`), which becomes the result.
            let result = steps
                .iter()
                .try_fold(String::new(), |mut text, step| {
                    let args: Vec<&str> = step.iter().map(String::as_str).collect();
                    let (out, err) = git(&top, &args)?;
                    for part in [out.trim(), err.trim()] {
                        if !part.is_empty() {
                            text.push_str(part);
                            text.push('\n');
                        }
                    }
                    Ok::<String, String>(text)
                })
                .map(|text| text.trim().to_owned());
            Reply::Done {
                what,
                result,
                touched_files,
            }
        });
    }

    /// Take in what the worker threads have sent.
    fn receive(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        while let Ok(reply) = self.rx.try_recv() {
            match reply {
                Reply::Status(Ok(Some(snap))) => {
                    self.loading = false;
                    self.not_repo = false;
                    let changed =
                        self.status.as_ref() != Some(&snap.status) || self.commits != snap.commits;
                    self.top = Some(snap.top);
                    self.status = Some(snap.status);
                    self.commits = snap.commits;
                    self.branches = snap.branches;
                    self.operation = snap.operation;
                    // A merge stopped for conflicts: its commit will want
                    // git's message ("Merge branch 'x'"), so offer it once.
                    if self.operation == Some(Operation::Merge) {
                        if self.merge_msg_offered.is_none() {
                            let msg = snap.merge_msg.unwrap_or_default();
                            if self.message.trim().is_empty() {
                                self.message = msg.clone();
                            }
                            self.merge_msg_offered = Some(msg);
                        }
                    } else {
                        // The merge is over: committed (the box was cleared
                        // then) or aborted, when its message goes too.
                        if let Some(msg) = self.merge_msg_offered.take() {
                            if self.message == msg {
                                self.message.clear();
                            }
                        }
                        self.confirm_abort = false;
                    }
                    if changed {
                        self.rebuild_marks();
                    }
                    // A selected file that is no longer changed has no
                    // diff to show.
                    if let Some(Selected::File { path, staged }) = &self.selected {
                        let still = self.status.as_ref().is_some_and(|s| {
                            s.entries.iter().any(|e| {
                                &e.path == path
                                    && if *staged {
                                        e.in_index()
                                    } else {
                                        e.in_worktree()
                                    }
                            })
                        });
                        if !still {
                            self.selected = None;
                        }
                    }
                    if changed {
                        self.load_diff(ctx);
                    }
                }
                Reply::Status(Ok(None)) => {
                    self.loading = false;
                    self.not_repo = true;
                    self.status = None;
                    self.rebuild_marks();
                }
                Reply::Status(Err(e)) => {
                    self.loading = false;
                    self.report = Some(Err(e));
                }
                Reply::Diff { of, text } => {
                    if self.selected.as_ref() == Some(&of) {
                        self.diff = text;
                    }
                }
                Reply::Done {
                    what,
                    result,
                    touched_files,
                } => {
                    self.running = None;
                    if result.is_ok() && what == "Commit" {
                        self.message.clear();
                    }
                    if result.is_ok() && what == "New branch" {
                        self.new_branch.clear();
                    }
                    // Git's answers run to several lines; the pane shows the
                    // one that says most (and the whole on hover). A commit
                    // says what it made on its first line ("[main 1a2b3c]
                    // Message"); push and pull end with their summary.
                    self.report = Some(match result {
                        Ok(text) if text.is_empty() => Ok(format!("{what}: done.")),
                        Ok(text) if what == "Commit" => {
                            Ok(format!("{what}: {}", first_line(&text)))
                        }
                        Ok(text) => Ok(format!("{what}: {}", last_line(&text))),
                        Err(e) => Err(format!("{what} failed: {e}")),
                    });
                    if touched_files {
                        actions.push(Action::FilesChanged);
                    }
                    if let Some(root) = self.root.clone() {
                        self.refresh(ctx, &root, true);
                    }
                }
            }
        }
    }

    /// Keep the git state fresh, whether or not the pane is on screen: the
    /// file tree's marks come from it too. Called every frame; a status
    /// read starts only when one is due, and only while Kognit's window has
    /// the focus (a window in the background is not polled; the first frame
    /// back reads at once). Returns what finished commands ask of the app.
    pub fn poll(&mut self, ctx: &egui::Context, root: Option<&Path>) -> Vec<Action> {
        let mut actions = Vec::new();
        let Some(root) = root else {
            return actions;
        };
        self.receive(ctx, &mut actions);
        if ctx.input(|i| i.focused) {
            self.refresh(ctx, root, false);
            // egui draws only on input; wake up for the next read.
            ctx.request_repaint_after(REFRESH);
        }
        actions
    }

    /// The current branch, from the last status read (`None` before the
    /// first, or outside a repository).
    pub fn branch(&self) -> Option<&str> {
        self.status.as_ref().map(|s| s.branch.as_str())
    }

    /// How the file tree should mark `path` (absolute), if at all. A folder
    /// is marked when something inside it changed; a file inside an
    /// untracked folder counts as untracked.
    pub fn mark(&self, path: &Path) -> Option<Mark> {
        if let Some(m) = self.marks.get(path) {
            return Some(*m);
        }
        path.ancestors()
            .skip(1)
            .find(|a| self.untracked_dirs.iter().any(|d| d == a))
            .map(|_| Mark::Untracked)
    }

    /// Rebuild the marks from the status: each changed file, and every
    /// folder above it up to the repository's top.
    fn rebuild_marks(&mut self) {
        self.marks.clear();
        self.untracked_dirs.clear();
        let (Some(top), Some(status)) = (&self.top, &self.status) else {
            return;
        };
        for e in &status.entries {
            let path = top.join(e.path.trim_end_matches('/'));
            let mark = if e.conflict() {
                Mark::Conflict
            } else if e.untracked() {
                Mark::Untracked
            } else if e.staged == 'A' {
                Mark::Added
            } else {
                Mark::Modified
            };
            if e.untracked() && e.path.ends_with('/') {
                self.untracked_dirs.push(path.clone());
            }
            for dir in path.ancestors().skip(1) {
                if !dir.starts_with(top) {
                    break;
                }
                // A folder takes the strongest mark of what is inside.
                let held = self.marks.entry(dir.to_path_buf()).or_insert(mark);
                if mark.rank() > held.rank() {
                    *held = mark;
                }
            }
            self.marks.insert(path, mark);
        }
    }

    /// Draw the pane. `busy`: an agent turn is running, so nothing that
    /// changes files or history is offered.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        root: Option<&Path>,
        busy: bool,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        let ctx = ui.ctx().clone();
        let Some(root) = root else {
            ui.label(egui::RichText::new("Open a folder to see its git state.").color(p.muted));
            return actions;
        };
        // (The state is kept fresh by `poll`, which the app calls every
        // frame, shown or not.)
        let mut request: Option<Request> = None;
        if self.not_repo {
            ui.label(egui::RichText::new("This folder is not in a git repository.").color(p.muted));
            if ui
                .add_enabled(
                    !busy && self.running.is_none(),
                    egui::Button::new("Initialise a repository"),
                )
                .on_hover_text("Runs git init in this folder.")
                .clicked()
            {
                request = Some(Request::Init);
            }
            self.report_line(ui, p);
            if let Some(Request::Init) = request {
                self.top = Some(root.to_path_buf());
                self.run(&ctx, "Init", vec!["init".into()], false);
            }
            return actions;
        }
        let Some(status) = &self.status else {
            ui.label(egui::RichText::new("Reading git status…").color(p.muted));
            return actions;
        };
        let idle = !busy && self.running.is_none();

        // Branch line, and the network commands.
        ui.horizontal_wrapped(|ui| {
            // U+F126 is Font Awesome's branch icon, in the embedded Nerd Font.
            // The branch name opens the branch menu.
            let title =
                egui::RichText::new(format!("\u{f126} {} \u{f0d7}", status.branch)).strong();
            // Built by hand rather than with `ui.menu_button`, which closes
            // on any click: here a click into the new-branch box must not.
            // Clicking a branch closes the menu itself (`ui.close()`).
            let config = egui::containers::menu::MenuConfig::new()
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
            let (button, _) = egui::containers::menu::MenuButton::new(title)
                .config(config)
                .ui(ui, |ui| {
                    branch_menu(
                        ui,
                        p,
                        status,
                        &self.branches,
                        &mut self.new_branch,
                        idle,
                        &mut request,
                    );
                });
            button.on_hover_text(match &status.upstream {
                Some(up) => format!("Tracks {up}. Click to switch or make a branch."),
                None => "No upstream branch. Click to switch or make a branch.".to_owned(),
            });
            if status.ahead > 0 {
                ui.label(egui::RichText::new(format!("↑{}", status.ahead)).color(p.accent))
                    .on_hover_text("Commits to push");
            }
            if status.behind > 0 {
                ui.label(egui::RichText::new(format!("↓{}", status.behind)).color(p.warn))
                    .on_hover_text("Commits to pull");
            }
            ui.add_enabled_ui(idle, |ui| {
                if ui
                    .small_button("Fetch")
                    .on_hover_text("git fetch: see what is new upstream; changes no files")
                    .clicked()
                {
                    request = Some(Request::Fetch);
                }
                if ui
                    .small_button("Pull")
                    .on_hover_text(
                        "git pull --ff-only: bring in upstream commits when no merge is \
                         needed. If the branches have split, git says so and nothing \
                         changes; merge or rebase in the terminal.",
                    )
                    .clicked()
                {
                    request = Some(Request::Pull);
                }
                if ui
                    .small_button("Push")
                    .on_hover_text("git push to the upstream branch")
                    .clicked()
                {
                    request = Some(Request::Push);
                }
            });
        });
        if let Some(what) = &self.running {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(egui::RichText::new(format!("{what}…")).color(p.muted));
            });
        }
        self.report_line(ui, p);
        if busy {
            ui.label(
                egui::RichText::new("The agent is working; git commands wait for its turn to end.")
                    .color(p.muted),
            );
        }
        let conflicts = status.entries.iter().filter(|e| e.conflict()).count();
        if let Some(op) = self.operation {
            operation_banner(ui, p, op, conflicts, idle, self.confirm_abort, &mut request);
        }
        ui.add_space(4.0);

        // The commit box.
        let staged: Vec<&Entry> = status.entries.iter().filter(|e| e.in_index()).collect();
        let changes: Vec<&Entry> = status.entries.iter().filter(|e| e.in_worktree()).collect();
        ui.add(
            egui::TextEdit::multiline(&mut self.message)
                .hint_text("Commit message")
                .desired_rows(2)
                .desired_width(f32::INFINITY),
        );
        ui.horizontal(|ui| {
            // A merge with its conflicts resolved may have nothing staged
            // (every file kept as it was) and still needs its commit.
            let finishing_merge = self.operation == Some(Operation::Merge);
            let can = idle
                && conflicts == 0
                && (!staged.is_empty() || finishing_merge)
                && !self.message.trim().is_empty();
            let label = match staged.len() {
                0 => "Commit".to_owned(),
                n => format!("Commit {n} staged"),
            };
            if ui
                .add_enabled(can, egui::Button::new(label))
                .on_disabled_hover_text(if conflicts > 0 {
                    "Resolve the conflicts first (files marked !), and stage them"
                } else if staged.is_empty() && !finishing_merge {
                    "Stage files first (+ beside a change)"
                } else {
                    "Write a message first"
                })
                .clicked()
            {
                request = Some(Request::Commit);
            }
        });
        ui.add_space(6.0);

        // The two lists and the diff share what is left, in a scroll area.
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                list_header(ui, p, "Staged", staged.len(), |ui| {
                    if !staged.is_empty()
                        && ui
                            .add_enabled(idle, egui::Button::new("−").small())
                            .on_hover_text("Unstage all")
                            .clicked()
                    {
                        request = Some(Request::Unstage(
                            staged.iter().map(|e| e.path.clone()).collect(),
                        ));
                    }
                });
                for e in &staged {
                    let sel = Selected::File {
                        path: e.path.clone(),
                        staged: true,
                    };
                    let row = entry_row(
                        ui,
                        p,
                        e,
                        e.staged,
                        self.selected.as_ref() == Some(&sel),
                        |ui| {
                            if ui
                                .add_enabled(idle, egui::Button::new("−").small())
                                .on_hover_text("Unstage")
                                .clicked()
                            {
                                request = Some(Request::Unstage(vec![e.path.clone()]));
                            }
                        },
                    );
                    row_clicks(row, sel, &e.path, &mut request);
                }
                ui.add_space(6.0);
                list_header(ui, p, "Changes", changes.len(), |ui| {
                    if !changes.is_empty()
                        && ui
                            .add_enabled(idle, egui::Button::new("+").small())
                            .on_hover_text("Stage all")
                            .clicked()
                    {
                        request = Some(Request::Stage(
                            changes.iter().map(|e| e.path.clone()).collect(),
                        ));
                    }
                });
                for e in &changes {
                    let sel = Selected::File {
                        path: e.path.clone(),
                        staged: false,
                    };
                    let confirming = self.confirm_discard.as_deref() == Some(e.path.as_str());
                    let row = entry_row(
                        ui,
                        p,
                        e,
                        e.unstaged,
                        self.selected.as_ref() == Some(&sel),
                        |ui| {
                            if ui
                                .add_enabled(idle, egui::Button::new("+").small())
                                .on_hover_text(if e.conflict() {
                                    "Mark the conflict resolved (stage)"
                                } else {
                                    "Stage"
                                })
                                .clicked()
                            {
                                request = Some(Request::Stage(vec![e.path.clone()]));
                            }
                            // Untracked files are not offered a discard: that
                            // would delete them, which the file tree can do
                            // more visibly.
                            if !e.untracked() && !e.conflict() {
                                let text = if confirming {
                                    egui::RichText::new("Discard?").color(p.err)
                                } else {
                                    // Font Awesome's undo icon.
                                    egui::RichText::new("\u{f0e2}")
                                };
                                if ui
                                    .add_enabled(idle, egui::Button::new(text).small())
                                    .on_hover_text(if confirming {
                                        "Click again to throw away this file's unstaged changes"
                                    } else {
                                        "Discard the unstaged changes (asks again)"
                                    })
                                    .clicked()
                                {
                                    request = Some(Request::Discard(e.path.clone()));
                                }
                            }
                        },
                    );
                    row_clicks(row, sel, &e.path, &mut request);
                }
                if status.entries.is_empty() {
                    ui.label(egui::RichText::new("Nothing to commit.").color(p.muted));
                }

                if self.selected.is_some() {
                    ui.add_space(6.0);
                    ui.separator();
                    // A conflicted file: ways to settle it, above its diff.
                    if let Some(Selected::File { path, .. }) = &self.selected {
                        if status
                            .entries
                            .iter()
                            .any(|e| &e.path == path && e.conflict())
                        {
                            resolve_row(ui, p, path, self.operation, idle, &mut request);
                        }
                    }
                    diff_view(ui, p, &self.diff);
                }

                ui.add_space(6.0);
                // The header keeps its own open/closed state (by its id).
                egui::CollapsingHeader::new(format!("History ({})", self.commits.len()))
                    .id_salt("git_history")
                    .show(ui, |ui| {
                        for c in &self.commits {
                            let sel = Selected::Commit(c.hash.clone());
                            let on = self.selected.as_ref() == Some(&sel);
                            let r = ui
                                .selectable_label(
                                    on,
                                    egui::RichText::new(format!("{}  {}", c.hash, c.subject)),
                                )
                                .on_hover_text(format!("{}, {}", c.author, c.when));
                            if r.clicked() {
                                request = Some(Request::Select(sel));
                            }
                        }
                        if self.commits.is_empty() {
                            ui.label(egui::RichText::new("No commits yet.").color(p.muted));
                        }
                    });
            });

        // Act on what was asked, now that nothing is borrowed.
        if let Some(req) = request {
            self.handle(&ctx, req, root, &mut actions);
        }
        actions
    }

    fn handle(
        &mut self,
        ctx: &egui::Context,
        req: Request,
        root: &Path,
        actions: &mut Vec<Action>,
    ) {
        // Any other click cancels a Discard or Abort waiting for its second.
        let confirming = self.confirm_discard.take();
        let confirming_abort = std::mem::take(&mut self.confirm_abort);
        let no_commits = self.status.as_ref().is_some_and(|s| s.no_commits);
        // `--` ends git's options, so a file named like an option is still
        // a file.
        let with_paths = |mut args: Vec<String>, paths: Vec<String>| {
            args.push("--".into());
            args.extend(paths);
            args
        };
        match req {
            Request::Stage(paths) => {
                // `-A` stages deletions too.
                let args = with_paths(vec!["add".into(), "-A".into()], paths);
                self.run(ctx, "Stage", args, false);
            }
            Request::Unstage(paths) => {
                // Before the first commit there is no HEAD to restore from;
                // taking the files out of the index is the same thing then.
                let base: Vec<String> = if no_commits {
                    vec!["rm".into(), "--cached".into(), "-r".into(), "-q".into()]
                } else {
                    vec!["restore".into(), "--staged".into()]
                };
                self.run(ctx, "Unstage", with_paths(base, paths), false);
            }
            Request::Discard(path) => {
                if confirming.as_deref() == Some(path.as_str()) {
                    let args = with_paths(vec!["restore".into()], vec![path]);
                    self.run(ctx, "Discard", args, true);
                } else {
                    self.confirm_discard = Some(path);
                }
            }
            Request::Commit => {
                let msg = self.message.trim().to_owned();
                // `-m` with the message as its own argument: no shell is
                // involved, so nothing in it needs quoting.
                self.run(
                    ctx,
                    "Commit",
                    vec!["commit".into(), "-m".into(), msg],
                    false,
                );
            }
            Request::Fetch => self.run(ctx, "Fetch", vec!["fetch".into()], false),
            Request::Pull => self.run(ctx, "Pull", vec!["pull".into(), "--ff-only".into()], true),
            Request::Push => self.run(ctx, "Push", vec!["push".into()], false),
            Request::Init => {}
            Request::Select(sel) => {
                self.selected = if self.selected.as_ref() == Some(&sel) {
                    None // a second click closes the diff
                } else {
                    Some(sel)
                };
                self.diff.clear();
                self.load_diff(ctx);
            }
            Request::Open(path) => {
                let top = self.top.clone().unwrap_or_else(|| root.to_path_buf());
                actions.push(Action::OpenFile(top.join(path)));
            }
            Request::Switch(name) => {
                // A remote branch (`origin/x`) is switched to with
                // `--track`, which makes the local `x` following it. Git
                // carries uncommitted changes across when they do not
                // clash, and refuses (saying which files) when they do.
                let args = if self.branches.remote.contains(&name) {
                    vec!["switch".into(), "--track".into(), name]
                } else {
                    vec!["switch".into(), name]
                };
                self.selected = None;
                self.run(ctx, "Switch", args, true);
            }
            Request::Abort => {
                let Some(op) = self.operation else { return };
                if confirming_abort {
                    let args = vec![op.name().into(), "--abort".into()];
                    self.run(ctx, "Abort", args, true);
                } else {
                    self.confirm_abort = true;
                }
            }
            Request::Continue => {
                let Some(op) = self.operation else { return };
                // GIT_EDITOR=true (see `git`) takes git's prepared commit
                // message as it is, instead of opening an editor.
                let args = vec![op.name().into(), "--continue".into()];
                self.run(ctx, "Continue", args, true);
            }
            Request::TakeSide { path, mine } => {
                // A conflict with no operation recorded (after `git stash
                // pop`, say) has its sides as in a merge.
                let op = self.operation.unwrap_or(Operation::Merge);
                let flag = if mine {
                    op.mine_flag()
                } else {
                    op.their_flag()
                };
                let what = if mine { "Keep mine" } else { "Take theirs" };
                let steps = vec![
                    with_paths(vec!["checkout".into(), flag.into()], vec![path.clone()]),
                    with_paths(vec!["add".into()], vec![path]),
                ];
                self.run_steps(ctx, what, steps, true);
            }
            Request::AskAgent(path) => {
                actions.push(Action::AskAgent(conflict_prompt(&path, self.operation)));
            }
            Request::NewBranch(name) => {
                self.run(
                    ctx,
                    "New branch",
                    vec!["switch".into(), "-c".into(), name],
                    false,
                );
            }
        }
    }

    /// The last command's outcome, one line.
    /// A failure shows its first line; hovering shows all of git's text.
    fn report_line(&self, ui: &mut egui::Ui, p: &Palette) {
        let (text, colour) = match &self.report {
            Some(Ok(text)) => (text, p.muted),
            Some(Err(text)) => (text, p.err),
            None => return,
        };
        let shown = first_line(text);
        let label = ui.label(egui::RichText::new(shown).color(colour).small());
        if shown.len() < text.trim().len() {
            label.on_hover_text(text.as_str());
        }
    }
}

/// What to do while a merge, rebase, cherry-pick or revert waits: how
/// many conflicts are left, and Continue and Abort.
fn operation_banner(
    ui: &mut egui::Ui,
    p: &Palette,
    op: Operation,
    conflicts: usize,
    idle: bool,
    confirm_abort: bool,
    request: &mut Option<Request>,
) {
    egui::Frame::new()
        .stroke(egui::Stroke::new(1.0, p.warn))
        .corner_radius(4.0)
        .inner_margin(6.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // U+F071 is Font Awesome's warning sign.
            ui.label(
                egui::RichText::new(format!("\u{f071} A {} is under way", op.name()))
                    .color(p.warn)
                    .strong(),
            );
            let next = if conflicts > 0 {
                let files = if conflicts == 1 {
                    "file is"
                } else {
                    "files are"
                };
                format!(
                    "{conflicts} {files} in conflict (marked !). Click one to keep a \
                     side or ask the agent, or fix it in the editor; then stage it with +."
                )
            } else if op.continues() {
                format!("No conflicts left: Continue to finish the {}.", op.name())
            } else {
                "No conflicts left: Commit to finish the merge.".to_owned()
            };
            ui.label(egui::RichText::new(next).color(p.muted).small());
            ui.horizontal(|ui| {
                if op.continues()
                    && ui
                        .add_enabled(idle && conflicts == 0, egui::Button::new("Continue"))
                        .on_hover_text(format!("git {} --continue", op.name()))
                        .on_disabled_hover_text("Resolve and stage the conflicts first")
                        .clicked()
                {
                    *request = Some(Request::Continue);
                }
                let abort = if confirm_abort {
                    egui::RichText::new("Abort?").color(p.err)
                } else {
                    egui::RichText::new("Abort")
                };
                if ui
                    .add_enabled(idle, egui::Button::new(abort))
                    .on_hover_text(format!(
                        "git {} --abort: put everything back as it was before the {}{}",
                        op.name(),
                        op.name(),
                        if confirm_abort {
                            ". Click again to do it."
                        } else {
                            " (asks again)"
                        }
                    ))
                    .clicked()
                {
                    *request = Some(Request::Abort);
                }
            });
        });
}

/// Ways to settle a conflicted file, shown above its diff.
fn resolve_row(
    ui: &mut egui::Ui,
    p: &Palette,
    path: &str,
    op: Option<Operation>,
    idle: bool,
    request: &mut Option<Request>,
) {
    let rebase = op == Some(Operation::Rebase);
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new("Resolve:").color(p.muted));
        let take = |mine: bool| {
            Some(Request::TakeSide {
                path: path.to_owned(),
                mine,
            })
        };
        if ui
            .add_enabled(idle, egui::Button::new("Keep mine").small())
            .on_hover_text(if rebase {
                "Use your commit's version of the whole file, dropping the other \
                 branch's changes to it, and stage it"
            } else {
                "Use your branch's version of the whole file, dropping the incoming \
                 changes to it, and stage it"
            })
            .clicked()
        {
            *request = take(true);
        }
        if ui
            .add_enabled(idle, egui::Button::new("Take theirs").small())
            .on_hover_text(if rebase {
                "Use the other branch's version of the whole file, dropping your \
                 commit's changes to it, and stage it"
            } else {
                "Use the incoming version of the whole file, dropping your branch's \
                 changes to it, and stage it"
            })
            .clicked()
        {
            *request = take(false);
        }
        if ui
            .small_button("Ask the agent")
            .on_hover_text(
                "Write a request in the chat box to merge both sides by hand. \
                 You read it and send it.",
            )
            .clicked()
        {
            *request = Some(Request::AskAgent(path.to_owned()));
        }
    });
    ui.label(
        egui::RichText::new(
            "Or double-click the file, fix the <<<<<<< ======= >>>>>>> parts, save, and stage it.",
        )
        .color(p.muted)
        .small(),
    );
}

/// The branch menu: local branches (the current one ticked), remote
/// branches not yet made local, and a box to make a new branch. Switching
/// is offered only when `idle` (no agent turn, no command running).
fn branch_menu(
    ui: &mut egui::Ui,
    p: &Palette,
    status: &Status,
    branches: &Branches,
    new_branch: &mut String,
    idle: bool,
    request: &mut Option<Request>,
) {
    ui.set_min_width(200.0);
    if !idle {
        ui.label(egui::RichText::new("Wait for the agent or the running command.").color(p.muted));
    }
    ui.add_enabled_ui(idle, |ui| {
        // A long list scrolls rather than running off the screen.
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for b in &branches.local {
                    let current = *b == status.branch;
                    let text = if current {
                        format!("\u{f00c} {b}") // Font Awesome's tick
                    } else {
                        format!("    {b}")
                    };
                    let r = ui
                        .add_enabled(!current, egui::Button::new(text).frame(false))
                        .on_hover_text(format!("git switch {b}"));
                    if r.clicked() {
                        *request = Some(Request::Switch(b.clone()));
                        ui.close();
                    }
                }
                if branches.local.is_empty() {
                    ui.label(egui::RichText::new("No branches yet: commit first.").color(p.muted));
                }
                if !branches.remote.is_empty() {
                    ui.separator();
                    ui.label(egui::RichText::new("Remote").color(p.muted).small());
                    for r in &branches.remote {
                        let resp = ui
                            .add(egui::Button::new(format!("    {r}")).frame(false))
                            .on_hover_text(format!(
                                "git switch --track {r}: make a local branch following it, \
                                 and switch to it"
                            ));
                        if resp.clicked() {
                            *request = Some(Request::Switch(r.clone()));
                            ui.close();
                        }
                    }
                }
            });
        ui.separator();
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(new_branch)
                    .hint_text("New branch")
                    .desired_width(130.0),
            );
            let name = new_branch.trim().to_owned();
            let ok = plausible_branch_name(&name) && !branches.local.contains(&name);
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let create = ui
                .add_enabled(ok, egui::Button::new("Create"))
                .on_hover_text("git switch -c: a new branch from here, switched to at once")
                .on_disabled_hover_text(if branches.local.contains(&name) {
                    "There is a branch of that name already"
                } else {
                    "Type a name: no spaces, and none of ~ ^ : ? * [ \\"
                })
                .clicked();
            if ok && (create || enter) {
                *request = Some(Request::NewBranch(name));
                ui.close();
            }
        });
    });
}

/// Read the repository's top folder, status and recent commits. Runs on a
/// worker thread.
fn read_state(root: &Path) -> Result<Option<Snapshot>, String> {
    let top = match git(root, &["rev-parse", "--show-toplevel"]) {
        Ok((out, _)) => PathBuf::from(out.trim()),
        // Not a repository (or git missing, which reads the same here).
        Err(_) => return Ok(None),
    };
    let (out, _) = git(&top, &["status", "--porcelain=v1", "-z", "--branch"])?;
    let status = parse_status(&out);
    // Where git keeps its state: `.git`, or elsewhere for a worktree.
    let git_dir = git(&top, &["rev-parse", "--absolute-git-dir"])
        .map(|(out, _)| PathBuf::from(out.trim()))
        .ok();
    let operation = git_dir.as_deref().and_then(read_operation);
    let merge_msg = match (operation, &git_dir) {
        (Some(Operation::Merge), Some(dir)) => merge_message(dir),
        _ => None,
    };
    let branches = git(
        &top,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ],
    )
    .map(|(out, _)| parse_branches(&out))
    .unwrap_or_default();
    let commits = if status.no_commits {
        Vec::new()
    } else {
        let n = format!("-n{HISTORY}");
        git(&top, &["log", "--no-color", &n, LOG_FORMAT])
            .map(|(out, _)| parse_log(&out))
            .unwrap_or_default()
    };
    Ok(Some(Snapshot {
        top,
        status,
        commits,
        branches,
        operation,
        merge_msg,
    }))
}

/// The diff text for a selection. Runs on a worker thread.
fn diff_text(top: &Path, sel: &Selected, untracked: bool) -> String {
    let result = match sel {
        Selected::File { path, .. } if untracked => {
            let full = top.join(path);
            if full.is_dir() {
                return "A new folder: stage it to see its files.".into();
            }
            match std::fs::metadata(&full) {
                Ok(m) if m.len() > MAX_NEW_FILE_BYTES => {
                    return format!("A new file of {} KiB.", m.len() / 1024);
                }
                _ => {}
            }
            // A new file is all additions; show it as such.
            return match std::fs::read(&full) {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(text) => text.lines().map(|l| format!("+{l}\n")).collect(),
                    Err(_) => "A new binary file.".into(),
                },
                Err(e) => format!("Could not read it: {e}"),
            };
        }
        Selected::File { path, staged } => {
            let mut args = vec!["diff", "--no-color"];
            if *staged {
                args.push("--staged");
            }
            args.extend(["--", path.as_str()]);
            git(top, &args)
        }
        Selected::Commit(hash) => git(
            top,
            &[
                "show",
                "--no-color",
                "--stat",
                "--patch",
                // Short hash, author and age, then the whole message:
                // the pane is narrow, and fuller's four header lines
                // wrapped in it.
                "--format=%h  %an, %ar%n%n%B",
                hash.as_str(),
            ],
        ),
    };
    match result {
        Ok((out, _)) if out.trim().is_empty() => "No textual changes.".into(),
        Ok((out, _)) => out,
        Err(e) => e,
    }
}

/// "Staged (2)" with buttons on the right.
fn list_header(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    count: usize,
    buttons: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        crate::theme::pane_title(ui, p, &format!("{title} ({count})"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), buttons);
    });
}

/// One file in a list: its status letter, its name (folder dimmed), and
/// buttons on the right. Returns the name's response for clicks.
fn entry_row(
    ui: &mut egui::Ui,
    p: &Palette,
    e: &Entry,
    letter: char,
    selected: bool,
    buttons: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    ui.horizontal(|ui| {
        let colour = match letter {
            'A' | '?' => p.ok,
            'D' => p.err,
            'U' => p.warn,
            _ => p.accent,
        };
        // Shown as in most editors: U for an untracked (new) file, ! for
        // a conflict; the others are git's own letters.
        let shown = match letter {
            '?' => 'U',
            'U' => '!',
            other => other,
        };
        let tip = match letter {
            'M' => "Modified",
            'A' => "Added",
            'D' => "Deleted",
            'R' => "Renamed",
            'C' => "Copied",
            '?' => "Untracked (new)",
            'U' => "Conflict",
            _ => "Changed",
        };
        ui.label(
            egui::RichText::new(shown.to_string())
                .monospace()
                .color(colour),
        )
        .on_hover_text(tip);
        let (dir, name) = match e.path.trim_end_matches('/').rsplit_once('/') {
            Some((d, n)) => (format!("{d}/"), n.to_owned()),
            None => (String::new(), e.path.clone()),
        };
        // Buttons first, from the right, so a long path cannot push them
        // out of the pane; the name gets what is left.
        let mut response = None;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            buttons(ui);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let mut job = egui::text::LayoutJob::default();
                let font = egui::TextStyle::Body.resolve(ui.style());
                job.append(
                    &name,
                    0.0,
                    egui::TextFormat::simple(font.clone(), ui.visuals().text_color()),
                );
                if !dir.is_empty() {
                    job.append(
                        &format!("  {dir}"),
                        0.0,
                        egui::TextFormat::simple(font, p.muted),
                    );
                }
                response = Some(
                    ui.add(egui::Button::selectable(selected, job).truncate())
                        .on_hover_text(format!("{}\nClick: diff. Double-click: open.", e.path)),
                );
            });
        });
        response.expect("drawn above")
    })
    .inner
}

/// A click selects (shows the diff); a double click opens the file.
fn row_clicks(r: egui::Response, sel: Selected, path: &str, request: &mut Option<Request>) {
    if r.double_clicked() {
        *request = Some(Request::Open(path.to_owned()));
    } else if r.clicked() {
        *request = Some(Request::Select(sel));
    }
}

/// A unified diff with added lines green and removed lines red.
fn diff_view(ui: &mut egui::Ui, p: &Palette, text: &str) {
    if text.is_empty() {
        ui.spinner();
        return;
    }
    // Code lines do not wrap: a long one scrolls sideways instead, so the
    // diff keeps its shape in a narrow pane.
    egui::ScrollArea::horizontal()
        .id_salt("git_diff")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for (n, line) in text.lines().enumerate() {
                if n == MAX_DIFF_LINES {
                    ui.label(
                        egui::RichText::new(format!(
                            "… {} more lines not shown.",
                            text.lines().count() - MAX_DIFF_LINES
                        ))
                        .color(p.muted),
                    );
                    break;
                }
                let colour = if line.starts_with("+++") || line.starts_with("---") {
                    p.muted
                } else if line.starts_with('+') {
                    p.ok
                } else if line.starts_with('-') {
                    p.err
                } else if line.starts_with("@@") {
                    p.accent
                } else {
                    ui.visuals().text_color()
                };
                // `extend`: never wrap, however narrow the pane.
                ui.add(
                    egui::Label::new(egui::RichText::new(line).monospace().color(colour)).extend(),
                );
            }
        });
}

/// The first non-empty line of a text.
fn first_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

/// The last non-empty line of git's answer: "main -> main", "Already up to
/// date.", the commit line.
fn last_line(text: &str) -> &str {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_lines_are_sorted_into_staged_and_changes() {
        let out = "## main...origin/main [ahead 2, behind 1]\0\
                   M  staged.rs\0 M worktree.rs\0MM both.rs\0?? new.txt\0\
                   R  new_name.rs\0old_name.rs\0UU conflict.rs\0";
        let st = parse_status(out);
        assert_eq!(st.branch, "main");
        assert_eq!(st.upstream.as_deref(), Some("origin/main"));
        assert_eq!((st.ahead, st.behind), (2, 1));
        let staged: Vec<&str> = st
            .entries
            .iter()
            .filter(|e| e.in_index())
            .map(|e| e.path.as_str())
            .collect();
        let changes: Vec<&str> = st
            .entries
            .iter()
            .filter(|e| e.in_worktree())
            .map(|e| e.path.as_str())
            .collect();
        assert_eq!(staged, ["staged.rs", "both.rs", "new_name.rs"]);
        assert_eq!(
            changes,
            ["worktree.rs", "both.rs", "new.txt", "conflict.rs"]
        );
        // The rename's old path was consumed, not listed.
        assert!(!st.entries.iter().any(|e| e.path == "old_name.rs"));
        assert!(st
            .entries
            .iter()
            .find(|e| e.path == "conflict.rs")
            .unwrap()
            .conflict());
    }

    #[test]
    fn branch_lines_of_every_shape() {
        let st = parse_status("## No commits yet on main\0");
        assert!(st.no_commits);
        assert_eq!(st.branch, "main");
        let st = parse_status("## feature\0");
        assert_eq!(st.branch, "feature");
        assert!(st.upstream.is_none());
        let st = parse_status("## main...origin/main [gone]\0");
        assert_eq!((st.ahead, st.behind), (0, 0));
        assert_eq!(st.upstream.as_deref(), Some("origin/main"));
    }

    #[test]
    fn branch_lists_and_names() {
        let out = "refs/heads/main\nrefs/heads/feature/x\n\
                   refs/remotes/origin/HEAD\nrefs/remotes/origin/main\n\
                   refs/remotes/origin/topic\nrefs/remotes/up/feature/x\n";
        let b = parse_branches(out);
        assert_eq!(b.local, ["main", "feature/x"]);
        // origin/main and up/feature/x have local branches already.
        assert_eq!(b.remote, ["origin/topic"]);

        assert!(plausible_branch_name("fix/login-2"));
        for bad in [
            "", "-x", "a b", "a..b", "a~1", "x.lock", "a/", "a:b", "a@{1}",
        ] {
            assert!(!plausible_branch_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_merge_conflict_is_seen_and_settled() {
        let dir = std::env::temp_dir().join(format!("kognit-git-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| git(&dir, args).map(|(o, _)| o);
        run(&["init", "-q", "-b", "main"]).unwrap();
        run(&["config", "user.email", "t@t"]).unwrap();
        run(&["config", "user.name", "T"]).unwrap();
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        run(&["add", "-A"]).unwrap();
        run(&["commit", "-qm", "First"]).unwrap();
        run(&["switch", "-qc", "side"]).unwrap();
        std::fs::write(dir.join("a.txt"), "side\n").unwrap();
        run(&["commit", "-qam", "Side"]).unwrap();
        run(&["switch", "-q", "main"]).unwrap();
        std::fs::write(dir.join("a.txt"), "main\n").unwrap();
        run(&["commit", "-qam", "Main"]).unwrap();
        assert!(run(&["merge", "side"]).is_err(), "the merge should stop");

        let snap = read_state(&dir).unwrap().unwrap();
        assert_eq!(snap.operation, Some(Operation::Merge));
        assert!(snap.status.entries[0].conflict());
        assert_eq!(snap.merge_msg.as_deref(), Some("Merge branch 'side'"));

        // Take theirs, as the pane does it: their side whole, then staged.
        let flag = Operation::Merge.their_flag();
        run(&["checkout", flag, "--", "a.txt"]).unwrap();
        run(&["add", "--", "a.txt"]).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "side\n"
        );
        let snap = read_state(&dir).unwrap().unwrap();
        assert!(!snap.status.entries.iter().any(Entry::conflict));
        assert_eq!(snap.operation, Some(Operation::Merge), "until committed");

        run(&["merge", "--abort"]).unwrap();
        let snap = read_state(&dir).unwrap().unwrap();
        assert_eq!(snap.operation, None);
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "main\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rebase_swaps_the_sides() {
        assert_eq!(Operation::Rebase.mine_flag(), "--theirs");
        assert_eq!(Operation::Merge.mine_flag(), "--ours");
        assert!(conflict_prompt("a.rs", Some(Operation::Rebase)).contains("during a rebase"));
    }

    #[test]
    fn a_real_repository_round_trip() {
        let dir = std::env::temp_dir().join(format!("kognit-git-pane-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| git(&dir, args).map(|(o, _)| o);
        run(&["init", "-q", "-b", "main"]).unwrap();
        run(&["config", "user.email", "t@t"]).unwrap();
        run(&["config", "user.name", "T"]).unwrap();
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();

        // Before the first commit: untracked, and no history.
        let snap = read_state(&dir).unwrap().expect("a repository");
        assert!(snap.status.no_commits);
        assert!(snap.status.entries[0].untracked());
        let diff = diff_text(
            &snap.top,
            &Selected::File {
                path: "a.txt".into(),
                staged: false,
            },
            true,
        );
        assert_eq!(diff, "+one\n");

        run(&["add", "-A", "--", "a.txt"]).unwrap();
        run(&["commit", "-qm", "First"]).unwrap();
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        let snap = read_state(&dir).unwrap().unwrap();
        assert_eq!(snap.branches.local, ["main"]);
        assert_eq!(snap.commits.len(), 1);
        assert_eq!(snap.commits[0].subject, "First");
        let e = &snap.status.entries[0];
        assert!(e.in_worktree() && !e.in_index(), "{e:?}");
        let diff = diff_text(
            &snap.top,
            &Selected::File {
                path: "a.txt".into(),
                staged: false,
            },
            false,
        );
        assert!(diff.contains("-one") && diff.contains("+two"), "{diff}");

        // Outside any repository there is nothing to show.
        let plain = std::env::temp_dir().join(format!("kognit-git-plain-{}", std::process::id()));
        std::fs::create_dir_all(&plain).unwrap();
        // (A temp folder could itself sit inside a repository; only check
        // when git agrees it does not.)
        if git(&plain, &["rev-parse", "--show-toplevel"]).is_err() {
            assert!(read_state(&plain).unwrap().is_none());
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&plain);
    }
}
