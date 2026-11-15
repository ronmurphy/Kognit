//! Language servers: exact answers to "where is this defined?" and "who
//! uses this?", from the same programs an IDE asks.
//!
//! The code map (`codemap.rs`) answers those by matching names, for every
//! language and with nothing installed. A language server answers them by
//! really understanding the code, for the one language it is written for,
//! if it is installed. A project names its servers in `kognit.toml`:
//!
//! ```toml
//! [language_servers.rust]
//! command = "rust-analyzer"
//! extensions = ["rs"]
//! ```
//!
//! A server that is not a program to start but listens on a network
//! port gives `port` (Godot's GDScript server lives inside the Godot
//! editor, on port 6005): Kognit connects to it, and with a `command` as
//! well, starts that command when nothing is listening yet:
//!
//! ```toml
//! [language_servers.gdscript]
//! port = 6005
//! extensions = ["gd"]
//! # optional: Godot without a window, when the editor is not open
//! command = "godot"
//! args = ["--headless", "--editor", "--path", ".", "--lsp-port", "6005"]
//! ```
//!
//! **A server is kept running.** It has to read the whole project before
//! it knows anything (rust-analyzer: the crates, their build scripts, an
//! index), and a server asked before it has finished does not say "wait":
//! it answers "nothing found". (Measured on Kognit itself, 2026-11-10: a
//! question asked at once got 0 references in 0.0 s; the same question
//! ten seconds later got all 16.) So the first question starts the
//! server, after the user's approval, and waits until it says it is
//! ready; later questions find it waiting and are answered at once. It
//! is stopped when Kognit closes or another folder is opened, by Stop in
//! the Tasks pane where it has a row, or after a quarter of an hour with
//! no question.
//!
//! The protocol's framing, the configuration and the result formatting
//! began as Copilot's one-question-per-server client
//! (`feature/language-server-tools`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot};

use crate::tasks::{Source, State, Tasks};

/// How long one question may take, the server's loading of the project
/// included: the first question after a start is the slow one.
const QUERY_TIMEOUT: Duration = Duration::from_secs(120);
/// How long the server gets to answer `initialize`.
const START_TIMEOUT: Duration = Duration::from_secs(30);
/// A server nobody has asked anything for this long is stopped: it holds
/// the whole project in memory.
const IDLE_LIMIT: Duration = Duration::from_secs(15 * 60);
/// No server is taken to be ready sooner than this after it started: one
/// that reports its loading needs a moment to begin doing so.
const EARLIEST_READY: Duration = Duration::from_millis(1500);
/// How long the server must have reported no work in progress before a
/// question is put to it: one job often ends a moment before the next
/// begins.
const SETTLE: Duration = Duration::from_millis(500);
/// The most files, and bytes of them, a server is shown at its start
/// (`open_files`): past that it is a project that should say what belongs
/// to it in a file of its own (a `tsconfig.json`).
const MAX_SHOWN_FILES: usize = 500;
const MAX_SHOWN_BYTES: u64 = 8 * 1024 * 1024;
/// The largest file a question can be asked from: its whole text goes to
/// the server. 1 MiB at first; OFR's `game_state.gd` is 1.24 MB
/// (2026-11-14), so a game's main script can be larger than that.
pub const MAX_DOCUMENT_BYTES: usize = 8 * 1024 * 1024;
/// The largest message either way: room for the largest document once
/// written as JSON, where a tab or a quote takes two bytes.
const MAX_MESSAGE_BYTES: usize = 2 * MAX_DOCUMENT_BYTES;
const MAX_RESULTS: usize = 100;
/// How long a server started for its port has to open it. Godot opening
/// a project for the first time imports every picture and sound first.
const PORT_TIMEOUT: Duration = Duration::from_secs(300);

/// Whether something answers on `port` on this computer now. A quick try
/// (the connection is closed at once): `127.0.0.1` refuses at once when
/// nothing is there.
pub fn listening(port: u16) -> bool {
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&address, Duration::from_millis(300)).is_ok()
}

/// One configured language server: a program Kognit starts, or one
/// already running that listens on a port (or both: connect, else start).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct LanguageServerConfig {
    /// Executable path or name resolved through PATH; never passed to a
    /// shell. Empty (left out) for a server Kognit only connects to.
    #[serde(default)]
    pub command: String,
    /// The port on this computer (127.0.0.1) the server listens on, for
    /// one that talks over the network instead of its input and output:
    /// Godot's. With a `command` too, the command is started when nothing
    /// listens there yet, and Kognit connects once it does.
    #[serde(default)]
    pub port: Option<u16>,
    /// Fixed arguments for the configured language server.
    #[serde(default)]
    pub args: Vec<String>,
    /// File extensions served by this LSP, without leading dots.
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Settings handed to the server as it starts (the protocol's
    /// `initializationOptions`), for a server that needs some. Kognit
    /// knows what the TypeScript server needs; see [`Habits`].
    #[serde(default)]
    pub initialization_options: Option<Value>,
    /// Show the server every file of the project with these extensions
    /// as it starts, for a server that otherwise only knows the files it
    /// has been shown. Left out, Kognit decides; see [`Habits`].
    #[serde(default)]
    pub open_files: Option<bool>,
}

/// What Kognit knows about a server's ways, beyond what the protocol
/// says. Both items were found by asking the TypeScript server about a
/// real project (2026-11-10) and getting answers that looked exact and
/// were not.
struct Habits {
    /// Settings to start it with.
    initialization_options: Option<Value>,
    /// Whether to show it the project's files as it starts.
    open_files: bool,
}

impl Habits {
    /// The habits for this server in this project: the project's own
    /// settings where it gives them, else what is known of the server.
    fn of(config: &LanguageServerConfig, root: &Path) -> Habits {
        let program = Path::new(&config.command)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        let (known_options, known_open) = match program {
            "typescript-language-server" => (
                // It keeps a second, quick helper that answers while the
                // real one is still loading the project, from the one
                // file alone: "where is this defined?" then points at the
                // file's own `import` line. Without the helper a question
                // waits for the real answer.
                Some(json!({ "tsserver": { "useSyntaxServer": "never" } })),
                // A project with no `tsconfig.json` or `jsconfig.json` is,
                // to this server, only the files it has been shown: a use
                // in a file it never saw is not found. So show it them.
                !root.join("tsconfig.json").exists() && !root.join("jsconfig.json").exists(),
            ),
            _ => (None, false),
        };
        Habits {
            initialization_options: config.initialization_options.clone().or(known_options),
            open_files: config.open_files.unwrap_or(known_open),
        }
    }
}

impl LanguageServerConfig {
    /// Whether it names a program to start (else Kognit only connects).
    pub fn has_program(&self) -> bool {
        !self.command.trim().is_empty()
    }

    /// What starting it would do, in words for a menu, a card or the
    /// approvals: the program and its arguments, or the port it is
    /// reached on.
    pub fn command_line(&self) -> String {
        if !self.has_program() {
            return format!("connect to port {}", self.port.unwrap_or_default());
        }
        let mut line = self.command.clone();
        for arg in &self.args {
            line.push(' ');
            line.push_str(arg);
        }
        line
    }

    /// A short name for it in messages: the program, or the port.
    pub fn label(&self) -> String {
        if self.has_program() {
            self.command.clone()
        } else {
            format!("port {}", self.port.unwrap_or_default())
        }
    }

    fn validate(&self, language_id: &str) -> Result<(), String> {
        // Ports under 1024 are the system's; a language server is not one.
        if self.port.is_some_and(|port| port < 1024) {
            return Err(format!(
                "language server `{language_id}` has a port under 1024 in kognit.toml"
            ));
        }
        if (self.port.is_none() && !self.has_program())
            || self
                .command
                .chars()
                .any(|c| matches!(c, '\n' | '\r' | '\0'))
            || self.command.len() > 4096
        {
            return Err(format!(
                "language server `{language_id}` needs a valid `command` (or a `port`) in kognit.toml"
            ));
        }
        if self.args.len() > 64
            || self
                .args
                .iter()
                .any(|arg| arg.chars().any(|c| matches!(c, '\n' | '\r' | '\0')) || arg.len() > 4096)
            || self.args.iter().map(String::len).sum::<usize>() > 16 * 1024
        {
            return Err(format!(
                "language server `{language_id}` has invalid or excessive arguments in kognit.toml"
            ));
        }
        if language_id.is_empty()
            || language_id.len() > 100
            || !language_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+'))
        {
            return Err(format!(
                "language server id `{language_id}` is invalid in kognit.toml"
            ));
        }
        if self.extensions.is_empty()
            || self.extensions.len() > 32
            || self.extensions.iter().any(|extension| {
                extension.is_empty()
                    || extension.len() > 32
                    || !extension
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'))
            })
        {
            return Err(format!(
                "language server `{language_id}` needs valid `extensions` in kognit.toml"
            ));
        }
        Ok(())
    }

    pub fn validate_for_tool(&self, language_id: &str) -> Result<(), String> {
        self.validate(language_id)
    }
}

