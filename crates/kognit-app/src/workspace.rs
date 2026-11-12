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

/// Project instruction files, first match wins.
pub const INSTRUCTION_FILES: &[&str] = &["KOGNIT.md", "CLAUDE.md", "AGENTS.md"];
/// Where the model's per-project notes live.
pub const MEMORY_FILE: &str = ".kognit/memory.md";
/// Caps so a huge file cannot swamp the system prompt.
pub const MAX_INSTRUCTIONS_BYTES: usize = 16 * 1024;
pub const MAX_MEMORY_BYTES: usize = 32 * 1024;

/// `(file name, contents)` of the project's instruction file, if any.
pub fn load_instructions(root: &Path) -> Option<(String, String)> {
    for name in INSTRUCTION_FILES {
        let path = root.join(name);
        if let Ok(text) = std::fs::read_to_string(&path) {
            return Some((name.to_string(), clamp_text(&text, MAX_INSTRUCTIONS_BYTES)));
        }
    }
    None
}

/// The memory file's contents, if it exists and is non-empty.
pub fn load_memory(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join(MEMORY_FILE)).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| clamp_text(trimmed, MAX_MEMORY_BYTES))
}

/// Per-project settings a repository can carry. `kognit.toml` at the root
/// is the committed one (the team's); `.kognit/kognit.toml` is personal
/// and overrides it key by key. Today:
///
/// ```toml
/// [check]
/// command = "godot --headless --check-only"   # feeds the Problems pane
///
/// [test]                                      # the `run_tests` tool
/// command = "pytest -q"
/// filter = "pytest -q -k {filter}"            # to run only some
/// timeout_secs = 1200                         # for a long suite
/// watch = ["^PROBLEM: "]                      # lines always reported
/// show = ["^files untouched"]                 # lines in every summary
///
/// [format]                                    # Format Document, on save
/// py = "black -q -"                           # a filter: text in, text out
///
/// [env]                                       # for commands Kognit runs
/// XDG_DATA_HOME = "${workspace}/.kognit/test-data/${run}"
///
/// [tools]                                     # the Tools menu
/// "Run game" = "godot --path ."
/// ```
///
/// and, above the tables, `run_tool = "Run game"` for the Run button.
///
/// Language servers are opt-in because starting one runs project-configured
/// code. Each entry names its LSP language id and file extensions:
///
/// ```toml
/// [language_servers.rust]
/// command = "rust-analyzer"
/// extensions = ["rs"]
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct ProjectConfig {
    #[serde(default)]
    pub check: CheckConfig,
    #[serde(default)]
    pub test: TestConfig,
    #[serde(default)]
    pub format: FormatConfig,
    /// Environment variables for the commands Kognit's tools run in this
    /// project (`run_command`, `start_command`, `run_tests`,
    /// `get_diagnostics`, the Problems pane's Run check): see
    /// [`project_env`]. A `BTreeMap` keeps them in name order, so the
    /// approval card always lists them the same way.
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    /// The project's own programs for the Tools menu, name to command
    /// (see `project_tools.rs`, which also reads `.kognit/tools.toml`).
    #[serde(default)]
    pub tools: std::collections::BTreeMap<String, String>,
    /// Opt-in LSP subprocesses used by semantic query tools. Keys are LSP
    /// language ids; project config and personal config merge by key.
    #[serde(default)]
    pub language_servers: std::collections::BTreeMap<String, crate::lsp::LanguageServerConfig>,
    /// The name of the tool behind the Run button (F5). A plain key, so
    /// in the file it goes above the tables. Empty means "none", which
    /// lets a personal file switch off the team's choice.
    #[serde(default)]
    pub run_tool: Option<String>,
    /// `attribution = false`: the project's owner wants no AI attribution
    /// (no `Co-Authored-By`, no "Generated with" lines). Every agent is
    /// told so at the start of a chat, and `git_commit` refuses a message
    /// that carries such a line. A plain key, above the tables.
    #[serde(default)]
    pub attribution: Option<bool>,
}

impl ProjectConfig {
    /// Whether the project asks for no attribution.
    pub fn no_attribution(&self) -> bool {
        self.attribution == Some(false)
    }
}

