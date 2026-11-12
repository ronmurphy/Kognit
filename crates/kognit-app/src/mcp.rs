//! Kognit's own tools for ACP agents, served over MCP.
//!
//! An agent Kognit runs over ACP (Claude Code, Gemini, ...) has its own
//! tools but none of Kognit's: no command run in Kognit's terminal with a
//! Tasks row and a log, no Problems tab, no selection, no screenshot. ACP's
//! `session/new` takes a list of MCP servers for the agent to connect to,
//! so Kognit runs a small one here and hands the agent its address. The
//! tools are the same `WorkspaceTools` the API backend uses, so they ask
//! for approval on the same cards and show in the same panes.
//!
//! MCP is JSON-RPC 2.0. Over HTTP ("Streamable HTTP" in the MCP spec) the
//! client POSTs one message per request; a request is answered with either
//! a JSON body or an event stream (SSE) that carries the answer, and a
//! notification gets an empty `202 Accepted`. Only four methods matter for
//! a server that has nothing but tools: `initialize`, `ping`, `tools/list`
//! and `tools/call`.
//!
//! Safety: the server listens on 127.0.0.1 only, on a port the system
//! picks, and every request must carry a random token that only the agent
//! Kognit started is given. Requests from a web page (they carry an
//! `Origin` header) are refused, so a site cannot reach it either.
//!
//! What happens is recorded in an [`Activity`] (who connected, each call
//! with its arguments and result, refused requests), which the MCP pane
//! (`mcp_pane.rs`) shows.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use http_body_util::{combinators::BoxBody, BodyExt, Full, Limited};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::{Request, Response, StatusCode};
use kognit_ai::{InteractSender, ToolExecutor, ToolOutcome};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::doc_tools::{CaretInfo, DocKey, FileChange, WorkspaceTools};

/// The server's name as agents see it: Claude Code calls the tools
/// `mcp__kognit__run_command` and so on.
pub const SERVER_NAME: &str = "kognit";

/// The tools offered. Most of the rest of `WorkspaceTools` is left out: an
/// ACP agent edits, reads and searches files with its own tools (Kognit
/// reviews the result), and renames are as well done in its own shell.
/// `unsaved_files` is this server's own (see `unsaved_files`); the others
/// are `WorkspaceTools`'.
pub const TOOLS: &[&str] = &[
    "run_command",
    "read_log",
    "start_command",
    "read_command_output",
    "stop_command",
    "get_diagnostics",
    "run_tests",
    "format_document",
    "get_selection",
    "unsaved_files",
    "insert_at_cursor",
    // Git's read-only views, with no card. `git_commit`'s description
    // sends the agent to them, so they have to be here too.
    "git_status",
    "git_diff",
    "git_log",
    "git_show",
    "git_blame",
    "git_commit",
    "git_fetch",
    "git_push",
    "screenshot",
    "remember",
    "forget",
    "recall",
    "code_map",
    "go_to_definition",
    "find_references",
    "project_tools",
    "add_project_tool",
    "remove_project_tool",
    "run_project_tool",
    "todo_add",
    "todo_done",
    "restart_kognit",
];

/// The tool that shows the user's unsaved edits, which an agent's own file
/// tools cannot see (they read the disk).
const UNSAVED_FILES: &str = "unsaved_files";

/// The tool that restarts Kognit, for a user away from the computer who
/// wants a new build running (see `restart_kognit`).
const RESTART_KOGNIT: &str = "restart_kognit";

/// The most text `unsaved_files` returns, so a huge unsaved buffer does
/// not flood the agent's context.
const MAX_UNSAVED_CHARS: usize = 40_000;

/// What the agent is told about the server when it connects (MCP's
/// `instructions`; Claude Code adds them to its system prompt). The tool
/// descriptions are shared with Kognit's built-in assistant, whose edits
/// are held back until the user reviews them, hence the last sentence.
const INSTRUCTIONS: &str = "Tools from Kognit, the editor you are running in. \
run_command runs in Kognit's terminal panel with a row in its Tasks pane, so the \
user can watch it, see how long it takes, and stop it; with log_name the full \
output is saved and read_log can search it later. Prefer it to your own shell for \
builds, test runs, and anything long-running or worth a log. start_command runs \
a server or watcher in the background, listed in the Tasks pane; read_command_output \
shows what it printed since the last read and stop_command ends it. get_diagnostics and \
run_tests run the project's checker and its tests (its own commands from kognit.toml, \
else the usual ones for what the folder holds) and fill Kognit's Problems tab. Commands ask the user on an approval card \
first. Your own file tools read the disk; unsaved_files shows what the user has \
changed in Kognit's editor and not saved yet. insert_at_cursor puts text at the \
user's cursor in the editor (any document, saved or not); the user reviews it \
when your turn ends. git_status, git_diff, git_log, git_show and git_blame \
read the repository and ask nothing. git_commit commits only the files named, \
and refuses ignored and secret-looking files. git_fetch asks the remote what is \
new and says how far the branch is ahead or behind; git_push pushes the branch, \
never forced, after a card listing the commits. A project's kognit.toml may set \
environment variables ([env]) for every command these tools run. go_to_definition \
and find_references ask the project's language server, if kognit.toml names one \
([language_servers.rust] and the like), where a thing is defined and every place \
it is used: exact answers, where code_map's are by name. The first question \
starts the server after a card and waits while it loads the project; it then \
keeps running. project_tools \
lists the programs the project names for its work (the user's Tools menu: its \
game, an editor, a server); run_project_tool starts one by name, in the \
background like start_command, and add_project_tool adds one after a card. \
Start a program the project has a tool for through that tool, so it runs the \
way the project says. code_map says who uses a function or type, what a file \
depends on, and what looks unused, in one call, by matching names across the \
project's code: use it before a round of searches, and check its 'unused' \
suspects before removing anything. restart_kognit restarts Kognit to run a new \
build; call it only when the user asks. Where these descriptions mention \
edit_document, write_document, open_file or pending edits, that is about \
Kognit's built-in assistant: your edits are already on disk.";

/// MCP versions this server can speak. Its answers are the same in each,
/// so it agrees to whichever the agent asks for if it is listed here.
const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";

/// Largest request body read; tool arguments are small.
const MAX_BODY: usize = 4 * 1024 * 1024;

/// While a tool runs (an approval card waiting, a long build), a comment
/// line goes down the event stream this often. HTTP clients give up on a
/// connection that stays silent for a few minutes (Node's for Claude Code
/// after five), and a build can take longer than that.
const KEEPALIVE: Duration = Duration::from_secs(30);

/// How many calls the MCP pane keeps (the oldest go first).
const MAX_CALLS: usize = 200;
/// How much of a tool's result the pane keeps for each call.
const MAX_RESULT_CHARS: usize = 4000;

/// What the server has done this session, for the MCP pane. Clone it
/// freely: every clone is the same record (an `Arc` inside), so the
/// server writes and the pane reads one log.
#[derive(Clone, Default)]
pub struct Activity {
    log: Arc<Mutex<Log>>,
}

