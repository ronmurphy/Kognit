# Architecture

This document explains the shape of Kognit and the reasoning behind it. It is
written for someone learning Rust alongside the project, so it leans on the
"why" more than a typical design doc.

## The three crates

```
kognit-app ──► kognit-ai ──► kognit-core
   (GUI)         (LLM)       (document model)
```

Arrows mean "depends on". Nothing points the other way. `kognit-core` knows
nothing about Claude or egui; `kognit-ai` knows nothing about egui. This is the
single most important rule in the codebase, because it means:

- The document logic is testable with plain `cargo test` and no window.
- The AI layer is testable with a fake provider (see `agent.rs` tests).
- The GUI could be swapped (for Qt via cxx-qt, say) without touching the rest.

## kognit-core: documents and edits

`Edit { start, end, text }` is the atom. "Replace chars `start..end` with
`text`." Insertions and deletions are just special cases. Applying an edit
returns its *inverse*, which is what makes undo work: undo applies the inverse,
redo applies the inverse of that.

Indices are **char** indices, never byte indices. Rust strings are UTF-8, and a
byte index can point into the middle of a character. Char indices are also what
a human or an LLM would naturally count.

`Document` wraps a `String` plus the undo and redo stacks. The `String` is a
conscious shortcut. Serious editors use a *rope* (a tree of string chunks, so
inserting in the middle of a large file is cheap). egui's stock text widget
needs a plain `&str`, so a rope would be converted to a string every frame and
buy nothing. When Kognit gets its own text view, the `String` becomes a rope
and only this crate changes.

Typing produces one `set_text` per keystroke. Those are merged into one undo
entry until the user pauses (`end_edit_group`), so Undo steps back a word or a
line rather than a letter.

## kognit-ai: talking to the model

### Types mirror the wire format

`Message`, `ContentBlock`, `ToolSpec` and friends in `types.rs` serialise to
exactly the JSON the Anthropic Messages API expects. That is a deliberate
choice: Claude is the first target and it keeps the client thin. A second
provider would convert at its own boundary.

### Provider trait

The trait also has `list_models` with a default empty implementation, so a
provider that cannot enumerate models still compiles. The app fetches the
list once per provider build and shows it in the chat header.

```rust
#[async_trait]
pub trait Provider: Send + Sync {
    fn display_name(&self) -> String;
    async fn stream(&self, request: ChatRequest,
                    events: Option<UnboundedSender<StreamEvent>>) -> Result<ChatResponse>;
}
```

One method. Send the conversation, get events while it streams, get the full
message at the end. `async_trait` is needed so the trait can be used as
`Arc<dyn Provider>`; Rust's native `async fn` in traits is not yet usable
through `dyn`.

### The Claude client is raw HTTP

There is no official Rust SDK, so `anthropic.rs` builds the JSON body with
`serde_json::json!`, POSTs it with `reqwest`, and parses Server-Sent Events by
hand. SSE is just text: `data: {...}` lines separated by blank lines. We buffer
bytes until we see `\n\n`, because a network chunk can split anywhere.

`MessageAssembler` rebuilds the final message from the deltas. Content blocks
arrive by index: `content_block_start` opens one, deltas append, `message_stop`
ends the whole thing. Thinking blocks are kept (including their signature)
because the API expects them echoed back on later turns.

Things worth knowing about the current API that the code handles:

- Thinking is always on for current Opus models. We only choose whether to
  *display* a summary of it. `output_config.effort` is the knob for depth.
- We set `eager_input_streaming: true` on tools so a large edit streams in as
  it is generated. The trade-off is the server no longer validates the JSON, so
  we parse strictly and, if it fails, send the model an error result instead of
  guessing.
- `fallbacks: "default"` plus its beta header opts in to server-side retry on
  another model if a safety classifier declines. It is a setting; turn it off
  if you prefer.
- `stop_reason: "refusal"` is a real outcome and is surfaced as an error rather
  than an empty reply.

### The agent loop

`agent.rs` is the heart of "Claude can edit":

1. Send the conversation.
2. If the reply's `stop_reason` is `tool_use`, run every requested tool via the
   `ToolExecutor`, collect the results into **one** user message, and go to 1.
3. Otherwise, done.

All results for one turn go back in a single message. Splitting them is a
protocol error and also teaches the model to stop calling tools in parallel.

`run_agent` is generic over the event type: `E: From<AgentEvent>`. The GUI
defines its own `UiEvent` enum, implements `From<AgentEvent>` for it, and the
loop sends straight into the GUI's channel. No adapter task needed.

### Tools

`ToolExecutor` is a trait with two methods: `specs()` (what to advertise) and
`execute(name, input)`. The AI crate never sees a document. The app implements
the trait in `doc_tools.rs` as `WorkspaceTools`, which exposes these tools:

| Tool | Acts on | Purpose |
|---|---|---|
| `read_document` | active snapshot | see the current text |
| `edit_document` | active snapshot | replace one unique occurrence, or every one with `replace_all` |
| `write_document` | active snapshot | replace everything (new/tiny files) |
| `list_files` | workspace | discover files (noise dirs skipped) |
| `search_files` | workspace | regex search, `path:line: text`, capped with `offset` paging; `{a,b}` globs; open docs searched from memory, unsaved buffers included |
| `read_file` | workspace | look at a file without switching; optional line range |
| `open_file` | workspace | make another file (or `untitled`) the active snapshot |
| `get_selection` | editor | what the user highlighted, with line numbers |
| `insert_at_cursor` | editor snapshot | add text at the user's cursor |
| `run_command` | shell | `sh -c` in the workspace root; **approval required**; pending edits are flushed to disk first; `log_name` saves a timestamped log, `log_level` sets `RUST_LOG` |
| `read_log` | `.kognit/logs/` | tail or regex-search a saved log with context; lists logs without a name |
| `start_command` | shell | like `run_command`, but the command goes on in the background (a `tokio::spawn`ed `run_registered`) after the call returns with its first few seconds of output; always logged as `.kognit/logs/<name>.log`; stopped after 2 h by default (max 8); **approval required** |
| `read_command_output` | Tasks + log | a background command's state and the log lines since the last read (a per-name mark kept in `Tasks`), newest 200 at most; lists them without a name |
| `stop_command` | Tasks | the Tasks pane's Stop for a named background command, then its last output |
| `get_diagnostics` | shell | `cargo check`, or `tsc` and ESLint, or ruff and mypy (several chained in one command, one card), parsed to file:line; optional `package` (`-p`); **approval required**; same flush |
| `format_document` | `format.rs` | the editor's Format Document on a file: the project's `[format]` command, the built-in dprint formatter, or the usual installed one; the built-in assistant gets it as an edit for review; over MCP it writes the disk (refused while the editor has the file unsaved); no card |
| `run_tests` | shell (`testrun.rs`) | the project's test command (`[test]` in `kognit.toml`, else Cargo, Go, a `package.json` script, pytest) with an optional filter; the output read to counts plus each failing test's name, location and reason (Cargo's exactly, others by the marks runners share); raw log tail if no failure could be read; `log_name` keeps the whole output for `read_log`; **approval required**; same flush |
| `ask_user` | user | pause with a question and optional answers |
| `screenshot` | window | `egui::Context::request_screenshot` of the next frame, scaled to 1568px, returned as an image block; PNG kept in `.kognit/screenshots/` |
| `git_status` / `git_diff` / `git_log` | shell | read-only git, no approval; `git_status` can list ignored paths |
| `git_show` / `git_blame` | shell | read-only history; a `rev` starting with `-` or holding odd characters is refused (git would read it as an option) |
| `web_search` / `fetch_url` | network (`web.rs`) | API backend only (Claude Code has its own); a page as Markdown, public addresses only, each redirect checked; `fetch_url` asks first outside documentation and code hosts, because a URL can carry data out |
| `git_commit` | shell | `git add` + `git commit --only` of the named paths; ignored and secret-named files refused; **approval required** |
| `git_fetch` / `git_push` | shell, network | `git fetch`, then the branch's standing against its upstream; `git push` of the checked-out branch (`-u origin <branch>` when it has no upstream), never forced, the card listing the commits. Prompts are off (`GIT_TERMINAL_PROMPT=0`), so a remote that wants a password fails instead of hanging; **approval required** |
| `code_map` | filesystem (`codemap.rs`) | read-only; definitions, their users and the "possibly unused" list, by matching names |
| `go_to_definition`, `find_references` | language server (`lsp.rs`) | the project's own server from `[language_servers]` in `kognit.toml`, started after one card and kept running; exact where `code_map` is by name |
| `project_tools` / `add_project_tool` / `remove_project_tool` / `run_project_tool` | `kognit.toml`, `.kognit/tools.toml`, shell | the project's Tools menu (`project_tools.rs`): list (and search installed programs), add (**approval required**), remove, and start one by name, which is `start_command` with the tool's command (**approval required**) |
| `rename_file` / `delete_file` | filesystem | **approval required**; reported back as `FsEvent`s |
| `remember` / `forget` / `recall` | `.kognit/memory.md` | append a note; remove notes; read the notes |

**The project's environment.** `kognit.toml` (`workspace::ProjectConfig`,
the committed file and the personal `.kognit/kognit.toml` merged key by
key) may hold an `[env]` table. `workspace::project_env` turns it into the
variables for one command: `${workspace}` and `${run}` filled in (the
latter new on every call, from the time and a counter), names that are
not plain variable names or look like secrets left out. `doc_tools`'
`command_env` puts it under the call's own variables for `run_command`,
`start_command`, `run_tests` and `get_diagnostics`, and the Problems
pane's Run check uses it too; the card and the Tasks row show it in front
of the command. Git commands do not get it: a project that moves
`XDG_CONFIG_HOME` would otherwise take git's identity away. The point is
agent-first safety: a project rule ("each test run has its own data
folder") becomes the default rather than something to remember.

**The code map** (`codemap.rs`). "Who uses this?" without a compiler,
the way Brad once wrote such a tool: find the definitions, then count
the names. The definitions come from the Outline's line scanner, so
every language it knows is covered. The counting is where the care is,
because names collide: a project's own `push` must not be credited with
every `list.push(x)`. So each word is recorded with how it is written
(after a `.` or not; followed by `(`, `!`, `::` or nothing) and each
definition has a `Form` saying which of those are uses of it: a function
that stands alone only `name(…)`, a method any call, a macro `name!`, a
module `name::`, a type any mention. A method also carries its owner's
names (the `impl` type, the class, a GDScript file's `class_name` and
file name) and is only looked for in files that say one of them.
"Possibly unused" is "no appearance beyond its definitions" (for a
function that stands alone, no appearance not after a `.`), minus what
is reached without being named: tests, trait methods, `main`, modules,
an engine's callbacks. The names a framework, an engine or a test runner
calls by name (unittest's `setUp`, pytest's hooks, Go's benchmarks,
Django's view and form hooks, Unity's messages, the lifecycle methods of
web components, React, Vue, Angular and Lit) are lists in
`called_for_you.rs`, each with the documentation it was read from and
used only where it applies (Django's in a file that imports Django,
Unity's in one that uses `UnityEngine`, a script's only on a method), so
a project's own `get` or `update` elsewhere is still checked. Files come from `git ls-files` when there is a
repository, so ignored copies and build output are not taken for the
project; a file too large to read is named in the answer, since what it
uses then looks unused. `main.rs` has `--code-map` to print the same
answers from a terminal.

The map is kept, one per open folder (`codemap::shared`). Each time it
is asked for, the project's files are listed and a hash is made of their
paths, sizes and modification times; if that fingerprint is the kept
map's, the kept map is handed out (an `Arc`, so the tool and the pane
hold the same one), else the files are read again. So it cannot be
stale, and costs a directory listing when nothing changed. A name's and
a file's answers are data first (`NameReport`, `FileReport`); the text
the agent reads and the rows the pane draws are both written from them,
so the two cannot disagree.