/// An LSP definition or reference query, at a one-based editor position;
/// or, from the new code editor while the user types, completion or
/// hover (`Live`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryKind {
    Definition,
    References,
    Completion,
    Hover,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourcePosition {
    pub line: usize,
    pub column: usize,
}

impl QueryKind {
    fn method(self) -> &'static str {
        match self {
            Self::Definition => "textDocument/definition",
            Self::References => "textDocument/references",
            Self::Completion => "textDocument/completion",
            Self::Hover => "textDocument/hover",
        }
    }

    /// Asked while the user types: answered at once, without waiting for
    /// the server to settle after the text changed (servers take a
    /// change and then a question in order).
    fn interactive(self) -> bool {
        matches!(self, Self::Completion | Self::Hover)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Definition => "definition",
            Self::References => "references",
            Self::Completion => "completion",
            Self::Hover => "hover",
        }
    }
}

/// One question for a running server, with where its answer goes.
struct Ask {
    /// The file the question is about, and its text as Kognit has it
    /// (unsaved edits included).
    uri: String,
    text: String,
    language_id: String,
    /// The position, as the protocol counts it: `{line, character}`.
    position: Value,
    kind: QueryKind,
    reply: oneshot::Sender<Result<Value, String>>,
}

/// A server that is running, as the list of them keeps it.
struct Entry {
    root: PathBuf,
    language_id: String,
    config: LanguageServerConfig,
    /// Questions go in here. When the server's task has ended, this is
    /// closed: that is how a dead entry is told from a live one.
    asks: mpsc::UnboundedSender<Ask>,
}

/// The servers that are running. Process-wide, like the kept code map:
/// one folder is open at a time, and the agent's tools ask from threads of
/// their own.
static SERVERS: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

/// The running server for this project and language, if there is one and
/// it was started the way `config` says.
fn running(
    root: &Path,
    language_id: &str,
    config: &LanguageServerConfig,
) -> Option<mpsc::UnboundedSender<Ask>> {
    let mut servers = SERVERS.lock().unwrap_or_else(|e| e.into_inner());
    // Drop the entries whose server has ended.
    servers.retain(|entry| !entry.asks.is_closed());
    servers
        .iter()
        .find(|e| e.root == root && e.language_id == language_id && e.config == *config)
        .map(|e| e.asks.clone())
}

/// Whether a question about `rel` (a path in the project `root`) would
/// have to start a program, and so ask the user first. False when the
/// server is running already, when it is reached on a port where
/// something already listens (connecting runs nothing), and when no
/// server is configured for the file (the tool then says so, with no
/// card).
pub fn needs_start(root: &Path, rel: &str) -> bool {
    let Ok(root) = root.canonicalize() else {
        return false;
    };
    let config = crate::workspace::load_project_config(&root);
    match server_for_file(&config.language_servers, Path::new(rel)) {
        Ok((language_id, server)) => {
            running(&root, language_id, server).is_none() && would_run_program(server)
        }
        Err(_) => false,
    }
}

/// Whether starting this server now would run its program: it names one,
/// and nothing listens on its port yet (if it has one).
fn would_run_program(config: &LanguageServerConfig) -> bool {
    config.has_program() && !config.port.is_some_and(listening)
}

/// The language server the project names for one file, for the new code
/// editor's completion and hover. It never starts the server (that asks
/// the user first): it asks only while one is running, started by the
/// agent's questions or by the Tools menu (Start rust-analyzer and the like).
#[derive(Debug, Clone)]
pub struct Live {
    root: PathBuf,
    uri: String,
    language_id: String,
    document_language: String,
    config: LanguageServerConfig,
}

impl Live {
    /// The server for `file` (a path inside the project `root`), if the
    /// project's `kognit.toml` names one for it.
    pub fn for_file(root: &Path, file: &Path) -> Option<Live> {
        let root = root.canonicalize().ok()?;
        let file = file.canonicalize().ok()?;
        let rel = file.strip_prefix(&root).ok()?;
        let config = crate::workspace::load_project_config(&root);
        let (language_id, server) = server_for_file(&config.language_servers, rel).ok()?;
        server.validate(language_id).ok()?;
        Some(Live {
            uri: file_uri(&file).ok()?,
            document_language: document_language(&file, language_id).to_owned(),
            language_id: language_id.to_owned(),
            config: server.clone(),
            root,
        })
    }

    /// The server's program (or its port), for messages.
    pub fn label(&self) -> String {
        self.config.label()
    }

    /// Ask the running server `kind` at `line` (from 0) and `column` (in
    /// characters, from 0) of `text`. `None` when no server is running;
    /// else where its raw answer will come.
    pub fn ask(
        &self,
        text: String,
        line: usize,
        column: usize,
        kind: QueryKind,
    ) -> Option<oneshot::Receiver<Result<Value, String>>> {
        let asks = running(&self.root, &self.language_id, &self.config)?;
        let line_text = text.split('\n').nth(line).unwrap_or("");
        let (reply, answer) = oneshot::channel();
        let ask = Ask {
            uri: self.uri.clone(),
            position: json!({ "line": line, "character": utf16_column(line_text, column) }),
            text,
            language_id: self.document_language.clone(),
            kind,
            reply,
        };
        asks.send(ask).ok()?;
        Some(answer)
    }
}

/// A column in characters as the protocol counts it: UTF-16 units (an
/// emoji is two).
pub fn utf16_column(line: &str, column: usize) -> usize {
    line.chars().take(column).map(char::len_utf16).sum()
}

/// A protocol column (UTF-16 units) back in characters.
pub fn char_column(line: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (i, c) in line.chars().enumerate() {
        if units >= utf16 {
            return i;
        }
        units += c.len_utf16();
    }
    line.chars().count()
}

/// A server the project names, as the Tools menu lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectServer {
    /// The project's name for it (`[language_servers.rust]`: "rust").
    pub name: String,
    /// Its program ("rust-analyzer"), or its port for one only connected to.
    pub label: String,
    /// What starting it does, in full (the hover text).
    pub command_line: String,
    /// Kognit only connects to it (a `port` and no `command`).
    pub connect_only: bool,
    pub running: bool,
}

/// The servers the project's `kognit.toml` names, with whether each is
/// running now: for the Tools menu's Start rust-analyzer and the like.
pub fn project_servers(root: &Path) -> Vec<ProjectServer> {
    let Ok(root) = root.canonicalize() else {
        return Vec::new();
    };
    let config = crate::workspace::load_project_config(&root);
    config
        .language_servers
        .iter()
        .map(|(name, server)| ProjectServer {
            name: name.clone(),
            label: server.label(),
            command_line: server.command_line(),
            connect_only: !server.has_program(),
            running: running(&root, name, server).is_some(),
        })
        .collect()
}

/// The server the project names for one file, for starting it by itself
/// when the file is opened (`auto_lsp.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileServer {
    /// The project's name for it (`[language_servers.rust]`: "rust").
    pub name: String,
    /// The program, for messages ("rust-analyzer"), or the port.
    pub command: String,
    /// The program and its arguments, as approved: what would run.
    pub command_line: String,
    pub running: bool,
    /// Whether it names a program to start (else it is only connected to).
    pub has_program: bool,
    /// Whether something listens on its port now (false without a port):
    /// then starting it only connects, and runs nothing.
    pub listening: bool,
}

/// The server the project's `kognit.toml` names for `file` (a path inside
/// `root`), if it names one.
pub fn server_of_file(root: &Path, file: &Path) -> Option<FileServer> {
    let root = root.canonicalize().ok()?;
    let file = file.canonicalize().ok()?;
    // Its path inside the project; a file outside it has no server.
    let rel = file.strip_prefix(&root).ok()?;
    let config = crate::workspace::load_project_config(&root);
    let (name, server) = server_for_file(&config.language_servers, rel).ok()?;
    server.validate(name).ok()?;
    let running = running(&root, name, server).is_some();
    Some(FileServer {
        name: name.to_owned(),
        command: server.label(),
        command_line: server.command_line(),
        // Only tried when it is not running: a connection is not free.
        listening: !running && server.port.is_some_and(listening),
        has_program: server.has_program(),
        running,
    })
}

/// Start the project's server `name` (`[language_servers.<name>]`) at the
/// user's word, so the new code editor can ask it while typing. It reads
/// the project first; its row in the Tasks pane shows it.
pub fn start_named(root: &Path, name: &str, tasks: Option<&Tasks>) -> Result<(), String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("cannot resolve the project folder: {e}"))?;
    let config = crate::workspace::load_project_config(&root);
    let server = config
        .language_servers
        .get(name)
        .ok_or_else(|| format!("kognit.toml names no language server `{name}`"))?;
    server.validate(name)?;
    if running(&root, name, server).is_some() {
        return Ok(());
    }
    start(&root, name, server, tasks, Source::User).map(|_| ())
}

/// Stop the servers of every folder but `keep` (all of them, for `None`):
/// called when the open folder changes. Taking a server off the list
/// closes its line of questions, which its task takes as the word to stop.
pub fn stop_for_other_folders(keep: Option<&Path>) {
    let keep = keep.and_then(|root| root.canonicalize().ok());
    SERVERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|entry| Some(&entry.root) == keep.as_ref());
}