/// The record itself. The pane reads it through [`Activity::with`].
#[derive(Default)]
pub struct Log {
    /// `127.0.0.1:port` once the server is listening.
    pub address: Option<String>,
    /// Each `initialize`: an agent connecting, oldest first.
    pub clients: Vec<Client>,
    /// Requests turned away for a missing or wrong token, or for coming
    /// from a web page.
    pub refused: u32,
    /// Tool calls, oldest first.
    pub calls: VecDeque<Call>,
    next_id: u64,
}

/// An agent that connected.
pub struct Client {
    pub name: String,
    pub version: String,
    /// The MCP version the two agreed on.
    pub protocol: String,
    /// Local time, `HH:MM:SS`.
    pub at: String,
}

/// One `tools/call`.
pub struct Call {
    pub id: u64,
    pub tool: String,
    pub args: Value,
    /// Local time it arrived, `HH:MM:SS`.
    pub at: String,
    pub started: Instant,
    /// How long it took; `None` while it runs.
    pub took: Option<Duration>,
    pub failed: bool,
    /// The result as the agent got it, cut to `MAX_RESULT_CHARS`.
    pub result: String,
}

impl Call {
    pub fn running(&self) -> bool {
        self.took.is_none()
    }
}

impl Activity {
    /// Read the record (the pane draws from it). The lock is held only
    /// while `f` runs; keep `f` short, the server waits for it.
    pub fn with<R>(&self, f: impl FnOnce(&Log) -> R) -> R {
        f(&self.lock())
    }

    /// Forget the calls listed so far (the pane's Clear button).
    pub fn clear_calls(&self) {
        let mut log = self.lock();
        // A running call stays, so its result still has a row to land in.
        log.calls.retain(Call::running);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Log> {
        // `lock()` fails only if a thread panicked while holding the lock;
        // the record is still usable then, so take it anyway.
        self.log.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn served(&self, address: String) {
        self.lock().address = Some(address);
    }

    fn connected(&self, params: &Value, protocol: &str) {
        let info = &params["clientInfo"];
        self.lock().clients.push(Client {
            name: info["name"].as_str().unwrap_or("an agent").to_owned(),
            version: info["version"].as_str().unwrap_or("").to_owned(),
            protocol: protocol.to_owned(),
            at: clock(),
        });
    }

    fn refused(&self) {
        self.lock().refused += 1;
    }

    fn call_started(&self, tool: &str, args: &Value) -> u64 {
        let mut log = self.lock();
        let id = log.next_id;
        log.next_id += 1;
        log.calls.push_back(Call {
            id,
            tool: tool.to_owned(),
            args: args.clone(),
            at: clock(),
            started: Instant::now(),
            took: None,
            failed: false,
            result: String::new(),
        });
        while log.calls.len() > MAX_CALLS {
            log.calls.pop_front();
        }
        id
    }

    fn call_finished(&self, id: u64, outcome: &ToolOutcome) {
        let (failed, text) = match outcome {
            ToolOutcome::Ok(t) => (false, t.clone()),
            ToolOutcome::Err(t) => (true, t.clone()),
            ToolOutcome::Image { text, .. } => (false, format!("[a picture]\n{text}")),
        };
        let mut log = self.lock();
        if let Some(call) = log.calls.iter_mut().find(|c| c.id == id) {
            call.took = Some(call.started.elapsed());
            call.failed = failed;
            call.result = cut(&text, MAX_RESULT_CHARS);
        }
    }
}

/// The local time of day, for the pane.
fn clock() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// `text` cut to `max` characters, saying so if it was.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!(
            "{}\n… ({} more characters)",
            &text[..at],
            text[at..].chars().count()
        ),
        None => text.to_owned(),
    }
}

/// Where an agent finds the server and how it proves it was invited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub url: String,
    pub token: String,
}

/// What the tools need from the GUI: the same channels and state the API
/// backend gives `WorkspaceTools`. The chat panel sets it at the start of
/// each ACP turn, so the caret and the approval channel are current.
#[derive(Clone)]
pub struct ToolContext {
    pub root: Option<PathBuf>,
    pub doc_path: DocKey,
    pub doc_text: String,
    pub caret: CaretInfo,
    /// Approval cards (the running agent's channel to the chat panel).
    pub interact: InteractSender,
    pub output_log: Option<mpsc::UnboundedSender<String>>,
    pub tasks: Option<crate::tasks::Tasks>,
    pub problems: Option<mpsc::UnboundedSender<(String, Vec<crate::shell::Diagnostic>)>>,
    pub egui: egui::Context,
    /// `(path, text)` of the editor's other tabs, for `unsaved_files`.
    pub open_buffers: Vec<(PathBuf, String)>,
    /// Where `insert_at_cursor`'s change goes: the app holds it for the
    /// review at the end of the turn, like the API backend's edits.
    pub edits: Option<mpsc::UnboundedSender<FileChange>>,
}

impl ToolContext {
    /// A fresh `WorkspaceTools` for one call. Fresh each time because a
    /// `WorkspaceTools` holds per-run state (snapshots of documents), and
    /// these calls make no edits for it to track.
    fn tools(&self) -> WorkspaceTools {
        let mut tools = WorkspaceTools::new(
            self.root.clone(),
            self.doc_path.clone(),
            &self.doc_text,
            self.caret.clone(),
        )
        .with_interact(self.interact.clone())
        .with_egui(self.egui.clone());
        if let Some(tx) = &self.output_log {
            tools = tools.with_output_log(tx.clone());
        }
        if let Some(tasks) = &self.tasks {
            tools = tools.with_tasks(tasks.clone());
        }
        if let Some(tx) = &self.problems {
            tools = tools.with_problems(tx.clone());
        }
        tools
    }
}

/// State shared by every connection. `Arc` because each connection's task
/// holds a reference; `Mutex` because the GUI thread replaces the context
/// while those tasks read it.
struct Shared {
    token: String,
    /// `tools/list`'s answer, built once.
    tools: Value,
    context: Mutex<Option<ToolContext>>,
    activity: Activity,
    /// The user is away from the computer: the turn running now came from
    /// their phone (Remote Control), where Kognit's approval cards cannot
    /// be answered. `AtomicBool` so the GUI thread can flip it while
    /// connection tasks read it, without a lock.
    away: AtomicBool,
}

/// The tools that show an approval card before they act. With the user away
/// they are refused at once (see `AWAY`), rather than left waiting.
const NEED_APPROVAL: [&str; 9] = [
    "run_command",
    "start_command",
    "get_diagnostics",
    "run_tests",
    "git_commit",
    "git_fetch",
    "git_push",
    "add_project_tool",
    "run_project_tool",
];

/// The two that ask the project's language server. They show a card only
/// when a server has to be started (`lsp::needs_start`), so they are not
/// in `NEED_APPROVAL`, which is for the tools that always ask.
const LANGUAGE_SERVER: [&str; 2] = ["go_to_definition", "find_references"];