/// What the agents are told when a project asks for no attribution: the
/// same words for Claude Code (at the start of a chat) and Kognit's own
/// assistant (in its system prompt).
pub const NO_ATTRIBUTION_RULE: &str = "**No attribution: this project's owner has asked \
that AI help is not credited.** Do not add `Co-Authored-By:` trailers, \"Generated \
with …\" lines, session links or any other note that an AI wrote or helped with \
the work: not in commit messages, pull requests, code comments or files. Write commit \
messages as the owner would. This overrides any default of yours to add attribution. \
(Kognit's `git_commit` refuses a message with such a line; `kognit.toml` says \
`attribution = false`.)";

/// Names in a line that mark it as crediting an AI.
const AI_NAMES: &[&str] = &[
    "claude", "anthropic", "copilot", "openai", "chatgpt", "gpt-", "gemini", "codex",
];

/// The line of a commit message that credits an AI, if there is one:
/// what `git_commit` refuses in a project with `attribution = false`. A
/// `Co-Authored-By:` naming a person is left alone.
pub fn attribution_line(message: &str) -> Option<&str> {
    message.lines().map(str::trim).find(|line| {
        let lower = line.to_ascii_lowercase();
        let names_an_ai = AI_NAMES.iter().any(|n| lower.contains(n));
        lower.starts_with("claude-session:")
            || (lower.starts_with("co-authored-by:") && names_an_ai)
            || (lower.contains("generated with") && names_an_ai)
    })
}

/// `[format]`: how the project's files are formatted (`format.rs`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct FormatConfig {
    /// For the formatter built into Kognit (JavaScript, TypeScript, JSON,
    /// Markdown): the widest a line may be, the columns per level of
    /// indentation, and `"single"` or `"double"` quotes. Left out, the
    /// last two follow what each file already does.
    pub line_width: Option<u32>,
    pub indent_width: Option<u8>,
    pub quotes: Option<String>,
    /// Every other key: a file ending (or several, `"js,ts"`) and the
    /// command that formats such files, reading the text on its standard
    /// input and printing it formatted. An empty command switches
    /// formatting off for the ending. `flatten` is what gathers "all the
    /// keys not named above" into this map.
    #[serde(flatten)]
    pub commands: std::collections::BTreeMap<String, String>,
}

/// `[test]`: how the project's tests are run (`testrun.rs`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct TestConfig {
    /// The command that runs every test, in the workspace root with
    /// `sh -c`.
    pub command: Option<String>,
    /// The command that runs some of them, with `{filter}` where the name
    /// to match goes: `pytest -q -k {filter}`.
    pub filter: Option<String>,
    /// How long the tests may run, in seconds, when the suite needs more
    /// than the ten minutes a command gets by default.
    pub timeout_secs: Option<u64>,
    /// Lines of the output that must always be reported, as regular
    /// expressions: what this project's runner prints when something is
    /// wrong that is not a failing test (`"^PROBLEM: "`).
    #[serde(default)]
    pub watch: Vec<String>,
    /// Lines of the output that belong in every run's summary, good or
    /// bad, as regular expressions: what someone reads to trust a green
    /// run (`"^player files untouched"`). Not problems.
    #[serde(default)]
    pub show: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct CheckConfig {
    /// Run in the workspace root with `sh -c`; its output is parsed for
    /// `file:line` diagnostics.
    pub command: Option<String>,
}

pub const PROJECT_CONFIG: &str = "kognit.toml";
pub const PERSONAL_CONFIG: &str = ".kognit/kognit.toml";