**Notifications** (`notify.rs`). The hard part is not sending one (the
`notify-rust` crate, over the D-Bus connection the file dialogs already
use) but knowing the user is elsewhere. Kognit notices a finished turn
or a waiting card while drawing a frame, and a hidden window draws no
frames. So the events are reported where they happen, on the agent's
threads (the API task's end, the ACP prompt's reply, an ACP permission
request, a tool about to ask for approval), and each starts a short
check: ask for a repaint, wait 1.2 seconds, then read three atomics the
app writes on every frame it does draw (a frame counter, "had the
keyboard", "a card is up"). No new frame means the window is not shown:
notify. A frame without focus: notify, for a waiting event only if a
card is really up (the window decides that; auto-approve answers
without one). The module does nothing until the first frame has given
it the egui context, which is also why tests and the windowless
commands stay silent.

**Formatting** (`format.rs`). `format(root, path, text)` returns the
formatted text, "unchanged", "nothing formats this" or a one-line
failure, and nothing else in Kognit knows how. Three sources in order:
the project's command for the ending (`[format]` in `kognit.toml`), a
built-in formatter, the language's usual program if it is on `PATH`. A
command is a filter, run with `sh -c`, the text written to its input
and its output read on threads of their own (a formatter that prints
while it reads would otherwise deadlock on a full pipe), killed after
five seconds, and refused if it prints nothing for a text that was not
empty: a formatter that edits the file in place would otherwise empty
the document. The built-in one is dprint's TypeScript, JSON and Markdown
formatters used as libraries (39 crates, about a minute and a half more
on a clean build, 7 MB more in the program). Before formatting it reads the file's own style
(tabs, indent width, the commoner quote, whether any line ends in a
semicolon) and configures dprint to match, so the first format of an
existing file is not a restyling. The editor takes the result through
`replace_text`, one undo step, with the cursor kept on its line and
column. Saving calls it only for the user's saves, never for what the
agent wrote, and not during a turn or a review.

**The Search pane** (`search_pane.rs`) is find in files, built the same
way: `poll` each frame, the search on a thread of its own, the answer
over a channel. A search starts a quarter of a second after the last
change to its controls. Each has a number; starting one moves a shared
counter on, a worker checks the counter between files and gives up when
it is no longer its own, and an answer that arrives with an old number
is dropped. So typing fast never shows a stale list. The files are the
code map's list (`codemap::project_files`, git's view of the project),
and plain text is searched as an escaped regular expression, so the
three switches are one code path.

**Language servers** (`lsp.rs`). The code map matches names; a
language server knows. `go_to_definition` and `find_references` ask the
server a project names in `kognit.toml` (`[language_servers.<name>]`:
`command`, `args`, `extensions`), over the Language Server Protocol on
the program's standard input and output. The first version (Copilot's)
started a server for each question and stopped it. Tried against real
servers, that gave wrong answers and not only slow ones: rust-analyzer
asked the moment it started said "no references" for a function with
sixteen, and the TypeScript server answered from its quick
syntax-only helper, which gives a file's own `import` line as the
definition. A server has to load the project first, and it does not
refuse questions while it does. So the design is:

- **One server per project and language, kept running.** A registry
  (`SERVERS`) holds a handle to each; `query` finds or starts one.
  Each server is an actor: one tokio task owns the process's input and
  all the state, a second reads its output, and questions arrive on a
  channel, so nothing is locked while waiting. It is started directly
  (no shell), in its own process group, with the environment cleaned
  of secret-looking names, and is on the list `shell::stop_everything`
  kills when Kognit closes. It has a row in the Tasks pane, whose Stop
  button ends it; it also ends when another folder is opened
  (`stop_for_other_folders`) and after fifteen minutes with no
  question.
- **Ask when it is ready** (`Readiness`). Servers report their loading
  as `$/progress` notifications; rust-analyzer also sends
  `experimental/serverStatus` with `quiescent`. A question waits until
  no progress is running and none has started or ended for half a
  second (and at least a second and a half after the start, since a
  server announces nothing in its first moments), or until the server
  says it is quiescent. The wait is capped (two minutes for the whole
  question), after which the tool says the server is still loading,
  which is different from "no results".
- **Documents.** The server is told the file asked about with
  `didOpen`, and `didChange` when its text differs next time; the text
  is the editor's when the file is open there with unsaved changes.
  After sending either, the question goes to the back of the queue so
  readiness is checked again.
- **Habits** (`Habits::of`). What one server needs that the protocol
  does not say. For typescript-language-server: `useSyntaxServer:
  never`, so no answer comes from the syntax-only helper; and, when the
  folder has no `tsconfig.json` or `jsconfig.json`, every code file is
  opened first (up to 500 files or 8 MB), because without a project
  file it only knows the files it was shown (2 of 25 references found
  otherwise). A project can set both itself (`initialization_options`,
  `open_files`).
- **One card.** `lsp::needs_start` says whether a question would start
  a server; only then is there an approval card (the MCP server works
  this out per call, since `NEED_APPROVAL` is a fixed list). A running
  server answers without asking.
- **The new editor's completion and hover** (`lsp_assist.rs`). egui-pop
  asks an `AssistProvider` while code is typed; Kognit's sends the
  question to the running server through `Live` (the file's server
  from `kognit.toml`, resolved once per editor) and awaits the answer
  on the tokio runtime, as the request comes on the interface thread.
  `Live` never starts a server: that runs a program the project names,
  which the user starts (Tools ▸ Start rust-analyzer and the like, one
  item per server the project names, like a project
  tool) or approves for the agent. These questions are `interactive`:
  after a `didChange` they go straight out instead of to the back of
  the queue to wait half a second for the server to settle (a server
  takes messages in order, so it answers about the new text); before
  the server has finished loading they still wait, up to three seconds,
  and then the file's words are offered instead. Columns are converted
  between characters and UTF-16 units both ways. Kognit declares no
  snippet support; a snippet sent anyway is made plain text.
  `tools/fake-lsp.py` is a small server for the tests and for trying
  it by hand.
- **Starting by itself** (`auto_lsp.rs`, off by default: Settings ▸
  Advanced ▸ Language servers). When the open file has a server that is
  not running (`lsp::server_of_file`), `auto_lsp::decide` says start,
  ask, or nothing. The command is the project's, and a cloned project
  is someone else's, so starting needs an approval kept in the user's
  config (`approved_language_servers`: project folder, server name and
  the whole command line), never in the project folder, where the
  project could approve itself. A changed command is a new approval.
  "Not now" lasts until Kognit closes. The check runs when the open
  file changes and once a minute, which restarts a server that stopped
  idle while its file stayed open; it is not done at project load, so
  a project whose code is not looked at starts nothing.
- **Answers** are `path:line:column: the line of code`, paths from the
  project folder, with a count first for references and a per-file
  tally when there are more than a hundred. A location outside the
  project (a dependency) is given by its full path and marked.

Measured through this code: rust-analyzer on Kognit, 16.6 s for the
first question and 0.76 s for the second, all sixteen references;
typescript-language-server on a 15-file JavaScript project with no
`jsconfig.json`, 25 of 25 in 2.2 s; on zustand, 192 references in ten
files. Godot 4.7 on OFR (GDScript, over its port): 9 references in 3
files in 3.3 s, a definition in 0.04 s once connected. Not there yet:
rename.

**Go to definition** (`lsp_assist::find_definition`). F12 is taken by
the app before either editor sees it and answered on a thread: the
running server's answer (`Live`, never starting one), which stands even
when empty, since a built-in has no place in the project and a match by
name would guess; with no server, the code map by name, the same
file's definition first. Ctrl+click is egui-pop's: it asks the assist
provider's `definition`, which uses the same function, and reports a
`Signal::Definition` that `PopEditor::show` hands up with the line
clicked (egui-pop has already moved the cursor when the place is in
the same file). Both end in `KognitApp::jump_to_definition`, which
records the place left for Back, opens the file if needed and selects
the name.

