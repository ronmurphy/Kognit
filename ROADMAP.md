# Roadmap and ideas

A living list. Order within sections is rough priority. Done items stay for
history. See `ARCHITECTURE.md` for how things are built.

## Milestones

1. ~~Workspace, editor, Markdown preview, streaming chat, tool-based edits~~
2. ~~Diff review: accept or reject each hunk before it lands~~
3. ~~Workspace tools: list, read, open and create files anywhere in the folder~~
4. ~~Agent Client Protocol client, so external agents (Claude Code first) can drive the editor~~ (done, including the terminal capability; session resume still to do)
5. Multiple open documents (tabs); also removes the save prompt between multi-file reviews
6. Find and replace (find and go-to-line are done), basic editor niceties
7. A second API provider (OpenAI-compatible endpoint, which covers Ollama and friends)
8. A proper text view with a rope buffer, replacing egui's stock text widget

## Quick wins (small, high value)

- ~~**Model switcher**~~ done (header dropdowns for model and effort).
- ~~**Selection to chat.**~~ done (toggle under the chat box). A right-click
  menu entry in the editor would be a nice shortcut.
- ~~**Workspace instructions.**~~ done, with prompt caching on the system prompt.
- **Cost meter.** Session totals of tokens and dollars, priced per model.
- ~~**Saved conversations**~~ done: autosaved per workspace under
  `.kognit/chats/`, History menu to reopen one; API chats resume with their
  full history, ACP chats with a transcript recap. ~~ACP `session/load`~~
  done: Claude Code's own sessions for the folder are listed in History and
  resumed with full context. ~~History you can read~~ done: Claude Code's
  titles, local times, short ids, last prompt, "open here" / "open
  elsewhere?" marks, other agents' own lists, and Claude Code rows always
  resumed with Claude Code. ~~Bookmarks~~ done: a star on every row, a
  Bookmarked section first, and Kognit chat rows with agent, message
  count, last prompt and the Claude Code session they ran in. ~~Recap or
  full memory~~ decided: a Kognit chat row keeps the recap (last five
  requests, the end, and a `.txt` copy the agent searches), since full
  memory re-sends the whole conversation on every prompt; the Claude Code
  row with the same session id is there for full memory. Kognit chat rows
  are titled by their last prompt. Next: a note or name on a bookmark;
  show the token cost of a resume on the row; archive or
  delete a Claude Code session
  from the menu (moved to `~/.claude/session-archive/`), and a "Resume a
  cloud session…" entry that wraps `claude --teleport`. Also: a `recall_chat` tool so the model can
  read an earlier conversation by itself; export a chat as Markdown.
- ~~**Edit menu and editor basics.**~~ done (menu, context menu, find, go
  to line). Find-and-replace is the natural next step.
- ~~**Built-in terminal.**~~ done: user shell (configurable), `run_command`
  mirror, the ACP `terminal/*` capability, and Claude Code's terminal-output
  extension. Still to do: text selection and copy in the terminal, search in
  scrollback, clickable file paths.
- **Image attachments** in chat (paste a screenshot, ask about it).
- **Git awareness in the UI.** ~~A Git pane~~ done 2026-11-09 (status,
  stage, unstage, discard, diff, commit, history, fetch, pull, push, with
  the system `git`), git marks in the file tree, and a branch menu
  (switch, track a remote branch, make a new one), and conflict help (a
  banner for a merge, rebase, cherry-pick or revert under way, with
  Continue and Abort; Keep mine, Take theirs or Ask the agent per file),
  all done 2026-11-09. Next, perhaps: conflict blocks highlighted in the
  editor, with a keep-this-side button on each, as other editors do.
- **Command palette** (Ctrl+Shift+P) once there are enough commands.

## Tool backlog for the AI

The more the model can see and do, the less it guesses. Every tool follows
the same rules:

- Paths are relative to the workspace and go through `resolve_path`; nothing
  escapes the folder.
- Reads are free. Edits go through the diff review. Anything destructive or
  with side effects outside the editor (shell, git write, delete) needs an
  explicit per-call **Allow** click, with the exact action shown.
- Outputs are size-capped and say so when truncated, so a huge file or log
  cannot blow the context.