/// Read both files; a malformed one is reported in the log and ignored.
pub fn load_project_config(root: &Path) -> ProjectConfig {
    let mut cfg = ProjectConfig::default();
    for rel in [PROJECT_CONFIG, PERSONAL_CONFIG] {
        let path = root.join(rel);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        match toml::from_str::<ProjectConfig>(&text) {
            Ok(layer) => {
                if layer.check.command.is_some() {
                    cfg.check.command = layer.check.command;
                }
                if layer.test.command.is_some() {
                    cfg.test.command = layer.test.command;
                }
                if layer.test.filter.is_some() {
                    cfg.test.filter = layer.test.filter;
                }
                if layer.test.timeout_secs.is_some() {
                    cfg.test.timeout_secs = layer.test.timeout_secs;
                }
                if !layer.test.watch.is_empty() {
                    cfg.test.watch = layer.test.watch;
                }
                if !layer.test.show.is_empty() {
                    cfg.test.show = layer.test.show;
                }
                // Key by key, like `[env]`: the personal file adds or
                // changes one formatter without repeating the team's.
                cfg.format.commands.extend(layer.format.commands);
                cfg.format.line_width = layer.format.line_width.or(cfg.format.line_width);
                cfg.format.indent_width = layer.format.indent_width.or(cfg.format.indent_width);
                cfg.format.quotes = layer.format.quotes.or(cfg.format.quotes.take());
                // Key by key: the personal file changes or adds single
                // variables without repeating the team's.
                cfg.env.extend(layer.env);
                cfg.tools.extend(layer.tools);
                cfg.language_servers.extend(layer.language_servers);
                if layer.run_tool.is_some() {
                    cfg.run_tool = layer.run_tool;
                }
                if layer.attribution.is_some() {
                    cfg.attribution = layer.attribution;
                }
            }
            Err(e) => tracing::warn!("{}: {e}", path.display()),
        }
    }
    cfg
}

/// Counts the commands given a project environment, for `${run}`.
static RUN_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The project's `[env]` for one command, ready to set. A project whose
/// rules ask for a variable on every run (a separate data folder for each
/// test run, say) puts it in `kognit.toml` once, instead of relying on
/// whoever runs the command to remember it.
///
/// Two placeholders are filled in a value:
/// - `${workspace}`: the project folder, as a full path.
/// - `${run}`: a short name that is new for every command, so each run
///   can have a folder of its own.
///
/// Left out, with a line in the log: names that are not plain variable
/// names, and names that look like secrets (the command environment is
/// scrubbed of those on purpose, and a committed file is no place for
/// their values).
pub fn project_env(root: &Path) -> Vec<(String, String)> {
    let env = load_project_config(root).env;
    if env.is_empty() {
        return Vec::new();
    }
    // The time keeps runs of different Kognit sessions apart, the counter
    // those within one.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let n = RUN_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let run = format!("{secs}-{n}");
    expand_env(env, &root.display().to_string(), &run)
}

/// `project_env` without the clock: check the names, fill the placeholders.
fn expand_env(
    env: std::collections::BTreeMap<String, String>,
    workspace: &str,
    run: &str,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (name, value) in env {
        let plain = !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !plain {
            tracing::warn!("kognit.toml [env]: `{name}` is not a variable name; skipped");
            continue;
        }
        if crate::shell::is_secret_name(&name) {
            tracing::warn!("kognit.toml [env]: `{name}` looks like a secret; skipped");
            continue;
        }
        let value = value
            .replace("${workspace}", workspace)
            .replace("${run}", run);
        out.push((name, value));
    }
    out
}

/// Write `text` to `path`, creating parent folders as needed.
pub fn write_file(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// Today's date as `YYYY-MM-DD`, in the user's time zone: memory notes are
/// dated for people to read, and in the evening UTC is already tomorrow.
pub fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// The current UTC date and time as `YYYY-MM-DD HH:MM`, without pulling in
/// a date crate. Uses the civil-from-days algorithm by Howard Hinnant.
pub fn now_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc(secs)
}

/// `YYYY-MM-DD HH:MM` for a Unix time in seconds.
pub fn format_utc(secs: u64) -> String {
    let (hh, mm) = ((secs % 86_400) / 3_600, (secs % 3_600) / 60);
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}")
}

/// Remove every note (bullet) containing `needle`, case-insensitively.
/// Returns how many were removed.
pub fn remove_memory(root: &Path, needle: &str) -> Result<usize, String> {
    let path = root.join(MEMORY_FILE);
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let needle = needle.to_lowercase();
    let mut kept = String::new();
    let mut removed = 0;
    let mut skipping = false; // inside a multi-line bullet being removed
    for line in existing.lines() {
        if line.starts_with("- ") {
            skipping = line.to_lowercase().contains(&needle);
            if skipping {
                removed += 1;
                continue;
            }
        } else if skipping && line.starts_with("  ") {
            continue; // continuation line of a removed bullet
        } else {
            skipping = false;
        }
        kept.push_str(line);
        kept.push('\n');
    }
    if removed > 0 {
        std::fs::write(&path, kept).map_err(|e| e.to_string())?;
    }
    Ok(removed)
}