/// Tools that neither show a card nor need one: they only read, or what
/// they change is in front of the user and easily undone (an insert goes
/// through the review; a memory note and a to-do item show in their
/// panes).
const QUIET: [&str; 18] = [
    "read_log",
    // It rewrites a file's layout, which the review at the end of the
    // turn shows like any of the agent's own edits.
    "format_document",
    "read_command_output",
    "get_selection",
    "unsaved_files",
    "insert_at_cursor",
    "git_status",
    "git_diff",
    "git_log",
    "git_show",
    "git_blame",
    "screenshot",
    "remember",
    "recall",
    "code_map",
    "project_tools",
    "todo_add",
    "todo_done",
];

/// Tools that change something and show no card of Kognit's own: ending a
/// running command, deleting a memory note, removing a tool from the
/// menu, restarting Kognit. If the agent asks its user before calling
/// one of these, that question is the only one there is, so it is shown.
///
/// (`#[cfg(test)]`: only the test below reads this list, to check that
/// every tool is in one of the four. The program itself needs only the
/// other three.)
#[cfg(test)]
const AGENT_ASKS: [&str; 4] = [
    "stop_command",
    "forget",
    "remove_project_tool",
    "restart_kognit",
];

/// Whether Kognit may answer the agent's own "may I call this tool?" for
/// one of Kognit's tools, without showing it to the user.
///
/// An agent in an ask-first mode asks before every tool that is not its
/// own, Kognit's included. For most of Kognit's tools that question is
/// noise: it names the tool and nothing else, and the tool then asks
/// properly itself (a card with the command, the commits, the server) or
/// has nothing to ask about. So Kognit says yes to it, and the user gets
/// the one card that tells them something.
///
/// A name Kognit does not know gets `false`: the question is shown. A new
/// tool therefore asks twice until it is put in one of the lists above,
/// which the test `every_tool_says_who_asks_for_it` insists on.
pub fn spares_agent_prompt(tool: &str) -> bool {
    NEED_APPROVAL.contains(&tool) || LANGUAGE_SERVER.contains(&tool) || QUIET.contains(&tool)
}

/// What those tools answer while the user is away.
const AWAY: &str = "Not run: the user is away from the computer, working from their \
phone through Claude Code's Remote Control, and Kognit's approval card for this tool \
can only be answered at the computer. Use your own tools instead (your Bash tool for \
commands, checks, tests, git commits, fetches and pushes): their permission \
prompts reach the user's phone.";

/// The advice that ends a refusal when Kognit's window cannot show a card.
const USE_OWN: &str = "Use your own tools instead (your Bash tool for commands, \
checks, tests, git commits, fetches and pushes): their permission prompts reach the user's phone \
when Remote Control is on. Do not call this tool again until the user is back.";

/// The running server. It lives as long as Kognit: the thread it runs on
/// is never stopped, like the inspector's.
pub struct Server {
    endpoint: Endpoint,
    shared: Arc<Shared>,
}

impl Server {
    /// Listen on a free port on 127.0.0.1 and serve from a thread of its
    /// own, recording what happens in `activity`.
    pub fn start(activity: Activity) -> std::io::Result<Self> {
        // Bound here, not in the thread, so a failure is reported to the
        // caller. Port 0 asks the system for any free port, so this never
        // collides with the inspector (5719) or another Kognit.
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        activity.served(addr.to_string());
        let shared = Arc::new(Shared {
            token: new_token()?,
            tools: tool_list(),
            context: Mutex::new(None),
            activity,
            away: AtomicBool::new(false),
        });
        let endpoint = Endpoint {
            url: format!("http://{addr}/mcp"),
            token: shared.token.clone(),
        };
        let for_thread = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("mcp-server".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        tracing::error!("mcp: runtime: {e}");
                        return;
                    }
                };
                rt.block_on(serve(listener, for_thread));
            })?;
        tracing::info!("mcp: Kognit's tools served at {}", endpoint.url);
        Ok(Self { endpoint, shared })
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Give the tools the GUI's current state (called at each turn).
    pub fn set_context(&self, context: ToolContext) {
        set_context(&self.shared, context);
    }

    /// Whether the user is away (a turn from their phone is running), so
    /// that the tools needing an approval card say so instead of waiting.
    pub fn set_away(&self, away: bool) {
        self.shared.away.store(away, Ordering::Relaxed);
    }
}

fn set_context(shared: &Shared, context: ToolContext) {
    // `lock()` fails only if a thread panicked while holding the lock; the
    // data is still usable then, so take it anyway.
    let mut slot = shared.context.lock().unwrap_or_else(|e| e.into_inner());
    *slot = Some(context);
}

/// 32 random bytes from the operating system, as hex.
fn new_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// `tools/list`'s answer: Kognit's tool specs, in MCP's field names.
fn tool_list() -> Value {
    // The specs do not depend on the workspace, so an empty one will do.
    let mut specs = WorkspaceTools::new(None, None, "", CaretInfo::default()).specs();
    specs.push(kognit_ai::ToolSpec::new(
        UNSAVED_FILES,
        "Show what the user has changed in Kognit's editor and not saved yet: \
         each open file whose text differs from the disk, as a unified diff \
         against the file on disk, and an untitled document's whole text. \
         Your own file tools read the disk and do not see these edits; call \
         this before editing a file the user may be working on, or when they \
         refer to text you cannot find.",
        json!({ "type": "object", "properties": {}, "additionalProperties": false }),
    ));
    specs.push(kognit_ai::ToolSpec::new(
        RESTART_KOGNIT,
        "Restart Kognit, the editor you are running in, so that it runs its \
         newest build (after the user built or installed one). Call it only \
         when the user asks for a restart. Kognit closes a few seconds after \
         this answers, and your agent process ends with it, so say what is \
         about to happen before calling it and keep the rest of your reply \
         short. The new Kognit reopens the same folder and this conversation \
         (Claude Code loads it with its full history), and turns Remote \
         Control back on if that setting is on. An open review comes back \
         too. Refused while documents in Kognit's editor have unsaved \
         changes, and while a background command is running (a restart \
         stops them all: stop yours with stop_command first). Works with \
         the screen locked.",
        json!({ "type": "object", "properties": {}, "additionalProperties": false }),
    ));
    let tools: Vec<Value> = TOOLS
        .iter()
        .filter_map(|name| specs.iter().find(|s| s.name == *name))
        .map(|s| {
            json!({
                "name": s.name,
                "description": s.description,
                "inputSchema": s.input_schema,
            })
        })
        .collect();
    json!({ "tools": tools })
}

/// Accept connections forever; each gets a task of its own.
async fn serve(listener: std::net::TcpListener, shared: Arc<Shared>) {
    let listener = match tokio::net::TcpListener::from_std(listener) {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("mcp: {e}");
            return;
        }
    };
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) => {
                tracing::warn!("mcp: accept: {e}");
                continue;
            }
        };
        let shared = Arc::clone(&shared);
        tokio::spawn(async move {
            // hyper reads the HTTP requests off the socket and calls
            // `handle` for each; `TokioIo` adapts tokio's socket to hyper.
            let service = hyper::service::service_fn(move |req| handle(req, Arc::clone(&shared)));
            let io = hyper_util::rt::TokioIo::new(stream);
            if let Err(e) = hyper::server::conn::http1::Builder::new()
                .serve_connection(io, service)
                .await
            {
                tracing::debug!("mcp: connection: {e}");
            }
        });
    }
}