/// Stop the servers of one folder (the tests' own, so that tests running
/// side by side do not stop each other's).
#[cfg(test)]
pub fn stop_folder(root: &Path) {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    SERVERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|entry| entry.root != root);
}

/// One question for a language server: what is asked (`kind`) about the
/// thing written at `position` in `file`. `file` must be inside the
/// project; `text` is its text as Kognit has it, which may be newer than
/// the disk's.
///
/// (The `'a` says the struct only borrows the path and the text: it must
/// not outlive them.)
#[derive(Debug, Clone, Copy)]
pub struct Question<'a> {
    pub file: &'a Path,
    pub text: &'a str,
    pub position: SourcePosition,
    pub kind: QueryKind,
}

/// Ask the project's language server one question, and return the answer
/// written out for the agent. `language_id` and `config` are the server
/// the project names for the file (`server_for_file`).
///
/// The caller has had the start approved if one is needed (`needs_start`).
/// `tasks` gives the server its row in the Tasks pane.
pub async fn query(
    root: &Path,
    language_id: &str,
    config: &LanguageServerConfig,
    question: Question<'_>,
    tasks: Option<&Tasks>,
) -> Result<String, String> {
    // Taken apart into the names the rest of the function uses.
    let Question {
        file,
        text,
        position: source_position,
        kind,
    } = question;
    config.validate(language_id)?;
    if text.len() > MAX_DOCUMENT_BYTES {
        return Err(too_large());
    }
    let root = root
        .canonicalize()
        .map_err(|e| format!("cannot resolve workspace folder: {e}"))?;
    let file = file
        .canonicalize()
        .map_err(|e| format!("cannot resolve file: {e}"))?;
    if !file.starts_with(&root) || !file.is_file() {
        return Err("language-server queries are limited to files inside the workspace".into());
    }
    let position = lsp_position(text, source_position.line, source_position.column)?;
    let asks = match running(&root, language_id, config) {
        Some(asks) => asks,
        None => start(&root, language_id, config, tasks, Source::Api)?,
    };
    let (reply, answer) = oneshot::channel();
    let ask = Ask {
        uri: file_uri(&file)?,
        text: text.to_owned(),
        language_id: document_language(&file, language_id).to_owned(),
        position,
        kind,
        reply,
    };
    if asks.send(ask).is_err() {
        return Err("the language server stopped before it could be asked".into());
    }
    match tokio::time::timeout(QUERY_TIMEOUT, answer).await {
        Ok(Ok(Ok(result))) => format_result(&result, &root, kind),
        Ok(Ok(Err(why))) => Err(why),
        // The server's task ended with the question unanswered.
        Ok(Err(_)) => Err(format!(
            "the language server `{}` stopped before answering",
            config.command
        )),
        Err(_) => Err(format!(
            "the language server `{}` gave no answer in {} seconds. If it is still \
             loading the project (its row in the Tasks pane is running), ask again in \
             a moment: it keeps loading, and answers at once when it is ready.",
            config.command,
            QUERY_TIMEOUT.as_secs()
        )),
    }
}

/// The refusal for a file over `MAX_DOCUMENT_BYTES`. (`>> 20` divides by
/// 1024 twice: bytes to MiB.)
pub fn too_large() -> String {
    format!(
        "the document is too large for a language-server query ({} MiB maximum)",
        MAX_DOCUMENT_BYTES >> 20
    )
}

/// What kind of document a file is, as the protocol names kinds. One
/// server often serves several (the TypeScript server reads JavaScript
/// too, and wants to be told which it is getting); for the rest, the name
/// the project gave the server (`[language_servers.rust]`) is the kind.
fn document_language<'a>(file: &Path, configured: &'a str) -> &'a str {
    match file.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        _ => configured,
    }
}

/// How Kognit talks to a server: through the input and output of the
/// program it started, or over a connection to the port it listens on.
enum Link {
    Pipes(ChildStdin, ChildStdout),
    /// The port, connected to once something listens there (at once, if
    /// something already did).
    Port(u16),
}

/// Writing to and reading from a server, whichever the link. (`Box<dyn
/// ...>` lets one field hold either a pipe or half a network connection:
/// different types with the same abilities. `Send` lets it move between
/// the runtime's threads, `Unpin` lets it be used through `&mut`.)
type Writer = Box<dyn AsyncWrite + Unpin + Send>;
type Reader = Box<dyn AsyncRead + Unpin + Send>;

/// Start the server and put it on the list. The process is started
/// directly, never through a shell, with the same clean environment every
/// command of Kognit's gets. A server reached on a port where something
/// already listens is only connected to: nothing is started. `source`
/// says in the Tasks pane who started it: the agent's question, or the
/// user (the Tools menu).
fn start(
    root: &Path,
    language_id: &str,
    config: &LanguageServerConfig,
    tasks: Option<&Tasks>,
    source: Source,
) -> Result<mpsc::UnboundedSender<Ask>, String> {
    let (child, link) = match config.port {
        // Already there (the Godot editor is open): connect, run nothing.
        Some(port) if listening(port) => (None, Link::Port(port)),
        Some(port) if !config.has_program() => {
            return Err(format!(
                "nothing is listening on port {port} for the `{language_id}` language \
                 server. For Godot: open this project in the Godot editor (its language \
                 server listens on the port set in Editor Settings ▸ Network ▸ Language \
                 Server), or give a `command` in kognit.toml that starts it without a \
                 window."
            ))
        }
        _ => {
            let (child, link) = spawn(root, config)?;
            (Some(child), link)
        }
    };
    // On the list of what Kognit is running, so closing Kognit ends it.
    let running = child
        .as_ref()
        .map(|child| crate::shell::Running::note(child.id()));
    // A row in the Tasks pane, with a Stop button.
    let shown = match (&child, config.port) {
        (None, Some(port)) => format!("port {port} (language server: {language_id})"),
        _ => format!("{} (language server: {language_id})", config.command),
    };
    let task = tasks.map(|tasks| {
        let id = tasks.start(&shown, source);
        // It keeps running until stopped: listed with the background ones.
        tasks.mark_background(id);
        (tasks.clone(), id, tasks.stop_signal(id))
    });

    let (asks_tx, asks) = mpsc::unbounded_channel();
    let root_uri = file_uri(root)?;
    let root_name = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("workspace")
        .to_owned();
    let habits = Habits::of(config, root);
    let entry_root = root.to_path_buf();
    let (root, extensions) = (root.to_path_buf(), config.extensions.clone());
    tokio::spawn(async move {
        let (mut stop, row) = match task {
            Some((tasks, id, stop)) => (Some(stop), Some((tasks, id))),
            None => (None, None),
        };
        let mut child = child;
        let how = match open_link(link, &mut child, &mut stop).await {
            Ok((reader, writer)) => {
                // Whole messages from the server, read on a task of its
                // own: reading one is not something that can be dropped
                // half-way and picked up again, which is what waiting on
                // several things at once would do.
                let (message_tx, messages) = mpsc::unbounded_channel();
                tokio::spawn(async move {
                    let mut reader = tokio::io::BufReader::new(reader);
                    loop {
                        let message = read_message(&mut reader).await;
                        let failed = message.is_err();
                        if message_tx.send(message).is_err() || failed {
                            break;
                        }
                    }
                });
                let server = Server {
                    writer,
                    messages,
                    asks,
                    root_uri,
                    root_name,
                    state: Readiness::new(),
                    next_id: 1,
                    pending: HashMap::new(),
                    open: HashMap::new(),
                    queue: VecDeque::new(),
                    habits,
                    root,
                    extensions,
                };
                server.run(stop).await
            }
            Err(how) => {
                // Tell the questions already waiting why no answer comes.
                let mut asks = asks;
                if let State::Failed(why) = &how {
                    while let Ok(ask) = asks.try_recv() {
                        let _ = ask.reply.send(Err(why.clone()));
                    }
                }
                how
            }
        };
        // The process (if Kognit started one), and everything it started.
        // A server only connected to keeps running: it is not Kognit's.
        if let Some(mut child) = child {
            if let Some(pid) = child.id() {
                crate::shell::kill_group(pid);
            }
            let _ = child.kill().await;
        }
        drop(running);
        if let Some((tasks, id)) = row {
            tasks.finish(id, how);
        }
    });
    SERVERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Entry {
            root: entry_root,
            language_id: language_id.to_owned(),
            config: config.clone(),
            asks: asks_tx.clone(),
        });
    Ok(asks_tx)
}