/// The folder Kognit keeps its per-workspace data in (memory, saved chats).
pub const KOGNIT_DIR: &str = ".kognit";
/// Where `run_command` saves logs when asked to (`log_name`).
pub const LOGS_DIR: &str = ".kognit/logs";

/// A log name the model may use: a file stem with letters, digits, `.`,
/// `-` and `_`, no path parts. `.log` is added by `log_path`.
pub fn valid_log_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// `<root>/.kognit/logs/<name>.log`, making sure `.kognit/` exists and is
/// git-ignored. The caller has validated `name`.
pub fn log_path(root: &Path, name: &str) -> Result<PathBuf, String> {
    ensure_kognit_dir(root)?;
    let name = name.strip_suffix(".log").unwrap_or(name);
    Ok(root.join(LOGS_DIR).join(format!("{name}.log")))
}

/// Saved logs, newest first: `(name, bytes, modified as "YYYY-MM-DD HH:MM")`.
pub fn list_logs(root: &Path) -> Vec<(String, u64, String)> {
    let Ok(entries) = std::fs::read_dir(root.join(LOGS_DIR)) else {
        return Vec::new();
    };
    let mut out: Vec<(String, u64, std::time::SystemTime)> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.extension()? != "log" {
                return None;
            }
            let name = path.file_stem()?.to_str()?.to_owned();
            let meta = e.metadata().ok()?;
            Some((name, meta.len(), meta.modified().ok()?))
        })
        .collect();
    out.sort_by_key(|e| std::cmp::Reverse(e.2));
    out.into_iter()
        .map(|(n, len, t)| {
            let secs = t
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            (n, len, format_utc(secs))
        })
        .collect()
}

/// Create `.kognit/` in `root` and, if the workspace is a git repository,
/// make sure `.gitignore` ignores it. Quiet housekeeping: saved chats hold
/// code and file contents, and nobody wants those in a commit by accident.
/// A `.gitignore` that already covers `.kognit` in any spelling is left alone.
/// Returns `Ok(true)` when it had to add `.kognit/` to the `.gitignore`,
/// so the caller can tell the user (an unexplained uncommitted change in a
/// repository makes careful agents stop and look).
pub fn ensure_kognit_dir(root: &Path) -> Result<bool, String> {
    std::fs::create_dir_all(root.join(KOGNIT_DIR)).map_err(|e| e.to_string())?;
    // In a Godot project everything under the root is the game's: the
    // editor scans it and an export can take it along. An empty file
    // named `.gdignore` tells Godot a folder is none of its business.
    // (Godot passes over folders whose names start with a dot anyway; this
    // says so in its own terms, for chats, logs and screenshots that must
    // never end up in a game.)
    let gdignore = root.join(KOGNIT_DIR).join(".gdignore");
    if root.join("project.godot").exists() && !gdignore.exists() {
        std::fs::write(&gdignore, "").map_err(|e| e.to_string())?;
    }
    if !root.join(".git").exists() {
        return Ok(false); // not a repository: nothing to ignore
    }
    let ignore_path = root.join(".gitignore");
    let existing = std::fs::read_to_string(&ignore_path).unwrap_or_default();
    if ignores_kognit(&existing) {
        return Ok(false);
    }
    let mut out = existing;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str("# Kognit's per-folder data (saved chats, assistant memory)\n.kognit/\n");
    std::fs::write(&ignore_path, out).map_err(|e| e.to_string())?;
    Ok(true)
}

/// Does this `.gitignore` text already ignore the whole `.kognit` folder?
/// Accepts `.kognit`, `.kognit/`, `/.kognit`, `/.kognit/`, `**/.kognit/`.
/// A narrower rule like `.kognit/chats/` does not count.
fn ignores_kognit(gitignore: &str) -> bool {
    gitignore.lines().any(|line| {
        let l = line.trim();
        if l.starts_with('#') || l.starts_with('!') {
            return false;
        }
        let l = l.trim_start_matches("**/").trim_start_matches('/');
        let l = l.trim_end_matches('/');
        l == KOGNIT_DIR
    })
}