/// A response body: either all at once (`Full`) or streamed (`ChannelBody`).
/// `BoxBody` lets one function return either.
type Body = BoxBody<Bytes, Infallible>;

fn plain(status: StatusCode, text: &str) -> Response<Body> {
    let mut r = Response::new(Full::new(Bytes::from(text.to_owned())).boxed());
    *r.status_mut() = status;
    r
}

fn json_response(value: &Value) -> Response<Body> {
    let mut r = Response::new(Full::new(Bytes::from(value.to_string())).boxed());
    r.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("application/json"),
    );
    r
}

/// One HTTP request. `Infallible`: every problem becomes an HTTP status.
async fn handle(req: Request<Incoming>, shared: Arc<Shared>) -> Result<Response<Body>, Infallible> {
    if req.uri().path() != "/mcp" {
        return Ok(plain(StatusCode::NOT_FOUND, "not found"));
    }
    // A browser adds Origin to every cross-site request; agents do not.
    if req.headers().contains_key(hyper::header::ORIGIN) {
        shared.activity.refused();
        return Ok(plain(StatusCode::FORBIDDEN, "not for web pages"));
    }
    let auth = req
        .headers()
        .get(hyper::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if !auth.is_some_and(|t| same_secret(t, &shared.token)) {
        shared.activity.refused();
        return Ok(plain(StatusCode::UNAUTHORIZED, "missing or wrong token"));
    }
    if req.method() != hyper::Method::POST {
        // GET would open a stream for messages the server starts, and
        // DELETE would end a session; this server has neither.
        let mut r = plain(StatusCode::METHOD_NOT_ALLOWED, "POST only");
        r.headers_mut().insert(
            hyper::header::ALLOW,
            hyper::header::HeaderValue::from_static("POST"),
        );
        return Ok(r);
    }
    let body = match Limited::new(req.into_body(), MAX_BODY).collect().await {
        Ok(b) => b.to_bytes(),
        Err(e) => return Ok(plain(StatusCode::BAD_REQUEST, &e.to_string())),
    };
    let message: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(&error_reply(
                Value::Null,
                -32700,
                &format!("parse error: {e}"),
            )))
        }
    };
    // Only requests (a method and an id) get an answer. Notifications
    // (`notifications/initialized`, `notifications/cancelled`) and replies
    // need nothing back but "accepted".
    let is_request = message.get("method").is_some() && message.get("id").is_some();
    if !is_request {
        return Ok(plain(StatusCode::ACCEPTED, ""));
    }
    if message["method"] == "tools/call" {
        // Tools can take minutes, so their answer is streamed: see `stream`.
        return Ok(stream(shared, message));
    }
    Ok(json_response(&answer(&shared, &message).await))
}

/// Compare the token without stopping at the first difference, so how long
/// a wrong guess takes says nothing about how much of it was right.
fn same_secret(given: &str, token: &str) -> bool {
    given.len() == token.len()
        && given
            .bytes()
            .zip(token.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/// Answer `message` as an event stream: the headers go out at once, a
/// keep-alive comment every `KEEPALIVE` while the tool runs, then the reply
/// as one `message` event, and the stream ends.
fn stream(shared: Arc<Shared>, message: Value) -> Response<Body> {
    let (tx, rx) = mpsc::channel::<Bytes>(4);
    tokio::spawn(async move {
        let reply = answer(&shared, &message);
        // `pin!` fixes the future in place so `select!` can poll it again
        // on each turn of the loop without moving it.
        tokio::pin!(reply);
        let mut tick = tokio::time::interval(KEEPALIVE);
        tick.tick().await; // the first tick is immediate
        let reply = loop {
            tokio::select! {
                r = &mut reply => break r,
                _ = tick.tick() => {
                    if tx.send(Bytes::from_static(b": still working\n\n")).await.is_err() {
                        // The agent hung up (its turn was cancelled).
                        // Returning drops the tool call.
                        return;
                    }
                }
            }
        };
        let event = format!("event: message\ndata: {reply}\n\n");
        let _ = tx.send(Bytes::from(event)).await;
    });
    let mut r = Response::new(ChannelBody(rx).boxed());
    let headers = r.headers_mut();
    headers.insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        hyper::header::CACHE_CONTROL,
        hyper::header::HeaderValue::from_static("no-cache"),
    );
    r
}

/// A response body fed from a channel: each message is sent as it arrives,
/// and the body ends when the sending side is dropped.
struct ChannelBody(mpsc::Receiver<Bytes>);

impl hyper::body::Body for ChannelBody {
    type Data = Bytes;
    type Error = Infallible;

    // hyper calls this whenever it can send more. `poll_recv` either has a
    // message (send it), sees the channel closed (`None`, the body ends),
    // or is still waiting (it arranges for hyper to be woken later).
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0
            .poll_recv(cx)
            .map(|next| next.map(|bytes| Ok(Frame::data(bytes))))
    }
}

/// The JSON-RPC reply to one request.
async fn answer(shared: &Shared, message: &Value) -> Value {
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    match message["method"].as_str().unwrap_or("") {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or("");
            let version = if PROTOCOL_VERSIONS.contains(&asked) {
                asked
            } else {
                DEFAULT_PROTOCOL_VERSION
            };
            shared.activity.connected(&params, version);
            ok_reply(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
                    "instructions": INSTRUCTIONS,
                }),
            )
        }
        "ping" => ok_reply(id, json!({})),
        "tools/list" => ok_reply(id, shared.tools.clone()),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            if !TOOLS.contains(&name) {
                return error_reply(id, -32602, &format!("unknown tool `{name}`"));
            }
            let args = match params.get("arguments") {
                Some(a) if !a.is_null() => a.clone(),
                _ => json!({}),
            };
            ok_reply(id, call_tool(shared, name, &args).await)
        }
        other => error_reply(id, -32601, &format!("method not found: {other}")),
    }
}

/// Run one tool and put its outcome in MCP's `tools/call` result shape.
async fn call_tool(shared: &Shared, name: &str, args: &Value) -> Value {
    // Clone the context out and let go of the lock before running: a tool
    // can take minutes, and the GUI must be able to set the next one.
    let context = shared
        .context
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some(context) = context else {
        return tool_result(ToolOutcome::Err(
            "Kognit has no conversation running, so its tools are not ready.".into(),
        ));
    };
    tracing::info!("mcp: {name}");
    let id = shared.activity.call_started(name, args);
    // Wake the GUI so the MCP pane shows the call now, and again when it ends.
    context.egui.request_repaint();
    // The language-server tools ask only when a server has to be started.
    let needs_card = match name {
        "go_to_definition" | "find_references" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            context
                .root
                .as_deref()
                .is_some_and(|root| crate::lsp::needs_start(root, path))
        }
        _ => NEED_APPROVAL.contains(&name),
    };
    let away = needs_card && shared.away.load(Ordering::Relaxed);
    // A card can only be shown, or auto-approved, by a window that draws.
    // While the screen is locked the GUI is paused and the call would hang
    // until the user is back (and a phone turn is not even noticed then, so
    // `away` is not set): ask the window first, briefly.
    let not_drawing = needs_card
        && !away
        && !crate::window_state::window_drawing(&context.egui, crate::window_state::PROBE).await;
    let outcome = match name {
        _ if away => ToolOutcome::Err(AWAY.into()),
        _ if not_drawing => ToolOutcome::Err(format!(
            "Not run: {}, so Kognit's approval card for this tool cannot be shown. {USE_OWN}",
            crate::window_state::not_drawing_reason().await
        )),
        UNSAVED_FILES => unsaved_files(&context),
        RESTART_KOGNIT => restart_kognit(&context),
        "insert_at_cursor" => insert_at_cursor(shared, &context, args).await,
        "format_document" => format_on_disk(&context, args).await,
        _ => context.tools().execute(name, args).await,
    };
    shared.activity.call_finished(id, &outcome);
    context.egui.request_repaint();
    tool_result(outcome)
}