/// Start the server's program, in its own process group. One reached on a
/// port talks over the network, so its output is not read (Godot writes
/// its log there).
fn spawn(root: &Path, config: &LanguageServerConfig) -> Result<(Child, Link), String> {
    let piped = config.port.is_none();
    let io = || if piped { Stdio::piped() } else { Stdio::null() };
    let mut command = Command::new(&config.command);
    command
        .args(&config.args)
        .current_dir(root)
        .stdin(io())
        .stdout(io())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .env_clear()
        .envs(std::env::vars().filter(|(name, _)| !crate::shell::is_secret_name(name)));
    // Its own process group, so that it and whatever it starts (a build
    // script, a proc-macro server) can be ended together.
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command
        .spawn()
        .map_err(|e| format!("could not start language server `{}`: {e}", config.command))?;
    let link = match config.port {
        Some(port) => Link::Port(port),
        None => {
            let stdin = child
                .stdin
                .take()
                .ok_or("language server stdin was not available")?;
            let stdout = child
                .stdout
                .take()
                .ok_or("language server stdout was not available")?;
            Link::Pipes(stdin, stdout)
        }
    };
    Ok((child, link))
}

/// Open the link to the server. Pipes are open already; a port is
/// connected to, waiting, for a server just started, until it listens
/// (Godot first loads the project). `Err` is how the server's row ends.
async fn open_link(
    link: Link,
    child: &mut Option<Child>,
    stop: &mut Option<oneshot::Receiver<()>>,
) -> Result<(Reader, Writer), State> {
    let port = match link {
        Link::Pipes(stdin, stdout) => return Ok((Box::new(stdout), Box::new(stdin))),
        Link::Port(port) => port,
    };
    let until = Instant::now() + PORT_TIMEOUT;
    loop {
        if let Ok(stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
            // Two halves, one to read and one to write, used apart.
            let (reader, writer) = stream.into_split();
            return Ok((Box::new(reader), Box::new(writer)));
        }
        match child.as_mut() {
            // Something listened a moment ago and has gone.
            None => return Err(State::Failed(format!("nothing listens on port {port}"))),
            // The program it waits for has ended: it will not listen now.
            Some(child) => {
                if let Ok(Some(status)) = child.try_wait() {
                    return Err(State::Failed(format!(
                        "the language server ended ({status}) before it listened on port {port}"
                    )));
                }
            }
        }
        if Instant::now() >= until {
            return Err(State::Failed(format!(
                "the language server did not listen on port {port} in {} seconds",
                PORT_TIMEOUT.as_secs()
            )));
        }
        tokio::select! {
            _ = wait_for(stop) => return Err(State::Stopped),
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }
}

/// What is known of whether a server has finished loading the project.
///
/// Servers say it in two ways. Most report each piece of work as it
/// starts and ends (`$/progress`): loading, building, indexing. Some
/// (rust-analyzer) also say outright when nothing is left to do
/// (`experimental/serverStatus`). One that says neither is taken to
/// answer only when it can (the TypeScript server does), after a moment
/// in which it could have spoken up.
struct Readiness {
    started: Instant,
    /// The pieces of work reported as begun and not yet ended.
    in_progress: HashSet<String>,
    /// When a piece of work last began or ended.
    last_change: Instant,
    /// The server's own word on being idle, if it gives one.
    quiescent: Option<bool>,
}

impl Readiness {
    fn new() -> Readiness {
        Readiness {
            started: Instant::now(),
            in_progress: HashSet::new(),
            last_change: Instant::now(),
            quiescent: None,
        }
    }

    /// Take in a notification from the server, if it is about its work.
    fn note(&mut self, method: &str, params: &Value) {
        match method {
            "$/progress" => {
                // A token is a string or a number; as text either will do.
                let token = params["token"].to_string();
                match params["value"]["kind"].as_str() {
                    Some("begin") => {
                        self.in_progress.insert(token);
                    }
                    Some("end") => {
                        self.in_progress.remove(&token);
                    }
                    _ => return, // a report in between: nothing changes
                }
                self.last_change = Instant::now();
            }
            "experimental/serverStatus" => {
                self.quiescent = params["quiescent"].as_bool();
                self.last_change = Instant::now();
            }
            _ => {}
        }
    }

    /// Whether a question put now would get a true answer. `now` is
    /// passed in so that a test can say what time it is.
    fn ready(&self, now: Instant) -> bool {
        now.duration_since(self.started) >= EARLIEST_READY
            && self.in_progress.is_empty()
            && self.quiescent != Some(false)
            && now.duration_since(self.last_change) >= SETTLE
    }
}

/// A running server, as its own task holds it.
struct Server {
    writer: Writer,
    messages: mpsc::UnboundedReceiver<Result<Value, String>>,
    asks: mpsc::UnboundedReceiver<Ask>,
    root_uri: String,
    root_name: String,
    state: Readiness,
    next_id: u64,
    /// Questions sent to the server and not yet answered: the request's
    /// number, and where the answer goes.
    pending: HashMap<u64, oneshot::Sender<Result<Value, String>>>,
    /// The documents the server has been given, by their address.
    open: HashMap<String, Shown>,
    /// Questions waiting for the server to be ready.
    queue: VecDeque<Ask>,
    habits: Habits,
    /// The project folder and the endings of the files this server
    /// reads, for showing it the project's files.
    root: PathBuf,
    extensions: Vec<String>,
}

/// A document the server has been given. For the server, an open
/// document is what its client says it is, not what is on disk: so one
/// that Kognit opened has to be kept up to date by Kognit.
struct Shown {
    version: i64,
    text: String,
    /// For a file shown from disk: its path, and its size and time when
    /// it was read, to notice that it has changed without reading it.
    disk: Option<(PathBuf, u64, Option<std::time::SystemTime>)>,
}

impl Server {
    /// Serve questions until told to stop, the server ends, or nobody has
    /// asked for a long while. Returns how it ended, for the Tasks pane.
    async fn run(mut self, mut stop: Option<oneshot::Receiver<()>>) -> State {
        if let Err(why) = self.initialize().await {
            let why = format!("the language server did not start properly: {why}");
            self.fail_everything(&why);
            return State::Failed(why);
        }
        let mut last_asked = Instant::now();
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        let how = loop {
            // Whichever comes first: a message from the server, a
            // question, Stop, or the clock (which is what lets a queued
            // question go out once the server has settled).
            tokio::select! {
                message = self.messages.recv() => match message {
                    Some(Ok(message)) => {
                        if let Err(why) = self.take_in(message).await {
                            break State::Failed(why);
                        }
                    }
                    // Its output closed, or sent something unreadable.
                    Some(Err(why)) => break State::Failed(why),
                    None => break State::Exited(None),
                },
                ask = self.asks.recv() => match ask {
                    Some(ask) => {
                        last_asked = Instant::now();
                        self.queue.push_back(ask);
                    }
                    // Taken off the list: another folder was opened.
                    None => break State::Ended,
                },
                _ = wait_for(&mut stop) => break State::Stopped,
                _ = tick.tick() => {
                    let idle = self.queue.is_empty() && self.pending.is_empty();
                    if idle && last_asked.elapsed() >= IDLE_LIMIT {
                        break State::Ended;
                    }
                }
            }
            while self.state.ready(Instant::now()) {
                let Some(ask) = self.queue.pop_front() else {
                    break;
                };
                if let Err(why) = self.put(ask).await {
                    self.fail_everything(&why);
                    return State::Failed(why);
                }
            }
        };
        self.fail_everything("the language server was stopped");
        how
    }

    /// The opening exchange: say what Kognit can do, hear what the server
    /// can, and tell it to begin.
    async fn initialize(&mut self) -> Result<(), String> {
        let params = json!({
            "processId": std::process::id(),
            "rootUri": self.root_uri,
            // The old way of saying it, which Godot reads first.
            "rootPath": self.root.display().to_string(),
            "workspaceFolders": [{ "uri": self.root_uri, "name": self.root_name }],
            "capabilities": {
                "textDocument": {
                    "synchronization": { "dynamicRegistration": false },
                    "definition": { "dynamicRegistration": false, "linkSupport": true },
                    "references": { "dynamicRegistration": false },
                    // Plain insert text: the new editor has no snippets.
                    "completion": {
                        "dynamicRegistration": false,
                        "completionItem": { "snippetSupport": false }
                    },
                    "hover": {
                        "dynamicRegistration": false,
                        "contentFormat": ["plaintext", "markdown"]
                    }
                },
                // "Tell me when you are working": what readiness is read from.
                                "window": { "workDoneProgress": true },
                "experimental": { "serverStatusNotification": true }
            },
            "initializationOptions": self.habits.initialization_options,
            "trace": "off"
        });
        let id = self.next_id;
        self.next_id += 1;
        write_message(
            &mut self.writer,
            &json!({ "jsonrpc": "2.0", "id": id, "method": "initialize", "params": params }),
        )
        .await?;
        let answered = async {
            loop {
                let message = match self.messages.recv().await {
                    Some(message) => message?,
                    None => return Err("it closed its output".to_owned()),
                };
                if let Some(theirs) = other_project(&message, &self.root) {
                    return Err(format!(
                        "it has another project open ({theirs}), not this one. For \
                         Godot: open this project in the Godot editor, or close the \
                         other one."
                    ));
                }
                if message.get("id") == Some(&json!(id)) && message.get("method").is_none() {
                    return match message.get("error") {
                        Some(_) => Err(rpc_error(&message)),
                        None => Ok(()),
                    };
                }
                answer_server(&mut self.writer, &message).await?;
            }
        };
        match tokio::time::timeout(START_TIMEOUT, answered).await {
            Ok(result) => result?,
            Err(_) => {
                return Err(format!(
                    "no answer to `initialize` in {} seconds",
                    START_TIMEOUT.as_secs()
                ))
            }
        }
        notify(&mut self.writer, "initialized", json!({})).await?;
        // Counted from here: this is when the server starts loading.
        self.state = Readiness::new();
        Ok(())
    }

    /// One message from the server: an answer to a question, a question
    /// of its own, or news of its work.
    async fn take_in(&mut self, message: Value) -> Result<(), String> {
        let is_request_or_news = message.get("method").is_some();
        if !is_request_or_news {
            // An answer: hand it to whoever asked.
            if let Some(reply) = message["id"]
                .as_u64()
                .and_then(|id| self.pending.remove(&id))
            {
                let answer = match message.get("error") {
                    Some(_) => Err(rpc_error(&message)),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
                // The asker may have given up waiting; nothing to do then.
                let _ = reply.send(answer);
            }
            return Ok(());
        }
        if message.get("id").is_none() {
            let method = message["method"].as_str().unwrap_or_default();
            self.state.note(method, &message["params"]);
            return Ok(());
        }
        answer_server(&mut self.writer, &message).await
    }

    /// Put a question to the server. If the server first had to be told
    /// of new text (the file asked about, or project files that changed
    /// on disk), the question goes back to the front of the queue and is
    /// put once the server has taken that in.
    async fn put(&mut self, ask: Ask) -> Result<(), String> {
        let mut told = self
            .show(&ask.uri, &ask.language_id, &ask.text, None)
            .await?;
        if self.habits.open_files {
            told |= self.show_project_files(&ask.uri).await?;
        }
        if told && !ask.kind.interactive() {
            // The server has reading to do: let `ready` say when.
            self.state.last_change = Instant::now();
            self.queue.push_front(ask);
            return Ok(());
        }
        let mut params = json!({
            "textDocument": { "uri": ask.uri },
            "position": ask.position,
        });
        if ask.kind == QueryKind::References {
            params["context"] = json!({ "includeDeclaration": true });
        }
        let id = self.next_id;
        self.next_id += 1;
        write_message(
            &mut self.writer,
            &json!({ "jsonrpc": "2.0", "id": id, "method": ask.kind.method(), "params": params }),
        )
        .await?;
        self.pending.insert(id, ask.reply);
        Ok(())
    }

    /// Make sure the server has this text for the document at `uri`:
    /// open it if it is new to the server, send the text again if it has
    /// changed. Returns whether anything was sent.
    async fn show(
        &mut self,
        uri: &str,
        language_id: &str,
        text: &str,
        disk: Option<(PathBuf, u64, Option<std::time::SystemTime>)>,
    ) -> Result<bool, String> {
        match self.open.get_mut(uri) {
            None => {
                notify(
                    &mut self.writer,
                    "textDocument/didOpen",
                    json!({ "textDocument": {
                        "uri": uri, "languageId": language_id, "version": 1, "text": text,
                    }}),
                )
                .await?;
                let shown = Shown {
                    version: 1,
                    text: text.to_owned(),
                    disk,
                };
                self.open.insert(uri.to_owned(), shown);
                Ok(true)
            }
            Some(shown) => {
                if disk.is_some() {
                    shown.disk = disk;
                }
                if shown.text == text {
                    return Ok(false);
                }
                shown.version += 1;
                shown.text = text.to_owned();
                notify(
                    &mut self.writer,
                    "textDocument/didChange",
                    json!({
                        "textDocument": { "uri": uri, "version": shown.version },
                        // The whole text: simpler than saying what changed.
                        "contentChanges": [{ "text": text }],
                    }),
                )
                .await?;
                Ok(true)
            }
        }
    }

    /// Show the server every file of the project that it reads (those
    /// with its extensions), and bring up to date the ones shown before
    /// that have changed on disk since. `asked` is the document being
    /// asked about, whose text Kognit has given itself (it may be
    /// unsaved) and is left alone. Returns whether anything was sent.
    async fn show_project_files(&mut self, asked: &str) -> Result<bool, String> {
        let mut told = false;
        let mut bytes = 0u64;
        let mut files = 0usize;
        for path in crate::codemap::project_files(&self.root) {
            let ending = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !self
                .extensions
                .iter()
                .any(|e| e.eq_ignore_ascii_case(ending))
            {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            // One huge file (a bundled library) is not worth the room.
            if meta.len() > 1024 * 1024 {
                continue;
            }
            files += 1;
            bytes += meta.len();
            if files > MAX_SHOWN_FILES || bytes > MAX_SHOWN_BYTES {
                break;
            }
            let Ok(uri) = file_uri(&path) else {
                continue;
            };
            if uri == asked {
                continue;
            }
            let stamp = (path.clone(), meta.len(), meta.modified().ok());
            // Shown before and not touched since: nothing to read.
            let unchanged = self
                .open
                .get(&uri)
                .is_some_and(|shown| shown.disk.as_ref() == Some(&stamp));
            if unchanged {
                continue;
            }
            // Not text: not something this server reads.
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let language = document_language(&path, "plaintext").to_owned();
            told |= self.show(&uri, &language, &text, Some(stamp)).await?;
        }
        Ok(told)
    }

    /// Tell everyone still waiting that no answer is coming.
    fn fail_everything(&mut self, why: &str) {
        for (_, reply) in self.pending.drain() {
            let _ = reply.send(Err(why.to_owned()));
        }
        for ask in self.queue.drain(..) {
            let _ = ask.reply.send(Err(why.to_owned()));
        }
        // And the questions sent that it has not taken in yet.
        while let Ok(ask) = self.asks.try_recv() {
            let _ = ask.reply.send(Err(why.to_owned()));
        }
    }
}

/// The folder a server says it has open, if that is not `root`. Godot's
/// GDScript server serves the one project its editor has open, whatever
/// it is asked about, and says which as it starts
/// (`gdscript_client/changeWorkspace`): answers about another project's
/// files would be wrong, so that is an error rather than a server.
fn other_project(message: &Value, root: &Path) -> Option<String> {
    if message["method"] != "gdscript_client/changeWorkspace" {
        return None;
    }
    let theirs = message["params"]["path"].as_str()?;
    // Both written out in full (links and `..` resolved) to compare.
    let same = Path::new(theirs)
        .canonicalize()
        .is_ok_and(|theirs| theirs == root);
    (!same).then(|| theirs.to_owned())
}

/// Wait for Stop from the Tasks pane; for ever, if there is no row to
/// press it in.
async fn wait_for(stop: &mut Option<oneshot::Receiver<()>>) {
    match stop {
        Some(stop) => {
            let _ = stop.await;
        }
        None => std::future::pending().await,
    }
}

/// Answer a request the server makes of its client. Kognit only asks
/// questions: it has no settings to give, registers nothing, and applies
/// no edits. A notification (no `id`) needs no answer.
async fn answer_server<W>(writer: &mut W, message: &Value) -> Result<(), String>
where
    W: AsyncWrite + Unpin,
{
    let (Some(id), Some(method)) = (message.get("id"), message["method"].as_str()) else {
        return Ok(());
    };
    let result = match method {
        // One "no setting" per setting asked for.
        "workspace/configuration" => Value::Array(
            message["params"]["items"]
                .as_array()
                .map(|items| vec![Value::Null; items.len()])
                .unwrap_or_default(),
        ),
        "workspace/workspaceFolders" => json!([]),
        "window/workDoneProgress/create"
        | "client/registerCapability"
        | "client/unregisterCapability"
        | "window/showMessageRequest" => Value::Null,
        "workspace/applyEdit" => json!({
            "applied": false,
            "failureReason": "Kognit's language-server client only asks questions"
        }),
        _ => {
            return write_message(
                writer,
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": "unsupported client request" }
                }),
            )
            .await;
        }
    };
    write_message(
        writer,
        &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
    )
    .await
}

fn lsp_position(text: &str, line: usize, column: usize) -> Result<Value, String> {
    if line == 0 || column == 0 {
        return Err("line and column are one-based and must be at least 1".into());
    }
    let Some(line_text) = text.split('\n').nth(line - 1) else {
        return Err(format!("line {line} is past the end of the document"));
    };
    let line_text = line_text.strip_suffix('\r').unwrap_or(line_text);
    let utf16_len = line_text.encode_utf16().count();
    if column - 1 > utf16_len {
        return Err(format!(
            "column {column} is past the end of line {line} ({} UTF-16 columns)",
            utf16_len + 1
        ));
    }
    Ok(json!({ "line": line - 1, "character": column - 1 }))
}

fn file_uri(path: &Path) -> Result<String, String> {
    url::Url::from_file_path(path)
        .map(|uri| uri.to_string())
        .map_err(|_| format!("cannot make an LSP file URI for {}", path.display()))
}

async fn notify<W>(writer: &mut W, method: &str, params: Value) -> Result<(), String>
where
    W: AsyncWrite + Unpin,
{
    write_message(
        writer,
        &json!({ "jsonrpc": "2.0", "method": method, "params": params }),
    )
    .await
}

async fn write_message<W>(writer: &mut W, message: &Value) -> Result<(), String>
where
    W: AsyncWrite + Unpin,
{
    let body = serde_json::to_vec(message).map_err(|e| e.to_string())?;
    if body.len() > MAX_MESSAGE_BYTES {
        return Err(format!(
            "language-server request exceeds the {} MiB limit",
            MAX_MESSAGE_BYTES >> 20
        ));
    }
    writer
        .write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())
        .await
        .map_err(|e| format!("could not write to language server: {e}"))?;
    writer
        .write_all(&body)
        .await
        .map_err(|e| format!("could not write to language server: {e}"))?;
    writer
        .flush()
        .await
        .map_err(|e| format!("could not flush language-server request: {e}"))
}