/// Append one note as a Markdown bullet. Creates `.kognit/` on first use.
pub fn append_memory(root: &Path, note: &str) -> Result<usize, String> {
    let path = root.join(MEMORY_FILE);
    ensure_kognit_dir(root)?;
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    if existing.len() > MAX_MEMORY_BYTES {
        return Err(format!(
            "{MEMORY_FILE} is over {} KB; ask the user to prune it before adding more",
            MAX_MEMORY_BYTES / 1024
        ));
    }
    let mut out = existing;
    if out.is_empty() {
        out.push_str("# Project memory\n\nNotes Kognit's assistant keeps between sessions.\n\n");
    } else if !out.ends_with('\n') {
        out.push('\n');
    }
    // Keep multi-line notes as one bullet, dated so stale ones stand out.
    let body = note.trim().replace('\n', "\n  ");
    out.push_str(&format!("- {}: {body}\n", today()));
    std::fs::write(&path, &out).map_err(|e| e.to_string())?;
    Ok(out.lines().filter(|l| l.starts_with("- ")).count())
}

/// Cut on a char boundary and say so.
fn clamp_text(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n... (truncated at {} KB)", &text[..end], max / 1024)
}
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
    // Resolve the path lexically (no filesystem access): "a/../b" is "b",
    // and ".." is allowed as long as the final path is still under `root`.
    // So "../Kognit/src/x.rs" from a workspace called Kognit is fine, while
    // "../other/x.rs" is refused.
    let mut out = root.to_path_buf();
    for c in p.components() {
        match c {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {} // "./foo" is just "foo"
            Component::ParentDir => {
                out.pop();
            }
            _ => return Err(format!("`{rel}` leaves the workspace folder")),
        }
    }
    if !out.starts_with(root) {
        return Err(format!("`{rel}` leaves the workspace folder"));
    }
    Ok(out)
}

/// What a search produced: the hits, whether a cap cut them short, and how
/// many files were looked at (0 tells the model its glob matched nothing).
#[derive(Debug, Default)]
pub struct SearchResult {
    pub hits: Vec<SearchHit>,
    pub truncated: bool,
    pub files_searched: usize,
}

/// Add every matching line of `text` to `hits`, skipping the first `*skip`
/// matches overall (paging). Returns true if a cap was hit.
fn search_text(
    re: &regex::Regex,
    label: &str,
    text: &str,
    skip: &mut usize,
    hits: &mut Vec<SearchHit>,
) -> bool {
    let mut in_file = 0;
    for (i, line) in text.lines().enumerate() {
        if re.is_match(line) {
            if *skip > 0 {
                *skip -= 1;
                continue;
            }
            if hits.len() >= MAX_SEARCH_HITS {
                return true;
            }
            hits.push(SearchHit {
                path: label.to_owned(),
                line: i + 1,
                text: line.trim_end().chars().take(200).collect(),
            });
            in_file += 1;
            if in_file >= MAX_HITS_PER_FILE {
                return true;
            }
        }
    }
    false
}

/// `path` relative to `root`, with forward slashes, for showing to the model.
pub fn display_rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Every file under `root` (recursively), skipping hidden entries and the
/// noise directories. Unsorted, uncapped: callers decide what to do with it.
pub fn walk_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk_paths(root, &mut out);
    out
}

fn walk_paths(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            if !SKIP_DIRS.contains(&name.as_str()) {
                walk_paths(&path, out);
            }
        } else {
            out.push(path);
        }
    }
}

/// The hidden folder a glob starts in, if it names one plainly:
/// `.kognit/chats/*.txt` gives `.kognit`. Not `.git` (or another folder
/// that is always skipped), and not a pattern like `.*/x`.
fn hidden_glob_dir(glob: &str) -> Option<&str> {
    // `split_once` splits at the first '/': (".kognit", "chats/*.txt").
    let (first, _) = glob.split_once('/')?;
    let plain = !first.contains(['*', '?', '{', '[']);
    (first.starts_with('.') && first.len() > 1 && first != ".." && plain)
        .then_some(first)
        .filter(|f| !SKIP_DIRS.contains(f))
}

/// One line that matched a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// Workspace-relative path with forward slashes.
    pub path: String,
    /// 1-based line number.
    pub line: usize,
    pub text: String,
}