/// `insert_at_cursor`: `WorkspaceTools` makes the edit in its snapshot of
/// the editor's document; the change is then sent to the app, which shows
/// it for review when the turn ends (as the API backend's edits are). The
/// stored context is moved on too, so a second insert in the same turn
/// lands after the first and the review shows both.
async fn insert_at_cursor(shared: &Shared, context: &ToolContext, args: &Value) -> ToolOutcome {
    let Some(edits) = &context.edits else {
        return ToolOutcome::Err("Kognit cannot take edits for review right now.".into());
    };
    let mut tools = context.tools();
    let outcome = tools.execute("insert_at_cursor", args).await;
    if !matches!(outcome, ToolOutcome::Ok(_)) {
        return outcome;
    }
    let inserted = args["text"].as_str().unwrap_or("").chars().count();
    for change in tools.into_outcome().changes {
        if change.path == context.doc_path {
            let mut slot = shared.context.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(c) = slot.as_mut() {
                c.doc_text = change.after.clone();
                c.caret.cursor += inserted;
            }
        }
        if edits.send(change).is_err() {
            return ToolOutcome::Err("Kognit closed before the edit could be kept.".into());
        }
    }
    match outcome {
        ToolOutcome::Ok(text) => ToolOutcome::Ok(format!(
            "{text} The user reviews it in the editor when your turn ends."
        )),
        other => other,
    }
}

/// `format_document` for an agent whose edits are on disk: format the file
/// there, as the agent's own edit would be (the review at the end of the
/// turn shows it). Not while the editor holds changes to it that are not
/// saved: the disk would then not be what the user sees.
async fn format_on_disk(context: &ToolContext, args: &Value) -> ToolOutcome {
    let Some(root) = context.root.clone() else {
        return ToolOutcome::Err("no workspace folder is open".into());
    };
    let rel = args.get("path").and_then(Value::as_str);
    // Claude Code names files by their full path; inside the project
    // that is the same file.
    let rel = rel.map(|r| {
        std::path::Path::new(r)
            .strip_prefix(&root)
            .ok()
            .and_then(|p| p.to_str())
            .unwrap_or(r)
    });
    let path = match (rel, &context.doc_path) {
        (Some(rel), _) => match crate::workspace::resolve_path(&root, rel) {
            Ok(p) => p,
            Err(e) => return ToolOutcome::Err(e),
        },
        (None, Some(open)) => open.clone(),
        (None, None) => {
            return ToolOutcome::Err("`path` is needed: which file to format?".into());
        }
    };
    let shown = crate::workspace::display_rel(&root, &path);
    let disk = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => return ToolOutcome::Err(format!("could not read {shown}: {e}")),
    };
    let in_editor = std::iter::once((context.doc_path.as_ref(), &context.doc_text)).chain(
        context
            .open_buffers
            .iter()
            .map(|(p, text)| (Some(p), text)),
    );
    if in_editor
        .filter(|(p, _)| *p == Some(&path))
        .any(|(_, text)| *text != disk)
    {
        return ToolOutcome::Err(format!(
            "{shown} has changes in Kognit's editor that are not saved: ask the user to \
             save it first (unsaved_files shows them)."
        ));
    }
    let text = disk.clone();
    let file = path.clone();
    let folder = root.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        crate::format::format(Some(&folder), &file, &text)
    })
    .await;
    match outcome {
        Ok(crate::format::Outcome::Changed(formatted)) => {
            let places = kognit_core::DiffReview::new(&disk, &formatted).hunks.len();
            match std::fs::write(&path, &formatted) {
                Ok(()) => ToolOutcome::Ok(format!(
                    "Formatted {shown}: changed in {places} place(s), written to disk. \
                     Re-read it before editing it again."
                )),
                Err(e) => ToolOutcome::Err(format!("could not write {shown}: {e}")),
            }
        }
        Ok(crate::format::Outcome::Unchanged) => {
            ToolOutcome::Ok(format!("{shown} is already formatted: nothing changed."))
        }
        Ok(crate::format::Outcome::NoFormatter) => ToolOutcome::Err(format!(
            "No formatter for {shown}: none is built in for its kind of file and none of \
             the usual ones is installed. A project can name one in kognit.toml \
             ([format], e.g. py = \"black -q -\")."
        )),
        Ok(crate::format::Outcome::Failed(why)) => {
            ToolOutcome::Err(format!("The formatter could not format {shown}: {why}"))
        }
        Err(e) => ToolOutcome::Err(format!("the formatter stopped: {e}")),
    }
}

/// `restart_kognit`: check that a restart can go ahead, then restart a
/// moment after answering (`restart::from_tool`), so the answer reaches
/// the agent first.
fn restart_kognit(context: &ToolContext) -> ToolOutcome {
    match restart_check(context.root.as_deref()) {
        Ok(text) => {
            crate::restart::from_tool(context.egui.clone());
            ToolOutcome::Ok(text)
        }
        Err(e) => ToolOutcome::Err(e),
    }
}

/// Whether Kognit can restart now, and what to tell the agent if so. Not
/// while the editor has unsaved changes: closing would ask about them, at
/// the computer, where nobody may be to answer. Not when Kognit's program
/// file is gone. Settings are read from disk, as the new Kognit will.
fn restart_check(workspace: Option<&std::path::Path>) -> Result<String, String> {
    let unsaved = crate::restart::unsaved();
    if !unsaved.is_empty() {
        return Err(format!(
            "Not restarted: Kognit's editor has unsaved changes ({}). Restarting \
             would ask the user about them at the computer. Tell the user; they \
             can save or discard them, then ask again.",
            unsaved.join(", ")
        ));
    }
    let jobs = crate::restart::running_jobs();
    if !jobs.is_empty() {
        return Err(format!(
            "Not restarted: background command(s) are still running ({}). A restart \
             stops them. Stop the ones you started (stop_command), tell the user about \
             any they started themselves from the Tools menu, then ask again.",
            jobs.join(", ")
        ));
    }
    let program = crate::restart::program()?;
    let settings = crate::config::Settings::load();
    let phone = if settings.remote_control {
        format!(
            "Remote Control comes back on in a new session named \"{}\": the user \
             picks that one in the Claude app to carry on.",
            settings.remote_control_name(workspace)
        )
    } else {
        "Remote Control is off in Kognit's Settings, so it does not come back on \
         by itself."
            .to_owned()
    };
    // The review is saved with the folder session. Disk matching on startup
    // prevents restoring an entry after an intervening edit.
    let review = match crate::restart::review_waiting() {
        0 => String::new(),
        n => format!(
            " Note: {n} changed file(s) were still waiting for the user's review. \
             The review is saved and restored on restart only if each file still \
             matches the reviewed version."
        ),
    };
    Ok(format!(
        "Kognit restarts in a few seconds, running {}. Your agent process ends \
         with it, so finish your reply now. The new Kognit reopens this folder \
         and this conversation. {phone}{review}",
        program.display()
    ))
}