- Secrets never reach the model: the environment handed to any subprocess is
  scrubbed of `ANTHROPIC_API_KEY` and friends.

### Looking around

- ~~`search_files`~~ done. Context lines (`-C 2`) would save a `read_file`.
- ~~`get_selection`~~ done; `get_cursor_context` (a few lines around the
  cursor) could follow.
- `list_symbols` - functions, types, headings in a file. Tree-sitter can do
  this cheaply; a language server does it better later.
- ~~**Language-server queries**~~ `go_to_definition` and
  `find_references` are done (2026-11-10), over the server a project
  names in `kognit.toml` (`[language_servers.rust]`): started once after
  a card, kept running, asked only when it has loaded the project. Begun
  by Copilot (the settings, the message framing, the checks on what a
  server sends back), finished after a trial with rust-analyzer and
  typescript-language-server showed that a server asked too early gives
  wrong answers. What is left:
  - **GDScript.** Godot's language server is part of the editor and
    listens on a network port (6005) instead of being a program to
    start, so `lsp.rs` needs a second way to connect. It matters: OFR
    is GDScript.
  - **Other servers untried**: pyright, gopls, clangd. They should fit
    (nothing in the client is specific to a language except the
    TypeScript server's two habits), and "should" is all that is known.
  - **Rename**, the reason both test models asked for this: the server
    returns the edits for every file, which would go through Kognit's
    review like any other change.
  - **For the user too**: F12 on a name in the editor going to its
    definition, hover text, and the server's errors in Problems as you
    type. The same running server would do all three.
- `read_image` - look at a PNG/JPEG/SVG in the workspace (the model is
  multimodal), useful for mockups and screenshots in docs.
- ~~`get_diagnostics`~~ done (cargo, tsc; ESLint, ruff and mypy since
  2026-11-11, several run together). More checkers (clippy, golangci-lint,
  phpstan) are a matter of adding a detector and a regex.

### Changing things

- ~~`rename_file`, `delete_file`~~ done (approval-gated). `open_file` with
  `create: true` covers creation. Still missing (from the model's own tool
  test): deleting an empty folder, `list_buffers` for what is open but
  unsaved (today `list_files` appends them), and `save_document` /
  `close_document` so scratch work can be cleaned up without the user. The
  last two need a GUI round trip like `ask_user`, because closing may hit
  the Save/Discard dialog. Related option: save a reviewed file to disk on
  accept, so the next `run_command` sees the change.
- ~~`insert_at_cursor`~~ done.
- ~~`format_document`~~ done (2026-11-11): the editor's formatter
  (`format.rs`) run on a file, reviewed like an edit; for ACP agents
  written to disk, refused while the editor has the file unsaved.
- `apply_patch` - accept a unified diff for larger multi-hunk edits in one
  call. Reuses `DiffReview` directly.
- ~~**Multi-file edit sets reviewed together**~~ done: from any file of
  a review, **Accept all files** or **Reject all files** finishes it and
  every file still waiting with one decision. A workspace-wide
  find-and-replace preview is still to do.
- **Scratch copy / git worktree** for risky refactors, so the user's tree
  stays untouched until the result is accepted.
- **Diff history** (Brad's idea, 2026-11-08): a pane listing the diffs that
  were applied, newest first and across runs and sessions (file, when, by
  the agent or by hand), each opening as a unified diff; and a
  `diff_history` tool so an agent can ask what changed lately, including
  uncommitted work and changes from before a resume, without git. Builds
  on the Changes pane, which keeps per-run counts and the review but only
  for this session; the accepted diffs would need storing (for example in
  `.kognit/diffs/`, capped by count).
- `screenshot_app` - launch the GUI (or any command) and return a PNG the
  model can look at, for UI changes unit tests cannot check.

### Running things

- ~~`run_command`~~ done (approval card, timeout, secret scrubbing, pending
  edits flushed to disk first, partial output kept when a command is killed
  at the timeout). Long-running commands in the background
  (`start_command`, `read_command_output`, `stop_command`) done
  2026-11-09, which both test models asked for. Still to do: presets;
  stopping an agent's background commands when its chat closes.
- ~~**Keep an open review across a restart.**~~ done (2026-11-10): the
  folder's session file holds the review (the file on screen with its
  marks, and the files waiting), and it comes back on the next start or
  when the folder is opened again, less any file whose text on disk is no
  longer the one reviewed.
- ~~**Debug log capture.**~~ done: `run_command` with `log_name` saves the
  full output with a timestamp per line to `.kognit/logs/`, `log_level`
  sets `RUST_LOG`, and `read_log` tails or regex-searches it with context.
  ~~`log_name` on `run_tests` too~~ done 2026-11-09. Next: a `DEBUG=*` /
  `NODE_DEBUG` option for
  Node programs; ~~a Logs tab that follows the file~~ done.
- **Hex viewer** for binary files (fonts, images, corrupt files) in the
  editor pane. Small; occasional use; not a tool the AI needs often.
- **Real debugger** (breakpoints, variables) by driving gdb/lldb through the
  Debug Adapter Protocol. Big, lots of UI; after the UI milestone and a
  language server. Logging plus `run_tests --filter` gets most of the value
  until then.
- ~~`run_tests`~~ done for Cargo (approval card, `filter`, counts, each
  failing test's name, location and assertion, log tail when nothing
  parses; plain libtest output is parsed, no nightly needed). Next: more
  runners (`npm test` / vitest, pytest, `go test`) as a detector plus a
  parser each; ~~a `package` scope~~ done;
  `--format json` when it is stable; `include_passed: true` to list
  passing tests by name.
- Richer `get_diagnostics`: rustc notes, suggestions and a few lines of
  context around each error. (~~`package` scope~~ done.)
- ~~`git_status`, `git_diff`, `git_log`~~ done. ~~`git_show` / `git_blame`
  for a line range~~ done 2026-11-09 (regression hunting).
- ~~`git_commit`~~ done: approval-gated, only the named paths, ignored and
  secret-looking files refused.
- ~~**Expose Kognit's tools to ACP agents**~~ done (`mcp.rs`): Kognit
  serves `run_command`, `read_log`, `start_command`, `read_command_output`,
  `stop_command`, `get_diagnostics`, `run_tests`,
  `get_selection`, `unsaved_files`, `insert_at_cursor`, `git_commit`,
  `screenshot`, `remember`, `forget` and `recall` as an
  MCP server on localhost (token-protected) and hands it to every ACP
  agent in `session/new`, so Claude Code, Gemini and the rest get the same
  help as the API backend with no setup. First wish of the OFR agent's
  build 2, which had to read our source to find the checker command. Next:
  - A `kognit --mcp-stdio` bridge for agents that only take stdio MCP
    servers (it would forward to the HTTP server).
  - Kognit answers the agent's own permission request for its MCP tools
    itself, since `run_command` asks on Kognit's card anyway; today an
    agent in an ask-first mode can ask twice for one command.
  - ~~`todo_add` / `todo_done`~~ over the same server, done 2026-11-09;
    structured memory (below) still to do.
  - Show a `screenshot` call's picture under the agent's reply, as the API
    backend does.
  - An `insert_at_cursor` proposal and the agent's own edit of the same
    file in one turn: today the proposal is dropped (with a note). Rebase
    the insert onto the edited text, or apply it straight away.
  - ~~Answer ACP's `fs/read_text_file` from any open tab's unsaved
    text~~ done: a tab behind the one on screen counts too. Only helps
    agents that read through ACP; Claude Code reads the disk itself,
    hence `unsaved_files`.
- ~~**Remote Control: work from the phone**~~ done for Claude Code
  (ACP). `/remote-control` in the chat links the session to the Claude
  app, and a message typed there runs as a turn in Kognit. Claude Code's
  own prompts are answered on the phone and close Kognit's card. Kognit's
  card-only tools step aside during a phone turn. Reviews wait for the
  user. Brad's idea, for a day of using Kognit as his IDE away from the
  desk. Next:
  - ~~Remote Control as a setting~~ done 2026-11-09: Settings ▸ Remote
    Control sends `/remote-control <name>` first in each Claude Code
    session that lists the command, from the agent's thread. Together with
    reopening the last chat at start, `restart_kognit` and Settings ▸ Sleep,
    a restart asked for from the phone comes back connected. Still to do
    from the design agreed with Brad (2026-11-08):
    - ~~A palette command worded by the state~~ and ~~a phone in the
      status bar with the link and a QR code~~, done 2026-11-09.
    - ~~Test `restart_kognit` with the laptop really locked~~, done
      2026-11-09: asked for from the phone with Brad's screen locked, the
      new Kognit started (`--wait-for` the old one), reopened the chat,
      sent the guide and turned Remote Control back on, all still locked.
      The Claude app showed "session archived" for a moment as the old
      agent's connection closed, then the same session came back.
    - ~~Start the agent at launch when the setting is on and there is no
      chat to reopen~~, done 2026-11-09, ~~and on New chat~~, done the same
      day (`ChatPanel::new_chat` asks; the app starts it with its context).
  - Answer Kognit's own cards from the phone too. They could go through
    Claude Code's permission prompt, which reaches the phone, instead of
    Kognit's card. Then `run_command` keeps its Tasks row and log while the
    user is away.
  - A phone message sent while a turn of Kognit's runs: Claude Code
    queues it, and its reply arrives after `PromptDone` with no turn
    open, so it shows only with the next message.
  - ~~Review edits made while the screen is locked~~, done 2026-11-09:
    the before-copies are read on the ACP connection's thread
    (`FilesMayChange` carries the text; a phone message brings a
    `TurnBaseline`). Still lost: a phone turn's review when Kognit is
    restarted before the unlock (the queued events go with it).
  - A picture of Kognit while the screen is locked: draw the UI into an
    off-screen buffer (a headless OpenGL context) when the window draws
    no frames. Big; until then the screenshot tool says why there is no
    picture. For picture tests, `egui_kittest` (egui's own test crate)
    draws panels without a window. Ideas from the OFR Claude, 2026-11-09.
  - The API backend has no Remote Control. It would need a phone page
    served by Kognit itself, reachable from the phone. That is a much
    bigger and riskier piece (a port open to the network, its own
    sign-in).
- **`kognit --headless`** (Brad's idea, from Godot): run Kognit with no
  window, drawing into an off-screen buffer, with the inspector open, for
  tests and for agents driving Kognit on a machine with no desktop.
  `egui_kittest` can run an eframe app that way and render pictures with
  wgpu. A gamescope copy covers testing for now. It would not help the
  locked-screen pause: that is the real window, which still draws nothing.
- **Usage monitor.** Started 2026-11-09: the status bar's context meter
  and close plan limits, from Claude Code's `usage_update`. Next:
  - ~~A Usage pane~~ done 2026-11-09: the last 5 hours, 7 days and each
    day, from Claude Code's transcripts. Next: a cost estimate (needs a
    price table per model), and a bar per day.
  - The API backend's meter: its context is the last call's input tokens
    (cache reads included) against the model's window.
  - ~~Bars, not text~~ done 2026-11-11: the status bar's small bars,
    the hover card and the pane's card (`usage_card.rs`). Other agents:
    the context bar comes from ACP's own `usage_update`; their plan
    limits need a reader each in `usage.rs` (`LIMIT_READERS`) once we
    know what they send (Codex, Gemini CLI: not looked at yet).
  - Plan limits arrive only when they change; a fresh session shows none
    until then. Claude Code's statusline gets them each time; see whether
    the SDK can be asked.

### Talking to the user and remembering

- ~~`ask_user`~~ done.
- ~~`remember` / `recall` / `forget`~~ done (`.kognit/memory.md`, loaded
  into the system prompt). **Memory management** (Brad, 2026-11-08):
  - ~~A Memory pane~~ done: every note with its date and age, add, edit
    and delete, and what the notes cost (tokens added to every new
    conversation), so stale notes get seen and pruned. A fixed bug's
    workaround had sat in memory for two days unnoticed. Next:
  - Structured notes that stay plain Markdown, so people and any agent can
    read them: `- 2026-11-08 [important] Title: text`. `remember` gains
    `title` and `tag` (important, decision, backlog, bug). Important and
    decision notes go in every prompt; backlog and bug notes are listed by
    title only and read with `recall` when needed, so memory can grow
    without growing every prompt.
  - A `bug` note names what will fix it, and the agent is asked to
    `forget` it once that lands.
  - ACP agents get the same tools over Kognit's MCP server (done for
    `remember` / `forget` / `recall`). Not a block in the reply that Kognit parses and writes: an
    agent quoting the syntax, or echoing a file that contains it, would
    write memory nobody asked for, and a tool call shows as a row and can
    fail visibly.
- ~~**Shared task list**~~ done (Brad, 2026-11-08): the To do pane,
  `TASKLIST.md` in the workspace root (a Markdown checklist with `##`
  sections), which the user and agents both edit; open items go to each
  new conversation; View ▸ To do. This also covers `write_plan`.
  ~~`todo_add` / `todo_done` tools~~ for both backends, done 2026-11-09
  (a change only they made skips the review). Next: who added an item; a
  due date or priority; items that link to a file and line.
- ~~`fetch_url`~~ done 2026-11-09, and ~~`web_search`~~ below: for the
  API backend (not offered over MCP: Claude Code has WebFetch and
  WebSearch). A built-in list of documentation and code hosts is read
  freely, anything else asks. Still to do: that list in Settings.
  Original note: read a web page or docs, with a domain allowlist in Settings.
  Or use the API's server-side web search and fetch tools, which need no
  client code. `web.rs` (the Web pane's fetcher, 2026-11-09) already turns
  a page into Markdown, crates.io included; the tool needs a check that
  refuses loopback and private addresses (Kognit's own MCP server and
  inspector listen there), and an approval card.
- `web_search` (Brad, 2026-11-09): a search of DuckDuckGo, Bing or Google
  by its plain HTML results page, parsed into titles, links and snippets,
  for the API backend and over Kognit's MCP server. ~~It would feed the
  web browser panel~~: the Web pane does this for the user (DuckDuckGo's
  HTML page, and crates.io's API); the agent tool can call the same
  `web::fetch`. Mind each engine's terms.
- **MCP client.** Connect external Model Context Protocol servers from
  Settings and expose their tools to the model. One feature, unbounded tools:
  databases, issue trackers, browsers. Big multiplier.
- **Sub-agents.** Spawn a child run with a narrower tool set and a budget for
  a side task (e.g. "survey these 40 files and summarise"), returning only
  the summary to the main conversation.

## Editor and UI

- **A GUI designer, VB style** (Brad's to-do: "add in egui-rad-builder").
  Looked into 2026-11-09. [egui-rad-builder](https://github.com/timschmidt/egui-rad-builder)
  (MIT, 0.2.2, about 7,600 lines, active) has what Brad means: a widget
  palette, a canvas where widgets are dropped and placed freely (plus
  top/bottom/left/right panels), an inspector, multi-select and alignment,
  undo, JSON `.rad` projects, and Rust code generation. But:
  - It is built on egui and eframe **0.33**; Kognit is on 0.37. Two egui
    versions cannot share one window, so it cannot be used as a library
    inside Kognit, and its GitHub main is still on 0.33.
  - Its generated code targets the 0.33 API (`TopBottomPanel`, the old
    `App::update`), so it would need updating for a 0.37 project.
  Options, cheapest first:
  1. **Launch it as a separate program** (`cargo install egui-rad-builder`;
     Tools ▸ GUI Designer runs it in the project, and Kognit opens the
     `.rs` it writes). No code to port; a second window; 0.33-style output.
  2. **Port it into Kognit** (the MIT licence allows it, keeping the
     notice): a `.rad` file opens as a Designer in the editor area, with
     the palette and inspector as panes, and the generator updated to
     egui 0.37 (`egui::Panel`, `App::ui`). Several sessions of work.
  3. **Write Kognit's own**, using it as a reference.
  The agent angle makes 2 or 3 more than a copy: the `.rad` format is plain
  JSON, so an agent can draft a window ("a settings dialog with these
  fields") as a `.rad` file, the user adjusts it on the canvas, and the
  code is generated from that.
  **Decided 2026-11-10: not in Kognit.** Brad tried the builder ("more
  like VB3: usable, not refined") and concluded that Kognit is an editor
  first. A designer is tied to one toolkit (egui and Rust); a project
  like OFR, in Godot, would get nothing from it, and Godot has its own.
  So a designer would be a separate project that is *Kognit compatible*,
  which needs nothing designer-specific from Kognit:
  - it keeps its form as a plain text file in the project and writes the
    generated code beside it, so Kognit's tree, tabs, review and agent
    see both (the agent can draft or change a form by editing the file);
  - generated layout and hand-written event code live in separate files,
    so regenerating never overwrites a handler (the builder's weak spot:
    it has no events at all);
  - Kognit starts it like any other program.
  The one thing worth adding to Kognit for this, and for every toolkit:
  a `[tools]` table in `kognit.toml` listing a project's own programs
  ("Designer", "Godot editor", "Run game"), shown in a Tools menu and
  the palette. Done the same day (`project_tools.rs`), with
  `.kognit/tools.toml` for the tools added from the menu or by the
  agent. Still open: a tool's own options (run in a terminal tab, an
  icon, a shortcut), and stopping a running tool from the Tools menu.
- **UI overhaul** (see `docs/UI-DESIGN.md`): ~~1. theme and spacing~~ done;
  ~~2. open documents (Open list + header line)~~ done; ~~3a. custom title
  bar~~ done; ~~3b. command palette~~ done; ~~3c. theme file~~ done; ~~3d.
  quiet attention-based highlighting~~ done; ~~4. bottom panel with
  Terminal / Problems / Logs~~ done; ~~5. rearrangeable panes
  (`egui_tiles`)~~ done, with Code-first and Agent-first presets. Still
  to do: per-workspace layouts, export a layout as a file.
- ~~Tabs / MDI (milestone 5)~~ part of the overhaul, phase 2. *(requested;
  also removes the save prompt between multi-file reviews.)*
- Better text view: line numbers, current-line highlight, bracket matching,
  soft wrap toggle. (Done 2026-11-10: indent guides, an optional
  minimap.) Eventually the rope-backed view, which code folding waits
  for: `TextEdit` lays out one whole text and cannot hide lines.
- Split view: edit and preview side by side for Markdown.
- **Two files side by side** (an idea from 2026-11-11, not asked for
  yet). Gabe asked for tabs, which come first; a split editor would be
  the next step. The big part: most of the app means "the active
  document" by `app.editor` (`Tabs` derefs to the active pane), so a
  split needs a focused side and every such use checked.
- ~~Bottom panel: command output, diagnostics~~ done (Terminal, Problems,
  Logs). Search results as a fourth tab when find-in-files arrives.
- Theme: KDE colour scheme pick-up when running under Plasma (now easy:
  translate the scheme into a `theme.toml`). ~~Ready-made palettes as files
  under `assets/themes/` with a picker~~ done (Nord, Catppuccin, Gruvbox,
  Tokyo Night, Rosé Pine in View ▸ Theme). More are a file each.
- ~~Theme contrast check: also test `ok` / `warn` / `err` and the
  `[*.syntax]` colours (3:1)~~ done, plus `kognit --check-theme <file>`.
- Theme preview without the GUI: render a sample (editor, panel, chat,
  a diff) to a PNG from a theme file, so an agent can see what it made
  and the user can preview a theme before switching. Both agents asked.
  (With the GUI running, the `screenshot` tool now covers the API side.)
- From the first long agent session on a real project (OFR, Godot, 6000
  checks), the agent's own wish list, in its order:
  - ~~A **tasks panel**~~ done: the Tasks pane (every command, the
    agent's and the user's shells', with elapsed time, exit code, a Stop
    button and the output of the clicked one; which also covers the
    "dropdown of the last N commands" wish).
  - ~~A **touched-this-turn list**~~ done: the Changes pane (files per
    run with counts, first changed line, review outcome; click opens at
    the change, Diff shows the review again).
  - ~~Clickable `file:line` in replies~~ done: a `path:line` mention of
    a real file is a link that opens the editor at that line.
  - ~~A per-project check command feeding the Problems tab~~ done:
    `kognit.toml` `[check] command`, a Run check button, Godot and
    generic `file:line` parsing.
  - A view of which rules and memory files the agent was given.
  - A little more line height in long chat replies with headings.
- From the OFR agent's visit, 2026-11-09 night (the same long session
  resumed in Kognit over ACP; it tried `screenshot`, `get_selection`,
  `unsaved_files`, `recall`, `run_command` with a log, and the review
  with auto-approve off). What it found of the wishes above, in use:
  - The Tasks pane works as asked: every command the agent ran with its
    own shell was listed with its time and exit code, and a
    `run_command` ran only after the card. The `screenshot` showed the
    agent its own folded tool calls, which was enough to check the chat.
  - The tools answer in short plain sentences ("Nothing is selected. The
    cursor is at line 1 of untitled."), which need no parsing. Keep that.
  - The per-hunk review (Accept / Reject, "Finish: keep 2, revert 0")
    read clearly to the user, and the file on disk matched his choice.
  And what to fix, in its order:
  - Done the next day: the note names each rejected change, says
    "re-read the file" to an ACP agent, the read-only git tools are
    served, and a test holds descriptions to tools the agent can call.
    Then `[env]` in `kognit.toml` (with `${workspace}` and `${run}`),
    `git_fetch` and `git_push`: everything on this list is done.
  - **The review note should say WHICH change was rejected** (Brad:
    "good idea"). The agent is told "the user accepted 1 and rejected
    1" and has to run `git diff` to learn which. Name each rejected
    hunk by file and line range, or by its first line.
  - That note tells the agent to "call read_document", the built-in
    assistant's tool. An ACP agent has none: for it, say "re-read the
    file".
  - `run_command` runs in the bare workspace environment. A project
    whose rules ask for one (OFR: a separate `XDG_DATA_HOME` for every
    test) relies on the agent remembering it; an `[env]` table in
    `kognit.toml`, applied to `run_command` and `run_tests`, would
    make the safe way the default.
  - **Git for the agent, whole** (Brad, the same night: Kognit is
    "AGENT FIRST, have ALL the tools and wants and need an agent could
    want first, the user second"). `git_commit` worked well: named paths
    only, one card, a one-line answer with the hash. But its description
    sends the agent to `git_status`, `git_diff` and `git_log`, which the
    MCP server does not offer, and there is no `git_push`, so the agent
    fell back to its own shell for all four. Offer the three read-only
    ones with no card, and `git_push` (and `git_fetch`, with "is the
    remote ahead?" in its answer) behind one.
  - The agent-first test for any tool description: every tool it names
    must be one this agent can call. Check the MCP descriptions against
    the list the server really serves (a unit test could do it).
- Changes pane: brief highlight of the target line after a jump.
- Connect an assistant, next steps: run the registry's binary
  distributions too (download the platform archive, verify its sha256,
  unpack under `~/.local/share/kognit/agents/`), which is what the
  Windows build will want; pass an entry's `env` to the agent; show an
  agent's sign-in methods as a choice instead of taking the first.
- A free API-key provider (OpenAI-compatible HTTP: Groq, Gemini API,
  OpenRouter, Ollama locally) as a second `Provider`, so a free or local
  model can be picked in the same window.
- Inspector gap: rows inside the Connect window's scroll area do not
  appear in the accessibility tree (the rest of the window does), so an
  agent cannot click "Use" by label; worth a look at how egui registers
  widgets in a scroll area inside a Window.
- A **Report pane**: a tile the assistant can fill with a table or a
  list (test results, a file inventory, a comparison) that is also
  readable back through the inspector's widget tree, so one agent can
  write it and another, or the same one later, can read it as data
  rather than from a screenshot. Brad's idea on finding egui-mcp.
- UI tests through egui-mcp: a scripted run (open folder, send a prompt
  to the fake server, read the transcript from the widget tree) in
  `tools/`, so a layout change is checked without a person clicking.
- Screenshot of one pane: `screenshot(region: "editor" | "chat" | "panel")`
  cropped to that pane's rect, cheaper and easier for the model to read than
  the whole window. And, behind a setting, other windows via the XDG
  screenshot portal, for when the user is debugging their own program.
- Progress note after an interrupted turn: when the API loop hits the turn
  cap or a stream cutoff, tell the model at the start of the next turn how
  far it got (files touched, last tool), so it does not start over.
- Nerd Font file-type icons in the tree.