pub const MAX_SEARCH_HITS: usize = 60;
pub const MAX_HITS_PER_FILE: usize = 10;

/// Regex search across the workspace. `override_text` supplies in-memory
/// text for files that are open (so unsaved edits are searched, not the disk
/// copy). `glob` is a simple filename filter like `*.rs` or `src/**/*.md`.
///
/// Returns the hits and whether the caps cut the list short.
pub fn search_files(
    root: &Path,
    pattern: &str,
    glob: Option<&str>,
    case_insensitive: bool,
    offset: usize,
    override_text: &dyn Fn(&Path) -> Option<String>,
    extra_docs: &[(String, String)],
) -> Result<SearchResult, String> {
    let re = regex::RegexBuilder::new(pattern)
        .case_insensitive(case_insensitive)
        .build()
        .map_err(|e| format!("bad regex: {e}"))?;
    let glob_re = glob.map(glob_to_regex).transpose()?;

    let mut hits = Vec::new();
    let mut truncated = false;
    let mut files_searched = 0;
    let mut skip = offset;
    // Hidden folders are skipped, unless the glob starts in one:
    // `.kognit/chats/<id>.txt` searches a resumed chat's transcript.
    let mut files = walk_files(root);
    if let Some(dir) = glob.and_then(hidden_glob_dir) {
        walk_paths(&root.join(dir), &mut files);
    }
    'files: for path in files {
        let rel = display_rel(root, &path);
        if let Some(g) = &glob_re {
            if !g.is_match(&rel) {
                continue;
            }
        }
        files_searched += 1;
        // Prefer the editor's copy; otherwise read from disk, skipping files
        // that are too big or not text.
        let text = match override_text(&path) {
            Some(t) => t,
            None => match read_text_file(&path) {
                Ok(t) => t,
                Err(_) => continue,
            },
        };
        if search_text(&re, &rel, &text, &mut skip, &mut hits) {
            truncated = true;
            if hits.len() >= MAX_SEARCH_HITS {
                break 'files;
            }
        }
    }
    // Buffers that are not on disk yet (new files, the untitled document).
    for (label, text) in extra_docs {
        if hits.len() >= MAX_SEARCH_HITS {
            truncated = true;
            break;
        }
        if let Some(g) = &glob_re {
            if !g.is_match(label) {
                continue;
            }
        }
        files_searched += 1;
        if search_text(&re, label, text, &mut skip, &mut hits) {
            truncated = true;
        }
    }
    Ok(SearchResult {
        hits,
        truncated,
        files_searched,
    })
}