/// `unsaved_files`: every document in the editor whose text is not what
/// is on disk. The editor's text is the one taken at the start of the turn;
/// the editor takes no typing while the agent works, so it is still current.
fn unsaved_files(context: &ToolContext) -> ToolOutcome {
    let show = |path: &std::path::Path| match &context.root {
        Some(root) => crate::workspace::display_rel(root, path),
        None => path.display().to_string(),
    };
    let documents = std::iter::once((context.doc_path.clone(), &context.doc_text)).chain(
        context
            .open_buffers
            .iter()
            .map(|(path, text)| (Some(path.clone()), text)),
    );
    let mut parts = Vec::new();
    for (path, text) in documents {
        match path {
            None if !text.trim().is_empty() => parts.push(format!(
                "## untitled (never saved), the document in the editor\n\n{text}"
            )),
            None => {}
            Some(path) => {
                // A file that is not on disk yet reads as empty.
                let disk = std::fs::read_to_string(&path).unwrap_or_default();
                if &disk != text {
                    parts.push(format!(
                        "## {} (unsaved changes)\n\n{}",
                        show(&path),
                        unified_diff(&disk, text)
                    ));
                }
            }
        }
    }
    if parts.is_empty() {
        return ToolOutcome::Ok(
            "No unsaved changes: every document open in Kognit's editor matches the disk.".into(),
        );
    }
    ToolOutcome::Ok(cut(&parts.join("\n\n"), MAX_UNSAVED_CHARS))
}

/// `before` to `after` as a unified diff (`@@ -a,b +c,d @@`, then lines
/// marked ` `, `-` or `+`), from the same hunks the review pane shows.
fn unified_diff(before: &str, after: &str) -> String {
    let review = kognit_core::DiffReview::new(before, after);
    let mut out = String::new();
    for hunk in &review.hunks {
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            hunk.old_range.start + 1,
            hunk.old_range.len(),
            hunk.new_range.start + 1,
            hunk.new_range.len()
        ));
        for line in &hunk.lines {
            let mark = match line.kind {
                kognit_core::LineKind::Context => ' ',
                kognit_core::LineKind::Removed => '-',
                kognit_core::LineKind::Added => '+',
            };
            out.push(mark);
            out.push_str(&line.text);
            out.push('\n');
        }
    }
    out
}

/// A tool's outcome as MCP content. A failed tool is still a successful
/// JSON-RPC reply, with `isError` set, so the model sees what went wrong.
fn tool_result(outcome: ToolOutcome) -> Value {
    match outcome {
        ToolOutcome::Ok(text) => json!({
            "content": [{ "type": "text", "text": text }],
            "isError": false,
        }),
        ToolOutcome::Err(text) => json!({
            "content": [{ "type": "text", "text": text }],
            "isError": true,
        }),
        ToolOutcome::Image { text, image, .. } => {
            let (mime, data) = image.parts();
            json!({
                "content": [
                    { "type": "image", "data": data, "mimeType": mime },
                    { "type": "text", "text": text },
                ],
                "isError": false,
            })
        }
    }
}