async fn read_message<R>(reader: &mut R) -> Result<Value, String>
where
    R: AsyncBufRead + Unpin,
{
    let mut content_length = None;
    let mut header_bytes = 0usize;
    loop {
        let mut line = Vec::new();
        let read = reader
            .read_until(b'\n', &mut line)
            .await
            .map_err(|e| format!("could not read language-server response: {e}"))?;
        if read == 0 {
            return Err("language server closed its output before replying".into());
        }
        header_bytes += read;
        if header_bytes > 8192 {
            return Err("language server response headers exceed 8 KiB".into());
        }
        if line == b"\r\n" || line == b"\n" {
            break;
        }
        if let Some(separator) = line.iter().position(|byte| *byte == b':') {
            let (name, value) = (&line[..separator], &line[separator + 1..]);
            if name.eq_ignore_ascii_case(b"content-length") {
                let value = std::str::from_utf8(value)
                    .map_err(|_| "language server sent an invalid Content-Length".to_owned())?
                    .trim();
                content_length =
                    Some(value.parse::<usize>().map_err(|_| {
                        "language server sent an invalid Content-Length".to_owned()
                    })?);
            }
        }
    }
    let length = content_length
        .ok_or_else(|| "language server response did not include Content-Length".to_owned())?;
    if length > MAX_MESSAGE_BYTES {
        return Err(format!(
            "language-server response exceeds the {} MiB limit",
            MAX_MESSAGE_BYTES >> 20
        ));
    }
    let mut body = vec![0; length];
    reader
        .read_exact(&mut body)
        .await
        .map_err(|e| format!("could not read language-server response body: {e}"))?;
    serde_json::from_slice(&body).map_err(|e| format!("language server returned invalid JSON: {e}"))
}