/// Turn a shell-style glob into a regex over forward-slash paths.
/// `*` matches within one path segment, `**` matches across segments,
/// `?` matches one character. A glob without a slash matches the file name
/// anywhere in the tree (so `*.rs` means "any Rust file").
fn glob_to_regex(glob: &str) -> Result<regex::Regex, String> {
    let mut re = String::from("^");
    if !glob.contains('/') {
        re.push_str("(?:.*/)?");
    }
    let chars: Vec<char> = glob.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' if i + 1 < chars.len() && chars[i + 1] == '*' => {
                re.push_str(".*");
                i += 2;
                // Swallow a following slash so `**/x` also matches `x`.
                if i < chars.len() && chars[i] == '/' {
                    re.push_str("/?");
                    i += 1;
                }
                continue;
            }
            '*' => re.push_str("[^/]*"),
            '?' => re.push_str("[^/]"),
            // `{a,b}` is an alternation: `src/{x,y}.rs` matches both files.
            '{' => re.push_str("(?:"),
            ',' => re.push('|'),
            '}' => re.push(')'),
            c => re.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
    re.push('$');
    regex::Regex::new(&re).map_err(|e| format!("bad glob: {e}"))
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
    fn no_attribution_is_read_and_ai_credit_lines_are_found() {
        let config: ProjectConfig = toml::from_str("attribution = false\n").unwrap();
        assert!(config.no_attribution());
        assert!(!ProjectConfig::default().no_attribution());
        let signed = "Fix the parser\n\nCo-Authored-By: Claude Opus <noreply@anthropic.com>";
        assert_eq!(
            attribution_line(signed),
            Some("Co-Authored-By: Claude Opus <noreply@anthropic.com>")
        );
        assert!(attribution_line("Add a test\n\n🤖 Generated with [Claude Code](x)").is_some());
        assert!(attribution_line("Note\n\nClaude-Session: https://claude.ai/x").is_some());
        // A person as co-author is fine, and so is the word in a sentence.
        assert_eq!(
            attribution_line("Pair work\n\nCo-Authored-By: Gabe <gabe@example.com>"),
            None
        );
        assert_eq!(attribution_line("Generated with the build script"), None);
    }

    #[test]
    fn project_config_layers_root_then_personal() {
        let dir = std::env::temp_dir().join(format!("kognit-projcfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".kognit")).unwrap();
        assert_eq!(load_project_config(&dir).check.command, None);
        std::fs::write(
            dir.join("kognit.toml"),
            "[check]\ncommand = \"make lint\"\n",
        )
        .unwrap();
        assert_eq!(
            load_project_config(&dir).check.command.as_deref(),
            Some("make lint")
        );
        std::fs::write(
            dir.join(".kognit/kognit.toml"),
            "[check]\ncommand = \"make fastlint\"\n",
        )
        .unwrap();
        assert_eq!(
            load_project_config(&dir).check.command.as_deref(),
            Some("make fastlint")
        );
        // A broken personal file does not take the team's setting away.
        std::fs::write(dir.join(".kognit/kognit.toml"), "[check\n").unwrap();
        assert_eq!(
            load_project_config(&dir).check.command.as_deref(),
            Some("make lint")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_projects_env_is_merged_checked_and_filled_in() {
        let dir = std::env::temp_dir().join(format!("kognit-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".kognit")).unwrap();
        // No file, or no [env]: nothing to set.
        assert!(project_env(&dir).is_empty());
        std::fs::write(
            dir.join("kognit.toml"),
            "[env]\nXDG_DATA_HOME = \"${workspace}/data/${run}\"\nMODE = \"team\"\n\
             API_TOKEN = \"x\"\n\"BAD NAME\" = \"y\"\n",
        )
        .unwrap();
        // The personal file overrides one variable and keeps the rest.
        std::fs::write(dir.join(".kognit/kognit.toml"), "[env]\nMODE = \"mine\"\n").unwrap();
        let cfg = load_project_config(&dir);
        let env = expand_env(cfg.env, "/proj", "7-0");
        assert_eq!(
            env,
            [
                ("MODE".to_owned(), "mine".to_owned()),
                ("XDG_DATA_HOME".to_owned(), "/proj/data/7-0".to_owned()),
            ],
            "secret-looking and malformed names are left out"
        );
        // Each command gets a run name of its own.
        let value = |env: Vec<(String, String)>| env[1].1.clone();
        assert_ne!(value(project_env(&dir)), value(project_env(&dir)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kognit_dir_gets_ignored_in_a_git_repo_only() {
        let dir = std::env::temp_dir().join(format!("kognit-ignore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Not a repo: the folder is made, no .gitignore appears.
        ensure_kognit_dir(&dir).unwrap();
        assert!(dir.join(KOGNIT_DIR).is_dir());
        assert!(!dir.join(".gitignore").exists());
        // A repo with an unrelated .gitignore gets the rule appended once.
        std::fs::create_dir(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".gitignore"), "target\n").unwrap();
        ensure_kognit_dir(&dir).unwrap();
        ensure_kognit_dir(&dir).unwrap();
        let text = std::fs::read_to_string(dir.join(".gitignore")).unwrap();
        assert_eq!(text.matches(".kognit/").count(), 1, "{text}");
        assert!(text.starts_with("target\n"), "{text}");
        // Already covered, in another spelling: untouched.
        std::fs::write(dir.join(".gitignore"), "/.kognit\n").unwrap();
        ensure_kognit_dir(&dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(".gitignore")).unwrap(),
            "/.kognit\n"
        );
        // Only a Godot project gets Godot's "not mine" file in the folder.
        assert!(!dir.join(KOGNIT_DIR).join(".gdignore").exists());
        std::fs::write(dir.join("project.godot"), "").unwrap();
        ensure_kognit_dir(&dir).unwrap();
        assert!(dir.join(KOGNIT_DIR).join(".gdignore").exists());
        assert!(ignores_kognit("**/.kognit/"));
        assert!(!ignores_kognit(".kognit/chats/"));
        assert!(!ignores_kognit("# .kognit"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_path_normalises_dotdot_but_stays_inside() {
        let root = Path::new("/ws/Kognit");
        assert_eq!(
            resolve_path(root, "../Kognit/src/x.rs").unwrap(),
            PathBuf::from("/ws/Kognit/src/x.rs")
        );
        assert_eq!(
            resolve_path(root, "src/../README.md").unwrap(),
            PathBuf::from("/ws/Kognit/README.md")
        );
        assert!(resolve_path(root, "../other/x.rs").is_err());
        assert!(resolve_path(root, "..").is_err());
        assert!(resolve_path(root, "/etc/passwd").is_err());
    }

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

        // search_files: disk text, glob filter, and an in-memory override.
        let none = |_: &Path| None;
        let r = search_files(&dir, "fn main", None, false, 0, &none, &[]).unwrap();
        let (hits, truncated) = (r.hits, r.truncated);
        assert!(!truncated);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "src/main.rs");
        assert_eq!(hits[0].line, 1);

        let hits = search_files(&dir, "hi|main", Some("*.md"), false, 0, &none, &[])
            .unwrap()
            .hits;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "README.md");

        let hits = search_files(&dir, "FN MAIN", None, true, 0, &none, &[])
            .unwrap()
            .hits;
        assert_eq!(hits.len(), 1, "case-insensitive");

        let readme = dir.join("README.md");
        let over = move |p: &Path| (p == readme).then(|| "unsaved text here\n".to_owned());
        let hits = search_files(&dir, "unsaved", None, false, 0, &over, &[])
            .unwrap()
            .hits;
        assert_eq!(hits.len(), 1, "open documents are searched from memory");

        assert!(
            search_files(&dir, "(", None, false, 0, &none, &[]).is_err(),
            "bad regex is an error"
        );

        // Hidden folders: skipped, unless the glob starts in one.
        std::fs::create_dir_all(dir.join(".kognit/chats")).unwrap();
        std::fs::write(dir.join(".kognit/chats/c1.txt"), "You: fn main?\n").unwrap();
        let hits = search_files(&dir, "fn main", None, false, 0, &none, &[])
            .unwrap()
            .hits;
        assert_eq!(hits.len(), 1, "not searched without a glob");
        let glob = Some(".kognit/chats/c1.txt");
        let hits = search_files(&dir, "fn main", glob, false, 0, &none, &[])
            .unwrap()
            .hits;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, ".kognit/chats/c1.txt");
        assert_eq!(hidden_glob_dir(".git/**"), None, ".git stays skipped");
        assert_eq!(hidden_glob_dir(".*/x"), None);
        assert_eq!(hidden_glob_dir("src/*.rs"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn instructions_and_memory() {
        let dir = std::env::temp_dir().join(format!("kognit-mem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(load_instructions(&dir).is_none());
        std::fs::write(dir.join("CLAUDE.md"), "be nice").unwrap();
        std::fs::write(dir.join("KOGNIT.md"), "kognit rules").unwrap();
        let (name, text) = load_instructions(&dir).unwrap();
        assert_eq!(
            (name.as_str(), text.as_str()),
            ("KOGNIT.md", "kognit rules"),
            "KOGNIT.md wins"
        );

        assert!(load_memory(&dir).is_none());
        assert_eq!(append_memory(&dir, "uses tabs").unwrap(), 1);
        assert_eq!(append_memory(&dir, "two\nlines").unwrap(), 2);
        let mem = load_memory(&dir).unwrap();
        let today = today();
        assert_eq!(today.len(), 10, "{today}");
        assert!(
            mem.contains(&format!("- {today}: uses tabs\n- {today}: two\n  lines")),
            "{mem}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn globs() {
        let m = |g: &str, p: &str| glob_to_regex(g).unwrap().is_match(p);
        assert!(m("*.rs", "src/main.rs"));
        assert!(m("*.rs", "main.rs"));
        assert!(!m("*.rs", "src/main.rs.bak"));
        assert!(m("src/**/*.md", "src/a/b/c.md"));
        assert!(m("src/**/*.md", "src/c.md"));
        assert!(!m("src/*.md", "src/a/c.md"));
        assert!(m("README.??", "README.md"));
    }
}