fn ok_reply(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error_reply(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each tool is in exactly one of the four lists that say who asks
    /// the user about it, so adding a tool means deciding.
    #[test]
    fn every_tool_says_who_asks_for_it() {
        for tool in TOOLS {
            let lists = [
                NEED_APPROVAL.contains(tool),
                LANGUAGE_SERVER.contains(tool),
                QUIET.contains(tool),
                AGENT_ASKS.contains(tool),
            ];
            let found = lists.iter().filter(|&&in_list| in_list).count();
            assert_eq!(found, 1, "`{tool}` is in {found} of the lists");
        }
        // And nothing is listed that is not a tool.
        let listed = NEED_APPROVAL.len() + LANGUAGE_SERVER.len() + QUIET.len() + AGENT_ASKS.len();
        assert_eq!(listed, TOOLS.len());

        assert!(spares_agent_prompt("run_command"), "it has its own card");
        assert!(spares_agent_prompt("code_map"), "it only reads");
        assert!(!spares_agent_prompt("restart_kognit"));
        assert!(!spares_agent_prompt("not_a_tool_of_ours"));
    }

    /// A server state with no GUI behind it: approvals have nobody to ask
    /// (the receiving end is dropped), so anything needing one is denied.
    fn shared_with(root: Option<PathBuf>) -> Shared {
        let shared = Shared {
            token: "secret".into(),
            tools: tool_list(),
            context: Mutex::new(None),
            activity: Activity::default(),
            away: AtomicBool::new(false),
        };
        if let Some(root) = root {
            let (interact, _) = kognit_ai::interact::channel();
            set_context(
                &shared,
                ToolContext {
                    root: Some(root),
                    doc_path: None,
                    doc_text: String::new(),
                    caret: CaretInfo::default(),
                    interact,
                    output_log: None,
                    tasks: None,
                    problems: None,
                    egui: egui::Context::default(),
                    open_buffers: Vec::new(),
                    edits: None,
                },
            );
        }
        shared
    }

    fn request(method: &str, params: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params })
    }

    #[tokio::test]
    async fn initialize_agrees_a_version_and_lists_only_kognits_tools() {
        let shared = shared_with(None);
        let init = answer(
            &shared,
            &request("initialize", json!({ "protocolVersion": "2025-03-26" })),
        )
        .await;
        assert_eq!(init["id"], 7);
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "kognit");
        // A version from the future gets the one this server knows best.
        let init = answer(
            &shared,
            &request("initialize", json!({ "protocolVersion": "2099-01-01" })),
        )
        .await;
        assert_eq!(init["result"]["protocolVersion"], DEFAULT_PROTOCOL_VERSION);

        let list = answer(&shared, &request("tools/list", json!({}))).await;
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, TOOLS);
        assert!(list["result"]["tools"][0]["inputSchema"].is_object());

        // Tools left out stay out, even though WorkspaceTools has them.
        let call = answer(
            &shared,
            &request(
                "tools/call",
                json!({ "name": "delete_file", "arguments": {} }),
            ),
        )
        .await;
        assert_eq!(call["error"]["code"], -32602);
        let other = answer(&shared, &request("resources/list", json!({}))).await;
        assert_eq!(other["error"]["code"], -32601);
    }

    /// The agent-first rule: a description may only send the agent to tools
    /// it can call. Every tool of Kognit's that a served description names
    /// must be served too, except the three the server's instructions
    /// explain away as the built-in assistant's.
    #[test]
    fn descriptions_name_only_tools_the_agent_can_call() {
        const EXPLAINED: &[&str] = &["edit_document", "write_document", "open_file"];
        for word in EXPLAINED {
            assert!(INSTRUCTIONS.contains(word), "{word} is not explained");
        }
        // Every tool name Kognit has, served or not.
        let all: Vec<String> = WorkspaceTools::new(None, None, "", CaretInfo::default())
            .specs()
            .into_iter()
            .map(|s| s.name)
            .collect();
        let list = tool_list();
        let mut wrong = Vec::new();
        for tool in list["tools"].as_array().unwrap() {
            // The description and the parameters' descriptions, as text.
            let text = format!("{} {}", tool["description"], tool["inputSchema"]);
            // Split into words of letters, digits and `_`, so `git_log`
            // is not also found inside a longer name.
            let words: Vec<&str> = text
                .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .collect();
            for name in &all {
                let named = words.contains(&name.as_str());
                if named && !TOOLS.contains(&name.as_str()) && !EXPLAINED.contains(&name.as_str()) {
                    wrong.push(format!("{} names {name}", tool["name"]));
                }
            }
        }
        assert!(wrong.is_empty(), "not served: {wrong:#?}");
    }

    #[tokio::test]
    async fn tools_run_in_the_workspace_and_need_a_context() {
        let none = shared_with(None);
        let call = answer(
            &none,
            &request("tools/call", json!({ "name": "recall", "arguments": {} })),
        )
        .await;
        assert_eq!(call["result"]["isError"], true);

        let root = std::env::temp_dir().join(format!("kognit-mcp-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".kognit")).unwrap();
        std::fs::write(
            root.join(".kognit/memory.md"),
            "# Project memory\n\n- 2026-11-08 Tabs are four spaces.\n",
        )
        .unwrap();
        let shared = shared_with(Some(root.clone()));
        let call = answer(&shared, &request("tools/call", json!({ "name": "recall" }))).await;
        assert_eq!(call["result"]["isError"], false);
        let text = call["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("Tabs are four spaces"), "{text}");
        // A command needs approval, and with nobody to ask it is refused.
        let run = answer(
            &shared,
            &request(
                "tools/call",
                json!({ "name": "run_command", "arguments": { "command": "true" } }),
            ),
        )
        .await;
        assert_eq!(run["result"]["isError"], true);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn while_the_user_is_away_card_tools_say_so_instead_of_asking() {
        let root = std::env::temp_dir().join(format!("kognit-mcp-away-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let shared = shared_with(None);
        // Keep the card channel's receiving end, to see whether anything asks.
        let (interact, mut cards) = kognit_ai::interact::channel();
        set_context(
            &shared,
            ToolContext {
                root: Some(root.clone()),
                doc_path: None,
                doc_text: String::new(),
                caret: CaretInfo::default(),
                interact,
                output_log: None,
                tasks: None,
                problems: None,
                egui: egui::Context::default(),
                open_buffers: Vec::new(),
                edits: None,
            },
        );
        shared.away.store(true, Ordering::Relaxed);
        for (tool, args) in [
            ("run_command", json!({ "command": "true" })),
            ("git_commit", json!({ "message": "m", "paths": ["a"] })),
            ("git_push", json!({})),
            ("git_fetch", json!({})),
        ] {
            let call = answer(
                &shared,
                &request("tools/call", json!({ "name": tool, "arguments": args })),
            )
            .await;
            assert_eq!(call["result"]["isError"], true, "{tool}");
            let text = call["result"]["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("Use your own tools"), "{tool}: {text}");
        }
        assert!(cards.try_recv().is_err(), "no approval card was shown");
        // Not marked away, but the window draws no frames (as with the
        // screen locked; this test's window never draws): refused all the
        // same, with the reason, instead of waiting on a card nobody sees.
        shared.away.store(false, Ordering::Relaxed);
        let call = answer(
            &shared,
            &request(
                "tools/call",
                json!({ "name": "run_command", "arguments": { "command": "true" } }),
            ),
        )
        .await;
        assert_eq!(call["result"]["isError"], true);
        let text = call["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("card for this tool cannot be shown"),
            "{text}"
        );
        assert!(cards.try_recv().is_err(), "still no card");
        // Tools without a card carry on as usual.
        let call = answer(
            &shared,
            &request("tools/call", json!({ "name": "unsaved_files" })),
        )
        .await;
        assert_eq!(call["result"]["isError"], false);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn over_http_it_wants_the_token_and_streams_tool_results() {
        let activity = Activity::default();
        let server = Server::start(activity.clone()).unwrap();
        let url = server.endpoint().url.clone();
        let token = server.endpoint().token.clone();
        let client = reqwest::Client::new();
        let post = |body: Value| {
            client
                .post(&url)
                .header("Accept", "application/json, text/event-stream")
                .header("Content-Type", "application/json")
                .body(body.to_string())
        };

        let no_token = post(request("ping", json!({}))).send().await.unwrap();
        assert_eq!(no_token.status(), 401);
        let from_a_page = post(request("ping", json!({})))
            .bearer_auth(&token)
            .header("Origin", "https://example.com")
            .send()
            .await
            .unwrap();
        assert_eq!(from_a_page.status(), 403);

        let init = post(request(
            "initialize",
            json!({ "protocolVersion": "2025-06-18" }),
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
        assert_eq!(init.status(), 200);
        let body: Value = serde_json::from_str(&init.text().await.unwrap()).unwrap();
        assert_eq!(body["result"]["protocolVersion"], "2025-06-18");

        let note = post(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(note.status(), 202);

        // No context yet, so the tool reports that, as an event stream.
        let call = post(request("tools/call", json!({ "name": "recall" })))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(
            call.headers()["content-type"].to_str().unwrap(),
            "text/event-stream"
        );
        let text = call.text().await.unwrap();
        let data = text
            .lines()
            .find_map(|l| l.strip_prefix("data: "))
            .expect("a data line");
        let reply: Value = serde_json::from_str(data).unwrap();
        assert_eq!(reply["id"], 7);
        assert_eq!(reply["result"]["isError"], true);

        // The MCP pane's record: the address, the two refusals, the agent
        // (none named itself here) and nothing called without a context.
        activity.with(|log| {
            assert!(log.address.as_deref().unwrap().starts_with("127.0.0.1:"));
            assert_eq!(log.refused, 2);
            assert_eq!(log.clients.len(), 1);
            assert_eq!(log.clients[0].protocol, "2025-06-18");
            assert!(log.calls.is_empty());
        });
    }

    #[tokio::test]
    async fn calls_are_recorded_for_the_pane_with_their_results() {
        let root = std::env::temp_dir().join(format!("kognit-mcp-log-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".kognit")).unwrap();
        std::fs::write(root.join(".kognit/memory.md"), "- 2026-11-08 A note.\n").unwrap();
        let shared = shared_with(Some(root.clone()));
        answer(
            &shared,
            &request(
                "initialize",
                json!({ "protocolVersion": "2025-06-18",
                        "clientInfo": { "name": "claude-code", "version": "2.1.0" } }),
            ),
        )
        .await;
        answer(&shared, &request("tools/call", json!({ "name": "recall" }))).await;
        answer(
            &shared,
            &request(
                "tools/call",
                json!({ "name": "read_log", "arguments": { "name": "nope" } }),
            ),
        )
        .await;
        shared.activity.with(|log| {
            assert_eq!(log.clients[0].name, "claude-code");
            assert_eq!(log.calls.len(), 2);
            let recall = &log.calls[0];
            assert_eq!(recall.tool, "recall");
            assert!(!recall.running() && !recall.failed);
            assert!(recall.result.contains("A note."), "{}", recall.result);
            let read = &log.calls[1];
            assert_eq!(read.args["name"], "nope");
            assert!(read.failed, "{}", read.result);
        });
        shared.activity.clear_calls();
        shared.activity.with(|log| assert!(log.calls.is_empty()));
        assert_eq!(cut("abcdef", 3), "abc\n… (3 more characters)");
        assert_eq!(cut("abc", 3), "abc");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A context like the chat panel's, with an editor document, other
    /// tabs and an edits channel, and nobody to approve anything.
    fn editor_context(
        root: PathBuf,
        doc_path: DocKey,
        doc_text: &str,
        cursor: usize,
        open_buffers: Vec<(PathBuf, String)>,
    ) -> (Shared, mpsc::UnboundedReceiver<FileChange>) {
        let shared = shared_with(None);
        let (interact, _) = kognit_ai::interact::channel();
        let (edits, received) = mpsc::unbounded_channel();
        set_context(
            &shared,
            ToolContext {
                root: Some(root),
                doc_path,
                doc_text: doc_text.into(),
                caret: CaretInfo {
                    cursor,
                    cursor_line: 1,
                    selection: None,
                },
                interact,
                output_log: None,
                tasks: None,
                problems: None,
                egui: egui::Context::default(),
                open_buffers,
                edits: Some(edits),
            },
        );
        (shared, received)
    }

    #[test]
    fn restart_is_refused_while_the_editor_has_unsaved_changes() {
        // Only the check: a restart that went ahead would end the test run.
        crate::restart::set_unsaved(vec!["notes.md".into()]);
        let refused = restart_check(None).unwrap_err();
        assert!(refused.contains("unsaved changes (notes.md)"), "{refused}");
        crate::restart::set_unsaved(Vec::new());
        let ok = restart_check(None).unwrap();
        assert!(ok.starts_with("Kognit restarts in a few seconds"), "{ok}");
        assert!(!ok.contains("waiting for the user's review"), "{ok}");
        // An open review does not refuse the restart; the answer says it is
        // saved and restored only while the file remains unchanged.
        crate::restart::set_review_waiting(2);
        let ok = restart_check(None).unwrap();
        assert!(ok.contains("2 changed file(s) were still waiting"), "{ok}");
        assert!(ok.contains("review is saved"), "{ok}");
        crate::restart::set_review_waiting(0);

        crate::restart::set_running_jobs(vec!["server".into()]);
        let refused = restart_check(None).unwrap_err();
        assert!(
            refused.contains("background command(s) are still running"),
            "{refused}"
        );
        assert!(refused.contains("server"), "{refused}");
        crate::restart::set_running_jobs(Vec::new());
    }

    #[tokio::test]
    async fn format_document_writes_the_disk_unless_the_editor_has_changes() {
        let root = std::env::temp_dir().join(format!("kognit-mcp-format-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("data.json");
        std::fs::write(&file, "{\"a\":1,\n\"b\":[1,2]}\n").unwrap();
        let call = |shared| async move {
            let call = answer(
                &shared,
                &request(
                    "tools/call",
                    json!({ "name": "format_document", "arguments": { "path": "data.json" } }),
                ),
            )
            .await;
            call["result"]["content"][0]["text"].as_str().unwrap().to_owned()
        };
        // Open in the editor with an edit not saved: refused.
        let (shared, _) = editor_context(root.clone(), Some(file.clone()), "{}\n", 0, vec![]);
        let text = call(shared).await;
        assert!(text.contains("not saved"), "{text}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "{\"a\":1,\n\"b\":[1,2]}\n"
        );
        // Saved: formatted on disk (the built-in formatter, so nothing
        // needs installing).
        let (shared, _) = editor_context(root.clone(), None, "", 0, vec![]);
        let text = call(shared).await;
        assert!(text.starts_with("Formatted data.json"), "{text}");
        let formatted = std::fs::read_to_string(&file).unwrap();
        assert_ne!(formatted, "{\"a\":1,\n\"b\":[1,2]}\n");
        assert!(formatted.contains("\"a\": 1"), "{formatted}");
        // Once more: nothing to do.
        let (shared, _) = editor_context(root.clone(), None, "", 0, vec![]);
        assert!(call(shared).await.contains("already formatted"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn unsaved_files_shows_what_the_disk_does_not_have() {
        let root = std::env::temp_dir().join(format!("kognit-mcp-unsaved-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(root.join("b.txt"), "same\n").unwrap();
        let (shared, _) = editor_context(
            root.clone(),
            None,
            "a draft\n",
            0,
            vec![
                (root.join("a.txt"), "one\nTWO\n".into()),
                (root.join("b.txt"), "same\n".into()),
            ],
        );
        let call = answer(
            &shared,
            &request("tools/call", json!({ "name": "unsaved_files" })),
        )
        .await;
        let text = call["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("## untitled"), "{text}");
        assert!(text.contains("a draft"), "{text}");
        assert!(text.contains("## a.txt (unsaved changes)"), "{text}");
        assert!(text.contains("-two\n+TWO"), "{text}");
        assert!(!text.contains("b.txt"), "a saved tab is not listed: {text}");

        // Nothing unsaved: says so.
        let (shared, _) =
            editor_context(root.clone(), Some(root.join("b.txt")), "same\n", 0, vec![]);
        let call = answer(
            &shared,
            &request("tools/call", json!({ "name": "unsaved_files" })),
        )
        .await;
        let text = call["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("No unsaved changes"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn inserts_go_to_the_review_and_follow_each_other() {
        let root = std::env::temp_dir().join(format!("kognit-mcp-insert-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let (shared, mut received) = editor_context(root.clone(), None, "hello\n", 5, vec![]);
        for _ in 0..2 {
            let call = answer(
                &shared,
                &request(
                    "tools/call",
                    json!({ "name": "insert_at_cursor", "arguments": { "text": "!" } }),
                ),
            )
            .await;
            assert_eq!(call["result"]["isError"], false, "{call}");
        }
        let first = received.try_recv().unwrap();
        let second = received.try_recv().unwrap();
        // Proposals, as the API backend's are: reviewed before they apply.
        assert!(!first.applied && first.path.is_none());
        assert_eq!(
            (first.before.as_str(), first.after.as_str()),
            ("hello\n", "hello!\n")
        );
        // The second starts where the first left the text and the cursor.
        assert_eq!(second.after, "hello!!\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tokens_are_long_random_and_compared_whole() {
        let a = new_token().unwrap();
        assert_eq!(a.len(), 64);
        assert_ne!(a, new_token().unwrap());
        assert!(same_secret(&a, &a));
        assert!(!same_secret(&a[..63], &a));
        assert!(!same_secret("", &a));
    }
}