**A server on a port** (Godot's). `port` in the server's table, with or
without `command`. `start` connects when something listens there
already (nothing is started, nothing asked: `needs_start` and
`auto_lsp::decide` count only a program as needing approval); else it
runs the command and `open_link` retries the port every quarter second
(up to five minutes: Godot imports a new project's assets first),
giving up if the program ends. The server's task reads and writes
through `Box<dyn AsyncRead/AsyncWrite>`, so pipes and a TCP connection
are the same to it. Only a program Kognit started is stopped with the
server; a connection is just closed. Godot answers for the project its
editor has open, whatever the client's root, and says which in a
`gdscript_client/changeWorkspace` notification as it is initialized:
`other_project` turns a different folder into an error. Godot sends no
progress, so readiness is the 1.5 s floor; its server is loaded by the
time it listens.

**The Code map pane** (`codemap_pane.rs`) follows the Git pane's
pattern: the app calls `poll` every frame; the map is read on a thread
of its own when a folder opens and its reply comes back over a channel;
while the pane is on screen (it notes when it was last drawn) and the
window has the focus, it asks again every four seconds, and the worker
answers "unchanged" when `shared` returns the very map the pane has.
The lists that need every definition's use count are made on the worker
too. A pick is kept as text (a name with its file and line, or a path),
not as a place in the map, so it survives the map being read again. A
click that opens a file returns the same `Jump` a Problems row does.

One tie between files is read instead of guessed (`imports.rs`):
JavaScript and TypeScript modules say what they take from each other.
The `import` and `export` statements of each file are read as text
(names, `as` renames, the default export, `* as`, `import('…')`,
`export … from`), each path is looked up among the project's files
(the ending left off, a folder's `index`, `@/` for `src/`), and each
imported name is followed through files that only hand it on to the
file that defines it. A top-level function, class or exported variable
of a module is then counted in another JavaScript file only if that
file imports it, under the name the import gives it; the files a file
"uses code from" are the ones it imports from; and an exported thing
no file imports and uses is a suspect, unless its file is one nothing
imports (a page, a configuration file, a library's front door: its
exports are for whoever loads it). A file without these statements is
an old-style script and keeps the name matching. A name on its own
definition line and in an import list is never counted as a use.

CommonJS is read the same way: `const x = require('…')` (the whole
file under one name), `const { a, b: c } = require('…')`, and
`module.exports = { … }`, `= name`, `= function`, `exports.x = …`. A
CommonJS file is ruled as a module only when every `module.exports` in
it could be listed (`= makeRouter()` cannot), since a missed export
would make its code look unused. Python's imports (`import a.b`,
`from .x import y`, looked up as `a/b.py` or `a/b/__init__.py` from the
project folder, `src/` or beside the file) and the imports in a Vue or
Svelte component's `<script>` are read as ties only: they show in a
file's "uses code from" and "used by", and they decide which files
nothing imports, but the names those files use are still matched
loosely, because Nuxt hands components things unasked and Python
reaches code by `getattr` and decorators. A Python import line counts
as a mention, as `__init__.py` often only hands names on. A Python file
that imports a whole module (`from app import views`) counts
`views.show()` as a use of `show`. The files nothing imports are listed
after the suspects: per family (JavaScript with components, Python),
only once that family has any import between files, and leaving out
tests, `__init__.py`, `.d.ts` and old-style scripts.
Folders named `vendor`, `node_modules` and the like are mapped but
kept out of the rankings and the suspects.

**The project's tools** (`project_tools.rs`). Kognit knows no toolkit; a
project says which programs its work needs, as name and command, and
those become the Tools menu, "Tool: …" rows in the palette, and four
agent tools. The list is merged by name from `kognit.toml`'s `[tools]`
(the team's), `.kognit/kognit.toml` and `.kognit/tools.toml`, the only
one Kognit writes (a whole-file rewrite of a file it owns, so no
comment-preserving TOML editing is needed). A tool runs through
`doc_tools::start_background`, the same path as `start_command`: in the
project folder, with the project's `[env]`, as a named Tasks row with a
log, so `read_command_output` and `stop_command` work on it whoever
started it. The rule for cards follows from one fact, that a menu click
runs with no question: the agent adding a tool always shows the command
on a card; the agent running one asks like any command; the user's click
asks nothing. One tool can be the Run button (`run_tool`, a plain key in
the same files; "none" is written as an empty name so a personal choice
can switch off the team's): ▶ beside the menus and F5 start it through
the same `start_project_tool`, and since a tool's task carries its slug
as its name, "is it running" and Stop (■, Shift+F5) are a lookup in the
Tasks registry, with no state of their own. Add a tool… searches the computer's desktop entries and
`PATH` (`installed_programs`), read once when the window opens.

**The built-in web server** (`web_server.rs`) is offered as one more
tool, `Web server (built in)`, added to the list by the app (not read
from a file) when the folder has HTML within two levels, or while it
runs. So it shows in Tools and can be the Run button without new
plumbing; `start_project_tool`, "is it running" and Stop check for its
name and start or drop a `WebServer` instead of a task. It is hyper on
the app's tokio runtime, an accept loop whose connections live in a
`JoinSet`, so dropping the server (stop, or another folder) aborts all
of it. Live reload needs no watcher: the server keeps the set of files
it has sent, and `/__kognit/reload` answers a hash of their
modification times, which the script added to each HTML page polls.

### System prompt and caching

The system prompt is built per send from `docs/AGENT-GUIDE.md` (compiled in
with `include_str!`; its `common` and `api` sections, which describe the
workflow and every tool), the workspace and document names, the project
instruction file (`KOGNIT.md`, else `CLAUDE.md`, else `AGENTS.md`, capped),
and the memory file (capped). An ACP agent gets the guide's `common` and
`acp` sections and a "This session" block (`chat::acp_preamble`) as each
agent starts (`acp::Setup::guide`). An agent that advertises
`sessionCapabilities.systemPrompt` (an unstable part of ACP, behind the
crate's `unstable_session_system_prompt` feature; Claude Code's adapter has
it) gets it as the session's system prompt, appended to its own, on
session/new. The agent then knows Kognit before any message, including
one typed on the phone with Remote Control, it survives compaction, and
the user's messages reach claude.ai as they were typed. Claude Code keeps a
session's first system prompt when the session is loaded again and ignores
a new one (tested: a code word given at load was unknown, the one given at
creation was still known), so a loaded session that began without the guide
(started before this, or outside Kognit) is sent it as a message of its own
right after the load, before Remote Control (`acp::send_guide`); its text
ends with the `---` line, so replays and History titles show nothing for
it. `claude_sessions::guide_in_system_prompt` reads the first
`prompt_snapshot` line of the transcript to tell. Any other agent gets it
ahead of the first prompt Kognit sends, ended by a `---` line, and not
ahead of a slash command, which must be the whole message. The chat's
"Connected to" line says which. The API backend's system prompt is sent
as a single text block with `cache_control: ephemeral`, which caches the
tool definitions and the prompt across turns of one conversation. Anything that changes per message (the
selection, review notes) goes into the user message instead, so the cached
prefix stays byte-identical.

The memory file reaches every new conversation, so a stale note misleads
every session after it. The Memory pane (`memory.rs`) shows it as notes:
a note is a bullet, a `- ` line plus the lines indented under it, with an
optional `YYYY-MM-DD:` date (what `remember` writes; dates are local, for
people to read). Everything else in the file is kept as it is. An edit or
delete reads the file again and finds the note by its content, not its
line number, because an agent may have written to the file since the pane
read it; if the note is gone the change is refused. The pane re-reads the
file when its modification time moves (checked at most twice a second,
with a repaint every two seconds while it shows). The token figure is the
memory as sent (`load_memory`, capped at 32 KB) at about four characters a
token.

The To do pane (`todo.rs`) is the same idea for the plan rather than the
facts: `TASKLIST.md` in the workspace root, a Markdown checklist that the
user and agents both edit. Both panes share `bullets.rs` (a bullet and its
indented lines; replace or delete one bullet, found again by content, and
leave the rest of the file alone). An item is `[ ]` or `[x]` (a plain
bullet counts as open); `##` and deeper headings group items; the `#`
title is the file's name. `todo::open_items` gives each new conversation
the open items (sections with nothing open are dropped, capped at 8 KB),
in the system prompt and the ACP preamble, whose session block also says
how many there are. Unlike memory, the file is in the workspace, so a
change made during an agent turn would land in that turn's review as if
the agent had made it: the pane is read-only while a turn runs. Memory and
To do sit in the panel's tab group by default and show and hide with it;
View ▸ Panels has an item for each that opens the panel on its tab
(`layout::is_showing` decides the tick).

### Approvals and questions mid-run

`ToolExecutor::execute` is `async`. A tool that needs the user sends a
`UserRequest` (`kognit-ai/src/interact.rs`) down a channel and awaits a
one-shot reply. The chat panel drains that channel each frame, shows a card
(Allow/Deny, or the question with option buttons and a text field), and
replies when clicked. Nothing blocks: the tokio worker is free while the
card sits there, and the agent loop simply has not received the tool result
yet. "Always allow this exact command this session" is a `HashSet<String>`
of command strings in the chat panel; matching requests are answered
without a card. The `auto_approve_tools` setting (off by default) answers
every approval the same way, leaving an "Auto-approved" line in the
transcript; `ask_user` questions are never auto-answered.

Tools that change the disk directly (rename, delete, and any shell command)
record an `FsEvent`. When the run ends the app replays them: a renamed open
file keeps its editor state under the new path, a deleted open file turns
into an untitled buffer with its text intact, and the file tree refreshes.

Commands run through `shell::run_shell`: `sh -c "( cmd ) 2>&1"` so output
order is preserved, `current_dir` = workspace root, `env_clear` then only
variables whose names contain none of KEY/TOKEN/SECRET/PASSWORD/ANTHROPIC
are copied back, output streamed into a buffer as it arrives so a timeout
that kills the child still returns what it printed, a two-second drain cap
so a background process the command left behind cannot hold the pipe open
forever, and head+tail truncation of long output. `run_shell_with` adds an
environment and a `LogSink`: every complete output line is written to the
log file as it arrives with a `[+seconds]` prefix (header: command, cwd,
start time, env; footer: how it ended), so the file is useful even when the
program never finishes. `get_diagnostics` is `run_shell` plus two regexes for the
cargo short format and tsc's `file(line,col)` format.

**Tests in any language** (`testrun.rs`). `plan` says how a project's
tests are run: its own `[test] command` (and `filter`, a command with
`{filter}` in it), else the usual one for what the folder holds. Cargo's
output keeps its exact reader (`shell::parse_cargo_test`); everything
else goes through `read_output`, which knows no runner by name and looks
for the marks they share: pytest's `FAILED file::test - why`, Jest's
`● name` blocks, a `FAIL` or `✖` in front of a name (Vitest, Node's own
runner, home-made ones), Go's `--- FAIL:`, TAP's `not ok`, and for the
place a stack line or `file:line:` nearby. The lines that count things
up are kept as the summary. Like the code map it is a reader of text,
so it is allowed to miss: a failed run with no failure read returns the
end of the log, and the agent is no worse off than with `run_command`.
The Problems pane's Run tests button and `kognit --run-tests` use the
same two functions. What a general reader cannot know, the project says:
`[test] watch` is a list of regular expressions for lines that are
always reported (a suite's own "PROBLEM:" lines), `show` one for lines
that go in every summary without being problems, `timeout_secs` its
time limit. Before reading, the output is made what a terminal would
show: colour codes out, and of a line written over in place (a progress
line, with carriage returns) only the last writing.

`run_tests` uses `run_shell_full`, which skips the truncation: a failing test
reported in the middle of a long log must still reach the parser, and only
the summary goes to the model (the Agent output tab gets the truncated log).
`shell::parse_cargo_test` reads libtest's plain output line by line rather
than `--format json`, which needs nightly. It tracks the current test binary
from cargo's `Running ...` / `Doc-tests` lines, takes counts from each
`test result:` summary (falling back to the `test x ... ok` lines when a
binary crashed before its summary), and matches each `... FAILED` line to
its `---- name stdout ----` section, keyed by (binary, name) because two
binaries can both have a `tests::it_works`. From a section it takes the
`panicked at file:line:col:` location, the message after it, and anything
printed before it. `format_test_report` (in `doc_tools.rs`, a free function
so it is testable without cargo) caps the number of failures and lines, and
when the report is empty or the run failed without a failing test, appends
the last 40 lines of the log instead.

The editor reads the cursor and selection back out of egui's text widget
state each frame (`EditorPane::caret`). At send time they travel in
`AgentContext`; with "Attach selection" on, the highlighted text is also
prepended to the user's message with its file and line range.

Paths from the model go through `workspace::resolve_path`, which rejects
absolute paths and `..`, so a prompt-injected path cannot leave the folder.

## kognit-app: the GUI

### Threads

egui is immediate mode: `KognitApp::ui` runs every frame, redraws everything,
and must return quickly. Network calls cannot happen there. So:

- A tokio runtime lives in the app struct.
- Pressing Send spawns a task on it that runs the whole agent loop.
- The task sends `UiEvent`s through an unbounded channel.
- Each frame, `ChatPanel::poll_events` drains the channel with `try_recv`
  (non-blocking) and updates what is drawn.

The task calls `ctx.request_repaint()` when it finishes so the window wakes up
even if the mouse is still.

### Saved conversations

`chats.rs` writes the conversation to `.kognit/chats/<id>.json` after every
completed turn (API `Done`/`Failed`, ACP `PromptDone`/`Error`), on New chat,
when another chat is loaded, and from eframe's `on_exit`. Two things are
saved: the transcript `entries` (what you saw, so it renders again exactly)
and, for the API backend, the wire `history` (so the model resumes with
full memory). The write goes to a `.tmp` file and is renamed into place, so
a crash cannot leave a half-written chat. Ids start with the UTC time, so
sorting ids sorts by age, and the History menu reads the folder only when
it opens. An ACP agent's memory lives in the agent process, so a resumed
ACP chat (or an ACP chat resumed under the API backend, or a Claude Code
session opened under it) gets a recap as the next prompt's pending note
instead (`ChatPanel::recap`). A transcript up to 8000 characters goes
whole. A longer one gets the user's last five typed requests (300
characters each), the last 6000 characters, and the path of a plain-text
copy, `.kognit/chats/<id>.txt` (`chats::save_transcript`), with the advice
to search it before reading. The note is re-sent with every later prompt
as part of the history, so it stays near 2,000 tokens however long the
chat was; loading the agent's own session (a Claude Code row) is the
full-memory choice and costs the whole conversation. The text copy exists
because the JSON keeps each message on one line with escaped newlines,
which makes poor `path:line` search hits. `search_files` skips hidden
folders, so a glob that starts in one (`.kognit/chats/<id>.txt`) walks it;
`.git` and the other always-skipped folders stay skipped.

A saved chat also records `acp_session`, the agent session it ran in (set
from `AcpEvent::Ready`, kept in `chat_acp_session` so it outlives the agent
process), so History can name the Claude Code session that is the same
conversation. The list details (`ChatMeta`: a title from the last thing the
user typed, so chats that began alike are told apart, plus who it was with,
message count and the first prompt) are worked out from the whole chat when
the menu opens, which
gives older chats the same details: their title and prompts skip turns the
user did not type (`claude_sessions::typed_text`), and `fill_speakers`
names their replies from the transcript's "Connected to X." line, since
replies only record their speaker from 2026-11-08. Bookmarks
(`bookmarks.rs`) are two id lists, Claude Code sessions and Kognit chats,
in `.kognit/bookmarks.json` beside `chats/`; Claude Code's own files are
never written. The History menu uses `MenuConfig` with
`CloseOnClickOutside` so a star or delete click keeps it open; opening a
row closes it with `ui.close()`.

### Snapshot editing and review

The background task cannot touch the live `Document` (it is owned by the GUI
thread and egui is not thread-safe). Instead, `WorkspaceTools` starts with a
*snapshot* of the editor's text when you press Send, and `open_file` adds
snapshots of other files loaded from disk. The model's edits are applied to
the active snapshot, so it sees its own changes if it reads again. The tools
write nothing to disk on their own. When the task finishes, the GUI receives
one `FileChange { path, before, after }` per snapshot that changed, plus
which file should be active in the editor.

One exception, because a check that cannot see the edits is useless: when the
model asks to run a command, `get_diagnostics` or `run_tests` while it has pending edits,
the approval card says which files will be written first, and approving it
flushes those snapshots to disk (`approve_command`, `flushed`). Such a file is
then reviewed in keep-or-revert mode like an ACP edit (`FileChange::applied`),
its final text is written again when the run ends, and the editor reloads it
from disk before the review opens. Declining the command writes nothing.

For this to be correct the two copies must not diverge, so the editor is
read-only while the agent is running. That is the "Claude is editing…" state.

`before` and `after` go into a `DiffReview` (in `kognit-core/src/diff.rs`),
which splits the difference into line hunks using the `similar` crate, with
three lines of context like `git diff`. The review pane (`review.rs`) draws
each hunk with Accept and Reject. `merged_text()` rebuilds the document with
only the accepted hunks, and that is applied as a single `Edit::replace_all`,
so one Undo reverts the whole review.

Changes to several files are reviewed one at a time through a queue in
`app.rs` (`advance_review`). The file already on screen goes first. Moving to
the next file means opening it in the editor, and if the current one has
unsaved changes the usual Save/Discard/Cancel dialog appears first, with a
line explaining that Claude also changed the next file. Cancel drops the rest
of the queue. This is the single-document model showing its limits; tabs will
remove the interruption.

One subtlety: the model's tool results already said "replaced", so after a
partial rejection the model's picture of the document is stale. The chat
panel remembers this and prepends a short note to the next prompt telling the
model how many changes were rejected and to re-read before editing.

### Markdown and images

`egui_commonmark` renders Markdown. Image paths in Markdown are relative to the
*file*, but egui's image loader resolves them relative to the *process*. 
`absolutize_image_links` rewrites `![x](img/a.png)` to a `file://` URI next to
the document before rendering.

### Settings

Plain TOML in the platform config directory. `#[serde(default)]` on the struct
means new fields can be added without breaking old config files.

The Settings window is in `src/app/settings_ui.rs`, a child module of `app`
(declared with `mod settings_ui;` inside `app.rs`), so it can use the app's
private fields without making them public. It is a resizable window holding
panels, as the main window does: Save along the bottom, the page list on the
left (`settings_ui::Page`), and the chosen page's grid in the middle. Every
control edits `Settings` in place, so most changes show at once. Two kinds of
saving: Save writes the file, rebuilds the API client and closes; a switch
that acts on the system straight away (title bar, inspector, sleep, Remote
Control) sets a `persist` flag that writes the file and leaves the window
open, so a toggle never closes it. The theme gives idle widgets the window's
own fill, which would hide an empty checkbox there, so this window alone
gives them the text fields' fill.

### Welcome, New Project and the project history

- `history.rs` keeps `~/.config/kognit/history.toml`: projects (path,
  last opened, how it began: opened, created with a kind, or cloned
  from an address) and recent files. It is a separate file from the
  settings because Kognit writes it as you work; the Settings window's
  Save would otherwise fight it.
- `welcome.rs` draws the Welcome pane and returns an `Action`. Like the
  Files pane's menu it cannot act while drawing, because egui_tiles has
  the layout lent out and opening a folder rebuilds panes; so the app
  keeps the action in `welcome_pick` and runs it after the tiles are
  drawn. The last chat titles of the listed projects are read on a
  thread (each project's `.kognit/session.toml`, then its chat file), so
  a long list never slows a frame.
- `new_project.rs` writes the starting files for each `Kind` (pure
  functions, tested without a disk) and runs `git init` or `git clone`.
  A clone runs on a thread with `GIT_TERMINAL_PROMPT=0`, so a private
  address fails rather than waiting for a password nobody can type.
- No attribution is `attribution = false` in `kognit.toml`
  (`ProjectConfig::no_attribution`). `chat.rs` puts
  `workspace::NO_ATTRIBUTION_RULE` in every agent's guide, and
  `doc_tools.rs`'s `git_commit` checks the message with
  `workspace::attribution_line`, which looks for an AI's name only on
  the trailer and "generated with" lines so a human co-author passes.

### Testing without the real API

`tools/fake-claude.py` speaks the same SSE format as the real API and replays
a scripted turn with tool calls. With Settings pointing at it, every layer
from HTTP parsing to the review pane runs unchanged. `KOGNIT_DEV_PROMPT`
submits a prompt on the first frame so a run can be fully scripted.

## The terminal

`kognit-app/src/terminal.rs` has three parts. A pseudo-terminal from
`portable-pty` gives the shell a real tty; a reader thread pumps its output
into a `vt100::Parser`, which maintains the grid of styled cells; and a widget
paints that grid with one `LayoutJob` per row (runs of identical style become
one section) and turns key presses into the bytes a terminal expects. The
widget asks egui for a focus lock so Tab and the arrows reach the shell.

The user's shell gets the user's environment. Commands run for an agent
(`TermSession::command`) get the same secret-scrubbed environment as
`run_command`, and keep their raw output for agents that ask for it.

A log-only session (no process) backs the "Agent output" tab: tools send
their command and output down a channel and the app appends it, so colours in
compiler output render the same as in a real terminal.

## The Tasks pane

`kognit-app/src/tasks.rs` keeps one registry of commands, `Tasks`, an
`Arc<Mutex<Vec<Task>>>` cloned into everything that runs them. The API
tools' runner (`shell::run_shell_with`) starts a task, streams output into
it from the pipe reader, and waits with `tokio::select!` on three things:
the child exiting, the timeout, and a `oneshot` the pane's Stop button
fires. Stop and the timeout kill the command's whole process group (it is
started with `process_group(0)`), because `sh -c` runs the command in a
subshell and killing `sh` alone would leave `cargo` or `sleep` running as
an orphan holding the pipe open. The tool result then ends with
"[stopped by the user]", so the model knows not to retry.

ACP commands that run as Terminal tabs are linked to their tab's uid; the
app sweeps those once a frame and finishes the task from the tab's exit
code. Commands an ACP agent runs in its own shell arrive as mirrored text
and are listed too, without a Stop. The user's shell tabs are not in the
registry at all: `TermSession::foreground_job` asks the PTY for its
foreground process group (`tcgetpgrp`) and, when that is not the shell
itself, reads `/proc/<pid>/cmdline`; the pane shows it with a Ctrl+C button
that writes `0x03` to the tab.

## The Git pane

`kognit-app/src/git_pane.rs` drives the system `git` program rather than a
git library: `git2` would add libgit2 (C) to the build for what a handful of
commands do, and the user's own git config, hooks, credential helpers and
SSH keys then apply exactly as they do in a terminal.

Each command runs on a `std::thread` of its own and sends a `Reply` over an
`mpsc` channel; the pane drains the channel each frame and the thread asks
for a repaint when it finishes, so a slow `status` in a large repository or
a push waiting on the network never blocks a frame. The pane owns the
channel, and a new folder replaces the pane, so a late reply about the old
folder is dropped with it. Status is read every three seconds while the
window has focus, never while a read is already out. That happens in
`GitPane::poll`, which the app calls every frame whether or not the pane is
showing (egui calls a pane's `ui` only when it is on screen), because the
file tree's marks come from the same status.

The marks: `rebuild_marks` turns each status entry into a `Mark`
(Modified, Added, Untracked, Conflict) on the file's full path and on every
folder above it up to the repository's top, the strongest mark winning
(a conflict over a new file over a change). `git status` reports a wholly
untracked folder as one entry (`new/`) rather than its files, so those
folders are also kept in a list and anything under one is marked
Untracked. The tree's right-click menu is `files_menu.rs`: the tree
reports a pick, the app carries it out after the panes are drawn (the
layout is lent out while they draw), and a dialog's disk work comes
back as a `Done` the app follows in the open tabs. The tree is drawn by
`file_tree.rs`, which knows nothing of git:
it takes a closure from path to (letter, colour, tooltip), and the app
builds that closure from the Git pane.

Status comes from `git status --porcelain=v1 -z --branch`: NUL-separated, so
no path is quoted, and the format is stable across git versions. Paths in it
are relative to the repository's top, which may be above the workspace
folder, so every command runs in the top folder (`rev-parse
--show-toplevel`). The index letter decides Staged, the work-tree letter
Changes; a file in both shows in both, each with its own diff. Conflicts
(`UU`, `AA`, `DD`, ...) collapse to one marker, and staging one marks it
resolved.

The branch menu lists `git for-each-ref refs/heads refs/remotes`, read with
each status. Full ref names are parsed, because a short name cannot tell a
local branch called `origin/x` from a remote one; a remote branch is listed
only when no local branch has its name, and choosing it runs `git switch
--track`. A new branch is `git switch -c`. The name box greys out Create
for names git would refuse outright (spaces, `..`, `~^:?*[\`, a leading
`-`, which would read as an option); git's own check still has the last
word. The menu is egui's `MenuButton` set to close only on a click
outside, so clicking into the name box does not close it. The editor's
header shows the branch from the pane's status read when there is one,
since the file tree reads `.git/HEAD` only when the tree is re-read.

A command that stopped for the user (a merge, rebase, cherry-pick or
revert with conflicts) is found from the files git keeps in its folder
meanwhile (`MERGE_HEAD`, `rebase-merge/`, `CHERRY_PICK_HEAD`,
`REVERT_HEAD`, under `rev-parse --absolute-git-dir`, which also finds a
worktree's). The pane then shows Abort (`git <op> --abort`) and Continue
(`--continue`; `GIT_EDITOR=true` accepts git's prepared message). A merge
has no Continue: it ends with a commit, so the message box gets
`MERGE_MSG` once, and loses it again if the merge is aborted and the user
had not changed it. Keep mine and Take theirs are `git checkout --ours` or
`--theirs` and then `git add`, run as two steps that stop at the first
failure (`run_steps`). A rebase swaps the sides, because it replays your
commits onto the other branch: there "mine" is `--theirs`. Ask the agent
only drafts a message in the chat box (`Action::AskAgent`); sending it is
left to the user.

Git is run with `GIT_TERMINAL_PROMPT=0` (there is no terminal, so a push
that needs a password fails with git's message instead of hanging) and
`GIT_EDITOR=true` (the message comes from the box). Paths follow `--`, and
a commit message is a separate argument to `-m`; no shell is involved, so
nothing needs quoting. Pull is `--ff-only`: when the branches have split,
git says so and nothing changes, rather than a merge commit appearing
unasked. Discard (`git restore`) takes two clicks and is not offered for an
untracked file, where it would mean deleting it. After a discard or a pull
the app reloads every open tab without unsaved edits and re-reads the file
tree.

During an agent turn the pane only reads. A discard or pull then would
change files that the end-of-turn review compares against its baseline, and
the user's change would be offered for review as the agent's.

The pane lives beside Files: the presets build the sidebar as a tab group
of the two, an older saved layout gets Git added to Files' group, and it
shows and hides with the sidebar (`show_files`).

## The Web pane

A browser engine (WebKitGTK through `wry`, or CEF) is larger than all of
Kognit, needs system libraries, and is awkward to embed in a winit
window on Linux (wry expects a GTK one). What a Rust developer mostly reads (docs.rs, the
standard library, READMEs, search results) is text, so the Web pane is a
reader: `web.rs` fetches a page with reqwest, already in the build, and
`htmd` turns its HTML into Markdown, which `egui_commonmark` shows as it
shows the chat. htmd parses with html5ever (pure Rust, about fifteen small
crates); `markup5ever_rcdom` is its DOM, depended on directly at the same
version so `web.rs` can walk the tree.

Forms are skipped in the Markdown, but a site's search box is too useful
to lose. `web::search_forms` walks the whole tree for `get` forms with a
box for words (`<input type=text|search>` or a `<textarea>`), keeps each
one's action, field name, hint and hidden fields as a `SearchForm` on the
`Page`, and the pane draws up to three of them above the page.
`SearchForm::url_for` builds the address a browser would have gone to.
Forms that post, or hold a password field, are left out: those need the
real browser, which is what **Open in browser** is for (also shown for a
page that failed to load). duckduckgo.com's own box is sent to the
plain-HTML results the address bar uses, since its normal results page is
built by scripts.

From the tree, the page's `<main>` (else `<article>`, else everything) is
converted, with navigation, headers, footers, forms, scripts and pictures
skipped. Two sites read badly as HTML and are special-cased:
DuckDuckGo's plain-HTML results page (`html.duckduckgo.com/html/`), whose
result blocks are picked out by class into a numbered list, with its
redirect links unwrapped to the real address; and crates.io, a JavaScript
app whose HTML is empty, whose crate and search pages are rebuilt from its
public API (`/api/v1/crates/<name>`, `/readme`, `?q=`). The User-Agent
names the project and its repository, as crates.io asks of API clients,
and nothing about the user. Other content types: JSON is pretty-printed,
Markdown shown as is, text in a code block, an image as an image; bodies
are capped at 4 MiB.

Links: egui's `Hyperlink` asks for a URL to be opened by pushing an
`OutputCommand::OpenUrl` for eframe to act on at the end of the frame. The
pane notes how many commands there were before it drew the page and takes
back the `OpenUrl`s the page added, so a plain click navigates in the
pane; one marked `new_tab` (Ctrl+click, middle click) is left for the
system browser. Relative links resolve against the page's final URL.

Fetches run on the app's tokio runtime and report over a channel. Each
navigation bumps a counter, and a reply for an older one is dropped, so a
slow page cannot replace the one the user moved on to. `web.rs` has no
egui in it, so an agent's `fetch_url` tool can reuse it (with a check
against loopback and private addresses, which the user's own browsing does
not need).

## The ACP backend

`kognit-app/src/acp.rs` makes Kognit a client for the Agent Client Protocol.
The agent is a subprocess (`AcpAgent` from the official crate spawns it);
JSON-RPC flows over its stdin/stdout. The connection future runs on its own
thread with a current-thread tokio runtime, and talks to the GUI only through
an `AcpEvent` channel.

Stored sessions: after `initialize`, if the agent reports `load_session`,
Kognit sends `session/list` for the workspace and surfaces the result as
`AcpEvent::Sessions` (the History menu). Starting the agent with a session
id sends `session/load` instead of `session/new`; the agent replays the
history as `user_message_chunk` / `agent_message_chunk` / tool-call
notifications (`AcpEvent::UserText` is the one new kind) and then continues
with its full context. `claude_sessions.rs` reads the same store Claude
Code keeps on disk (`~/.claude/projects/<cwd, non-alphanumerics as "-">/
<id>.jsonl`) so the list is available before an agent runs and on the API
backend, which shows the transcript and sends a recap instead.

The History menu always lists Claude Code's sessions from disk, re-read
each time the menu opens; the agent's `session/list` reply is shown only
for agents other than Claude Code (`acp::is_claude_code` checks the
command), under that agent's name and only while the same command is set.
A Claude Code row's title is, in order, a `custom-title` line (`/rename`),
the newest `ai-title` line Claude Code writes as the session goes, an old
`summary` line, or the first prompt; those lines are read from the last
megabyte of the file, so a 20 MB transcript costs one seek. The row also
shows the last prompt the user typed, read from the newest user turn,
because Claude Code's own `last-prompt` line is flattened and cut at about
200 characters, which for a session Kognit started leaves only Kognit's
note. `typed_text` strips that note and drops user turns the user did not
write (command echoes, task notices, compaction summaries, interrupts).
Times go through `timefmt.rs` (chrono's local zone): stored UTC, shown as
"today 20:22". Rows are marked "open here" by the session id `Ready` now
carries, and "open elsewhere?" when the file changed in the last two
minutes and Kognit has not had it open. Picking a Claude Code row while
another agent is set switches the chat's command to
`connect::claude_code_command()` (the installed adapter, else the
registry's npx command) and returns it in `HeaderAction::acp_command`, so
the app saves it as the setting.

What crosses that channel:

- Streamed updates (text, thoughts, tool calls, plans) become transcript
  entries, the same ones the API backend uses.
- `fs/read_text_file` and `fs/write_text_file` carry a one-shot reply. The
  app answers them on the GUI thread: reads return the editor's text for a
  file some tab has unsaved changes to (the tab on screen or one behind it);
  everything else is read from disk. Writes go to disk and into the editor if
  that file is open. Paths must resolve inside the workspace.
- `session/request_permission` is turned into the same `UserRequest` the
  API tools use, so the approval card, "always allow", and auto-approve all
  behave identically. The agent's `allow_once` / `reject_once` option is
  selected from the answer.
  - **What the card says** (`permission_card`). For a shell command the
    body is the command, whole, from the request's `rawInput`, and the
    heading carries what the agent says it is for; a tool with nothing to
    show gets its arguments under its name. (The request's own content
    for a command is an empty terminal, which used to be all the card
    showed: `[terminal output]`.) The body is at most 200 points tall and
    scrolls, because a script of a few hundred lines otherwise pushes the
    card's buttons and the chat's input box out of the panel.
  - **Kognit's own tools are answered here, not shown**
    (`kognit_answers`). An agent in an ask-first mode asks before every
    MCP tool, Kognit's included: a card with the tool's name and nothing
    else, followed by Kognit's own card for the same action. So when the
    request is for `mcp__kognit__<tool>` (the adapter names the tool in
    `_meta.claudeCode.toolName`) and the session was given Kognit's
    server, Kognit selects "allow once" itself. Not for every tool:
    `mcp.rs` sorts them into those with a card of their own, the two
    language-server tools (a card when a server starts), those that only
    read or whose change is in front of the user, and four that change
    something with no card of Kognit's (`stop_command`, `forget`,
    `remove_project_tool`, `restart_kognit`), for which the agent's
    question is the only one and is shown. A test requires every tool to
    be in exactly one list, and a name in none is shown, so a new tool
    cannot become unasked by being forgotten.

Writes are applied immediately rather than queued, because agents like Claude
Code run their own shell commands against the disk and would otherwise see
stale files. The trade is reviewed afterwards: each written file goes through
`DiffReview` in *applied* mode (`FileChange::applied`), where hunks start as
Accepted and rejecting one reverts it and saves. The agent already asked
permission before each edit, so this is a second look, not the only gate.

Kognit's own tools are not offered in this mode; the agent brings its own.

Session modes: `session/new` may return the agent's modes (Claude Code:
ask before edits, accept edits, plan, ...). They arrive as
`AcpEvent::Modes` and the chat header shows a Mode dropdown. A pick goes
through `AcpHandle::set_mode` to the agent thread, which sends
`session/set_mode` between turns (the loop `select!`s on prompts and mode
changes while idle, so a change never races a running prompt). The agent
confirms with a `current_mode_update` notification, surfaced as
`AcpEvent::ModeChanged`, which also catches changes the agent makes itself.

The agent's other options (model, effort, toggles) are announced as
`configOptions` and shown as header dropdowns; a pick is sent with
`session/set_config_option`. A session starts on the agent's defaults, so
the model the user chose was lost at every restart. Now a pick is also
saved (`Settings::agent_options`, pairs of option id and value id, through
`ChatActions::acp_option_picked`) and handed to the next session in
`acp::Setup::options`. `apply_saved_options` sets them right after the
session is created or loaded and before the guide and Remote Control, so
the phone's session and the first prompt run on them. A value the agent no
longer offers is skipped (`wants_change`), and each answer's list replaces
the current one, since one option can change another's choices.

Claude Code's adapter goes one step further: it never calls `fs/*` at all.
Its Read, Edit and Write tools touch the disk directly, and Kognit only hears
about it through tool-call notifications and permission requests, which name
the files in `locations` and in `diff` content. So `acp.rs` emits
`AcpEvent::FilesMayChange(paths)` from those (the permission one *before*
answering, so the write cannot race it). The app snapshots each named file
the first time it is seen in a turn (editor text if open, else disk,
`acp_native_before`). When the turn ends, `collect_native_edits` reads each
file back, and every difference becomes an applied `FileChange` for the same
review; if the file is open, the editor is reloaded from disk first so the
review's "editor holds `after`" check passes. Files the agent edits without
announcing them (a shell `sed`, say) are caught from git's view of the
workspace instead (`gitwatch.rs`): a snapshot of the dirty files, and the
commit HEAD is on, when the turn starts, compared with the disk when it
ends.

Where both know a file, git's turn-start text wins (`gitwatch::text_at`).
A tool call's snapshot is the file as the call was announced, which can be
after a shell command in the same turn, or in an earlier turn held with it
while the screen was locked, already changed it; the review would show
only the later change, and a revert would keep the earlier one. The pinned
commit matters when the agent commits during the turn: HEAD then holds its
own work, not what the file held before. The user's unsaved editor text is
the exception (`acp_native_unsaved`): that is what a revert must restore.

Snapshots are only taken after `Ready`. Loading a stored session replays
its history, tool calls included, and those used to be snapshotted as if
they were happening now: the next turn's review then showed whatever
changed since the load as the agent's, the user's own saved edits
included, and rejecting it would have undone them. (Found when a review
after a restart offered to bring back a line removed long before.)

Kognit advertises the ACP terminal capability. `terminal/create` starts a
`TermSession::command` in the panel (new tab, scrubbed environment, working
directory checked against the workspace) and returns an id; `terminal/output`
returns the raw output with escape codes stripped plus the exit status if
known; `terminal/wait_for_exit` is parked in a list the app checks every
frame and answered when the child exits; `kill` and `release` do what they
say, and a released tab stays visible for the user.

Claude Code's adapter does not use those methods: it runs its Bash tool in its
own process. It does support an extension: when the client advertises
`_meta.terminal_output_delta`, each Bash tool call's updates carry
`terminal_output_delta { terminal_id, data }` chunks and a `terminal_exit`.
Kognit advertises that flag, turns the chunks into `AcpEvent::TerminalText`,
and shows them in a log tab named after the command, so `cargo test` run by
Claude Code is still visible in the terminal panel, just not stoppable from
there.

### Kognit's tools over MCP

An ACP agent brings its own tools, so on its own it has none of Kognit's:
no command in Kognit's terminal with a Tasks row and a log, no Problems
tab, no selection, no screenshot. ACP's `session/new` (and `session/load`)
carries a list of MCP servers for the agent to connect to, so `mcp.rs` runs
one inside Kognit and `acp.rs` puts it in that list. Claude Code then has
`mcp__kognit__run_command` and the rest beside its own tools.

- **Which tools.** `run_command`, `read_log`, `start_command`,
  `read_command_output`, `stop_command`, `get_diagnostics`,
  `run_tests`, `get_selection`, `insert_at_cursor`, `git_status`,
  `git_diff`, `git_log`, `git_show`, `git_blame`, `git_commit`,
  `git_fetch`, `git_push`, `code_map`, `go_to_definition`,
  `find_references`, the four project-tool tools,
  `screenshot`, `remember`, `forget`, `recall`: the same `WorkspaceTools`
  the API backend uses, so approvals are the same cards (on the agent's
  interact channel), commands land in the same Tasks pane and terminal,
  diagnostics in the same Problems tab. Plus one of the server's own,
  `unsaved_files`. Editing, reading and searching files are left out (the
  agent has its own, and Kognit reviews the result), as are rename and
  delete (the agent's shell does those as well). `git_commit` is in
  because it does more than `git commit`: a card with the message and
  files, only the named paths, ignored and secret-looking files refused.
  The read-only git tools are in because its description names them: a
  description may only send the agent to tools it can call, which the
  test `descriptions_name_only_tools_the_agent_can_call` holds every
  served tool to. `tools/call` refuses any other name.
- **`unsaved_files`.** The agent's file tools read the disk, so they miss
  what the user typed and did not save. The `ToolContext` carries the
  editor's text (taken when the turn starts; the editor takes no typing
  while the agent works) and every other open tab's buffer. Each file
  whose text differs from the disk comes back as a unified diff, built
  from the same `DiffReview` hunks the review pane shows; an untitled
  document comes back whole. Capped at 40,000 characters.
- **`insert_at_cursor` is a proposal.** For the API backend an edit waits
  in `WorkspaceTools`' snapshot until the turn ends. The MCP server makes
  a fresh `WorkspaceTools` per call, so the change is taken out of it and
  sent on `ToolContext::edits`, a channel to the app (`agent_edits`). The
  app drains it each frame into `acp_changes` as a `FileChange` with
  `applied: false`, and the end-of-turn review shows it as the built-in
  assistant's proposals are shown (Accept or Reject). A second insert into
  the same document replaces the first entry's `after`, since its text
  already contains the first insert. The server also moves the stored
  context's text and cursor on, so the inserts follow each other.
  `acp_changes` now mixes changes the agent made on disk (`applied: true`)
  with proposals, so the code that records the agent's own edits matches
  applied entries only. If the agent also edits that file on disk in the
  same turn, the proposal's `before` no longer matches the editor; the
  review then drops the proposal with a note in the chat rather than
  overwrite anything. The guide asks the agent not to mix the two.
- **Per call, a fresh `WorkspaceTools`.** The chat panel stores a
  `ToolContext` (workspace, caret, the channels to the panes) in the server
  at the start of each ACP turn; each call clones it and builds a
  `WorkspaceTools` from it. A `WorkspaceTools` keeps snapshots for the
  API backend's held-back edits; these calls make none, so nothing carries
  over.
- **Transport.** MCP's Streamable HTTP, hand-written on hyper (already in
  the build for reqwest) rather than an MCP crate: a tools-only server is
  four JSON-RPC methods (`initialize`, `ping`, `tools/list`, `tools/call`).
  Notifications get `202 Accepted`; GET and DELETE get `405` (no
  server-started messages, no sessions to end). `tools/call` is answered as
  an event stream, with a comment line every 30 seconds until the result
  event: Node's HTTP client, which Claude Code uses, gives up on a response
  whose headers take more than five minutes, and an approval wait followed
  by a build can take that long.
- **Safety.** It listens on 127.0.0.1 on a port the system picks, so it
  never meets the inspector's 5719 or another Kognit. Every request needs
  `Authorization: Bearer <token>`, 32 random bytes made at start and given
  only to the agent Kognit runs (in the ACP server entry's headers);
  comparison does not stop at the first wrong byte. Requests with an
  `Origin` header (a browser) are refused, which also stops DNS rebinding.
  The server starts with the first agent and lives as long as Kognit, like
  the inspector.
- **When an agent cannot take it.** An agent that does not advertise
  `mcpCapabilities.http` gets no server and a note in the transcript. (Every
  ACP agent must take a stdio server it starts itself; a small
  `kognit --mcp-stdio` bridge to the HTTP server would cover those.)
- **The MCP pane** (`mcp_pane.rs`) shows the server's `Activity`: an
  `Arc<Mutex<Log>>` the server writes (its address, each `initialize`
  with the agent's name and version, each call with its arguments, start,
  duration, outcome and the first 4,000 characters of the result, and how
  many requests it refused) and the pane reads while drawing. The chat
  panel owns it from the start, so the pane can say "not running yet"
  before any agent; the last 200 calls are kept. A call asks for a
  repaint when it starts and ends, and the pane keeps repainting while one
  runs so its clock ticks.
- The guide's ACP section lists the tools, and the session block of the
  preamble says whether they were offered. `tools/fake-acp-agent.py` calls
  them on a prompt like `mcp recall`, which `acp.rs`'s test uses end to end.

### Remote Control: turns from the user's phone

Claude Code's Remote Control connects a running session to the Claude
app and claude.ai/code. claude-agent-acp turns it on when a prompt is
exactly `/remote-control` (the SDK's `enableRemoteControl`) and replies
with the session's link. Kognit only has to get that prompt through
bare, and cope with turns it did not start.

- **Slash commands go bare.** `is_slash_command` spots a one-line
  `/name ...` message. Kognit then sends it without the review note or
  selection, and on a new session it holds the guide back for the next
  prompt. Otherwise the adapter would not recognise the command.
- **A phone turn.** A message typed on the phone reaches the adapter's
  client as a `user_message_chunk`. Kognit already showed those, as the
  replay of a loaded session. A replay comes before `Ready`, so one
  arriving after it is a phone message (`AcpEvent::UserText` with
  `acp_ready`). If Kognit is idle, it starts a phone turn
  (`start_phone_turn`):
  - `busy` is set, so the reply streams, the chat locks and Stop shows.
  - `acp_turn_started` gives the app its git snapshot.
  - The app gives Kognit's tools the editor's current state.
  - The MCP server is told the user is away (below).
- **Its end.** ACP v1 has no notice that a turn the client did not start
  is over. The adapter sends `usage_update` as the reply streams, after
  compacting, when a plan limit changes, and at each model cycle's result;
  only the result's carries `cost`, so that one becomes
  `AcpEvent::CycleEnded` and ends a phone turn. (Every report did, at
  first, which ended a real phone turn at its first streamed report.)
  Kognit's own turns end with their `PromptDone`, so it is ignored outside
  a phone turn. Stop also ends a phone turn at once, in case the cancelled
  cycle never reports.
- **Usage** (`usage.rs`). Every `usage_update` also becomes
  `AcpEvent::Usage`: tokens in the context window and its size, the cost
  so far, and plan limits from `_meta` (Claude Code's `_claude/rateLimit`, its
  `rate_limit_info`: status, type, utilization, reset time). The chat keeps
  the latest report per session and the newest of each limit per account.
  `usage::meters` turns them into `Meter`s (title, percent, value, the
  line under the bar, a level), which `usage_card.rs` draws: small bars
  in the status bar, a full card on hover and in the Usage pane. Nothing
  past `meters` knows which agent sent what. Plan limits are not part of
  ACP, so each agent's `_meta` key has a reader in `LIMIT_READERS`.
- **Permission prompts go to both.** Claude Code shows its own
  permission prompt on the phone and still asks Kognit over ACP. When the
  phone answers, the adapter withdraws Kognit's request with
  `$/cancel_request`. The request handler now waits for the click in a
  task of its own (`cx.spawn`), racing it against
  `responder.cancellation()`. A callback holds the connection's message
  loop until it returns, so the old inline wait blocked every update
  (and the withdrawal itself) while a card was open. On a withdrawal it
  answers `cancelled` and drops its end of the one-shot channel, and the
  chat closes any card whose `UserRequest::is_withdrawn()`, with a note.
- **Kognit's own cards** can't be answered from the phone. While a phone
  turn runs (and auto-approve is off), the MCP server's `away` flag makes
  `run_command`, `get_diagnostics`, `run_tests`, `git_commit`,
  `git_fetch` and `git_push` return at once, telling the agent to use its own Bash, whose prompts do reach the
  phone.
- **Waking the window.** egui redraws on input, or when asked. A phone
  message arrives while Kognit is idle, so the agent's events now pass
  through a small thread that calls `request_repaint` for each one
  (`ensure_acp_started`; the app hands the chat its `egui::Context` at
  start).
- **Reviews while away.** Several phone turns can end while one review
  sits open:
  - `on_agent_finished` queues the new changes behind the open review,
    merging changes to the same file, instead of replacing the queue.
  - Finishing a review of an agent's on-disk change first checks that the
    disk still holds what was reviewed. If a later turn wrote the file
    again, it is left alone and the newer change is reviewed next. Writing
    the reviewed text would have wiped that turn out.
- **A locked screen pauses the GUI** (`window_state.rs`). egui runs the
  app's logic as part of drawing a frame, and a window only draws when the
  desktop asks for one. A locked screen asks for none, so Kognit handles
  no events at all until it is unlocked. What doesn't happen meanwhile:
  - The phone turn is not noticed, so `away` is never set.
  - Cards do not appear, not even to be auto-approved.
  - Screenshots wait for a frame that never comes.

  The ACP connection and the MCP server run on threads of their own and
  carry on. So the MCP server asks the window before running a tool that
  needs a card: `window_drawing` requests a repaint and waits up to a
  second for egui's `cumulative_frame_nr` to move. If it doesn't, the tool
  is refused with the reason. The screenshot tool asks the same way before
  it waits for a frame. `screen_locked` gives the reason: it asks
  `loginctl` for logind's `LockedHint`, which KDE's and GNOME's lock
  screens set. No crate covers this, and `loginctl` answers in one line.
  Asking the window rather than the lock is what makes a copy inside a
  headless gamescope (which draws while the screen is locked) still work.
  The review's "before" copies are taken on the ACP connection's thread,
  not in the paused GUI, so edits made while the screen is locked are
  reviewed as usual once it is unlocked: `FilesMayChange` carries each
  named file's text as read when the tool call (or permission request)
  arrived, and a message typed on the phone brings a `TurnBaseline`, the
  git snapshot (`gitwatch::take`) as it arrived, which the app uses for
  that turn instead of taking one when it gets round to it. `TurnWatch`
  tells the notification handler a phone message from a replay (before
  `Ready`) or Kognit's own prompt (one in flight); one baseline per turn,
  until the cost report ends it. Several phone turns can pile up while
  the screen is locked, and the first frame after the unlock finds all
  their events at once. `poll_acp` stops draining at each turn's end and
  asks for another frame at once, so every turn reaches the app (start,
  edits, end) in a frame of its own. Drained in one go, the last turn's
  baseline replaced the earlier ones before the app compared against
  them, and a file a shell command changed in an earlier turn was left
  out of the review (found by the locked-screen review test, 2026-11-09).
  The turns are still reviewed *together*, though: at a turn's end
  `poll_acp` reads one event further, and if it is the next turn's
  `TurnBaseline` (its message arrived while the screen was locked) it sets
  `ChatActions::acp_turn_queued`. The app then holds the review
  (`acp_turns_held`): it keeps the first turn's baseline and announced
  files through the following turns' starts and collects everything when
  the last waiting turn ends, with a note saying how many turns it
  covers. Reviewing each turn alone would compare the first turn's
  baseline with a disk that already holds the later turns' edits, so the
  first review would show those as its own, and rejecting them would
  bring back text the first turn removed on purpose, which the next
  review would then show as an addition (seen in the rerun of the test).
  An event read past the end that is not a snapshot is kept in
  `held_event` and handled first next frame. Still lost: a turn whose
  events are queued when Kognit is restarted before the unlock (git has
  those).
- **Testing.** The fake agent plays all of this on a `/remote-control`
  prompt: the link, then a phone message, a permission request it
  withdraws a second later, and the usage report.
  `a_phone_turn_withdraws_the_permission_it_asked_for` runs it through
  the real connection; it hangs if the handler blocks the loop.

## Open documents

`tabs.rs` holds the open documents: a `Vec<EditorPane>` and the active
index. A tab is an `EditorPane`, which already owns its `Document` (text,
undo stack, path, dirty flag), caret, find state and view mode; each pane
mixes its own number into its text-widget id so egui keeps a cursor and
scroll position per tab. `Tabs` dereferences to the active pane, so the
app's `self.editor.doc` still means "the active document" and only the
places that must see every tab use explicit methods: a file the agent wrote
that is open in a background tab (`with_path_mut`), a rename or delete, a
quit with unsaved work (`dirty`, `save_all`).

What the model sees: the active tab is "the document", as before; the
other tabs with paths go along as `open_buffers` and are seeded into
`WorkspaceTools` as snapshots, so `read_file`, `search_files` and
`open_file` see unsaved text there and an edit to one of them is diffed
against what the tab holds. The review queue opens each changed file in its
tab (focusing it if open) with no save prompt, which is why tabs were
worth the change. Only the active tab is locked while the agent runs; if
the user edits a background tab that the agent also changed, the review's
"expected text" check catches it and drops that file's edits with a note
rather than clobbering either side.

The Open pane's list and the editor's header line draw from `Tabs`
(see `docs/UI-DESIGN.md`). A pane has a `preview` flag: `open_preview`
reuses the one preview tab for a single-clicked file, and `open` (used by
reviews, the agent and double clicks) pins. `pin_if_touched` runs each
frame so typing in a preview keeps it. Open files and the active one are
saved in settings and restored with the workspace; previews are not.

## Window chrome

With `custom_title_bar` (the default) the window is created without
decorations and `app.rs` draws a 36px `title_bar` panel: an invisible
click-and-drag interaction registered first over the whole bar (so the
widgets drawn after it win clicks) sends `ViewportCommand::StartDrag` on
drag and toggles `Maximized` on double click; the menus, the title and the
three window buttons are placed by explicit rectangles. `resize_edges`
adds eight invisible drag strips along the window border in the foreground
layer, each sending `BeginResize(direction)` and setting the matching
cursor; they are skipped when maximised. Because the window manager takes
the pointer during a move or resize and the button release never comes
back to egui, `release_pointer` resets egui's pointer state after each
hand-off, and the strips use `contains_pointer` (true even while egui
thinks a drag is on) rather than `hovered`. The system title bar can be
restored from Settings, which sends `Decorations(true)` live and is read
in `main.rs` before the window is built. egui 0.37 and winit implement the
moves on X11 and Wayland.

**Restart** (`restart.rs`). File ▸ Restart Kognit closes the window the way
Quit does, so the unsaved-files question and `on_exit`'s saving (chat,
tabs, layout, settings) all run unchanged; the question's buttons say
"restart" instead of "quit", and Cancel drops the restart. `on_exit` sets
a static flag, and `main` starts a new Kognit after `run_native` returns,
with no folder so it reopens the saved session, then exits. The new one
gets `--wait-for <pid>` and waits (ten seconds at most) until the old
process is gone, or a zombie, so the two never hold the inspector's port
at once. Spawning a
new process rather than `exec`-ing in place keeps quitting exactly as it
is: the old process's children (the ACP agent, terminal shells) see it
exit and are reaped as on any quit. The program path needs one fix-up: on
Linux, once the file is replaced while it runs (`cargo build`,
`install-desktop.sh`), `current_exe()` reads `…/kognit (deleted)`, and the
new build is at the path without the suffix. A program file that is gone
altogether is reported in the status bar before the window closes.

**Reopening the chat.** The folder's session file (next paragraph) keeps
the open chat (chat file id, agent session), which the app brings up to
date each frame from `ChatPanel::open_chat` and saves only on a change.
After the folder and tabs, `reopen_last_chat` passes it to `ChatPanel::reopen`: an ACP chat
with a session is resumed in it (`resume_session`, session/load), keeping
the chat's file id so the same file is written over; anything else is
`load_saved`. It runs in `KognitApp::new`, before the window first draws,
and hands Kognit's tools the editor's state there too, so a Kognit started
while the screen is locked has its agent, its session and its tools.

**Outline** (`outline.rs`, `Pane::Outline`). A list of the open
document's definitions or headings, found by looking at how each line
starts (`fn name`, `class Name`, `## Heading`) and how far it is
indented: no parser per language, so a new language is a few keywords,
and it works on text that does not compile yet. The app makes the list
again only when a hash of the text changes, and only while the pane is
drawn. A click is a jump like any other, so Back returns from it.

**Back and forward** (`nav.rs`). `NavHistory` is two stacks of places
(file and line). The app remembers a place when a jump leaves it:
`track_place`, at the start of each frame, compares the active file with
last frame's (`nav_here`) and records the old place when another file has
come to the front, whatever caused it; the jumps that can stay inside one
file (chat links, Problems and Changes rows, Go to line) say so
themselves (`note_jump`, the editor's `jumped_from`). `navigate` moves
through the stacks and sets `nav_here` to the target, so its own move is
not taken for a new jump. The header line's arrows live in `EditorPane`,
which only knows whether each is enabled and which was clicked.

**A session per folder** (`session.rs`). An agent runs in the folder it
was started in, so a chat cannot follow the user to another folder; and
a second Kognit, on another folder, must not undo what the first noted.
So what was open in a folder is kept in the folder: `.kognit/session.toml`
holds its tabs (`open_files`, `active_file`) and its chat (`chat_id`,
`acp_session`), and the review that is open: for the file on screen and
each file waiting, its path, both texts, whether the agent had already
written it, and for the one on screen how each change is marked. The app
holds the open folder's `FolderSession`, brings it up to date
(`save_session` for tabs, `remember_open_chat` and `sync_saved_reviews`
each frame) and writes it when it differs. The review is checked by a
hash of what identifies it (paths, lengths, marks), so a frame with
nothing new costs no copying of texts. `enter_folder` opens a folder,
loads its session, restores the tabs and the review and calls
`reopen_last_chat`. A file of the review is restored only if it is
inside the folder and its text on disk is still the one the review
expects (the agent's version for an edit already written, the old one
for a proposal); otherwise it is left out and the user is told. Start-up
(`kognit`, which opens `last_workspace`, or `kognit <folder>`) and File ▸
Open Folder both go through it. `request_folder` asks first when a turn
is running or part of a review cannot be saved (`folder_dialog`), then
`change_folder` brings the session file up to date, takes the review off
the screen (it is in the session file, and returns with the folder) and
drops the turn's notes, clears the chat (which ends the agent), closes
the saved tabs and enters the new folder. Background commands are not
touched by a change of folder: they run on, listed in Tasks. Opening the folder that is already open only
re-reads it.

The settings file used to hold this (`open_files`, `active_file`,
`last_chat`, `folder_chats`). Those keys are kept as an older Kognit left
them and no longer changed: a folder with no session file yet starts from
them (`FolderSession::from_settings`) and writes its own at once.

What two Kognits still share is the settings file itself (preferences,
`last_workspace`, `recent_folders`): each writes its whole copy, so the
last to save wins. That is why a restart does not rely on
`last_workspace`: the app tells `restart.rs` its folder each frame and
`start_again` names it to the new process. The inspector port is the
other shared thing: `start_inspection` tries 5719 and the next seven
ports, and the one that worked goes to Settings and the agent's preamble.

**Restart from the agent** (`restart_kognit`, `mcp.rs`). The user, away
from the computer, asks for a new build to be run. The tool refuses while
the editor has unsaved changes: the app copies the dirty tabs' titles into
`restart::UNSAVED` each frame, which stays true while the window is paused
because nothing can be typed then. Otherwise `restart::from_tool` waits two
seconds, so the answer reaches the agent, and sets a flag the app reads
each frame (then it is File ▸ Restart). If the window does not draw within
two more seconds (`window_drawing`), the app will not see the flag until
the screen is unlocked, so the tools' thread calls `start_again` and
`process::exit` itself. Nothing is lost by skipping `on_exit`: the folder,
tabs, open review and open chat are saved as they change, and the agent
keeps its own transcript. The agent process ends with Kognit (its stdin
closes).

**What Kognit started ends with Kognit** (`shell::stop_everything`). A
command runs as a child of `sh`, in a process group of its own. When
Kognit went, nothing ended that group: a job that prints died soon after,
writing to a pipe with no reader, but a quiet one (a server, a game)
ran on as an orphan that no Kognit knew of (seen on 2026-11-10 with a
`sleep` and File ▸ Restart). So every running command's group leader is
on a list (`Running`, a guard that takes itself off the list when
dropped), and on the way out (`on_exit`, and the tool's own exit when
the window is not drawing) each group is killed. Because closing now
really stops them, closing asks first when a background command is
running, and `restart_kognit` refuses.

**Remote Control at start** (`acp::turn_on_remote_control`). With the
setting on, `acp::start` gets the session name. After session/new or
session/load, the connection waits (five seconds at most) for the agent's
`available_commands_update`, and if `remote-control` is listed, sends
`/remote-control <name>` as a prompt of its own, announced to the chat as
`RemoteControlSent` and `RemoteControlDone`, before it reports `Ready`.
On the connection's thread, so it works while the window is paused; before
`Ready`, so the chat's queued prompt waits for it. With the setting on,
the agent starts without a prompt at launch (no chat to reopen) and on New
chat (`ChatPanel::new_chat` sets a request the app takes each frame, since
starting an agent needs the app's context), so the phone can reach a
fresh chat before anything is typed in Kognit.

**Remote Control at the end** (`acp::turn_off_remote_control`). Claude
Code's ACP adapter turns Remote Control on with a name only, never with
the claude.ai session to reattach (Claude Code's SDK can take one, as
`reattachSessionId`; Claude Desktop passes it, the adapter up to 0.107 does
not). So every start of the agent, a reopened chat included, makes a new
claude.ai session, and a process that is simply stopped leaves its old one
in the list, offline. Turning Remote Control off makes Claude Code archive
the session instead. So the connection remembers whether it is on (Kognit's
own command at start, and any `/remote-control` the user sends, read by
`remote_control_switch`), and when the GUI lets the agent go it sends
`/remote-control off` (five seconds at most) before it ends. On quit and
restart the process would end first, so `on_exit` calls
`ChatPanel::close_agent`, which waits for the agent's thread
(`AcpHandle::close`, six seconds at most).

**Remote Control's state** (`chat.rs`, `phone.rs`). The chat reads the
agent's answers to `/remote-control` (after Kognit's own at start, and
after any the user sends, typed or from the palette): "Remote Control is
active … <link>" sets `remote_control_link`, "Remote Control is off"
clears it, as does the agent stopping. The status bar shows a phone while
it is set; its window draws the link as a QR code (`qrcode` works out the
squares, egui's painter fills them, dark on white whatever the theme).
The palette lists both switches and the app hides the one that does not
apply (`CommandPalette::set_hidden`). Turning it on with no agent running
just starts one, which sends the command itself; at launch with nothing to
reopen, the app does that too when the setting is on.

**The Usage pane** (`usage_pane.rs`). Claude Code's transcripts
(`~/.claude/projects/<folder>/<session>.jsonl`) have a line per reply
part with `message.usage`. The pane's `Scanner` reads them on a thread,
each file only from the offset where the last read ended (a half-written
last line waits for the next read), checks for `"assistant"` and
`"usage"` before parsing a line (most lines are tool results and
pictures), and counts each `message.id` once with its last part's counts
(the earlier part is taken back out of its hour). Totals are kept by the
hour, so any window (5 hours, a local day) is a range over a `BTreeMap`.
The first read of 2.1 GB took about two seconds; the pane reads again
every two minutes while shown. It agreed with an independent count.

**Keeping the computer awake** (`keep_awake.rs`). logind holds off sleep
for as long as a program keeps a lock open. Kognit runs `systemd-inhibit
--what=sleep --mode=block cat` with `cat` reading a pipe Kognit holds:
when Kognit drops the pipe, or ends in any way, `cat` ends, then
`systemd-inhibit`, and the lock goes. No D-Bus crate needed. It keeps the
agent and Remote Control alive; a locked screen still pauses the window.

## Fitting narrow panes

Panes can be narrow (the chat pane in the Code first layout is about 400
points in a 1400 window), and in egui one row wider than its pane does
more harm than poking out: placing it grows the parent's `max_rect`, so
every widget after it, the whole transcript included, is laid out to the
wider width and runs off the edge too. So rows of controls wrap. The chat
header is a `horizontal_wrapped` row; each picker is in its own
`add_enabled_ui` scope (they are disabled during a turn), and because a
scope cannot move to the next line as a whole, `wrap_for` ends the line
first when the picker's set width would not fit. History, New chat and
Stop go at the right of the last line when they fit, measured from the
previous frame, with room kept for Stop between turns so the header does
not change height when a turn starts; otherwise they get a line of their
own. A new control row anywhere should do the same: wrap, or check its
width. The same goes for text that egui lays out unwrapped: a
`CollapsingHeader` uses `TextWrapMode::Extend` for its header, so a tool
row's header is laid out by Kognit as a one-line, `…`-truncated galley
(which egui then uses as it is), with the full text on hover.

## Code colours

`code_theme.rs` turns a `Palette` into a syntect `Theme` in one of two
flavours. *Quiet* maps syntect scopes onto Rougier's attention faces:
keywords and defined names strong (text colour, the bold JetBrains Mono
registered as the `mono-bold` family in `fonts.rs`, since egui has no
weight axis), comments faded (`muted`, italic), strings salient
(`accent`), numbers and constants popping out (`warn`), errors `err`.
*Full* uses the palette's `syntax` colours (settable per theme file,
derived otherwise). The editor's layouter calls `highlight`, which runs
syntect itself and caches the last `LayoutJob` by a hash of text, language,
theme generation and font size; the Markdown renderer cannot take a theme
object, so `tm_theme_xml` writes the same mapping as a `.tmTheme` plist and
`ensure_markdown_theme` registers it (dark and light) with each
`CommonMarkCache` whenever the generation changes, clearing the rendered
blocks so they recolour. The flavour is in Settings (`code_colors`) and in
the theme store so a change bumps the generation.

## The new code editor

egui's `TextEdit`, which the editor is built on, can colour text but not
hide lines, so it cannot fold. **View ▸ New code editor**
(`new_code_editor`, on by default since 2026-11-14 after day-to-day
use; the old `TextEdit` editor stays as the fallback) puts egui-pop-editors' `CodeEditor`
in its place (`pop_editor.rs`): its own text view, which lays out only
the lines on screen, folds by indentation, matches brackets and
highlights with syntect. It was tried against `egui_code_editor` (keyword
lists, no folding) and writing our own view; it won on folding and
speed, at the cost of 17 crates (egui-pop's framework comes with it).

- **Colours.** egui-pop reads its colours from theme tokens (`editor.*`,
  `syntax.*` and the general ones they fall back to). A `ScopedTheme`,
  egui-pop's theme for one part of the window, is made from Kognit's
  palette and wraps only the editor, so the rest of Kognit keeps its
  look; it is made once per palette and kept in egui's memory. Kognit's
  six code colours cover egui-pop's fourteen kinds.
- **Text.** `EditorPane::text` stays the source the rest of Kognit
  reads. A change typed in the editor is written to it and to the
  document; a change from outside (a reload, Edit ▸ Undo, an agent's
  edit) is loaded into the editor, which then starts afresh (its undo
  history and folds go), with the cursor put back.
- **Cursor.** egui-pop counts lines and columns in characters, as
  `Caret` counts characters, so `pos_of` and `index_of` convert. After
  each frame the caret is read back (the Ln/Col display, the selection
  tools, "Attach selection"); `set_selection` (Find, Go to line, Select
  all) also selects in the editor, which scrolls there. It takes the
  keyboard a frame later: given at once, the Enter that asked would
  reach it in the same frame and type over the selection.
- **Pinned.** Cargo.toml asks for exact versions (`=0.9.0`): egui-pop is
  weeks old and changes quickly. TASKLIST.md has the item to watch its
  releases and the stages still to wire (completion from the language
  servers; the minimap, which waits on the editor's scroll position).
- **Code colours.** The scoped theme is made per palette and per
  Settings ▸ Code colours: Full spreads the six code colours over
  egui-pop's fourteen kinds, Quiet colours as `code_theme.rs` does. Its
  tokens are colours only, so Quiet's bold and italic are lost here.
- **The flash.** Go to line's band needs the line's place on screen,
  which egui-pop does not give; but it tells the system's input method
  where it drew its cursor (`PlatformOutput::ime`) while it has the
  keyboard, and a jump puts the cursor on the line. So `Shown::cursor`
  is that rectangle, and the band is drawn there; its clock starts when
  the line is in view, as the editor scrolls there smoothly.
- **Assist and problems.** An editor for a code file (not Markdown or
  plain text) gets `lsp_assist::LspAssist` as its provider (see
  Language servers). The checker's problems for the file, which the app
  hands the pane each frame, become egui-pop diagnostics: underlined
  (the word at the column, or the line) with the message on hover. Only
  a changed list is given again, and after `load` (which drops them).
  egui-pop's gutter icons for them come only with its breakpoint
  column, so the gutter stays as it is.
- **Right-click menu.** `EditorPane::context_menu` is drawn on either
  editor's response, so the two have the same menu. Its look-ups are
  the app's (the Web and Code map panes), so it sets `lookup` and the
  app runs it, as `ask_claude` hands over to the chat box. egui's
  `TextEdit` moves its cursor on any button's press, which dropped the
  selection a right-click was for; the old editor puts its state back
  after a right-press (found by the tests below).
- **Tests.** egui_kittest (with egui-pop-test, dev-dependencies only)
  runs real egui frames with no window and queues each event in a frame
  of its own, so a press and its release land apart as with a mouse
  (the new editor acts on a press only while the button is down, which
  is why the egui MCP's clicks miss it). `pop_editor.rs` clicks in the
  text and on the gutter's fold arrow (placed as egui-pop's `geometry`
  measures it), types, checks Find's Enter does not type over the
  match, and loads an outside change; `editor.rs` drives the right-click
  menu and Go to line's flash in both editors (the band is looked for
  among the frame's shapes). Both check every control has a name for screen
  readers, which found the old text area had none (it is "Code" now,
  as the new one is).

## Theme

Which palette is in use is a `Choice` (Settings `theme_palette`): built-in,
one of the `SHIPPED` palettes compiled in from `assets/themes/*.toml`, the
user file, the project file, or Auto. With Auto, palettes come from a file:
`.kognit/theme.toml` in the workspace, else
`~/.config/kognit/theme.toml`, parsed into `ThemeFile { dark, light }` of
optional `#rrggbb` strings and laid over the built-in palette
(`with_overrides`), so a file may set one key. `poll_theme_files` stats the
two candidates at most once a second and bumps a generation counter when
the loaded file changes; `apply` re-installs the style when the theme or
the generation changed. `check_contrast` computes WCAG-style luminance
ratios for text, muted text, hover, active, accent and border and warns
(debug builds) below sensible minimums; the built-ins are tested to pass.

`theme.rs` owns every colour and spacing value. A `Palette` per theme
(dark, light) defines layers rather than lines: `base` for the editor and
terminal, `surface` for side panels, `raised` for the menu, status bar,
cards and inputs, plus `border`, `accent` and the semantic `ok`/`warn`/
`err`. `theme::apply` runs every frame and re-installs the visuals and
spacing only when egui's resolved theme changes, so the View menu's
System / Dark / Light choice keeps working. Panels pass `panel_frame` /
`base_frame` so they are edge to edge with no separator lines; `ui.separator()`
draws a 1px `border` line because that is what the non-interactive widget
stroke is set to. The plan for the rest of the UI is in `docs/UI-DESIGN.md`.

## Things that are intentionally not here yet

- **Prompt caching.** The system prompt is small; worth adding once tools can
  read many files and the conversation gets long.
- **Tree-sitter.** Highlighting uses syntect through `egui_extras`, which is
  fine for display. Tree-sitter earns its place when we need structure
  (folding, symbol navigation, smarter edit targets).