fn rpc_error(response: &Value) -> String {
    let error = &response["error"];
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unknown JSON-RPC error");
    format!("language server error: {message}")
}

/// The answer written out for the agent: one location per line, with the
/// line of code it points at.
fn format_result(result: &Value, root: &Path, kind: QueryKind) -> Result<String, String> {
    let nothing = || match kind {
        QueryKind::Definition => "The language server found no definition.".to_owned(),
        QueryKind::References => "The language server found no references.".to_owned(),
        // The editor reads these answers itself (`lsp_assist.rs`).
        QueryKind::Completion | QueryKind::Hover => "The language server found nothing.".to_owned(),
    };
    if result.is_null() || result.as_array().is_some_and(Vec::is_empty) {
        return Ok(nothing());
    }
    let locations = if let Some(items) = result.as_array() {
        items.iter().collect::<Vec<_>>()
    } else if result.is_object() {
        vec![result]
    } else {
        return Err(format!(
            "language server returned an unsupported {} result",
            kind.label()
        ));
    };

    // Every location once, as (path, line, column), with the path from
    // the project folder when the file is inside it.
    let mut seen = HashSet::new();
    let mut found: Vec<(PathBuf, u64, u64)> = Vec::new();
    for location in locations {
        let uri = location
            .get("uri")
            .or_else(|| location.get("targetUri"))
            .and_then(Value::as_str)
            .ok_or_else(|| "language server returned a location without a URI".to_owned())?;
        let range = location
            .get("range")
            .or_else(|| location.get("targetSelectionRange"))
            .or_else(|| location.get("targetRange"))
            .and_then(|value| value.get("start"))
            .ok_or_else(|| "language server returned a location without a range".to_owned())?;
        let line = range
            .get("line")
            .and_then(Value::as_u64)
            .and_then(|line| line.checked_add(1))
            .ok_or_else(|| "language server returned an invalid location line".to_owned())?;
        let column = range
            .get("character")
            .and_then(Value::as_u64)
            .and_then(|column| column.checked_add(1))
            .ok_or_else(|| "language server returned an invalid location column".to_owned())?;
        let path = url::Url::parse(uri)
            .ok()
            .and_then(|uri| uri.to_file_path().ok())
            .ok_or_else(|| "language server returned a non-file location".to_owned())?;
        // A file that is gone, or cannot be resolved, is shown as named.
        let canonical = path.canonicalize().unwrap_or(path);
        if seen.insert((canonical.clone(), line, column)) {
            found.push((canonical, line, column));
        }
    }
    if found.is_empty() {
        return Ok(nothing());
    }
    let shown_path = |path: &Path| match path.strip_prefix(root) {
        Ok(relative) => relative.display().to_string(),
        Err(_) => path.display().to_string(),
    };
    let mut output = Vec::new();
    if kind == QueryKind::References {
        // How many, and where: first, so that a long list cut short still
        // says which files it did not get to.
        let mut per_file: Vec<(String, usize)> = Vec::new();
        for (path, _, _) in &found {
            let name = shown_path(path);
            match per_file.iter_mut().find(|(file, _)| *file == name) {
                Some((_, count)) => *count += 1,
                None => per_file.push((name, 1)),
            }
        }
        output.push(format!(
            "{} reference(s) in {} file(s), the definition included:",
            found.len(),
            per_file.len()
        ));
        if found.len() > MAX_RESULTS {
            for (file, count) in per_file.iter().take(60) {
                output.push(format!("  {file}: {count}"));
            }
            if per_file.len() > 60 {
                output.push(format!("  (and {} more files)", per_file.len() - 60));
            }
            output.push(format!("The first {MAX_RESULTS}:"));
        }
    }
    // The lines of each file a location is in, read once.
    let mut texts: HashMap<PathBuf, Vec<String>> = HashMap::new();
    for (path, line, column) in found.iter().take(MAX_RESULTS) {
        output.push(if path.starts_with(root) {
            // With the line it points at, so the agent need not open
            // every file to see what each use is.
            let lines = texts.entry(path.clone()).or_insert_with(|| {
                std::fs::read_to_string(path)
                    .map(|text| text.lines().map(str::to_owned).collect())
                    .unwrap_or_default()
            });
            let code = lines.get(*line as usize - 1).map_or("", |text| text.trim());
            let code: String = code.chars().take(160).collect();
            format!("{}:{line}:{column}: {code}", shown_path(path))
        } else {
            // Outside the project: a dependency, or the standard library.
            // Where it is says something; its text is not Kognit's to show.
            format!("{}:{line}:{column} (outside the project)", shown_path(path))
        });
    }
    Ok(output.join("\n"))
}

/// The 1-based column at which `name` stands on line `line` of `text`, as
/// a word of its own. For an agent that knows the name it means and the
/// line it saw it on, which is what it usually knows. Counted the way the
/// protocol counts columns (UTF-16 units), like `lsp_position`.
pub fn column_of(text: &str, line: usize, name: &str) -> Result<usize, String> {
    let Some(line_text) = line.checked_sub(1).and_then(|i| text.split('\n').nth(i)) else {
        return Err(format!("line {line} is past the end of the document"));
    };
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut from = 0;
    while let Some(found) = line_text[from..].find(name) {
        let at = from + found;
        let end = at + name.len();
        // Not inside a longer name: `load` in `reload` is not it.
        let before = line_text[..at].chars().next_back().is_some_and(is_word);
        let after = line_text[end..].chars().next().is_some_and(is_word);
        if !before && !after {
            return Ok(line_text[..at].encode_utf16().count() + 1);
        }
        from = end;
    }
    Err(format!(
        "`{name}` is not on line {line}, which reads: {}",
        line_text.trim()
    ))
}

/// Choose the uniquely configured server for a file extension. Ambiguous
/// mappings fail closed rather than silently querying the wrong server.
pub fn server_for_file<'a>(
    servers: &'a std::collections::BTreeMap<String, LanguageServerConfig>,
    path: &Path,
) -> Result<(&'a str, &'a LanguageServerConfig), String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| "file has no configured language-server extension".to_owned())?;
    let matches: Vec<_> = servers
        .iter()
        .filter(|(_, server)| {
            server
                .extensions
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(&extension))
        })
        .collect();
    match matches.as_slice() {
        [(language_id, server)] => Ok((language_id.as_str(), *server)),
        [] => Err(format!(
            "no language server is configured for `.{extension}`. Add a `[language_servers.<id>]` entry to kognit.toml; Kognit does not guess or emulate semantic results."
        )),
        _ => Err(format!(
            "more than one language server is configured for `.{extension}`; make the extension mapping unique"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A port nothing listens on: the system picks a free one, and it is
    /// let go at once.
    fn free_port() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    fn fake_server() -> String {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/fake-lsp.py")
            .canonicalize()
            .unwrap()
            .display()
            .to_string()
    }

    /// A project with a `.gd` file and this `kognit.toml` server table.
    fn gd_project(name: &str, server: &str) -> (PathBuf, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("kognit-lsp-port-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        set_server(&dir, server);
        let file = dir.join("main.gd");
        std::fs::write(&file, "func reload_all():\n\tpass\n").unwrap();
        (dir, file)
    }

    /// The fake server listening on a port, as the Godot editor would
    /// be: started here, not by Kognit. Ended when dropped, so a failed
    /// test does not leave it running.
    struct Editor(std::process::Child);

    impl Drop for Editor {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// "The Godot editor" with `project` open, on a port the system
    /// picks (a port chosen here and let go could be taken by another
    /// test before the server listens on it). Returns it and its port.
    fn godot_like(project: &Path) -> (Editor, u16) {
        use std::io::BufRead as _;
        let mut child = std::process::Command::new("python3")
            .arg(fake_server())
            .args(["--port", "0", "--project"])
            .arg(project)
            // It prints its port, then nothing: read here, then closed.
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let stdout = child.stdout.take().unwrap();
        std::io::BufReader::new(stdout)
            .read_line(&mut line)
            .unwrap();
        let port = line.trim().parse().expect("the fake server's port");
        (Editor(child), port)
    }

    /// The project's server table, as `kognit.toml` gives it.
    fn set_server(dir: &Path, server: &str) {
        let toml = format!("[language_servers.gdscript]\nextensions = [\"gd\"]\n{server}");
        std::fs::write(dir.join(crate::workspace::PROJECT_CONFIG), toml).unwrap();
    }

    fn wait_until(mut done: impl FnMut() -> bool, what: &str) {
        let until = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < until, "waited 10 s for {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Hover over `reload_all` in the project's file, through `Live` (what
    /// the new code editor asks).
    fn hover(runtime: &tokio::runtime::Runtime, dir: &Path, file: &Path) -> Result<Value, String> {
        let live = Live::for_file(dir, file).expect("the project names a server for .gd");
        let text = std::fs::read_to_string(file).unwrap();
        let answer = live
            .ask(text, 0, 7, QueryKind::Hover)
            .ok_or("no server running")?;
        // The timer is made inside the runtime (`async`): it needs its clock.
        runtime
            .block_on(async { tokio::time::timeout(Duration::from_secs(10), answer).await })
            .map_err(|_| "no answer in 10 s".to_owned())?
            .map_err(|_| "the server's task ended".to_owned())?
    }

    #[test]
    fn a_server_on_a_port_is_connected_to_and_left_running() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let port = free_port();
        let (dir, file) = gd_project("connect", &format!("port = {port}\n"));
        // Nothing there yet: no program to start, so a clear refusal.
        let refused = {
            let _inside = runtime.enter();
            start_named(&dir, "gdscript", None).unwrap_err()
        };
        assert!(
            refused.contains(&format!("nothing is listening on port {port}")),
            "{refused}"
        );
        let named = server_of_file(&dir, &file).unwrap();
        assert!(!named.has_program && !named.listening);

        // "The Godot editor" opens the project, on a port of its own.
        let (editor, port) = godot_like(&dir);
        set_server(&dir, &format!("port = {port}\n"));
        // Connecting runs nothing: no card for the agent.
        assert!(!needs_start(&dir, "main.gd"));
        let listed = &project_servers(&dir)[0];
        assert!(listed.connect_only && !listed.running);
        assert_eq!(listed.label, format!("port {port}"));
        assert!(server_of_file(&dir, &file).unwrap().listening);
        {
            let _inside = runtime.enter();
            start_named(&dir, "gdscript", None).unwrap();
        }
        let answer = hover(&runtime, &dir, &file).unwrap();
        assert!(answer.to_string().contains("fn reload_all()"), "{answer}");

        // Kognit lets go; the editor's server is not Kognit's to stop.
        stop_folder(&dir);
        std::thread::sleep(Duration::from_millis(300));
        assert!(listening(port), "the editor's server keeps running");
        drop(editor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_server_started_for_its_port_is_waited_for_and_stopped() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let port = free_port();
        let server = format!(
            "port = {port}\ncommand = \"python3\"\nargs = [{:?}, \"--port\", \"{port}\"]\n",
            fake_server()
        );
        let (dir, file) = gd_project("start", &server);
        // Nothing listens, so a question would run the program: a card.
        assert!(needs_start(&dir, "main.gd"));
        let named = server_of_file(&dir, &file).unwrap();
        assert!(named.has_program && !named.listening);
        assert!(
            named.command_line.contains("--port"),
            "{}",
            named.command_line
        );
        {
            let _inside = runtime.enter();
            start_named(&dir, "gdscript", None).unwrap();
        }
        // The question waits while the program opens its port.
        let answer = hover(&runtime, &dir, &file).unwrap();
        assert!(answer.to_string().contains("fn reload_all()"), "{answer}");
        // Kognit started it, so Kognit stops it.
        stop_folder(&dir);
        wait_until(|| !listening(port), "the started server to end");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_server_with_another_project_open_is_refused() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (dir, file) = gd_project("mine", "");
        let (other, _) = gd_project("theirs", "");
        let (_editor, port) = godot_like(&other);
        set_server(&dir, &format!("port = {port}\n"));
        {
            let _inside = runtime.enter();
            start_named(&dir, "gdscript", None).unwrap();
        }
        let why = hover(&runtime, &dir, &file).unwrap_err();
        assert!(why.contains("another project open"), "{why}");
        assert!(why.contains(&other.display().to_string()), "{why}");
        stop_folder(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn a_large_script_can_be_asked_from() {
        // OFR's game_state.gd is 1.24 MB; the first limit was 1 MiB.
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (dir, file) = gd_project("large", "");
        let mut text = String::from("func reload_all():\n\tpass\n");
        while text.len() < 1_500_000 {
            text.push_str("\t# \"quoted\" and indented, as a long script is\n");
        }
        std::fs::write(&file, &text).unwrap();
        let (_editor, port) = godot_like(&dir);
        set_server(&dir, &format!("port = {port}\n"));
        let config = crate::workspace::load_project_config(&dir);
        let (language_id, server) = server_for_file(&config.language_servers, &file).unwrap();
        let ask = |text: &str| {
            let question = Question {
                file: &file,
                text,
                position: SourcePosition { line: 1, column: 6 },
                kind: QueryKind::Definition,
            };
            runtime.block_on(query(&dir, language_id, server, question, None))
        };
        // The fake knows no definitions: an answer, not a refusal.
        let answer = ask(&text);
        assert!(answer.is_ok(), "{answer:?}");
        // Past the limit, refused before anything is sent.
        let huge = "x".repeat(MAX_DOCUMENT_BYTES + 1);
        assert_eq!(ask(&huge).unwrap_err(), too_large());
        stop_folder(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_server_is_a_command_or_a_port() {
        let port_only = LanguageServerConfig {
            port: Some(6005),
            extensions: vec!["gd".into()],
            ..Default::default()
        };
        assert!(port_only.validate("gdscript").is_ok());
        assert_eq!(port_only.command_line(), "connect to port 6005");
        assert_eq!(port_only.label(), "port 6005");
        let neither = LanguageServerConfig {
            port: None,
            ..port_only.clone()
        };
        assert!(neither.validate("gdscript").is_err());
        let system_port = LanguageServerConfig {
            port: Some(80),
            ..port_only.clone()
        };
        assert!(system_port.validate("gdscript").is_err());
        let both = LanguageServerConfig {
            command: "godot".into(),
            args: vec!["--headless".into(), "--lsp-port".into(), "6005".into()],
            ..port_only
        };
        assert!(both.validate("gdscript").is_ok());
        assert_eq!(both.command_line(), "godot --headless --lsp-port 6005");
        // As kognit.toml writes it: `command` may be left out.
        let read: crate::workspace::ProjectConfig =
            toml::from_str("[language_servers.gdscript]\nport = 6005\nextensions = [\"gd\"]\n")
                .unwrap();
        assert_eq!(read.language_servers["gdscript"].port, Some(6005));
    }

    #[test]
    fn positions_are_one_based_and_use_lsp_utf16_columns() {
        assert_eq!(
            lsp_position("a🦀b\n", 1, 4).unwrap(),
            json!({ "line": 0, "character": 3 })
        );
        assert!(lsp_position("abc", 0, 1).is_err());
        assert!(lsp_position("abc", 1, 5).is_err());
        assert!(lsp_position("abc", 2, 1).is_err());
    }

    #[test]
    fn a_name_on_a_line_gives_its_column() {
        let text = "fn main() {\n    let reload = load(reload_all());\n}\n";
        // The word of its own, not the one inside `reload`.
        assert_eq!(column_of(text, 2, "load").unwrap(), 18);
        assert_eq!(column_of(text, 2, "reload").unwrap(), 9);
        assert_eq!(column_of(text, 1, "main").unwrap(), 4);
        // Counted as the protocol counts: the crab is two units wide.
        assert_eq!(column_of("a🦀 b", 1, "b").unwrap(), 5);
        let missing = column_of(text, 2, "save").unwrap_err();
        assert!(missing.contains("not on line 2"), "{missing}");
        assert!(column_of(text, 9, "main").is_err());
    }

    #[test]
    fn a_server_is_ready_when_its_work_has_ended_and_stayed_ended() {
        let mut state = Readiness::new();
        let start = state.started;
        let at = |ms: u64| start + Duration::from_millis(ms);
        // Too soon: it has not had time to say it is busy.
        assert!(!state.ready(at(100)));
        // One that never says anything is ready after that moment.
        assert!(state.ready(at(2_000)));
        // It began loading: not ready while that goes on.
        state.note(
            "$/progress",
            &json!({ "token": "load", "value": { "kind": "begin" } }),
        );
        state.last_change = at(200);
        assert!(!state.ready(at(5_000)));
        state.note(
            "$/progress",
            &json!({ "token": "load", "value": { "kind": "report" } }),
        );
        assert!(!state.ready(at(6_000)));
        // It ended: ready once it has stayed quiet for a moment, in case
        // the next job is about to begin.
        state.note(
            "$/progress",
            &json!({ "token": "load", "value": { "kind": "end" } }),
        );
        state.last_change = at(7_000);
        assert!(!state.ready(at(7_100)));
        assert!(state.ready(at(7_600)));
        // A server that says outright it still has work is believed.
        state.note("experimental/serverStatus", &json!({ "quiescent": false }));
        state.last_change = at(8_000);
        assert!(!state.ready(at(20_000)));
        state.note("experimental/serverStatus", &json!({ "quiescent": true }));
        state.last_change = at(21_000);
        assert!(state.ready(at(21_600)));
    }

    #[test]
    fn the_typescript_servers_habits_are_known_and_a_project_can_overrule_them() {
        let dir = std::env::temp_dir().join(format!("kognit-lsp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let typescript = LanguageServerConfig {
            command: "/usr/bin/typescript-language-server".into(),
            args: vec!["--stdio".into()],
            extensions: vec!["js".into()],
            ..LanguageServerConfig::default()
        };
        // No project file: wait for real answers, and show it the files.
        let habits = Habits::of(&typescript, &dir);
        assert_eq!(
            habits.initialization_options,
            Some(json!({ "tsserver": { "useSyntaxServer": "never" } }))
        );
        assert!(habits.open_files);
        // A project that says what belongs to it needs no showing.
        std::fs::write(dir.join("jsconfig.json"), "{}").unwrap();
        assert!(!Habits::of(&typescript, &dir).open_files);
        // The project's own word wins, both ways.
        let own: LanguageServerConfig = toml::from_str(
            "command = \"typescript-language-server\"\nextensions = [\"js\"]\n\
             open_files = true\n[initialization_options]\nhostInfo = \"kognit\"\n",
        )
        .unwrap();
        let habits = Habits::of(&own, &dir);
        assert!(habits.open_files);
        assert_eq!(
            habits.initialization_options,
            Some(json!({ "hostInfo": "kognit" }))
        );
        // Another server: nothing special is known, nothing is done.
        let rust = LanguageServerConfig {
            command: "rust-analyzer".into(),
            extensions: vec!["rs".into()],
            ..LanguageServerConfig::default()
        };
        let habits = Habits::of(&rust, &dir);
        assert!(habits.initialization_options.is_none() && !habits.open_files);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_mapping_requires_one_matching_extension() {
        let servers = [
            (
                "rust".to_owned(),
                LanguageServerConfig {
                    command: "rust-analyzer".into(),
                    args: vec![],
                    extensions: vec!["rs".into()],
                    ..LanguageServerConfig::default()
                },
            ),
            (
                "typescript".to_owned(),
                LanguageServerConfig {
                    command: "typescript-language-server".into(),
                    args: vec!["--stdio".into()],
                    extensions: vec!["ts".into(), "tsx".into()],
                    ..LanguageServerConfig::default()
                },
            ),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            server_for_file(&servers, Path::new("src/lib.RS"))
                .unwrap()
                .0,
            "rust"
        );
        assert!(server_for_file(&servers, Path::new("notes.md")).is_err());
    }

    #[test]
    fn project_configuration_parses_server_commands_and_extensions() {
        let config: crate::workspace::ProjectConfig = toml::from_str(
            "[language_servers.rust]\ncommand = \"rust-analyzer\"\n\
             args = [\"--stdio\"]\nextensions = [\"rs\"]\n",
        )
        .unwrap();
        let server = &config.language_servers["rust"];
        assert_eq!(server.command, "rust-analyzer");
        assert_eq!(server.args, ["--stdio"]);
        assert_eq!(server.extensions, ["rs"]);
    }

    #[test]
    fn locations_are_written_with_their_line_of_code() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let source = root.join("src/lsp.rs");
        let uri = file_uri(&source).unwrap();
        // Line 1 of this very file.
        let result = json!({ "uri": uri, "range": { "start": { "line": 0, "character": 4 } } });
        assert_eq!(
            format_result(&result, &root, QueryKind::Definition).unwrap(),
            "src/lsp.rs:1:5: //! Language servers: exact answers to \"where is this defined?\" and \"who"
        );
        // Outside the project: where, and no more.
        let outside = format_result(
            &json!([{ "targetUri": "file:///etc/hostname", "targetSelectionRange": { "start": { "line": 0, "character": 0 } } }]),
            &root,
            QueryKind::Definition,
        )
        .unwrap();
        assert_eq!(outside, "/etc/hostname:1:1 (outside the project)");
        // References say how many and in how many files first.
        let two = json!([
            { "uri": uri, "range": { "start": { "line": 0, "character": 4 } } },
            { "uri": uri, "range": { "start": { "line": 1, "character": 4 } } },
            { "uri": uri, "range": { "start": { "line": 1, "character": 4 } } },
        ]);
        let listed = format_result(&two, &root, QueryKind::References).unwrap();
        assert!(
            listed.starts_with(
                "2 reference(s) in 1 file(s), the definition included:\nsrc/lsp.rs:1:5: "
            ),
            "{listed}"
        );
        // Nothing found, and something that is not a file at all.
        assert_eq!(
            format_result(&json!([]), &root, QueryKind::References).unwrap(),
            "The language server found no references."
        );
        assert!(format_result(
            &json!({ "uri": "https://example.com/a.rs", "range": { "start": { "line": 0, "character": 0 } } }),
            &root,
            QueryKind::Definition
        )
        .is_err());
    }

    #[tokio::test]
    async fn messages_are_framed_with_their_length() {
        let (client, server) = tokio::io::duplex(8192);
        let (mut client_reader, _) = tokio::io::split(client);
        let (_, mut server_writer) = tokio::io::split(server);
        let message = json!({ "jsonrpc": "2.0", "method": "window/logMessage", "params": { "text": "héllo" } });
        write_message(&mut server_writer, &message).await.unwrap();
        let mut reader = tokio::io::BufReader::new(&mut client_reader);
        assert_eq!(read_message(&mut reader).await.unwrap(), message);
    }

    /// Asks the real rust-analyzer about Kognit's own code, so it needs
    /// that installed and takes as long as the server takes to load the
    /// project. Run it on purpose:
    /// `cargo test -p kognit-app -- --ignored rust_analyzer_answers`.
    #[tokio::test]
    #[ignore]
    async fn rust_analyzer_answers_about_kognit_itself() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let file = root.join("crates/kognit-app/src/format.rs");
        let text = std::fs::read_to_string(&file).unwrap();
        let config = LanguageServerConfig {
            command: "rust-analyzer".into(),
            args: vec![],
            extensions: vec!["rs".into()],
            ..LanguageServerConfig::default()
        };
        // `use crate::shell::shell_quote;`: where is `shell_quote` defined?
        let line = text
            .lines()
            .position(|l| l.contains("use crate::shell::shell_quote"))
            .unwrap()
            + 1;
        let position = SourcePosition {
            line,
            column: column_of(&text, line, "shell_quote").unwrap(),
        };
        let started = Instant::now();
        let question = Question {
            file: &file,
            text: &text,
            position,
            kind: QueryKind::Definition,
        };
        let definition = query(&root, "rust", &config, question, None).await.unwrap();
        println!("definition after {:.1?}:\n{definition}", started.elapsed());
        assert!(
            definition.contains("crates/kognit-app/src/shell.rs")
                && definition.contains("pub fn shell_quote"),
            "{definition}"
        );
        // The second question finds the server running: no loading.
        let again = Instant::now();
        let question = Question {
            kind: QueryKind::References,
            ..question
        };
        let references = query(&root, "rust", &config, question, None).await.unwrap();
        println!("references after {:.1?}:\n{references}", again.elapsed());
        assert!(
            references.starts_with("16 reference(s) in ") || references.lines().count() >= 10,
            "{references}"
        );
        assert!(again.elapsed() < Duration::from_secs(10));
        stop_for_other_folders(None);
    }
}
