# Changelog

Newest first. Every entry names the commit that added it, so a feature can be
traced with `git show <hash>` and a regression bisected with `git bisect`.
Because a commit's hash is only known after it is made, the newest entry says
`commit: pending` until the following commit fills it in.

To find the commit for a feature by words instead: `git log --oneline --grep="search_files"`.

## 2026-11-14

### Go to definition: F12, or Ctrl+click in the new editor - commit: pending
- F12 on a name (or Edit ▸ Go to Definition, the right-click menu, the
  palette) goes to where it is defined, in either editor: opens the file
  if it is another, selects the name and flashes its line. Back
  (Alt+Left) returns to where F12 was pressed. Ctrl+click on a name in
  the new editor does the same (egui-pop asks Kognit's assist provider).
- The answer is the running language server's when there is one; it
  stands even when it is "nowhere" (a built-in), as a match by name
  would only guess. With no server running, the code map answers by
  name, a definition in the same file first; when there are several,
  the status line says so and Shift+F12 lists them. The status line
  says where the answer came from.
- F12 is Kognit's (taken before the editor sees it), so the status line
  can say what was found; Ctrl+click is egui-pop's, and Back returns to
  the name clicked.
- `lsp_assist::find_definition`, with tests through `tools/fake-lsp.py`
  (which now answers definitions) and a Ctrl+click test in kittest.
  Tried in the test copy: F12 on `index_of` went to its definition,
  Back came back.
- `tools/test-copy/run.sh` takes `KOGNIT_TEST_PORT`: a real Kognit
  started while another had 5719 takes 5720, the copy's port, and the
  egui MCP then reaches the real one.

### GDScript: Godot's language server, reached on its network port - commit: 9cc9ffd
- The first of "what is left" for language servers, as OFR is GDScript.
  Godot's server lives inside the Godot editor and listens on a port
  (6005) instead of being a program to start, so a server in
  `kognit.toml` can now give `port` instead of, or beside, `command`:
  with only a port Kognit connects to the open editor; with both, it
  connects if Godot is open and otherwise starts the command (`godot
  --headless --editor --path . --lsp-port 6005`, Godot without a
  window), waits for the port, and stops it later. A server Kognit only
  connected to is left running.
- Connecting runs nothing, so it asks nothing: no card for the agent,
  and "start by itself" connects without asking when Godot is open.
  The Tools menu says **Connect to gdscript (port 6005)**.
- Godot serves the one project its editor has open, whatever it is
  asked about, and says which as a client connects; another project
  than Kognit's is refused with a clear message instead of wrong
  answers.
- A question can be asked from a file of up to 8 MiB (was 1 MiB):
  OFR's `game_state.gd` is 1.24 MB and holds most of the game, so the
  OFR assistant's questions from inside it were refused. One limit,
  `lsp::MAX_DOCUMENT_BYTES`, for the tools and the client; messages may
  be twice that, for the JSON.
- The OFR assistant's trial (Kognit's tools, Godot open): both expected
  answers exact, no approval cards in ten questions. Godot does not see
  `tools/` (it has a `.gdignore`), and its references include matches in
  comments and strings; the agent guide says so.
- Godot writes a hover's signature as a tab-indented line, not a code
  block: shown in the code font now. Questions waiting when a server
  fails to start are told why.
- Tried on a clone of OFR with Godot 4.7.2 (headless): definition 4.5 s
  from the start, 9 references in 3 files, hover, completion; started
  by Kognit itself in 8.5 s and stopped after; the test copy connected
  on opening a `.gd` file without asking. The tests use
  `tools/fake-lsp.py --port`, which plays Godot.

### The new code editor is the default - commit: 2a17ec0
- Stage 5. Brad: "the new editor works, you have not seemed to have
  any issues with it, and i have not noticed anything wrong with it
  either." **View ▸ New code editor** is now ticked by default
  (`#[serde(default = "default_true")]`, so a config file without the
  line gets it); unticking it brings back the old `TextEdit` editor,
  which keeps the minimap until the new one has it.
- A config file already saved with `new_code_editor = false` keeps the
  old editor: Kognit writes every setting, so that line is there for
  anyone who has saved settings since the option came in.

### A project's language server can start by itself when one of its files is opened - commit: 9262d5d
- Brad's idea: an option to start the language tools with the project,
  rather than from the Tools menu each time. **Settings ▸ Advanced ▸
  Language servers**: "Start a project's language server when one of
  its files is opened". Off by default.
- The command comes from the project's `kognit.toml`, and a project may
  be someone else's, so the first time Kognit asks, showing the command
  line: **Start and remember** or **Not now** (until Kognit restarts).
  A yes is kept in your own settings (`approved_language_servers` in
  `~/.config/kognit/config.toml`: project folder, server name, command
  line), never in the project; if the project later names another
  command, Kognit asks again.
- It starts when a file the server is named for is open (a Markdown
  file does nothing), and looks again each minute, so a server that
  stopped after fifteen idle minutes comes back while the file stays
  open. `auto_lsp.rs` holds the decision (`decide`) and the question;
  `lsp::server_of_file` says which server a file has and whether it runs.
- Tried in the test copy with `tools/fake-lsp.py`: the question came
  only for `sample.rs`, the server started on the yes, the approval was
  saved, and after a restart it started without asking.

## 2026-11-13

### Tools menu: an item for each language server the project names, whatever file is open - commit: 665b409
- Brad, after installing: "Start Language Server" was greyed out. It
  depended on the open file: only a file whose ending a server is named
  for (`.rs` for rust-analyzer) could start one, so with a Markdown file
  or the Welcome pane in front it was disabled. (Checked: for Kognit's
  own `main.rs` it finds rust-analyzer.)
- Now the Tools menu lists every server in `kognit.toml` by its
  command: **Start rust-analyzer**, or "rust-analyzer Running", greyed,
  once it is. `lsp::project_servers` and `lsp::start_named` replace the
  open-file version.

### What keeps running is listed apart in Tasks: "Running in the background" - commit: b745427
- Brad noticed that a language server, once started, sits in the Tasks
  pane and the status bar's "● 1 command running" for as long as it
  runs, among commands that come and go. Tasks now have a `background`
  mark: language servers get it as they start, and named background
  commands (the agent's `start_command`, project tools, the user's from
  the Tools menu) as they are named.
- The Tasks pane lists the running ones first, under **Running in the
  background** (oldest first, so they stay put), then **Commands**
  (newest first). One that ends joins the commands.
- The status bar counts them apart: "● 2 commands running" in the
  accent as before, and a quieter "◆ 1 in the background"; either opens
  the pane.
- Test: counted apart, drawn in that order (read back from the
  accessibility tree), and an ended one counted with the rest.

### The new editor's hover box no longer covers the right-click menu, and reads as plain text - commit: e7f1481
- Found by Brad on Kognit itself with rust-analyzer: resting on a name
  and right-clicking showed the hover box over the menu (the pointer
  still rested on the name, so egui-pop kept it). While the menu is
  open, an empty layer now covers the editor, above it and below the
  menu: to egui-pop the pointer has left, so the box closes and no new
  one opens.
- The hover box does not draw Markdown, so a link showed as
  `[`Counterpart`](https://docs.rs/...)`. Links are now their text,
  links to names the name, backticks gone, and the documentation cut at
  twelve lines with "…" (a type's can run to pages). `v[0]` keeps its
  brackets.
- Tests: the editor's area is covered while the menu is open and not
  after (checked to fail without the cover); links, names and brackets
  in hover documentation, and the cut.

### Completion and hovers in the new code editor, from the project's language server; the checker's problems underlined - commit: d939695
- Stage four. The new editor completes as you type and shows what is
  under the pointer when it rests (`lsp_assist.rs`): from the language
  server `kognit.toml` names for the file, when it is running; else the
  file's words (egui-pop's own fallback). Not in Markdown and plain
  text, where a list popping up while you write is in the way.
- **Tools ▸ Start Language Server** starts the open file's server at
  the user's word, like a project tool (the command on hover); the
  editor never starts one itself, as that runs a program the project
  names. Its row in the Tasks pane says it was the user's
  (`Source::User`), not the assistant's.
- `lsp.rs`: completion and hover join definition and references as
  kinds of question; `Live` asks the running server for a file without
  ever starting it; these interactive questions go out right after the
  text is sent instead of waiting half a second for the server to
  settle; Kognit tells servers it takes completions (no snippets) and
  hovers. Columns go between characters and UTF-16 both ways.
- The checker's problems in the open file are underlined in the new
  editor (the word at the problem's column, or the line), with the
  message on hover. egui-pop draws problem icons in the gutter only
  beside its breakpoint column, so they wait for an egui-pop change
  (TASKLIST.md).
- Tests: a fake language server (`tools/fake-lsp.py`) answers a test
  that asks before and after the server is started (the words, then
  its completions in its order, and a hover with its range); reading
  completion lists, snippets and hovers (rust-analyzer's Markdown);
  columns in UTF-16; problems underlined where the checker put them and
  given again after the text is reloaded. Live in the test copy with
  the fake server: Tools ▸ Start Language Server, its row in Tasks,
  typing `sc` listed `scoped_theme fn()`, Enter took it, and a hover
  showed over a name.

### The new code editor in the Quiet code colours, and Go to line's flash in it - commit: 7fde05c
- Stage three, less the minimap: Brad would rather switch to the new
  editor sooner than wait for it, so the minimap is left for later (it
  needs the editor's scroll position all the time, which egui-pop does
  not give).
- **Settings ▸ Code colours** now reaches the new editor: Quiet (the
  default) colours as `code_theme.rs` does, names in the text colour,
  strings in the accent, numbers in the warning colour, comments faded;
  Full spreads the theme's six code colours as before. egui-pop colours
  code but cannot make it bold or italic, so Quiet's bold keywords and
  italic comments are plain in the new editor. A change of either shows
  at the next frame (the scoped theme is kept per palette and mode).
- **Go to line's flash** in the new editor: the band is drawn on the row
  of the cursor, which egui-pop reports to the system's input method
  once it has the keyboard; read back, that is where it drew it. It
  scrolls to a far line smoothly, so the flash's clock starts when the
  line is in view. The flash is one function for both editors now.
- Tests: the editor reports its cursor in the row it drew it in; Go to
  line's band is painted, in both editors, and in the new one on line
  40's row (checked to fail with the flash switched off); the code is
  painted in Quiet's and in Full's colours. Live in the test copy: Quiet
  colours, and Go to line 160 scrolling smoothly to the line.

### The right-click menu in the new code editor, and tests that drive both editors as a user does - commit: 1fd5bfb
- Stage two of the new editor: the right-click menu is now one function
  (`EditorPane::context_menu`) drawn on either editor, so the new one has
  Cut, Copy, Paste, Select All and Ask Claude about selection too. Both
  menus gain the look-ups, **Look Up in the Web Pane** (F1) and **Who
  Uses This?** (Shift+F12), for the word at the cursor; the editor sets
  `lookup` and the app runs it.
- Tests first, as Brad asked: egui_kittest and egui-pop-test (pinned
  `=0.10.1`, dev-dependencies only) run real frames with no window and
  give a press and its release frames of their own, so clicks reach the
  new editor (the egui MCP's do not). `pop_editor.rs`: a click puts the
  cursor there and typing follows; the gutter's arrow folds and unfolds
  a block, the text unchanged; Find's Enter selects without typing over
  the match; an outside change is loaded with the cursor kept; the
  editor has a name for screen readers. `editor.rs`: the right-click
  menu in both editors (greyed items, Select All, Ask Claude, Cut, the
  look-ups).
- Found by the tests: in the old editor a right-click dropped the
  selection before the menu opened (egui's `TextEdit` moves its cursor
  on any button's press), so Cut, Copy and Ask Claude in the menu had
  nothing to work on; the selection is put back after a right-press now.
  And the old text area had no name for screen readers; it is "Code",
  as the new one is.

### A new code editor with folding, as an option (View ▸ New code editor) - commit: 438d7db
- Brad asked for folding in the editor. egui's `TextEdit` cannot hide
  lines; a trial put egui-pop-editors' `CodeEditor` in its place (in a
  worktree, since removed), and it folded, kept Kognit's colours and
  edited the document. `egui_code_editor`, the popular one, was ruled out
  (keyword lists, no folding).
- **View ▸ New code editor** (`new_code_editor`, off by default) draws
  code with it (`pop_editor.rs`): folding by indentation (the gutter's
  arrows, Ctrl+Shift+[ and ]), matching brackets, only the lines on
  screen laid out. Its colours come from Kognit's palette through a
  `ScopedTheme` around the editor only.
- Stage one of the wiring: typing reaches the document (●, Save, undo
  groups); a change from outside is loaded with the cursor kept; the
  cursor and selection are read back each frame (Ln/Col, `get_selection`,
  "Attach selection", lookups) and set by Find, Go to line and Select all,
  which scroll there. The keyboard goes to the editor a frame after a
  selection is set, else the Enter that pressed Find's Next types over
  the match (found in the live test).
- Not yet: the right-click menu, the minimap, the Quiet code colours,
  completion. Versions pinned (`=0.9.0`, `=0.9.3`); TASKLIST.md has the
  stages and the item to watch egui-pop's releases.
- Tested: conversions between characters and line/column, the cursor
  set and read, and the editor drawn in the palette's colours, as unit
  tests; live in the test copy, a Rust file coloured, a block folded,
  typing, Go to line 150 and Find, with the file left unmodified.

### Remote Control's old claude.ai sessions are archived, not left in the list - commit: 7c288db
- Brad found four sessions of the same name in claude.ai's list, most of
  them offline, and asked why a reopened chat does not resume its own.
- The cause is Claude Code's ACP adapter: it turns Remote Control on with
  a name only, never with the session to reattach (Claude Code can take
  one; Claude Desktop passes it). So each start of the agent makes a new
  claude.ai session, and a stopped one stays listed, offline.
- Kognit now turns Remote Control off before it lets an agent go (New
  chat, another chat reopened, quit, restart), so Claude Code archives
  that session (`acp::turn_off_remote_control`, five seconds at most). On
  quit and restart Kognit waits for it (`AcpHandle::close`, six seconds at
  most), since the process would otherwise end first. It knows whether
  Remote Control is on from its own command at start and any
  `/remote-control` the user sends (`remote_control_switch`).
- Still a new session per start: reattaching needs the adapter to pass
  the old session's id; an issue for the adapter's project is drafted
  in `docs/issues/claude-agent-acp-remote-control-reattach.md`.
- Tested: the fake agent notes each `/remote-control off`
  (`remote-control-off.txt` in the session's folder); a closed agent
  with Remote Control on sends one, without it none.

### `code_map` knows the names frameworks and test runners call for you - commit: 7af291b
- From TASKLIST.md: names a language, framework or test runner calls by
  name showed as "possibly unused", since nothing in the project names
  them.
- New `called_for_you.rs`, a list per source, each with the page it was
  read from: unittest's set-up and tear-down and `load_tests`, pytest's
  xunit set-up (in the files pytest collects), its `pytest_` hooks and
  `Test…` classes; Go's `Benchmark…`, `Fuzz…` and `Example…` in
  `_test.go` files; Django's class-based view methods, form `clean_<field>`,
  model, command, app and middleware hooks and `class Meta` (in files that
  import Django); Unity's MonoBehaviour messages (in files that use
  `UnityEngine`); and on a JavaScript or TypeScript method, the lifecycle
  callbacks of web components (with the form-associated ones), React
  (with `render` and the `UNSAFE_` ones), Vue, Angular and Lit.
  `SCRIPT_LIFECYCLE` moved there from `codemap.rs`.
- Each list applies only where it can, so a project's own `get`,
  `update` or `render` elsewhere is still checked; Lit's `update` is left
  out for that reason.
- Flask's routes and pytest's fixtures were already covered (code under a
  decorator), as were Godot's callbacks and Python's special methods.
  Svelte's `onMount` and Vue's `onMounted` are calls, not definitions.
- Tested: a test per family in `called_for_you.rs`, and one through
  `code_map` with a Django view, a unittest case, a Unity script and a Go
  benchmark, where only the project's own unused names are suspects.
  Brad's projects' unused lists are unchanged (none uses these
  frameworks).

## 2026-11-12

### A Welcome pane, File ▸ New Project and Clone Repository, and No attribution - commit: fdfc55b
- Brad asked for File ▸ New Project and a start page like VS Code's
  Welcome, with a way back into old projects, as its own pane.
- **Welcome** is a pane beside Editor and Web (File ▸ Welcome, View ▸
  Welcome, the palette's "Show Welcome"). On the left: Start (New File,
  Open File, Open Folder, New Project, Clone Repository) and Recent
  projects, each with where it is, when it was last open, how it began
  ("made as a Godot project", "cloned from …") and the title of its last
  chat; × takes one off the list (the folder stays). On the right:
  Learn (How to…, Commands, Settings, About) and Recent files.
- **Show Welcome at start-up** (its tick at the bottom of the pane, or
  Settings ▸ Appearance ▸ Start-up; `show_welcome`, off by default): on,
  Kognit starts on Welcome with no folder open; off, it resumes the last
  project as before. Closing a folder also shows Welcome.
- The record behind it is `~/.config/kognit/history.toml`
  (`history.rs`), apart from the settings because Kognit writes it as
  you work; it starts from the older Open Recent list.
- **File ▸ New Project…** (`new_project.rs`): a name, a folder to put
  it in (remembered as `new_project_parent`; Documents at first), and a
  kind: Empty, Rust, Web page, TypeScript, Python or Godot (its
  `project.godot` asks `godot --version`). Each gets its starting files,
  a `kognit.toml` whose Run button runs it (the web page through the
  built-in web server), `README.md`, `TASKLIST.md`, a `.gitignore`, and
  `git init` on `main` if ticked. For the agents: `AGENTS.md`, how to
  build and run it and a short note on working in Kognit, which other
  agents read too, and a `CLAUDE.md` that pulls it in with `@AGENTS.md`.
  Kognit opens the new folder and its main file, and its chat notes
  how the project began.
- **No attribution**, a tick in New Project (remembered as
  `new_project_no_attribution`): the project's owner wants no AI credit.
  It writes `attribution = false` in `kognit.toml`, a "No attribution"
  section in `AGENTS.md`, and `.claude/settings.json` with Claude Code's
  own `attribution` setting emptied. Kognit tells every agent in its
  guide (API and ACP alike), and `git_commit` refuses a message with a
  `Co-Authored-By:` naming an AI, a "Generated with Claude" line or a
  `Claude-Session:` line. A human co-author is still fine. Any project
  can turn it on by adding `attribution = false` to its `kognit.toml`.
- **File ▸ Clone Repository…**: an address and a folder; git clones in
  the background (never stopping to ask for a password), then Kognit
  opens it.
- Files: `history.rs`, `new_project.rs`, `welcome.rs`, `app.rs`,
  `layout.rs`, `config.rs`, `workspace.rs`, `doc_tools.rs`, `chat.rs`,
  `chats.rs`, `palette.rs`, `settings_ui.rs`, docs.

## 2026-11-11

### Kognit's notes in the chat get a card of their own, and can be hidden - commit: ebb38fe
- Brad took the review's "notes.md: applied 1, rejected 0" lines for
  the agent's summary: Kognit's own lines looked like the agent's text.
  Now they sit in a card marked **Kognit**, tinted with the theme's
  accent and with an accent stripe down its left side; lines in a row
  share one card. The header's hover says they are Kognit's, never sent
  to the agent, so they use no tokens. Each line keeps its right-click
  Copy.
- **View ▸ Kognit's notes in chat** (and the palette's "Toggle Kognit's
  Notes in Chat") hides them; the setting is `show_kognit_notes`, on by
  default. Errors are always shown.
- The agent's plan (an ACP agent's list of steps) was one of those notes
  though the words are the agent's; it is now shown as the agent's
  message, under its name.
- Your messages stay in their bubble and the agent's replies plain
  under its name: three looks for three speakers.
- Files: `chat.rs`, `config.rs`, `app.rs`, `palette.rs`, docs.

### ESLint, ruff and mypy for get_diagnostics; format_document for the agent - commit: 0ecaa64
- For David's week with Kognit (HTML, TypeScript, JavaScript), and for
  Python. `get_diagnostics` and the Problems pane's **Run check** now
  find, with no `[check]` in kognit.toml:
  - **ESLint**, when the project has its settings (`eslint.config.js`,
    `.eslintrc*`, or `eslintConfig` in package.json) and eslint is in
    `node_modules` (or installed). Its usual "stylish" output is read
    (ESLint 9 dropped the one-line formats); the full paths it prints
    become paths in the project.
  - **tsc** as before, but from `node_modules` or `PATH` first: `npx tsc`
    with no TypeScript fetches an unrelated package called `tsc`.
  - **ruff** for a Python project (pyproject.toml, setup.py,
    requirements.txt or `.py` files at the top), from `.venv`/`venv` or
    `PATH`; syntax errors and undefined names are errors, the rest
    warnings. Both of ruff's syntax error forms are read (`SyntaxError:`
    and the newer `invalid-syntax:`).
  - **mypy** too when the project sets it up (`[tool.mypy]`, `mypy.ini`).
  - Several at once (tsc and ESLint, ruff and mypy) run one after the
    other in one command, under one card, failing if any failed.
  - With none found, the answer says what is missing ("ruff is not
    installed").
  - The tool now reads every problem before cutting long output for the
    log, so a long run loses none.
- **`format_document(path?)`**: the agent formats a file with the
  formatter the editor's Format Document uses (the project's `[format]`
  command, the built-in one for JavaScript, TypeScript, JSON and
  Markdown, or rustfmt, ruff, black, gofmt and the rest when installed).
  Kognit's own assistant gets it as an edit, reviewed at the end of the
  turn. An ACP agent (Claude Code) gets it over MCP: written to disk,
  where the turn's review finds it, and refused while the file has
  unsaved changes in the editor. No card.
- Tried for real: ESLint 9 and ruff installed in a scratch folder
  (`tools/test-copy/home/lint-try`); the test copy's Problems tab showed
  ESLint's five problems with links, and the fake agent's
  `format_document` tidied a file on disk with no card.
- Files: `shell.rs`, `doc_tools.rs`, `mcp.rs`, `format.rs`, `app.rs`,
  `chat.rs`, docs.

### code_map reads more imports: CommonJS, Python, Vue and Svelte; files nothing imports - commit: 9debfc3
- **CommonJS** (Node's older modules) is read like `import` and
  `export`: `const store = require('./store')`, `const { load, save:
  keep } = require(…)`, `require('./x').name`, a `require` anywhere in
  a line (`app.use(require('./routes'))`), and `module.exports = { … }`,
  `= name`, `= function …`, `= (…) => …`, `= require('./other')`,
  `exports.x = …`. A file whose every `module.exports` could be read is
  ruled as a module, so a use there counts only where the file is
  `require`d; one with `module.exports = makeThing()` keeps the loose
  name matching, so nothing in it is wrongly called unused.
- **Python**: `import a.b as c` and `from .x import (y, z as w)`, over
  brackets and `\` lines, looked up as `a/b.py` or `a/b/__init__.py`
  from the project folder, `src/` or beside the file, and with dots for
  the package and its parents. `from app import views` finds
  `app/views.py`. A file that imports a whole module counts
  `views.show()` as a use of `show`.
- **Vue and Svelte**: the imports in a component's `<script>` tie it to
  the files it names.
- Python's and the components' imports tie files only (a file's "uses
  code from" and "used by"); names in them are still matched as before,
  since Nuxt hands a component things unasked and Python reaches code
  in ways the text does not show.
- **Files nothing imports**: `code_map` with `unused: true`, and the
  Code map pane's Unused? tab, end with the module files that no file
  imports: entry points or dead files. Left out: tests, `__init__.py`,
  `__main__.py`, `.d.ts`, old-style scripts, third-party folders, and a
  language with no imports between its files at all.
- Two older misses fixed on the way, found by trying npm's own source:
  a spread call `...lines(x)` was taken for a method `.lines(x)`, and
  `module.exports = async (…) => {` is now the file's function that a
  `require` reaches.
- Tried on copies of npm's `lib` (CommonJS: suspects down from 3 to 2,
  both callbacks in an object), `semver` and Python's `requests` (the
  same suspects as before, `help.py` listed as nothing imports it).
- Files: `imports.rs`, `codemap.rs`, `codemap_pane.rs`, `doc_tools.rs`,
  docs.

### A web server for web pages, with live reload - commit: 12993ec
- Asked for David, who writes HTML, TypeScript and JavaScript in VS Code
  and will try Kognit for a week. In a folder with HTML in it (looked for
  two folders deep), **Tools** gains **Web server (built in)**, which can
  also be the Run button's (F5 starts it and, once running, opens the
  page again; Shift+F5 stops it).
- It serves the folder on 127.0.0.1 only, port 8000 or the next free,
  and opens the HTML file in the editor (else the folder's start) in
  the browser. A folder shows its `index.html` or a list of its files;
  `/docs` is sent on to `/docs/` so relative links work. Nothing whose
  name starts with `.` is served, `..` is refused, and links out of the
  folder are refused after resolving them. No caching.
- **Live reload.** HTML pages get a few lines of script that ask
  `/__kognit/reload` every 0.7 s for a stamp of the modification times
  of every file served so far, and reload when it changes. So a save
  from Kognit, the agent or any other program shows at once, with no
  file watcher.
- The status bar shows `127.0.0.1:8000` while it runs; a click opens the
  page again. Another folder opened stops it.
- Built on hyper, which Kognit's MCP server already uses: no new crate.
  Tested end to end (a real HTTP round trip in the tests, and the test
  copy with curl: the page, the script, the stamp changing after a CSS
  edit, `..` refused).
- Not for bundled TypeScript projects (Vite, webpack): those have their
  own dev server, which goes in as an ordinary tool (`npm run dev`).
- New `web_server.rs`; `desktop::open_url`. Files: `web_server.rs`
  (new), `app.rs`, `desktop.rs`, `main.rs`, docs.

### Editor tabs - commit: 12993ec
- Gabe's ask, the last of the four niceties. **View ▸ Editor tabs** (and
  the palette's Toggle Editor Tabs) puts a tab strip along the top of
  the editor: a tab per open file, the active one on the editor's colour
  with an accent line, previews in italics, ● for unsaved changes (the ×
  on hover), click to show, double-click to keep a preview, middle-click
  or × to close, and the Open pane's right-click menu. It scrolls
  sideways when the tabs do not fit and brings a newly active tab into
  view. Off by default, so Brad's one-file view stays as it was.
- No new buffers: Kognit already kept every open file in `tabs.rs`
  (text, undo, unsaved state each); the strip is a second view of that
  list beside the Open pane. The Open pane's clicks and menu became
  shared (`TabAct`, `tab_menu`, `apply_tab_act`), so both behave alike.
- Files: `app.rs`, `config.rs`, `palette.rs`, docs.

### The Files pane's right-click menu - commit: 12993ec
- The third of Brad and Gabe's niceties. Right-click a file or folder:
  **New file…** (opens it), **New folder…**, **Rename…** (the name is
  selected up to its extension; an open tab follows, every tab inside a
  renamed folder too), **Move to trash…** (asks first; uses the
  desktop's trash, so it can be put back; an open tab closes, or keeps
  its unsaved text as an untitled document), **Copy path**, **Copy
  relative path**, **Open with the default program**, **Show in the
  file manager**, **Open a terminal here** and **Add to .gitignore**
  (an anchored line, `/path` or `/folder/`, added once; it says so when
  git already tracks the file, since ignoring does not untrack it).
  The empty space below the tree has a menu for the workspace folder.
- None of these replaces anything: a new name that is taken is refused
  with the reason, and the dialog stays open to fix it.
- Found while testing: a pick that switches panes (the terminal) was
  lost, because the panes are drawn with the layout lent out. Picks are
  now carried out after the panes are drawn.
- New `files_menu.rs` (the menu, its dialogs, and the disk work as plain
  functions with tests). New dependency: `trash` 5.
- Files: `files_menu.rs` (new), `file_tree.rs`, `app.rs`, `main.rs`,
  `Cargo.toml`, docs.

### Close all files, and buttons on the picture viewer - commit: 12993ec
- Asked by Brad and Gabe, the first two of four niceties (the Files
  pane's right-click menu and editor tabs come next).
- **Close all.** Buttons at the top of the Open pane, **Close all** and
  **Close saved**, so closing in bulk is in sight (neither Brad nor Gabe
  had found the right-click menu). Close all is also in that menu, in
  File, and in the command palette. With unsaved files it asks once:
  Save all and close, Close without saving, or Cancel.
- **Picture viewer.** Clicking a picture in the chat already opened it
  full size; its header now has **Copy picture** (the picture itself on
  the clipboard, for pasting into another chat), **Save as…** (starts
  in ~/Pictures), **Open** (the desktop's viewer), **Show in folder**
  (the file manager with it selected, over D-Bus, else the folder),
  **Copy path** and **100% / Fit**. What a button did shows at the end
  of the row ("Copied", "Saved to …").
- New `desktop.rs`: open with the default program, show in the file
  manager, and a clipboard kept for Kognit's lifetime (on Linux the
  copying program serves the picture, so a dropped clipboard can lose
  it before it is pasted). The Files pane's menu will use them too.
- Files: `desktop.rs` (new), `chat.rs`, `app.rs`, `tabs.rs`,
  `palette.rs`, `main.rs`, docs.

### Usage as bars: the status bar, its hover card and the Usage pane - commit: 12993ec
- Brad asked for the usage display to look less like text, with a
  claude.ai-style "Account & usage" card as the model: each limit a name,
  its percentage at the right, a bar, and when it resets under it.
- **Status bar:** a small bar per meter, "ctx ▬▬ 38%  5h ▬ 38%  7d ▬
  14%": the context window always, the 5-hour and weekly limits when
  their number is known, any other limit once it is close. Accent while
  fine, amber from 80% (or when the agent warns), red when used up.
  Hover shows the full card; a click opens the Usage pane.
- **Usage pane:** the same card at the top (the agent's name, each meter,
  the session's cost), above Claude Code's token table.
- **Any agent:** what is drawn is a list of meters built from the report,
  not from Claude Code's fields. The context window is ACP's own
  `used`/`size`, so any agent that sends `usage_update` gets it. Plan
  limits are each agent's own `_meta`; `usage.rs` has one reader per
  agent (`LIMIT_READERS`, only Claude Code's `_claude/rateLimit` so
  far), and a limit kind Kognit does not know is still shown, its name
  made from the kind (`requests_per_day` as "Requests per day").
- The text tooltip and the "context 62%" label are gone. The fake agent
  answers a prompt of `usage` with a spread of limits, for a look.
- Files: `usage_card.rs` (new), `usage.rs`, `usage_pane.rs`, `app.rs`,
  `chat.rs`, `main.rs`, `tools/fake-acp-agent.py`, docs.

### The agent's permission cards: one card not two, the whole command, and a height limit - commit: 163886f
- Found while Brad tried the language-server tools with the mode on "ask
  first" and auto-approve off, which is not how he usually runs. Three
  faults in the card Kognit shows for an agent's own permission request.
- **Two cards for one action.** Claude Code asks before every tool that
  is not its own, Kognit's included: a card saying only
  `mcp__kognit__find_references`, then Kognit's own "Start language
  server" card. Kognit now answers the agent's question itself for its
  own tools, so there is one card, the one that says what for. Not for
  all of them: `stop_command`, `forget`, `remove_project_tool` and
  `restart_kognit` change something and have no card of Kognit's, so
  for those the agent's question is still shown. Every tool is in one
  of four lists in `mcp.rs` that say who asks about it, and a test
  fails when a new tool is in none.
- **A command's card said `[terminal output]`** where the command should
  be, with the command in the heading. Now the heading is "the agent
  wants to run a command (what it says it is for)" and the body is the
  whole command as it will run. A tool with nothing else to show gets
  its arguments.
- **A long command hid the card's own buttons.** I sent a 250-line
  script; the card showed all of it, grew taller than the chat panel,
  and pushed Allow, Deny and the input box out of view. To Brad it
  looked like a freeze ("the chat box vanished"). The body is now at
  most about twelve lines tall and scrolls. The "Allowed: ..." note the
  chat keeps afterwards is the first six lines and a count of the rest.
- Seen in the test copy, with a new `ask <tool> <json>` command for the
  fake agent that asks permission the way Claude Code's adapter does:
  `code_map` allowed in 0.0 s with no card; `restart_kognit` and
  `forget` on a card, the latter with its arguments; a 180-line command
  on a card that scrolls to its last line with the buttons in place.
- Not seen yet in Brad's own Kognit with the real Claude Code: that
  needs a restart on this build.

## 2026-11-10

### The agent can ask a language server: go_to_definition and find_references - commit: 015afd5
- The last of Copilot's four branches (`feature/language-server-tools`),
  held back two commits ago because it had never met a real language
  server. Brad installed two (rust-analyzer, typescript-language-server)
  so it could be tried, and the trial changed the design.
- **What it is for.** `code_map` answers "who uses this?" by matching
  names, which is quick and works everywhere, and cannot tell two
  things with one name apart or see a use through a trait. A language
  server is the program that knows: the one other editors run for the
  same questions. The agent now has two tools that ask it, and a
  project says which server in `kognit.toml`:
  `[language_servers.rust]` with `command = "rust-analyzer"` and
  `extensions = ["rs"]`. Any language with such a server fits (that was
  Brad's question: "kognit is used for more than just rust").
- **What the trial found**, with Copilot's client as written (start the
  server, ask, stop it):
  - rust-analyzer, asked for the references to a Kognit function the
    moment it had started: "no references", in 0.0 seconds. The same
    question ten seconds later: all 16. A server answers while it is
    still loading, and the answer is wrong, not late.
  - typescript-language-server, asked early, answered from its quick
    syntax-only helper: the "definition" of an imported function was
    the `import` line of the file asking.
  - On a JavaScript project with no `jsconfig.json` (Brad's CPL, a
    copy), it knew only the files it had been shown: 2 references of
    25.
  - Every question had its own approval card.
- **So the server is kept** (`lsp.rs`, mostly new; Copilot's settings,
  message framing and its checks on what a server sends are kept).
  The first question starts it, after one card that says what a
  language server does (reads the whole project, keeps running). It is
  asked only when it reports its loading finished. Then it stays, with
  a row in the Tasks pane and a Stop button, until Kognit closes,
  another folder is opened, or fifteen minutes pass with no question;
  later questions ask nothing and take under a second.
- **What a server needs that the protocol does not say** is in one
  place (`Habits`): for the TypeScript server, never to answer from the
  syntax helper, and to be shown every code file when the project has
  no `tsconfig.json` or `jsconfig.json`. A project can set the same
  two things for another server (`initialization_options`,
  `open_files`).
- **Easier to ask.** Copilot's tools wanted a line and an exact column,
  counted in UTF-16 units. They now take the line and the `name` as
  written on it; `column` is still there. The answer gives each place
  as `path:line:column` with the line of code, a count first, and says
  when a place is outside the project.
- **Measured** through Kognit's own code (`kognit --references <folder>
  <file> <line> <name>`, new, and `--definition`):
  - rust-analyzer on Kognit: first question 16.6 s (it loads the
    workspace), second 0.76 s, all 16 references.
  - typescript-language-server on the CPL copy: 25 of 25 references in
    2.2 s, and the definition in `store.js` where it is.
  - on zustand (TypeScript, with a `tsconfig.json`): 192 references in
    10 files.
- **Seen in the test copy**, driven through the fake agent: the card on
  the first question and the 25 references in the chat as links; a
  second question answered with no card; the row in Tasks; Stop ending
  the server (no process left); the next question asking again, and
  Deny answered with a pointer to `code_map`.
- **Not tried**: pyright, gopls, clangd (not installed here). The
  built-in API assistant calling the tools for real (they are the same
  code the MCP server runs; no API credit was spent to watch it). A
  project too big for the two-minute limit on the first question (the
  tool then says to ask again, since the server keeps loading).
- **Not done**: GDScript. Godot's server is inside the editor and
  listens on a network port, so it needs a second way to connect; it is
  on the list, with rename and the user's own go-to-definition.
- Kognit's own `kognit.toml` now names rust-analyzer (`rustup component
  add rust-analyzer`).

### A review survives a restart; commands do not outlive Kognit - commit: d6a8b42
- The third of Copilot's branches (`feature/durable-agent-state`), and
  the two items that were next on the list. It needed the most change.
- **What a restart really did to a background job**, tried first with
  Brad: a job that prints (a loop with `echo`) died within seconds of
  Kognit closing; a quiet one (`sleep 613`, started with
  `start_command`) was still running after File ▸ Restart, an orphan
  that the new Kognit knew nothing about. Nothing warned before, and
  nothing was said after.
- So the fix is not only a warning. **Kognit now stops what it
  started**: when it quits or restarts, every command it is running is
  killed with everything it started (`shell::stop_everything`).
  Copilot's branch warned that "restarting stops these jobs", which the
  test above showed was not true; now it is.
- **The warning**: quitting or restarting with a background command
  running asks first, naming them ("1 background command is running:
  `server`. Restarting stops them; they are not started again."). It
  covers the agent's commands and the ones started from the Tools menu
  (Copilot's covered the agent's only; a game started with F5 is
  stopped just the same). `restart_kognit` refuses while one runs.
  Changing folder stops nothing, so it does not ask about them: the
  status line says they keep running.
- **The review comes back.** The folder's session file holds the file
  on screen with how each change is marked, and the files waiting.
  After a restart, or when the folder is opened again, it is all there;
  a file whose text on disk is no longer the one reviewed is left out,
  and the chat says so.
- Changed in review of that part:
  - Copilot's version copied every waiting file's two texts on every
    frame to see whether anything had changed. A hash of what
    identifies the review (paths, lengths, marks) is compared instead,
    and the texts are copied only when it differs.
  - A file restored from the waiting list started with every change
    undecided, also for an agent's own edits, where Finish reverts
    what is undecided. It now starts as any such review does: accepted
    until rejected.
  - Since the review comes back, quitting and restarting no longer ask
    about it. They ask only if part of it cannot be saved (a document
    with no file, or texts over 2 MB together).
- Tried in the test copy: a two-file review with one change rejected,
  File ▸ Restart (no question), and after it "file 1 of 2" with the
  rejection still marked; Finish reverted it and brought the second
  file. Stopping a command's whole process group is a unit test.
    Then for real, with Brad (the test copy runs inside gamescope, which
  ends its children itself, so it could not show this): a quiet job
  (`sleep 614 & wait`) was started, File ▸ Restart asked "Commands still
  running: 1 background command is running: `quiet-probe`. Restarting
  stops them; they are not started again.", and after Restart anyway no
  `sleep 614` was left; the job's log ends "killed by signal". The same
  kind of job had outlived the restart before this change.
- Files: `session.rs`, `app.rs`, `shell.rs`, `tasks.rs`, `restart.rs`,
  `doc_tools.rs`, `mcp.rs`, docs.

### Accept all files, Reject all files - commit: 868b5ee
- The second of Copilot's branches (`feature/unified-change-review`).
  When an agent changed several files they are reviewed one by one;
  two buttons now finish the file on screen and every file still
  waiting with one decision.
- Changed in review:
  - **Accept all files** no longer overrides what the user did in the
    file on screen. It accepts what is undecided and keeps a change
    they rejected there (Copilot's version marked everything accepted).
  - **Reject all files** asks for a second click. On an agent's own
    edits it reverts a whole run of work on disk, and it sits beside
    Accept all files.
  - The buttons appear only while files are still waiting (not on the
    last file), and say how many they cover. The chat no longer
    announces each file's review in between; it gets one outcome line
    per file.
- Tried in the test copy on a two-file run: reject all (first click
  arms, second reverts both), and accept all after rejecting the one
  change in the first file (it stayed rejected; the second file was
  accepted).
- Files: `review.rs`, `app.rs`, docs.

### ACP file reads see unsaved text in every tab - commit: bf18830
- The first of four changes Copilot wrote on branches of their own for
  Claude to review (`feature/acp-unsaved-buffer-reads`). An ACP agent's
  `fs/read_text_file` used to get the editor's text only for the
  document on screen; a file with unsaved changes in a tab behind it
  was read from disk, stale. Now any tab's unsaved text is returned.
- Changed in review: Copilot's version returned the tab's text for
  every open file. A tab with nothing unsaved can be older than the
  disk (the agent's own shell wrote the file; tabs are only brought in
  line after Git pane actions), so only tabs with unsaved changes
  answer, and the disk answers the rest.
- Files: `tabs.rs`, `app.rs`, docs.

### The notification names the agent that is running - commit: e8dd5cc
- Brad asked: it said "Claude" whichever agent was in the chat. It now
  uses the name the chat shows above the agent's replies ("Copilot has
  finished"), and "The agent" for one that gave no name.
- Seen for real afterwards, on KDE: Brad switched to another window
  during a turn and got "Claude has finished / The turn has ended in
  Kognit." with Kognit's icon and name. With Kognit in front, a turn's
  end showed nothing, as meant. What a click on it does is not yet
  reported.
- Files: `notify.rs`, `app.rs`.

### A desktop notification when the agent finishes or waits - commit: ac3aa62
- When the agent's turn ends, or an approval card or a question waits,
  and Kognit is not the window in front, the desktop shows "Claude has
  finished" or "Claude is waiting for you" with the folder's name. A
  click brings Kognit forward (as far as the desktop lets a program do
  that). On by default; Settings ▸ Notifications turns it off.
- Nothing while you are using Kognit, for a request answered without a
  card (always allow, auto-approve), or for a turn started from the
  phone. Two notifications are never closer than three seconds.
- It also works when the window is not being drawn at all (another
  desktop, minimised, a locked screen), which is where the obvious way
  of doing it would have stayed silent: the events are reported from
  the agent's threads, and "has the window drawn a frame since?" is
  part of the test (`notify.rs`).
- Checked: the rules by unit tests, and one real notification handed
  to the desktop's service by an ignored test (accepted; whether it
  looked right is for Brad to say). The whole path from a real turn's
  end has not been watched yet: the test copy's window is always in
  front, so it never notifies.
- Cost: `notify-rust`, 8 more crates.
- Files: `notify.rs` (new), `chat.rs`, `acp.rs`, `doc_tools.rs`,
  `app.rs`, `app/settings_ui.rs`, `config.rs`, `Cargo.toml`, docs.

### Format Document, and Format on Save - commit: cf2cafd
- **Edit ▸ Format Document** (Ctrl+Shift+I, the palette) tidies the
  file in the editor in one step that Undo takes back, the cursor kept
  on its line. **Edit ▸ Format on Save** does it on every save; it is
  off until ticked.
- Built in, with nothing to install: JavaScript, TypeScript, JSON and
  Markdown, by dprint's formatters compiled into Kognit. Not Prettier
  itself (that is a Node program) and not identical to it. It keeps
  what a file already does (tabs or spaces, indent width, single or
  double quotes, semicolons or none), so existing code is tidied, not
  restyled.
- Other languages by their usual formatter if installed: rustfmt (told
  the crate's edition, which it cannot look up when reading from its
  input), ruff or black, gofmt, gdformat, taplo, clang-format.
- A project names its own under `[format]` in `kognit.toml`, by file
  ending: a command that reads the text and prints it formatted
  (`"js,ts" = "prettier --stdin-filepath {file}"`); an empty command
  switches formatting off for the ending; `line_width`, `indent_width`
  and `quotes` set the built-in one.
- Care taken: a failing formatter never stops a save; a command that
  prints nothing is refused (it would empty the document); five seconds
  at most; nothing is formatted during the agent's turn or a review,
  and never the agent's own edits.
- Cost: 39 more crates, a minute and a half on a clean build, and the
  program is 7 MB larger (57 MB to 64 MB).
- Tried in the test copy: Ctrl+Shift+I on untidy JavaScript (its four
  spaces and double quotes kept), Ctrl+Z back to the original, and a
  save of untidy Rust with Format on Save on ("Saved messy.rs,
  formatted"). clang-format's command was run by hand in a shell. ruff,
  black, gofmt, gdformat and taplo are not installed here and were not
  run: their commands are from their documentation.
- Files: `format.rs` (new), `editor.rs`, `tabs.rs`, `app.rs`,
  `config.rs`, `palette.rs`, `workspace.rs`, `Cargo.toml`, docs.

### `run_tests`: `[test] show`, from OFR's first real run - commit: 9c01a8b
- OFR's agent ran `kognit --run-tests` on a real green gate: about six
  minutes, exit code 0, the three tallies and the logs folder in the
  report, no progress-line leftovers.
- One line it reads before every push was missing: "player files
  untouched: yes". `watch` would catch it, but watched lines are
  problems and go to the Problems tab. So there is now `show` beside
  it: regular expressions for lines that belong in every run's summary,
  good or bad.
- Still not seen for real: a failing run, a dead shard, the filter.
- Files: `testrun.rs`, `workspace.rs`, `doc_tools.rs`, `app.rs`,
  `main.rs`, docs.

### Find in files - commit: e6f48c9
- A **Search** tab in the bottom panel, and **Ctrl+Shift+F** (Edit ▸
  Find in Files, the palette) to call it up with the keyboard in its
  box, looking for the editor's selection if there is one. Before this
  there was Ctrl+F in one file and Ctrl+P for file names.
- Type and, a quarter of a second after the last keystroke, the
  matching lines are listed by file with the matches picked out; a
  click opens the editor at the line. Switches for case, whole words
  and regular expressions; an "In files" box (`src/`, `*.rs`, `!*.md`).
- Searches the files git tracks or would track (the code map's list),
  so ignored folders are left out; skips files that are not text or are
  over 4 MB; stops listing at 5,000 lines (500 in one file). A newer
  search calls an older one off, so the list is never a stale one.
- Limits, said in the README: it reads the disk (not unsaved text),
  and does not search again by itself when files change.
- Tried in the test copy on the zustand clone: 342 lines in 28 files in
  0.01 s, the switches, a click through to the line. Ctrl+Shift+F is
  taken before the editor sees it, since the editor's Ctrl+F would
  otherwise answer to it.
- Files: `search_pane.rs` (new), `layout.rs`, `app.rs`, `palette.rs`,
  `codemap.rs`, docs.

### `kognit --help` prints help, and an unknown option starts nothing - commit: 4fe3f88
- Found by OFR's agent: `kognit --help` started the app (it took
  `--help` for a folder to open), which is a second Kognit beside the
  one in use. Now `--help` and `-h` print what Kognit takes,
  `--version` its version, and any other option Kognit does not know
  prints the same help and exits with code 2, before a window, a port
  or an agent is started.
- Files: `main.rs`.

### `.kognit/` in a Godot project says it is not the game's - commit: 64f143d
- From OFR's agent: everything under a Godot project's root is
  `res://`, scanned by the editor and open to an export. Kognit keeps
  chats, logs and screenshots in `.kognit/` there. When a folder with a
  `project.godot` is opened, Kognit now puts an empty `.gdignore` in
  `.kognit/`, Godot's own way of saying "not mine".
- Godot seems to pass over dot-folders already (OFR's `.kognit/` has
  held screenshots for days and none has an `.import` file beside it),
  so this is a second lock on the door, not a leak that was found.
- Also from that exchange, for the record: OFR's block needs no `[env]`.
  Its suite reads `XDG_DATA_HOME` to find the player's real files, so
  setting it for the whole run would blind its own "files untouched"
  check. My suggestion to its agent was wrong, and it caught it.
- Files: `workspace.rs`, `docs/AGENT-GUIDE.md`.

### `run_tests`: what OFR's agent said about its suite's output - commit: eccaac8
- Asked over a cross-session message, OFR's agent read `run_suite.py`
  and answered how its final output is really shaped. Three things in
  Kognit's reader followed from it, none of them specific to OFR.
- A failure behind a label is read: `shard 3: FAIL  name   why`,
  `bosses: FAIL  name`. The label goes after the name, in brackets.
- `[test] watch` in `kognit.toml`: regular expressions for lines that
  are always reported, in the summary and in the Problems tab. A suite
  says some things in its own words (OFR's `PROBLEM:` lines, "NO TALLY",
  "untouched: NO"), and a tail of twelve lines can lose them when a dead
  shard prints dozens.
- A line written over in place (a progress line, sent down a pipe as
  carriage returns) is read as a terminal would show it: the last
  writing only. Before, its earlier writings were glued in front of
  whatever came next.
- The hint for running one test again shows the project's filter
  command, in place of saying the failing test's name is the filter
  (for OFR the name printed is a check's sentence, not the function).
- Not yet run on OFR's real suite: its agent will try `kognit
  --run-tests` at its next gate and send the report.
- Files: `testrun.rs`, `workspace.rs`, `doc_tools.rs`, `app.rs`,
  `main.rs`, docs.

### `run_tests`: a long suite's own time limit, and the closing lines - commit: 889fbcd
- Brad's use for it: OFR's sharded suite (`tools/run_suite.py`), about
  six minutes, called once and answered with the summary. Two things
  stood in the way.
- A test run was stopped at ten minutes with no way round it. A project
  can now say `timeout_secs = 1200` under `[test]` (an hour at most),
  and the agent can give one run its own `timeout_secs` up to the same.
  The Run tests button follows the project's limit too.
- A failed run now always ends with its last dozen lines, also when
  failing tests were read from it. A suite's own closing lines can say
  what no failing test does (OFR's prints `PROBLEM:` lines and whether
  the player's files were touched).
- Files: `testrun.rs`, `workspace.rs`, `doc_tools.rs`, `app.rs`, docs.

### `run_tests` for any project, and a Run tests button - commit: 2ae47b7
- `run_tests` ran Cargo's tests and nothing else. Now a project says how
  its tests are run in `kognit.toml`:
  `[test]`, `command = "pytest -q"`, and optionally `filter = "pytest -q
  -k {filter}"` for running only some. Without that, Kognit uses the
  usual command for what the folder holds: Cargo, Go, a `package.json`
  test script (npm, pnpm or yarn by the lock file), pytest.
- The output of anything but Cargo is read by the marks test runners
  share (`testrun.rs`, new): pytest's `FAILED file::test - why`, Jest's
  `● name` blocks, `FAIL` or `✖` in front of a name (Vitest, Node's own
  runner, a home-made runner like OFR's `  FAIL  name   detail`), Go's
  `--- FAIL:`, TAP's `not ok`; with the file and line from a stack line
  or a `file:line:` nearby, and the lines that count the run up. The
  agent gets how it ended, the counts and each failing test with its
  place and reason; a failed run with no failure read gets the end of
  the log instead, so an unknown runner is no worse than `run_command`.
- The Problems tab has a **Run tests** button beside Run check. Failing
  tests are rows there (a link when the output named a file and line),
  and after a run with none the header says which run and how it went
  ("From: cargo test … (229 passed, 0 failed, 2 ignored)").
- `kognit --run-tests <folder> [filter]` runs the same thing from a
  terminal and prints the same report.
- Tried for real on Node's own test runner (which was not in the first
  version: it tells each failure twice, and counts as `pass 1`, `fail
  1`); the other formats are from their runners' documented output and
  are in the tests. pytest and Go are not installed here, so those two
  have not been run on this computer.
- Files: `testrun.rs` (new), `doc_tools.rs`, `workspace.rs`,
  `bottom.rs`, `app.rs`, `shell.rs`, `main.rs`, `mcp.rs`, docs.

### The chat box keeps the keyboard after a turn - commit: 7960874
- Type a message, send it, read the answer, type again: the second
  message went nowhere, because the box had lost the keyboard. It takes
  no typing while a turn runs, and egui takes the focus away from a box
  that cannot be typed in. When the turn ends the box now takes it
  back, unless something else has it by then (you clicked into the
  editor or the terminal while waiting): that stays where you put it.
- Files: `chat.rs`.

### Code map pane, and the map kept in memory - commit: 9f74c83
- A **Code map** tab in the bottom panel: the map the agent's
  `code_map` tool reads, as lists to click through. Three lists (every
  function and type with its uses, every code file, the "Unused?"
  suspects), a search box, and beside the list what the map knows about
  the picked row: a name's definition, users (each line a link that
  opens the editor there) and callees; a file's ties and definitions.
  Names and files in the right-hand side are links too. A single click
  picks, a double click opens the definition.
- **Shift+F12** (Edit ▸ Who Uses This?, and the palette) asks about the
  word at the cursor. The palette also has Show Code Map; View lists
  the tab with the other panel tabs.
- The map is kept in memory, one per open folder, and shared by the
  pane and the tool (`codemap::shared`): read in the background when a
  folder opens, then handed out again for as long as a fingerprint of
  the files (paths, sizes, modification times) is the same. While the
  pane is on screen it checks every four seconds, so a saved file or
  an agent's edit shows up by itself.
- `codemap.rs`: a name's and a file's answers are data
  (`NameReport`, `FileReport`) that both the agent's text and the pane
  are written from; the text is unchanged, checked against the previous
  build's output. A report can be for one exact definition among
  several of a name, which the pane uses when a row says which is meant.
- A TypeScript interface's members are "implemented elsewhere", not
  suspects. Owners are written `Tree::new` for Rust and C++ and
  `Tree.new` elsewhere (either is understood when asked).
- Tried in the test copy on the zustand clone: picking, links,
  Shift+F12, the three lists, search, and a new file appearing in the
  count four seconds after it was written.
- Files: `codemap_pane.rs` (new), `codemap.rs`, `layout.rs`, `app.rs`,
  `palette.rs`, `doc_tools.rs`, docs.

### `code_map` follows `import` and `export` - commit: 62a254f
- Tried on Brad's CPL (JavaScript modules: four files of his own and
  the Shoelace library, 485 files, under `vendor/`), then on a copy of
  Shoelace outside `vendor/` and on two small open-source projects
  (preact and zustand, fetched into the ignored `tools/scratch/`).
- Before: the overview's "most used" were all Shoelace's, 31 of the 32
  suspects were Shoelace's, `store.js` was said to use code from a
  Shoelace file it never imports, and `state`, the variable the whole
  app shares, was "no definition".
- Now, between JavaScript and TypeScript modules, the `import` and
  `export` statements are the tie (`imports.rs`, new). A top-level
  function, class or exported variable is counted in another file only
  where that file imports it: by name, under an `as` name, as the
  default export, through `* as`, `import('…')`, or through a file that
  only hands it on (`export … from`, a folder's `index.js`). A file's
  "uses code from" and "used by" rows list the imported names. Exported
  variables (`export let state`) are mapped.
- Suspects: something exported that no file imports and uses is one
  (CPL's single suspect, `clearBackupDir`, is real), as is an import
  left behind and never used. What a file nothing imports exports is
  not (a page, a configuration file, a library's front door), followed
  to where it is defined. A file with no `import` or `export` is an
  old-style script and is matched by name as before.
- Third-party folders (`vendor`, `node_modules`, `third_party`,
  `bower_components`) are mapped, so calls into them can be answered,
  but kept out of "most used" and the suspects; the overview says how
  much is there.
- Counting fixes found on the way, for every language:
  - A name on its own definition line is skipped where it stands, in
    place of taking one off the count afterwards. That took one too
    many off for arrow functions (`const esc = (s) => …` is not a call
    of `esc`: 41 uses, not 40) and for Rust functions with type
    parameters.
  - "In which function is this line" reads the indentation, so a line
    after an inner function is placed in the outer one, and code at the
    left edge is "at the top" (before: in whichever function came last).
  - A function only handed over by name (`addEventListener('click',
    save)`) says "0 calls, but named 1 time", and asking for it lists
    those lines.
- Also recognised: `function*`, a method written on one line, a class
  with no name (`export default class extends Base`, once listed as a
  class called `extends`), TypeScript function *types* (`onDone: (ok:
  boolean) => void` is not a function), `.d.ts` files (declarations,
  never suspects), and lifecycle methods a browser or framework calls
  (`connectedCallback`, `componentDidMount`, `mounted`, `toString`…).
- Results: CPL 107 definitions of its own and 1 suspect; zustand 4
  suspects and preact 30, the ones checked by search all true (test
  helpers, demo code, one unused export in `debug/src/util.js`). The
  other projects are unchanged: Kognit 3, OFR 6, whitebook 0, PullList
  14, maped3d 108, GaPon 5.
- Not followed yet: CommonJS `require`, imports inside `.vue` and
  `.svelte` files (their mentions still count), path aliases other
  than `@/` and `~/` for `src/` (an import that leads to no file still
  counts by name), Python's imports.
- Files: `imports.rs` (new), `codemap.rs`, `outline.rs`,
  `doc_tools.rs`, docs.

### `code_map` on a third JavaScript style (plain functions) - commit: f9e6e5b
- Brad's GaPon: 24 files of plain global functions loaded by script
  tags, no classes and no `import`. The suspects were right at once:
  five, of which three (`showUnreleased`, `setGaponNow`,
  `resetHoliday`) are named only in comments that say to call them from
  the browser's console, so they are tools kept on purpose, and two
  (`keeperSayAll`, `cycleTheme`) appear nowhere else.
- One thing was wrong, in the "who calls it" lists: uses were placed
  "in shown" and "in known", which are not functions. A line like
  `const shown = all ? owned : list.find(b => b.ok)` was read as a
  function because it has an arrow in it. An arrow function is now one
  only when `=>` follows its parameters directly. (One false suspect in
  maped3d went with it: 108 now.)
- Still not tried: `import` and `export`; neither project uses them.
- Files: `outline.rs`.

### `code_map` on a large JavaScript project - commit: a22dcd8
- Brad's maped3d (classic JavaScript: 28 hand-written files, 84,000
  lines, classes, `prototype`, `window.x =`, and three minified
  libraries). The first run was badly wrong: 587 "unused" out of 1,107
  definitions. What it showed, each fixed:
- **Two-space indentation.** Depth was columns over four, so a method
  two spaces in looked level with its class, belonged to nothing, and
  its `this.name()` calls were not counted. Depth is now measured in
  the file's own indent step. This was the big one, and it affected
  every language indented by two.
- **Calls taken for definitions.** `setInterval(() => {` has the shape
  of a method. A method's brackets must now close before its `{`.
- **Older and newer forms.** `Tree.prototype.grow = function`,
  `window.load = …`, `exports.load = …`, `window.Tree = class Tree`,
  object methods `load: function` and `load: (x) =>`, and class fields
  `load = () =>` are read. A function inside a written-out object, or
  hung on `window`, is counted by any call, since it is reached through
  a thing with no class name.
- **Minified libraries** (`*.min.*`, or a line over 5,000 characters)
  are left out: `three.min.js`'s one-letter functions were in the lists.
- **Instances.** `window.combatSystem.initiateCombat()` in a file that
  never writes `CombatSystem` was not counted; a class's methods are
  now also looked for where its name in camel case is written.
- **Browser handlers.** `reader.onload = …` (28 of them) is the
  browser's to call, not a suspect.
- After: 1,169 definitions, 109 suspects. Every suspect's name was then
  searched for across the project: each appears only where it is
  defined or in a comment (often a commented-out call).
  `initiateCombat` reports its three calls in two files, as a search
  finds them. Kognit, OFR, Whitebook and PullList are unchanged (3, 6,
  0, 14).
- Not yet tried: modern JavaScript with `import` and `export`.
- Files: `outline.rs`, `codemap.rs`, `TASKLIST.md`.

### `code_map` on a real Visual Basic project - commit: 219e893
- Brad's PullList (a VB.NET Windows Forms app, 13 files) gave 23
  suspects. Nine were wrong, all of one kind: code a tool writes and the
  compiler or the designer calls (`InitializeComponent`, the resource
  properties and `MyApplication` under `My Project/`). Generated files
  (`*.Designer.*`, `My Project/`, `*.g.*`, `*.generated.*`) are now not
  suspects, nor is a class one of whose parts is generated.
- The other fourteen held up when checked by hand: eleven event handlers
  that have no `Handles` clause and are wired nowhere (the 35 handlers
  that have one were rightly left alone), `RemDelimiters`, called only
  in commented-out lines, and two copies of `CheckCustFolder`, likewise.
- Files: `codemap.rs`.

### `code_map` on a real Kotlin project - commit: 7e7a86a
- Brad's Whitebook (an Android app, 12 Kotlin files) was the first real
  project in one of the newly added languages, and showed four things:
  `enum class Rule` was not found (Kotlin's `enum`, `sealed`, `inline`
  and friends now stand aside, and `fun <T> name(` is read); a service
  named only in `AndroidManifest.xml` looked unused (`.xml` now counts
  as mentions, for manifests and layouts); and every `@Composable`
  function was shielded from the unused list as "annotated". Annotations
  that only describe the code (`@Composable`, `@JvmStatic`,
  `@staticmethod`, `[Obsolete]`…) no longer shield it; the ones a
  framework acts on (`@Test`, `[HttpGet]`, `@app.route`) still do.
- After the fixes: 70 definitions, no suspects, and `refresh` comes back
  with its 14 calls by function and the four functions it calls.
- A slip on the way: the folder name was mistyped and the map ran over
  the whole Documents folder (2,043 code files, two seconds), stopping
  at its 40 MB limit and saying so.
- Files: `outline.rs`, `codemap.rs`.

### `code_map`: more languages, callers by function, what a function calls - commit: e2d1954
- Brad, before the user's side is built: does the agent's tool need
  anything first? And it has to cope with many languages (C#, Visual
  Basic, Java, JavaScript, TypeScript...), not be right for all of them
  at once, but be aware of them.
- Languages. The scanner the Outline and the map share now also reads
  C#, Java, C and C++ (a function by its shape, `type name(…) {`, told
  from `if (x) {` and from declarations), Visual Basic (`Sub`,
  `Function`, `Class`…, in any case), Kotlin, Swift, PHP, Ruby and Lua;
  and in JavaScript and TypeScript, functions kept in a `const` and
  methods in a class. Their comments (`'`, `--`) are left out of the
  counts, and `.xaml`, `.cshtml`, `.vue` and the like count as mentions.
- Owners by nesting: a method belongs to the class it is inside, however
  deep (namespace, class, method), or to the type its own name is
  written with (`Tree::grow`, Go's `(t *Tree)`).
- Not called unused: constructors, annotated or attributed code
  (`@Override`, `[Fact]`, a decorator), overrides, Visual Basic event
  handlers (`Handles`), code built only for tests.
- The answers. A use is now given with the function it is in
  (`app.rs: 2 (in request_folder: 663; in folder_dialog: 750)`), and a
  function's report ends with the project's functions it calls.
  `Owner::name` (`Tree::new`, `Cart.total`) picks one of several
  same-named things.
- Honest about cover: Rust and GDScript have been run on real projects;
  the rest only on small samples in the tests. The tool's description
  and the agent guide say so. CSS (which class is used where) is a
  different kind of map and is not done.
- Tested: unit tests per language for the scanner and a C# and Visual
  Basic sample for the map; Kognit and OFR give the same suspects as
  before (3 and 6).
- Files: `outline.rs`, `codemap.rs`, `doc_tools.rs`, `app.rs`,
  `README.md`, `docs/AGENT-GUIDE.md`.

### `code_map` after its first real call - commit: d594c99
- Claude Code called the tool on Kognit itself (overview, suspects,
  `app.rs`, two names). `navigate` came back exact: six calls, the same
  lines a search finds. Three things were wrong or awkward to read:
- A name with several definitions was only looked for where the *first*
  one's type is named, so `run_command` (in `app.rs` and
  `doc_tools.rs`) lost its call in `doc_tools.rs`. Uses are now taken
  over all the definitions of the name.
- A file's list gave `fn new (114 uses)` with no word that fifteen other
  things are called `new`. It now says "of this name, shared with 15
  other definitions".
- `app.rs` "used code from" `main.rs` 192 times: module names, which
  are written in `main.rs`. Modules no longer tie files together; the
  things they define do. A list cut at thirty now says how many more
  there are, and "1 uses" is "1 use".
- Files: `codemap.rs`, `doc_tools.rs`.

### A code map for the agent: who uses what - commit: dbee3fd
- Brad's idea, from a tool he once wrote in JavaScript: look through
  the source for code blocks and their names, then work out who calls
  what and what nothing calls. As an agent tool first; a pane and a
  node graph for the user come after (on the to-do list).
- New tool `code_map` (ACP agents and the built-in assistant, no card):
  `name` gives a definition and every file that uses it with counts and
  line numbers; `file` gives what a file defines, the files it uses
  code from and the files that use it; `unused: true` lists definitions
  whose name appears nowhere else; no arguments gives an overview.
  Also `kognit --code-map <folder> …` from a terminal.
- It matches names with no compiler, built on the Outline's scanner
  (Rust, Python, GDScript, JavaScript, TypeScript, Go, shell). What
  keeps it honest: a use is told by how it is written (a free function
  is not credited with `.name(…)` calls), a method is only looked for
  in files that name its type or script, tests, trait methods and
  engine callbacks are not called unused, git-ignored files are left
  out, and every answer says it is a match of names.
- The outline scanner now checks what follows a name (`fn x(`, `type
  X =`), so prose in a multi-line string is not taken for a definition.
- Tried on real projects while building: on Kognit (74 files) the only
  suspects are three framework-called methods in a Python test script;
  on OFR (343 files, 5,133 definitions, about a second) six, of which
  the one checked by hand, `set_look`, is indeed named only in a
  comment. Early runs showed the traps: a 1 MB file limit hid OFR's two
  largest scripts and made 87 things look unused, and scratch copies
  that git ignores were being counted.
- Tested: unit tests for the forms of use, owners, suspects, scenes and
  comments. No agent has called the tool yet.
- Files: `codemap.rs` (new), `outline.rs`, `doc_tools.rs`, `mcp.rs`,
  `chat.rs`, `main.rs`, `README.md`, `ARCHITECTURE.md`,
  `docs/AGENT-GUIDE.md`, `TASKLIST.md`.

### An optional minimap - commit: e6d127f
- Ninth of the Godot ideas, the one marked "maybe". **View ▸ Minimap**
  shows the file small at the right of the editor (a bar per line, as
  long as the line and indented like it; a long file is squeezed to
  fit), with a box over the visible part; a click or drag scrolls
  there. Off by default: it costs 72 points of width.
- Code folding, the tenth, is **not** done and stays on the list: the
  editor is egui's whole-text `TextEdit`, which cannot hide lines.
  Folding needs Kognit's own text view (the roadmap's rope-backed
  view); the Outline gives most of the benefit meanwhile.
- Tested: unit test for the bars; live in the test copy on a 420-line
  file (a click in the strip scrolled to that place, the box followed).
- Files: `editor.rs`, `app.rs`, `config.rs`, `README.md`, `TASKLIST.md`.

### Indent guides in the editor - commit: 1936cc7
- Eighth of the Godot ideas. In code (not Markdown or plain text) a
  faint vertical line is drawn at each level of indentation a line sits
  inside, through blank lines within a block. The indent step is found
  from the text (two columns, or four for four spaces and tabs). On by
  default; View ▸ Indent guides.
- Tested: unit test for the levels; live in the test copy on a Rust
  sample (the three guides of a nested blank line found at their
  columns in the screenshot's pixels).
- Files: `editor.rs`, `app.rs`, `config.rs`, `README.md`, `TASKLIST.md`.

### An Outline pane: functions, types and headings - commit: 1cb11c9
- Seventh of the Godot ideas (the method list under its script list).
  A new **Outline** tab beside Files and Git lists the open document's
  definitions (Rust, Python, GDScript, JavaScript, TypeScript, Go,
  shell), Markdown headings and TOML tables, nested by indentation,
  with a filter box. A click jumps there (Back returns); the row the
  cursor is in is marked.
- Found by how each line starts, with no parser: instant, fine on
  unsaved or broken code, and it can miss unusually written code.
- Older saved layouts get the tab beside Files.
- Tested: unit tests per language; live in the test copy on the how-to
  guide (21 headings, nested; a click went to the heading's line).
- Files: `outline.rs` (new), `layout.rs`, `app.rs`, `palette.rs`,
  `main.rs`, `README.md`, `ARCHITECTURE.md`, `docs/UI-DESIGN.md`,
  `docs/HOWTO.md`, `TASKLIST.md`.

### The Open list is a pane of its own, with a filter - commit: da4d936
- Brad, looking at Godot, where the open scripts are listed beside the
  editor: should Kognit's list be there too? The list was a section of
  the Files pane, so it vanished when the sidebar showed Git or was
  hidden, and it is the only visible way to switch documents.
- It is now the **Open** pane: above Files and Git by default, and
  movable like any pane (drag its tab beside the editor for Godot's
  arrangement). View ▸ Open files and the palette show and hide it;
  Ctrl+B now hides Files and Git only. A filter box appears from eight
  open documents on.
- A layout saved before this gets the pane above its Files group, with
  the rest of the arrangement kept (`layout::insert_above`).
- Gone: the "OPEN (n)" title that folded the section, and its setting;
  the pane's divider and the View toggle do that job.
- Tested: unit test for the older layout; live in the test copy, whose
  saved layout gained the pane; the list stayed with Git showing, and
  dragging its tab put it between the sidebar and the editor.
- Files: `layout.rs`, `app.rs`, `config.rs`, `palette.rs`, `README.md`,
  `ARCHITECTURE.md`, `docs/UI-DESIGN.md`, `docs/HOWTO.md`,
  `TASKLIST.md`.

### Toggles by kind in the Problems tab - commit: 6fbb477
- Fifth of the Godot ideas (the error, warning and info buttons under
  its Output). The Problems tab's header has a button per kind with its
  count ("1 error", "2 warnings", "3 notes"): click one to hide that
  kind, click again to show it. Hidden kinds are greyed and struck
  through. The "From:" line is cut short when long, so Run check stays
  in view (the whole command is on hover).
- Tested: unit test for the counts; live in the test copy, hiding the
  warnings left only the error.
- Files: `bottom.rs`, `TASKLIST.md`.

### The open file's problem count in the editor header - commit: 78998ba
- Fourth of the Godot ideas (its "⚠ 8" under the code). The header line
  of the editor shows what the last check found in the open file, "2
  errors, 1 warning", red when there are errors, and nothing for a clean
  file. A click brings the Problems tab forward.
- Tested: unit test for the wording; live in the test copy with a
  checker that reports problems in two files (only the open file's
  were counted).
- Files: `editor.rs`, `app.rs`, `README.md`, `TASKLIST.md`.

### Look up the word at the cursor (F1) - commit: ec716d9
- Third of the Godot ideas (its "Online Docs" and "Search Help").
  Kognit already had a Web pane that reads pages as text; F1 now sends
  it the word at the cursor, or a short selection, as a web search with
  the file's language in front ("rust retain", "godot gdscript tween").
  Also in the Edit menu and the palette.
- A web search, not docs.rs or the standard library's own search: those
  need JavaScript, which the pane does not run, and a search works for
  every language.
- Tested: unit test for the word and selection picking; live in the
  test copy, F1 on a word showed its search results in the Web pane.
- Files: `editor.rs`, `web_pane.rs`, `app.rs`, `palette.rs`,
  `README.md`, `docs/HOWTO.md`, `TASKLIST.md`.

### A Run button for the project (F5) - commit: eac6029
- Second of the Godot ideas: Godot's ▶ at the top right. One of the
  project's tools can be pinned as its Run button (Tools ▸ Run button):
  a ▶ beside the menus and **F5** start it; while it runs the button is
  ■ and **Shift+F5** stops it. That also gives tools the Stop they
  lacked outside the Tasks pane. Palette: Run the project, Stop the
  project's run.
- The choice is `run_tool = "<name>"` in `kognit.toml` (the team's) or
  in `.kognit/tools.toml` (yours, set from the menu; "None" overrides
  the team's). `project_tools` marks it for the agent.
- Tested: unit test for the choice across the files; live in the test
  copy: ▶ shown, F5 started the tool (Tasks row "you", button turned
  to ■), Shift+F5 stopped it.
- Files: `project_tools.rs`, `workspace.rs`, `app.rs`, `palette.rs`,
  `doc_tools.rs`, `README.md`, `ARCHITECTURE.md`, `docs/HOWTO.md`,
  `docs/AGENT-GUIDE.md`, `TASKLIST.md`.

### Back and forward after a jump - commit: 751ab57
- First of the ideas from Brad's Godot screenshot (the list is in
  `TASKLIST.md`). Kognit sends the user around more than most editors
  (chat links, Problems, Changes), with no way back.
- Alt+Left and Alt+Right, a mouse's side buttons, two arrows in the
  editor's header line, Edit ▸ Back / Forward and the palette's Go Back
  / Go Forward walk the places jumped from, like a browser. A change of
  file, a link, a Problems or Changes row and Go to line count as
  jumps; typing and scrolling do not. A folder change clears them.
- Tested: unit tests for the history; live in the test copy, back by
  the header arrow and forward by Alt+Right between two files.
- Files: `nav.rs` (new), `app.rs`, `editor.rs`, `palette.rs`, `main.rs`,
  `README.md`, `ARCHITECTURE.md`, `docs/HOWTO.md`, `TASKLIST.md`.

### A Tools menu for the project's own programs - commit: 1ae8827
- Out of the GUI designer talk: Kognit stays an editor, and what helps
  every project, whatever it is written in, is a place for the project's
  own programs. Brad: the agent should be able to start them too (the
  OFR agent starts Godot, visible and headless, to test the game), with
  a card under Ask first; and people and agents need a way to find and
  add tools, kept per project.
- **Tools** menu: the project's tools by name; a click starts one in the
  background in the project folder, as a Tasks row marked "you", with
  its output logged. Also "Tool: …" rows in the command palette.
- **Add a tool…**: name, command, and a search over the programs
  installed on the computer (desktop entries and `PATH`) that fills both
  in. **Remove a tool** and **Edit the tools file** beside it.
- The list comes from `kognit.toml`'s `[tools]` table (the team's) and
  `.kognit/tools.toml`, which Kognit writes; later files win by name.
- Agent tools, for ACP agents and the built-in assistant:
  `project_tools(find?)` lists them (and searches installed programs),
  `run_project_tool(name)` starts one like `start_command` under the
  tool's name (`run-game`), `add_project_tool` adds one,
  `remove_project_tool` removes one. Running asks on a card unless
  approvals are off; adding always shows the command on a card, because
  the user later starts it with one click. The agent's session note
  lists the project's tools.
- Tested: unit tests (the three files and who may remove what, name
  checks, desktop entries, search, the four tools end to end, palette
  rows). Live in the test copy: the search found Godot, a tool was
  added, started from the menu (Tasks row) and by the fake agent
  through MCP with the card naming the tool. Godot itself was not
  started.
- First real use, the next commit: Claude Code added "Install this
  build" with `add_project_tool` (the card showed, the tool appeared),
  then Kognit got its own committed `kognit.toml` with three tools
  (install the build, start and stop the test copy) and the personal
  entry was taken out with `remove_project_tool`.
- Files: `project_tools.rs` (new), `doc_tools.rs`, `app.rs`,
  `palette.rs`, `tasks.rs`, `workspace.rs`, `mcp.rs`, `chat.rs`,
  `main.rs`, `README.md`, `ARCHITECTURE.md`, `ROADMAP.md`,
  `TASKLIST.md`, `docs/AGENT-GUIDE.md`, `docs/HOWTO.md`.

### `git_fetch`, `git_push` and a project `[env]` for commands - commit: 6cbee72
- The rest of the OFR agent's list (`ROADMAP.md`), which is now done.
- `git_fetch`: a card, `git fetch`, then one sentence on where the
  branch stands against its upstream (level, ahead, behind, diverged),
  so "is the remote ahead?" needs no second call.
- `git_push`: pushes the checked-out branch to its upstream; a branch
  with none goes to `origin` and gets it as upstream. Never forced. The
  card lists the commits that will go; "nothing to push" is answered
  without a card. Git cannot prompt (no terminal), so a remote that
  wants a password fails with git's message instead of hanging.
- Both are served to ACP agents and to the built-in assistant, and are
  refused at once, like the other card tools, when the user is away.
- `kognit.toml` gains `[env]`: variables set for every command that
  `run_command`, `start_command`, `run_tests`, `get_diagnostics` and
  the Run check button run. `${workspace}` is the project folder and
  `${run}` a new name per command, since OFR's rule is a separate
  `XDG_DATA_HOME` for *each* run. Shown on the card and the Tasks row.
  Secret-looking names are not set; git commands do not get it.
- Tested: unit tests against a local bare repository (first push, level,
  ahead, behind after someone else's push, a diverged push refused),
  for `[env]` merging and placeholders, and a `run_command` that sees
  the variable. Not yet used by a real agent.
- Files: `doc_tools.rs`, `workspace.rs`, `mcp.rs`, `chat.rs`, `app.rs`,
  `README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `docs/AGENT-GUIDE.md`,
  `docs/HOWTO.md`.

### `/exit` and `/quit` end the chat - commit: df773f4
- Brad: the OFR agent told him to `/exit`, as one does in a terminal,
  and Kognit passed it to the agent, which refused it. Terminal users
  expect it to work.
- Kognit now answers `/exit` and `/quit` itself, for either backend:
  the chat is saved, its agent stopped and the panel left empty with a
  line saying History brings it back. Unlike New chat, no new agent is
  started, even with Remote Control on. The folder and tabs stay.
- Tested: a unit test (the command's spelling, nothing left to reopen,
  no agent asked for), and live in the test copy with
  Remote Control on.
- Files: `chat.rs`, `docs/HOWTO.md`, `README.md`.

### Help menu: a how-to guide and About - commit: ecd2560
- Brad: "we need to put that in to a file for the user to know… I know
  people, we will forget." The rules for folders, chats and running two
  Kognits were only in chat replies and the long README.
- New `docs/HOWTO.md`: short task-by-task answers (open, switch and
  close a project, two projects at once, continue a chat, review
  changes, phone and locked screen, restart, layouts, the Web pane,
  where Kognit keeps things).
- **Help ▸ How to…** shows it in a tab as rendered Markdown (also a
  palette command). It is compiled in and written to the settings
  folder each time, so it is always the running build's guide.
  **Help ▸ About Kognit** shows the version and the repository link.
- `CLAUDE.md` now asks for the guide to be kept in step with changes
  to what the user does.
- Tested live in the test copy: the menu, the guide tab in preview and
  the About window.
- Files: `docs/HOWTO.md` (new), `app.rs`, `palette.rs`,
  `crates/kognit-app/Cargo.toml`, `README.md`, `CLAUDE.md`,
  `docs/UI-DESIGN.md`.

### Tabs and chat are kept per folder, so several Kognits can run side by side - commit: 3ebc437
- Brad wants a second Kognit open on another project (the OFR agent
  working there while Kognit itself is worked on here). Both would have
  written the same settings file, each undoing the other's last folder,
  chat and tabs. He left the design to me: session state per folder,
  always, with no flag.
- New `session.rs`: a folder's tabs and chat live in its own
  `.kognit/session.toml`. `kognit <folder>` now brings that folder up
  as it was left (it used to open it bare), and File ▸ Open Folder
  brings the folder's tabs back as well as its chat.
- The settings file's old keys for this (`open_files`, `active_file`,
  `last_chat`, `folder_chats`) are kept as they were and no longer
  changed; a folder with no session file starts from them once.
- A restart returns to the window's own folder: the new process is told
  it, rather than reading the shared "last folder".
- The inspector tries 5719 and the next seven ports, so a second Kognit
  gets its own; Settings shows the port and the agent's note names it
  (it used to say 5719 even for the test copy on 5720).
- Still shared: preferences. Each Kognit writes its whole settings
  file, so change settings in one window at a time. Two Kognits on the
  *same* folder are not handled.
- Tested: unit tests for the session file and the hand-over from the
  settings. Live: two test copies at once on two folders (ports 5720
  and 5721, each folder's chat taken over from the old settings), tabs
  coming back per folder across Open Recent, and a restart started with
  the folder as its argument.
- Files: `session.rs` (new), `app.rs`, `app/settings_ui.rs`,
  `config.rs`, `chat.rs`, `restart.rs`, `main.rs`, `README.md`,
  `ARCHITECTURE.md`, `docs/UI-DESIGN.md`, `docs/AGENT-GUIDE.md`.

## 2026-11-09

### The review note names the rejected changes; git's read-only tools for ACP agents - commit: 51f817c
- From the OFR agent's first visit (its notes are in `ROADMAP.md`). It
  was told "the user accepted 1 and rejected 1" and had to run a diff to
  learn which, and it was told to call `read_document`, a tool only the
  built-in assistant has.
- The note now names the file and each rejected change: its lines in
  the agent's version and how it starts (`lines 11-12, starting
  "+ new 1"`, from the new `Hunk::summary`). An ACP agent is told to
  re-read the file; the built-in assistant is still told to call
  `read_document`.
- A review of several files used to keep only the last file's note (and
  could replace a waiting recap). Notes now add up.
- `git_commit`'s description sends the agent to `git_status`,
  `git_diff` and `git_log`, which the MCP server did not serve. It now
  serves those and `git_show` and `git_blame`, all read-only with no
  card. A new test fails when any served description names a Kognit
  tool the agent cannot call.
- Tested: unit tests for the summary, the note and the description
  rule (checked that the rule fails with `git_log` taken out). Not yet
  seen live with a real agent.
- Files: `diff.rs` (core), `chat.rs`, `app.rs`, `mcp.rs`, `README.md`,
  `ARCHITECTURE.md`, `ROADMAP.md`, `docs/AGENT-GUIDE.md`.

### Each folder has its own chat; File ▸ Open Recent and Close Folder and Chat - commit: f51bf77
- Found while planning to open a second project in Kognit: Open Folder
  left the chat alone, so the agent kept running in the old folder while
  the tree showed the new one, and the settings then noted that session
  as the new folder's chat, which the next start would have tried to
  load in the wrong folder.
- Opening another folder now saves the chat, stops its agent, closes the
  saved tabs (unsaved ones stay) and reopens the new folder's own chat,
  the one open when that folder was last left. The settings keep one
  chat per folder (`folder_chats`, beside `last_chat` for the open one).
- **File ▸ Close Folder and Chat** (Brad's idea) does the same and
  leaves no folder open. **File ▸ Open Recent** lists the last ten
  folders. Close Folder and Chat is also a palette command.
- If the agent is still working or changed files wait for review, a
  question comes first ("Open it anyway" / "Stay here").
- Clearing the chat (New chat, leaving a folder) now also drops an
  event read ahead from the agent that is gone.
- Tested: unit tests for the per-folder list, the recent list and the
  tab closing; live in the test copy (which gained a second folder,
  `ws2`): close folder, start-up bringing the chat back, switching
  between two folders with each resuming its own session, and the
  question with a review open. The folder dialog itself cannot be driven
  there, so Open Folder was tried through Open Recent, which calls the
  same code.
- Files: `app.rs`, `config.rs`, `tabs.rs`, `file_tree.rs`, `chat.rs`,
  `palette.rs`, `tools/test-copy/run.sh`, `README.md`,
  `ARCHITECTURE.md`, `docs/UI-DESIGN.md`, `TASKLIST.md`.

### The agent's model and other header options are remembered - commit: 86248f0
- Brad's report: he picked Fable in the chat header's Model dropdown,
  and after every restart the agent was back on Opus. A new session
  starts on the agent's own defaults and Kognit did not keep the pick.
- A pick in any of the header's option dropdowns (model, effort, fast
  mode, toggles) is now saved in the settings file as `agent_options`,
  and set again each time a session starts or is loaded: before Kognit's
  guide and before Remote Control, so the phone's session is on it too.
  A value the agent no longer offers is skipped.
- Tested: unit tests for when a saved value is sent and for the setting
  surviving the file; live in the test copy, a saved "opus" put the fake
  agent's new session on Opus (its default is Sonnet), and picking
  Sonnet in the header wrote it to the config.
- Files: `acp.rs`, `chat.rs`, `app.rs`, `config.rs`, `README.md`,
  `ARCHITECTURE.md`.

### The Web pane shows a page's own search box, and "Open in browser" is clearer - commit: 1e7c5bd
- Brad's report: sites you have to click into and type (search sites
  and the like) could not be used, since the Markdown view has no forms.
- A page's search boxes are now drawn above the page: every `get` form
  with a box for words, up to three, each a text box and a Search
  button. Enter or the button goes where the form would have. Forms that
  post or ask for a password are left out. duckduckgo.com's own box goes
  to the plain-HTML results.
- The "Browser" button is now "Open in browser", says in its tip what it
  is for, and is also there for a page that failed to load or is still
  loading.
- An embedded engine (WebKitGTK through `wry`) stays an idea: on Wayland
  it wants a GTK window, so it would be a window of its own.
- Tested: a unit test for finding forms and building their addresses;
  live in the test copy, docs.rs showed "Find crate" and typing "egui"
  went to its search.
- Files: `web.rs`, `web_pane.rs`, `doc_tools.rs` (a test), `README.md`,
  `ARCHITECTURE.md`, `docs/UI-DESIGN.md`.

### View ▸ Layout stays open while a layout's name is typed - commit: c70eb8d
- Brad's report: clicking the Name box in View ▸ Layout closed the menu
  (an egui menu closes on any click inside it), so a layout could never
  be saved by name.
- The Layout submenu is now a `SubMenuButton` that closes only on a
  click outside, as the Git pane's branch menu does; its buttons close
  it themselves. Forgetting a saved layout with × also leaves it open.
- Tested live in the test copy: click the box, type a name, Save layout;
  the status bar says it was saved.
- Files: `app.rs`.

### Quit and restart warn when changed files still wait for review - commit: eb1ff8c
- Brad restarted with a review open and it was gone afterwards: a review
  lives in memory only. The changes stay on disk, so they go unreviewed.
- Now a close request (Quit, the window's X, File ▸ Restart) with a
  review open asks first: "2 changed files are still waiting for your
  review...", with "Restart anyway" / "Quit anyway" and "Back to the
  review". With unsaved files too, the one question shows both.
- `restart_kognit` (the agent's tool, mostly used from the phone) is not
  refused, since a review cannot be finished from the phone, and shows no
  question; its answer tells the agent the review is lost so it can tell
  the user to check `git diff`. The count reaches the tools' thread
  through `restart::set_review_waiting`, like the unsaved list.
- Keeping the review across a restart is in the roadmap's backlog.
- Tested: the restart check's unit test covers the note; seen live in
  the test copy (File ▸ Restart with two files waiting, then Back).
- Files: `app.rs`, `restart.rs`, `mcp.rs`, `README.md`, `ROADMAP.md`,
  `docs/AGENT-GUIDE.md`.

### Reviews after a restart, or of a file a shell and the Edit tool both changed, show the right "before" - commit: 80fde33
- The mystery third file in the locked-screen test: after a restart,
  Kognit reloads the Claude Code session, which replays its history, tool
  calls included. Those replayed calls took "before" snapshots of the
  files they named, with the text on disk at the load. The next turn's
  review then showed docs/UI-DESIGN.md (named in an earlier test) as
  changed, and rejecting brought back a line removed long before. Worse,
  an edit the user saved before the agent's first turn after a restart
  would have shown as the agent's, and rejecting it would have undone it.
  Now `acp.rs` only sends `FilesMayChange` after `Ready`.
- The gap noted in the last test: a file written by a shell command and
  then changed with the Edit tool (in one turn, or in turns held together
  while the screen was locked) was reviewed from the Edit tool's
  snapshot, so the shell's part was missing. Now git's turn-start text
  wins where git knows the file (`gitwatch::text_at`), except for the
  user's unsaved editor text. A git snapshot also pins HEAD's commit, so
  a commit the agent makes during the turn does not become the "before".
- Tested: a unit test for `text_at` (dirty then, clean then with a
  mid-turn commit, a new file, a path outside the workspace); the fake
  agent's phone turn in the test copy still reviews both its files.
- Files: `gitwatch.rs`, `app.rs`, `acp.rs`, `ARCHITECTURE.md`.

### The review says which file of how many it is showing - commit: 9ad5635
- Brad's suggestion after the locked-screen test: with several changed
  files the review showed one and gave no sign that more were waiting,
  or that Finish was the step that brought up the next.
- The review header now has a line "Queued edits: file 1 of 3 (2 more
  after Finish)", in the accent colour, and the hint reads "Mark each
  change, then Finish to go on to the next file". The last file says
  "(the last)". A single changed file shows no such line.
- `App::review_taken` counts the files that have left the queue;
  `review_ui` takes the place as (file number, files).
- Also: the locked-screen test passed on the laptop with c0d3ea0: two
  turns, one review, each file once.
- Tested: a unit test for the line's wording; seen live in the test copy
  with the fake agent's two-file phone turn (1 of 2, then 2 of 2).
- Files: `review.rs`, `app.rs`, `README.md`.

### Phone turns that piled up while the screen was locked are reviewed as one - commit: c0d3ea0
- Found by rerunning the locked-screen review test with Auto-apply off:
  the review now waited, and every file was in it, but the first turn's
  review also showed the second turn's edit to ROADMAP.md, because the
  disk already held it. Rejecting that change would have brought back a
  line the first turn had removed on purpose, and the second turn's
  review would then have shown that line as an addition.
- Now, when a turn ends and the next phone turn's snapshot is already
  waiting in the channel (its message arrived while the screen was
  locked), the chat flags it (`ChatActions::acp_turn_queued`) and the app
  holds the review: the first turn's snapshot and announced files stay,
  and the last waiting turn's end reviews everything since the first,
  with a note saying how many turns it covers. A file both turns touched
  is reviewed once, from before the first to after the last. An event
  read past a turn's end that is not a snapshot is held for the next
  frame (`held_event`).
- Tested: the unit test for queued turns now checks the flag (set on the
  first turn, clear on the second), and a new one checks that an event
  between the turns is held and handled next frame. The locked-screen
  test on the laptop is to rerun.
- Files: `chat.rs`, `app.rs`, `ARCHITECTURE.md`, `README.md`.

### Phone turns that piled up while the screen was locked are reviewed one by one - commit: 66033f3
- Found by the locked-screen review test: four phone turns ran while the
  screen was locked, and Kognit (which handles no events until it can
  draw) took them in at once when it was unlocked. They became one
  review, and a file a shell command changed in the first turn was
  missing from it: the last turn's git snapshot had replaced the first
  turn's before the app compared against it.
- Now the chat stops reading the agent's events at each turn's end and
  asks for another frame straight away, so each turn reaches the app in
  a frame of its own and is reviewed against its own snapshot. With
  review on, the later turns' reviews queue behind the first.
- Also: the two test lines are gone from TASKLIST.md and
  docs/UI-DESIGN.md; UI-DESIGN.md describes the Settings window and the
  Git and Web panes; the task list ticks the settings overhaul, git and
  the web panel.
- Tested: a unit test queues two phone turns and checks that each comes
  out in its own frame with its own snapshot; without the fix it fails
  (the first turn gets the second's snapshot). Rerunning the test on a
  locked screen, with Auto-apply off, is to do.
- Files: `chat.rs`, `gitwatch.rs` (a test helper), `ARCHITECTURE.md`,
  `docs/UI-DESIGN.md`, `TASKLIST.md`.

### run_tests can keep its whole output as a log - commit: 906d001
- `run_tests` takes `log_name`, as `run_command` does: the complete output
  (passing tests' prints too, which the summary leaves out) is saved,
  timestamped, as `.kognit/logs/<name>.log` for `read_log`. The approval
  card names the log, and the result says where it went.
- The log name check is now one function (`log_name_arg`) shared by both
  tools.
- Tested: the end-to-end `run_tests` test (ignored by default, as it runs
  cargo) runs a filtered test with `log_name`, finds `test passes ... ok`
  with `read_log`, and has `../x` refused.
- Files: `doc_tools.rs`, `docs/AGENT-GUIDE.md`.

### Background commands for agents - commit: b317857
- `start_command(command, name)` starts a command that runs on after the
  call returns: a dev server, a watcher, a long build. The approval card
  shows the command, its name, when it will be stopped (2 hours by
  default, `timeout_secs` up to 8) and its log. The call waits a few
  seconds (`wait_secs`) and returns the first output, so a typo or a
  crash at start-up shows at once.
- `read_command_output(name)` returns the command's state (running for
  how long, or how it ended) and the log lines since the last read, each
  numbered and stamped; `from_line` reads again, and with no name it
  lists the background commands. `stop_command(name)` stops it as the
  Tasks pane's Stop does (the whole process group) and shows how it
  ended. The user sees each in the Tasks pane and can stop it there.
- Offered to the Claude API assistant and, over MCP, to ACP agents
  (`start_command` asks for approval, so it is refused while the user is
  away on the phone, like `run_command`).
- Inside: `Tasks` keeps the names and each one's read mark;
  `shell::run_registered` runs a command already listed (so it can be
  named before it starts); `log_level_env` is shared with `run_command`.
- Tested: a unit test starts a command through the approval channel,
  refuses a second start under the same name, reads only the new lines,
  lists it and stops it. In the test copy, the fake agent's MCP calls
  started a ticker (card shown, ticks 1 to 4 back after 3 seconds), read
  ticks 5 to 8 only, and stopped it; no process was left behind.
- Files: `doc_tools.rs`, `shell.rs`, `tasks.rs`, `mcp.rs`, `chat.rs`,
  `docs/AGENT-GUIDE.md`.

### Conflict help in the Git pane - commit: 298290d
- When a merge, rebase, cherry-pick or revert stops on conflicts, the Git
  pane shows a banner: how many files are in conflict and what to do next,
  Abort (two clicks; `git <op> --abort`) and, for all but a merge,
  Continue once no conflict is left (`--continue`). A merge finishes with
  Commit: the message box is filled with git's "Merge branch 'x'" once,
  and emptied again if the merge is aborted. Commit stays grey while any
  conflict is left, and a merge may be committed with nothing staged.
- Clicking a conflicted file shows Keep mine, Take theirs (`git checkout
  --ours`/`--theirs`, then `git add`; swapped during a rebase, where your
  commit is "theirs" to git) and Ask the agent, which puts a request in
  the chat box and shows the chat; the user sends it.
- The agent guide tells agents what that request expects: no markers
  left, say what was kept, no staging or committing.
- Tested: a unit test makes a real merge conflict and checks the
  operation, the conflict, the merge message, Take theirs and abort. In
  the test copy: a merge conflict showed the banner, the message, the
  combined diff and the resolve row; Ask the agent filled the chat box;
  Take theirs staged the file and the merge committed. A second merge was
  aborted with two clicks and its message went. A rebase conflict was
  settled with Keep mine (your commit's version, checked on disk) and
  Continue.
- Files: `git_pane.rs`, `chat.rs`, `app.rs`.

### A branch menu in the Git pane - commit: 09e3c1a
- Clicking the branch name opens a menu: local branches (the current one
  ticked) to switch to, remote branches with no local one yet (choosing
  `origin/x` runs `git switch --track` and makes your `x`), and a box to
  make a new branch here (`git switch -c`; Enter or Create). Names git
  would refuse are caught before Create lights up. Nothing is offered
  during an agent turn or while another git command runs.
- The editor's header now shows the branch from the Git pane's status
  read, so a switch or a new branch shows at once (it read `.git/HEAD`
  only when the file tree was re-read).
- Tested: `parse_branches` and the name check by unit test, and the
  round-trip test lists `main`. In the test copy (with a bare remote in
  `tools/test-copy/home/remote.git`): switched master to other, tracked
  origin/topic, made try-1 and try-2 (the header followed each), "bad
  name" kept Create grey, and a switch with a clashing uncommitted change
  showed git's refusal, with the files on hover.
- Files: `git_pane.rs`, `app.rs`.

### Git marks in the file tree - commit: f053873
- The Files tree shows what git sees: a changed file's name in the accent
  colour with M, a staged new file in green with A, an untracked one in
  green with U, a conflict in red with !, and a folder holding any of them
  in the same colour (the strongest mark wins). Hovering a mark explains
  it. Files under a wholly untracked folder are marked U too.
- The Git pane's status is now read by `GitPane::poll`, called every frame
  from the app, so the marks stay fresh with the Git tab hidden. It still
  reads every three seconds, and only while the window has focus.
- `file_tree.rs` stays free of git: `FileTree::ui` takes a closure that
  gives a path's letter, colour and tooltip.
- Tested: in the test copy with the Files tab showing (Git hidden), an
  edited `notes.md` showed M and an untracked folder and `TASKLIST.md`
  showed in green with U; reverting `notes.md` with git cleared its mark
  within one refresh; the tooltip read "New, not in git yet".
- Files: `git_pane.rs`, `file_tree.rs`, `app.rs`.

### The file tree is read again after every agent turn - commit: ad49c6a
- A file an agent made that stays out of the review (the TASKLIST.md that
  `todo_add` creates) did not appear in the file tree: the tree was only
  re-read when a turn left changes to review (ACP), or when the run
  reported renames or deletes (API). Now both re-read it at the end of
  every turn.
- Tested: in the test copy, with TASKLIST.md removed, the fake agent's
  `todo_add` over MCP; the file showed in the tree when the turn ended.
- Files: `app.rs`.

### fetch_url and web_search tools - commit: dabe369
- Agent-side use of the Web pane's reader, for the Claude API assistant
  (Claude Code has its own WebFetch and WebSearch, so these are not
  offered over MCP). `web_search(query, site?)` searches DuckDuckGo or
  crates.io; `fetch_url(url)` returns a page as Markdown, cut at 40,000
  characters.
- Guards: `web::Fetcher::for_agent` reads only public addresses. Each
  name's addresses are checked (loopback, private, link-local, CGNAT,
  unique-local, v4-mapped), and redirects are followed by hand, each hop
  checked, since reqwest would follow one to 127.0.0.1 unseen. `fetch_url`
  reads documentation and code hosts at once (docs.rs, crates.io,
  rust-lang.org, GitHub, ...) and asks on an approval card for any other
  site, because a URL can carry data to a server someone controls; a
  search only reaches the engine, so it does not ask. The user's own Web
  pane is not limited (`Fetcher::for_user`).
- Tested: unit tests for the address check, the declined and refused
  cases and the cut; an ignored live test (docs.rs's redirect, a crate
  search) run once.
- Files: `web.rs`, `web_pane.rs`, `doc_tools.rs`, `chat.rs`, README,
  ARCHITECTURE, ROADMAP, AGENT-GUIDE.

### A Web pane that reads pages as text - commit: 80788ec
- Brad's to-do item "a web browser panel for online searching", without
  a browser engine: pages are fetched with reqwest and turned into
  Markdown with `htmd` (html5ever, pure Rust), shown with the chat's
  Markdown renderer. New crates: `htmd` and `markup5ever_rcdom`.
- A tab beside the Editor (both presets; an older layout gets it there).
  Back, Forward, Reload; an address box that takes an address or search
  words (Web: DuckDuckGo's HTML page; Crates: crates.io), selected whole
  when clicked; Browser (open in the system browser), Copy (the page as
  Markdown); four starting links (std, egui, the Book, Rust by Example).
- Links open in the pane (the page's `OpenUrl` commands are taken back);
  Ctrl+click and middle click still go to the system browser.
- crates.io pages come from its API (facts, the Cargo.toml line, links,
  versions, the README); DuckDuckGo results are picked out into a list
  with the redirect links unwrapped. A page's `<main>` or `<article>` is
  shown without navigation, headers, footers, forms or pictures.
- `web.rs` has no egui in it, ready for an agent `fetch_url` tool.
- Tested: unit tests (addresses, link resolving, main-part extraction,
  search results, content types); live in the test copy: a crate page,
  a docs.rs link followed in the pane, a web search, Back, a crate search.
- Files: `web.rs`, `web_pane.rs` (new), `layout.rs`, `app.rs`,
  `palette.rs`, `main.rs`, `Cargo.toml`, README, ARCHITECTURE, ROADMAP,
  AGENT-GUIDE.

### A Git pane, beside Files - commit: cb3a89f
- Brad's to-do item "use git2 or native git". It uses the system `git`
  (his suggestion), so no new crates, and his own config, hooks and
  credentials apply as in a terminal.
- The pane: the branch with ahead/behind counts, Staged and Changes lists
  (stage, unstage, a two-click discard), the diff of the clicked file or
  commit (lines scroll sideways rather than wrap), a commit box, the last
  30 commits, and Fetch, Pull (`--ff-only`) and Push. Double-click opens a
  file. Not a repository: an Initialise button.
- Every git command runs on its own thread and reports over a channel;
  nothing prompts (`GIT_TERMINAL_PROMPT=0`). Read-only during an agent
  turn, so the user's changes are not reviewed as the agent's. After a
  discard or pull, clean open tabs reload and the file tree refreshes.
- Layout: a tab beside Files in both presets; an older saved layout gets
  it added to Files' group (test). It shows and hides with the sidebar.
  View ▸ Git and the palette's Show Git bring it forward.
- The Files refresh button was a ↻ the fonts lack (it drew a box); it is
  now Font Awesome's refresh icon, as the Git pane's icons are.
- Tested: unit tests for status and branch parsing and a real repository
  round trip; live in the test copy: diff, new-file view, discard,
  stage, commit, history, a commit's diff, a push with no remote.
- Files: `git_pane.rs` (new), `layout.rs`, `app.rs`, `palette.rs`,
  `main.rs`, README, ARCHITECTURE, ROADMAP, AGENT-GUIDE.

### git_show and git_blame tools - commit: 77f9fc8
- The backlog's next git tools, for regression hunting with the API
  assistant (Claude Code runs git itself). `git_show(rev?, path?)` gives a
  commit's message, files and patch, or a file as it was with
  `REV:path`. `git_blame(path, start_line?, end_line?)` gives who last
  changed each line and in which commit, at most 200 lines a call.
- A `rev` that starts with `-` or holds characters no revision needs is
  refused before git runs: `--output=x` would make git write a file.
- `git blame` has no `--no-color` (it is ambiguous there), so it runs
  without; it does not colour into a pipe anyway.
- Tested: a unit test with a two-commit repository (show, an old file,
  the refused option, blame per line, line 0 refused).
- Files: `doc_tools.rs`, `chat.rs`, AGENT-GUIDE, README, ARCHITECTURE,
  ROADMAP.

### Settings in pages - commit: a61b63a
- The settings were one long grid in a fixed window, and ticking a switch
  such as the title bar closed the window. Now the window lists its pages
  down the left (Assistant, Claude API, Remote, Appearance, Terminal,
  Advanced), each with a one-line note under its heading, and it can be
  resized; a page that is too tall scrolls.
- Switches that act on the system at once (title bar, inspector, sleep,
  Remote Control, and the phone name when you leave the field) are saved as
  they change and the window stays open. Save still writes everything,
  rebuilds the API client and closes.
- Empty checkboxes, radio buttons and number fields were invisible in
  windows (the theme gives idle widgets the window's own fill); in Settings
  they now take the text fields' fill.
- Advanced shows the inspector's real address (EGUI_INSPECTION may set
  another) and wraps the settings file's path.
- The code moved out of `app.rs` into `src/app/settings_ui.rs`, a child
  module that can reach the app's private fields.
- Tested: every page and Save in the test copy; a switch saved without
  closing.
- Files: `app.rs`, `app/settings_ui.rs`, README, ARCHITECTURE.

### todo_add and todo_done tools - commit: 958e4f4
- Third agent-side item. Agents ticked and added to-do items by editing
  `TASKLIST.md`, which put every tick through the review, and the API
  assistant had to open the file and propose an edit. Now `todo_add(text,
  section?)` adds an open item (at the end of a `##` section, made if
  missing) and `todo_done(contains)` ticks the one open item containing
  the text, refusing and listing when several match. Both answer with the
  open items now. In `doc_tools.rs`, so both backends have them; listed
  in `mcp.rs` for Claude Code.
- `todo::TOOL_WROTE` remembers what the tools last wrote; the end-of-turn
  review leaves the list out while it still reads exactly that.
- Item 1 of the list (Kognit's own cards from the phone) moved down: Brad
  keeps auto-approve on, and Claude Code's own prompts reach the phone.
- Tested: unit tests for sections, ambiguous ticks and the review check;
  live in the test copy, where the fake agent called both over MCP and no
  review appeared.
- Files: `todo.rs`, `doc_tools.rs`, `mcp.rs`, `app.rs`, docs.

### A test copy kept in tools/test-copy - commit: 36e5b77
- The reboot this morning wiped `/tmp`, and with it the test copy's
  scratch settings. Brad asked for temporary items that must survive a
  reboot to live in a tools sub folder. `tools/test-copy/run.sh` builds
  and starts the test copy in a headless gamescope (port 5720), making its
  settings (from `config.toml`: fake agent, Remote Control on) and a small
  git workspace there the first time; `run.sh stop` stops it by program
  path. Both are git-ignored.
- Tested: start, attach on 5720, the Remote Control link, stop; only the
  script's three files show in git.
- Files: `tools/test-copy/` (new), README.

### New chat starts the agent when Remote Control is on - commit: 27cbc5a
- Second agent-side item. New chat used to wait for the first message
  before starting an agent, so the phone could not reach a new chat until
  something was typed at the computer. With Remote Control on, New chat
  (the button or the palette) now starts the agent at once, which turns
  Remote Control on as it starts.
- `ChatPanel::new_chat` clears the chat and sets a request; the app takes
  it each frame (`take_agent_request`) and calls `start_agent` with its
  context. Internal uses of `clear` (resuming, opening a saved chat) are
  unchanged.
- Tested: a unit test for when it asks; live in the gamescope copy, where
  New chat brought the link back with nothing typed. Also checked there,
  for the previous entry: a phone turn in a git workspace reviewed both
  the announced edit and the shell one.
- Files: `chat.rs`, `app.rs`, docs.

### Reviews of edits made while the screen is locked - commit: 1a69f91
- First of the agent-side items Brad and I listed. A locked screen pauses
  Kognit's window, and the review's "before" copies were taken there, so
  by the time the window caught up (after the unlock) the files had
  already changed and the review showed nothing.
- Now taken on the ACP connection's thread: `FilesMayChange` carries each
  named file's text as read when the tool call or permission request
  arrives, and a message typed on the phone brings a `TurnBaseline` (the
  git snapshot as it arrived) for the edits no tool call names. A
  `TurnWatch` tells a phone message from a replay or Kognit's own prompt.
- An open document's text is the "before" only when it has unsaved
  changes; otherwise the text read on the thread.
- Also: the locked-screen test of `restart_kognit` passed (roadmap).
- Tested: the phone-turn test now runs in a small git repository, and the
  fake agent's phone turn edits `notes.md` (announced) and writes
  `shell-edit.txt` (not); both are found with the right "before".
- Files: `acp.rs`, `app.rs`, `chat.rs`, `tools/fake-acp-agent.py`, docs.

### Kognit's guide in Claude Code's system prompt - commit: 23531c7
- Brad saw on claude.ai that Kognit's long note to the agent was stuck to
  the front of his first message in every resumed chat with Remote
  Control. claude-agent-acp 0.101 takes a system prompt from the client
  (`sessionCapabilities.systemPrompt`, unstable in ACP), so the note now
  goes there when a session is created: the user's messages stay their
  own, it survives compaction, and a first message from the phone finds
  the agent already knowing Kognit (before, it never got the note).
- Claude Code keeps a session's first system prompt on load and ignores a
  new one, so a resumed session that began without the note (this one, or
  one started in the CLI) is sent it as a message of its own right after
  loading, before Remote Control and before the user types: Brad's
  suggestion. Kognit tells which from the transcript's first
  `prompt_snapshot`. Sessions started from now on never need it.
- Agents without system prompts get the note ahead of the first prompt as
  before; that choice moved from `chat.rs` into `acp.rs` (`acp::Setup`,
  `GuidePlace`), with `is_slash_command`. The "Connected to" line says
  where it went.
- Roadmap: `web_search` (Brad's idea), feeding the web browser panel.
- Tested: an `acp.rs` test with the fake agent for all four cases (new,
  new without system prompts, loaded without the note, loaded with it); a
  `claude_sessions.rs` test of the snapshot check; and against the real
  adapter, where the model named a code word given only in the system
  prompt, and after a load still knew the first one and not the new one.
- Files: `acp.rs`, `chat.rs`, `claude_sessions.rs`, `Cargo.toml` (crate
  feature), `tools/fake-acp-agent.py`, docs.

### Usage pane - commit: 734ac0c
- Brad asked for a Claude usage monitor today. A new bottom-panel tab,
  **Usage**: this session's context, cost and plan limits (from the
  meter), then Claude Code's tokens on this computer for the last 5 hours,
  the last 7 days, and each of the last 7 days: replies, input, output,
  cache writes and cache reads.
- Read from Claude Code's own transcripts (`~/.claude/projects`, every
  folder) on a thread, incrementally by file offset; each reply counted
  once by its message id, with its last part's counts. 2.1 GB read in
  about two seconds; again every two minutes while the pane shows.
- Roadmap: `kognit --headless` (Brad's Godot idea), what it would and
  would not help.
- Tested: a unit test for counting once, appending, and a half-written
  line; live in the gamescope copy over Brad's real transcripts, with
  today's figures matching an independent Python count.
- Files: `usage_pane.rs` (new), `layout.rs`, `app.rs`, `palette.rs`,
  `main.rs`, docs.

### Saved layouts in View ▸ Layout - commit: e4751a9
- From Brad's to-do list. View ▸ Layout has a name box and **Save
  layout**: the current arrangement is kept under that name in the
  settings (`saved_layouts`, the same `egui_tiles` JSON as the current
  layout; the same name replaces the old one). Saved layouts are listed
  under Saved; a click brings one back, × forgets it. A layout saved
  before a pane existed gains that pane when restored, as the current
  one does at start.
- Tested: the settings round trip (with `last_chat`, both TOML tables);
  live in the gamescope copy: saved "Mine", switched to Agent first,
  clicked "Mine", and the arrangement came back.
- Files: `config.rs`, `app.rs`, docs.

### Remote Control: phone in the status bar, QR code, palette switch - commit: 2915c51
- The rest of the design agreed with Brad. While Remote Control is on,
  the status bar shows a phone and "Remote Control"; clicking it opens a
  window with the link, Copy, a QR code for the phone's camera, and Turn
  off. The palette offers "Remote Control: Turn On" or "…: Turn Off",
  whichever applies (`CommandPalette::set_hidden` hides the other).
- The chat knows the state from the agent's answers to `/remote-control`
  (Kognit's own at start, or one the user sends): "is active … <link>"
  or "is off".
- With the setting on, Kognit starts the agent at launch even when there
  is no chat to reopen, so a restart from an empty chat comes back
  reachable from the phone too.
- New `phone.rs` draws the QR code with egui's painter; new dependency
  `qrcode` (pure Rust, no image features).
- Tested: unit tests for reading the answers and the palette's hiding;
  live in the gamescope copy: the window's QR code decodes to the link
  (`zbarimg`), Turn Off from the palette turns it off and swaps the
  palette's offer, Turn On brings it back, and a launch with no chat to
  reopen starts the agent with Remote Control on.
- Files: `phone.rs` (new), `chat.rs`, `app.rs`, `palette.rs`, `main.rs`,
  `Cargo.toml`, `tools/fake-acp-agent.py`, docs.

### Usage meter, and a phone-turn fix - commit: e995678
- The status bar shows how full the agent's context window is ("context
  62%", amber from 80%), and a claude.ai plan limit once it is close
  ("5-hour limit 91%"). The tooltip has the token counts, the session's
  cost at API prices and the limits' reset times. Brad asked for a usage
  monitor, and why this chat compacts so often; this shows it coming.
- Found while reading what Claude Code reports: it sends `usage_update`
  while a reply streams, after compacting and on plan-limit news, not
  only at a cycle's end. Kognit took each one as "cycle over", so a real
  phone turn could end at its first streamed report, its reply then
  showing only with the next message. Now only the report with the cost
  (sent at the result) ends a phone turn.
- New `usage.rs` (the report, plan limits from Claude Code's
  `_meta["_claude/rateLimit"]`, the wording). The fake agent now reports
  usage mid-reply with a plan limit, and the cost at the end.
- Tested: unit tests for the parsing and wording, and that a mid-reply
  report leaves a phone turn running; live in the gamescope copy, a phone
  turn ran to "Done." with the meter showing "context 0%" and "5-hour
  limit 91%".
- Files: `usage.rs` (new), `acp.rs`, `chat.rs`, `app.rs`, `main.rs`,
  `tools/fake-acp-agent.py`, docs.

### Restart from the phone: the chat reopens, Remote Control comes back - commit: 7c96bca
- Brad's goal: be away from the laptop, ask from the phone for a new
  build to be installed and Kognit restarted, and be talking again a
  minute later. Four parts:
- **The open chat reopens at start-up**, after the last folder and tabs.
  Settings keep a `[last_chat]` note (folder, chat file, agent session),
  updated as it changes. A Claude Code chat is resumed in its own session
  (session/load, full memory); an API chat is loaded from its file. The
  same chat file is written over, so History gains no copy per restart.
  An empty chat (New chat) reopens as empty.
- **Remote Control setting** (Settings ▸ Remote Control, off by default,
  with a "Name on your phone"; blank means "Kognit: <folder>"). Each
  Claude Code session then gets `/remote-control <name>` as its first
  message, sent only when the agent lists that command in its
  `available_commands_update` (so Claude Code signed in with claude.ai).
  The agent's own thread sends it before the session counts as ready, so
  it works with the window paused, and no prompt of the user's gets in
  ahead of it. The chat shows "Kognit sent: …" and the link.
- **`restart_kognit`**, a new MCP tool for ACP agents. It refuses while
  the editor has unsaved changes. Otherwise, two seconds after answering:
  a window that draws restarts as File ▸ Restart does; a window that does
  not (a locked screen) starts the new Kognit and exits from the tools'
  thread, since everything the next start needs is already on disk. The
  new Kognit is passed `--wait-for <pid>` and waits for the old one to end
  first (File ▸ Restart now does this too).
- **Keep the computer awake** (Settings ▸ Sleep, off by default): holds a
  logind sleep lock through `systemd-inhibit … cat`, which lets go when
  Kognit ends in any way, a crash included. The screen still locks. It
  keeps the agent and Remote Control alive overnight; it does not make a
  locked window draw.
- The palette command and the status-bar phone icon from the agreed design
  are still to come (roadmap).
- Tested: unit tests for the settings round trip, the session name, the
  Remote Control start-up order (and an agent without the command), the
  chat's view of it, the restart refusal, `--wait-for`, and the sleep lock
  (listed by logind, gone when dropped). Live in a headless gamescope copy
  with the fake agent: Remote Control went first, the chat was recorded,
  `restart_kognit` brought Kognit back with the chat and Remote Control,
  and an unsaved edit stopped it. The locked-screen path still needs a real
  test with the laptop locked.
- Files: `config.rs`, `acp.rs`, `chat.rs`, `app.rs`, `mcp.rs`,
  `restart.rs`, `main.rs`, `keep_awake.rs` (new),
  `tools/fake-acp-agent.py`, docs.

### A locked screen: tools say so instead of waiting - commit: a8c1291
- The first phone message this morning found the laptop locked, and
  Kognit's `screenshot` gave up with "The window did not draw a frame".
  The cause goes further. egui runs the app's logic as part of drawing a
  frame, and a locked screen asks for no frames, so Kognit's whole window
  is paused until it is unlocked. The chat had not been saved since
  00:39. A Kognit tool needing an approval card would have hung.
- New `window_state.rs`. `window_drawing` asks the window for a frame and
  waits up to a second for egui's frame count to move. `screen_locked`
  asks `loginctl` for logind's `LockedHint`, which KDE's lock screen sets.
  No crate covers this, as Brad asked us to check online.
- Kognit's MCP tools that need a card (`run_command`, `get_diagnostics`,
  `run_tests`, `git_commit`) are refused at once when the window isn't
  drawing, with the reason, and point the agent at its own Bash.
- `screenshot` (both backends) asks first, and explains a missing
  picture: "the screen is locked, so Kognit's window is not drawing", or
  "probably minimised or hidden", with "do not try again" for the model.
- Ideas from the OFR Claude: run test copies inside a headless gamescope,
  which keeps drawing while the screen is locked (tried and confirmed);
  `egui_kittest` for picture tests later. Off-screen drawing of the live
  window, and review snapshots taken while locked, are on the roadmap.
- Tested: unit tests for the frame probe, `loginctl`'s answer, and the
  MCP refusal when the window isn't drawing; `loginctl` checked by hand
  on the locked laptop; the full suite.
- Files: `crates/kognit-app/src/window_state.rs` (new), `doc_tools.rs`,
  `mcp.rs`, `main.rs`, docs.

## 2026-11-08

### Remote Control: working from the phone - commit: 8a3ea03
- Brad's idea for a day of using Kognit as his IDE: Claude Code's Remote
  Control lets him write to the session from the Claude app on his phone.
  Sending `/remote-control` in Kognit's chat already turned it on, so we
  tested it live, found what went wrong, and fixed that.
- A message from the phone now runs as a proper turn in Kognit:
  - It shows with a phone icon, and the reply streams.
  - The chat locks, and Stop shows.
  - Tasks rows, and the end-of-turn review.
  It ends when the agent reports its usage (`usage_update`), the only
  end-of-turn sign ACP gives for a turn Kognit did not start. Stop ends
  it too. Agent events now wake the window, since a phone message
  arrives while Kognit is idle.
- Claude Code's permission prompts appear on the phone and on Kognit's
  card at once. Answering on the phone used to leave Kognit's card open,
  and Kognit froze its view of the agent until it was clicked: the
  handler waited for the click inside the connection's message loop. It
  now waits in a task of its own, watches for the agent withdrawing the
  request (`$/cancel_request`), and closes the card with a note.
- Kognit's own approval cards can't be answered from the phone. During a
  phone turn (with auto-approve off), `run_command`, `get_diagnostics`,
  `run_tests` and `git_commit` over MCP answer at once that the user is
  away, and point the agent at its own Bash.
- Reviews while away: changes from a later phone turn queue behind an
  open review instead of replacing it, merged per file. Finishing a review
  no longer writes over a file that a later turn changed again.
- A slash command (`/remote-control`, `/compact`) is sent to the agent
  bare: no review note, no selection, and not behind the guide on a new
  session, which kept the adapter from recognising it.
- Tested:
  - live with Brad's phone (permission prompts reach it)
  - unit tests for the phone turn, a withdrawn card, the away refusal and
    slash commands
  - an end-to-end test through the fake agent, which now plays a Remote
    Control turn on `/remote-control`
  - a test copy of Kognit with the fake agent
- Files: `crates/kognit-app/src/acp.rs`, `chat.rs`, `app.rs`, `mcp.rs`,
  `crates/kognit-ai/src/interact.rs`, `tools/fake-acp-agent.py`, docs.

### unsaved_files, insert_at_cursor and git_commit for ACP agents - commit: 077c5ad
- After the MCP tools landed, the gaps against the API backend: Claude
  Code could not see unsaved editor text, add text at the cursor, or
  make Kognit's careful commit. Kognit's MCP server now serves all three.
- `unsaved_files` (new, MCP only): each open file whose editor text
  differs from the disk, as a unified diff against the disk (from the
  review pane's own hunks), and an untitled document whole. Claude
  Code's file tools read the disk and missed these. Capped at 40,000
  characters.
- `insert_at_cursor`: the change goes over a channel to the app and
  joins the turn's review as a proposal (Accept or Reject), as the
  built-in assistant's edits do. Inserts in one turn follow each other.
  The code that records the agent's own edits now matches only changes
  it made on disk, so a proposal for the same file is not mistaken for
  one.
- `git_commit`: the API backend's tool: a card with the message and
  files, only the named paths, ignored and secret-looking files refused.
- The server's instructions to the agent, the agent guide, README,
  ARCHITECTURE and ROADMAP name the new tools.
- Tested: unit tests for `unsaved_files` (an untitled draft, an edited
  file as a diff, a clean file left out) and for two inserts, the second
  after the first, both sent on for review; in a test copy with the fake agent, all three
  through the MCP pane: the draft shown, the insert reviewed and
  accepted, the commit approved on its card with `.gitignore` left out.
- Files: `crates/kognit-app/src/mcp.rs`, `chat.rs`, `app.rs`, `acp.rs`
  (test), docs.

### Kognit's tools for ACP agents over MCP, with an MCP pane - commit: 221ddbd
- The plan from the start of the evening: Claude Code (or any ACP agent)
  gets Kognit's own tools. Kognit runs a small MCP server (`mcp.rs`) and
  lists it in `session/new` / `session/load`; Claude Code then has
  `mcp__kognit__run_command`, `read_log`, `get_diagnostics`, `run_tests`,
  `get_selection`, `screenshot`, `remember`, `forget` and `recall`.
- `run_command` runs in Kognit's terminal with a Tasks row (watch, stop,
  exit code) and an optional log; commands ask on Kognit's usual card.
  The tools are the API backend's `WorkspaceTools`, built per call from
  the turn's state.
- Streamable HTTP on hyper, written out by hand (four JSON-RPC methods).
  Tool results are streamed with a keep-alive every 30 s, since Node's
  HTTP client gives up after five silent minutes. Localhost only, a port
  the system picks (never the inspector's 5719), a random token per run,
  browser requests refused.
- An MCP pane (Brad's ask; View ▸ MCP, a tab in the bottom panel) shows
  what the server is doing: its address, which agent connected (name,
  version, MCP version), requests refused for lacking the token, and every
  call newest first, with a clock while it runs, ✓ or ✗, how long it took,
  and on a click the arguments and the result. Checked in a test copy
  with the fake agent (a running command, a failed call, the details).
- The agent guide lists the tools; the preamble's session block says
  whether they were offered. The fake ACP agent calls them (`mcp recall`).
- Tested: unit tests for the protocol and the token, an end-to-end test
  through the fake agent, the fake agent in a test copy (approval card,
  Tasks row, log), and real Claude Code in a test copy calling `recall`,
  `run_command`, `read_log` and `screenshot`.
- Also: the Tasks pane named Claude Code's own commands "Terminal". The
  adapter announces a Bash call as soon as the model starts writing it,
  titled "Terminal", and sends the command as the title of a later update
  that changes nothing else; the chat passed updates on only when their
  status changed. A new title is passed on now, and the row shows the
  command (checked with Claude Code in a test copy).
- Also: `doc_tools` tests named their scratch folders by the nanosecond,
  and two parallel tests could share one and delete it under each other
  (a rare failure of `search_sees_unsaved_edits_of_open_documents`); a
  counter in the name now keeps them apart.
- Files: `crates/kognit-app/src/mcp.rs`, `mcp_pane.rs` (new), `acp.rs`,
  `chat.rs`, `app.rs`, `layout.rs`, `palette.rs`, `doc_tools.rs`,
  `main.rs`, `Cargo.toml` (hyper server, hyper-util, http-body-util,
  getrandom; tokio `net`), `tools/fake-acp-agent.py`; README,
  ARCHITECTURE, ROADMAP, AGENT-GUIDE, UI-DESIGN.

### File ▸ Restart Kognit - commit: be4a61b
- Brad's to-do item: quit and start again in one step, for after
  `tools/install-desktop.sh` or a rebuild. Also in the command palette.
- Quits the normal way (the unsaved-files question says "Save all and
  restart" / "Restart without saving"; Cancel drops the restart), then
  `main` starts a new Kognit once the window is gone. It reopens the
  saved folder, tabs and layout.
- Starts the new build: on Linux a replaced program's path reads
  `…/kognit (deleted)`, and the suffix is dropped. If the program file is
  gone outright, the status bar says so and the window stays open.
- Tested in a test copy: restart after replacing the binary (new process
  runs the new file, inspector port comes back), the restart and quit
  wordings of the unsaved question, and a deleted binary.
- Files: `crates/kognit-app/src/restart.rs` (new), `main.rs`, `app.rs`,
  `palette.rs`; README, ARCHITECTURE, UI-DESIGN.

### A To do pane: a checklist you and the agent share - commit: 9122114
- Brad's ask: a list both the user and the agent can see, add to and tick
  off, since what the user has in mind may differ from what the agent
  thinks. Memory stays the agent's notebook (what is true); To do is the
  plan (what is still to be done).
- `TASKLIST.md` in the folder root, plain Markdown (`- [ ]`, `- [x]`, `##`
  sections), so it reads on GitHub and can be committed. The pane adds
  (Enter), ticks, edits, deletes (two clicks), hides done items and
  clears them, and opens the file. Agents edit the file with their own
  tools; every new conversation gets the open items (system prompt, and
  the ACP preamble, which also counts them), and the agent guide says how
  to use the list. Read-only while an agent turn runs, since the file is
  in the workspace and a change then would land in the agent's review.
- View ▸ Panels has a To do item like Memory. Tested in the chat column,
  where Brad will keep it: items wrap to the pane.
- Memory and To do share `bullets.rs` (one bullet changed at a time, found
  by content, the rest of the file left alone).
- Files: `crates/kognit-app/src/todo.rs`, `bullets.rs` (new), `memory.rs`,
  `chat.rs`, `app.rs`, `layout.rs`, `palette.rs`, `main.rs`;
  `docs/AGENT-GUIDE.md`, README, ARCHITECTURE, ROADMAP, `docs/UI-DESIGN.md`.

### A Memory pane for the notes every conversation is given - commit: 9e928e7
- Brad's ask, after a note about an already-fixed bug sat in
  `.kognit/memory.md` for two days, read by every session: a way to see and
  manage memory. The Memory pane (with Terminal, Tasks, Logs) lists each
  note with its date and age (over 30 days is marked), and about how many
  tokens the notes add to every new conversation. Add a note (Enter or
  Add), edit one (Save gives it today's date), delete one (✕, then
  Delete), or open the file. Notes an agent writes appear within two
  seconds.
- The file stays plain Markdown: a note is a bullet plus its indented
  lines, and anything else in the file is left alone. Edits find their
  note by content, not line number, so an agent writing meanwhile cannot
  make the pane change the wrong note.
- Memory notes are now dated in local time (they were UTC, so an evening
  note was dated tomorrow).
- View ▸ Panels has a Memory item: ticked while the Memory tab shows; it
  opens the panel on that tab (or, ticked, hides the panel). The Panel
  item and the command palette now name all the panel's tabs.
- Brad and I agreed on the split: memory is the agent's notebook (what is
  true about the project; the user can see and prune it), and the planned
  "To do" pane is the shared plan both add to and tick off.
- Roadmap: structured notes (tags, titles), and a shared task list.
- Files: `crates/kognit-app/src/memory.rs` (new), `layout.rs`, `app.rs`,
  `main.rs`, `workspace.rs`, `palette.rs`; README, ARCHITECTURE, ROADMAP,
  `docs/AGENT-GUIDE.md`, `docs/UI-DESIGN.md`.

### Long tool rows no longer push the chat text past the pane's edge - commit: 255bb79
- Seen while testing the change below: in a narrow chat pane, replies and
  notes ran off the right edge. A tool row's header (a whole shell
  command, say) was laid out on one line at full length, since egui lays
  out a `CollapsingHeader`'s text with `TextWrapMode::Extend`, and one row
  that wide widens everything else in the transcript. The header is now
  laid out by Kognit, cut to one line with "…", and the full command shows
  on hover (and in the copy menu, as before).
- Files: `crates/kognit-app/src/chat.rs`; ARCHITECTURE.

### Kognit chats are titled by where they left off, and a long chat's recap names its full transcript - commit: 255bb79
- Brad's ask: History showed three Kognit chats with the same title, all
  resumes of one conversation, titled by its first message. A Kognit chat
  row's title is now the last thing typed in it, and its second line says
  how it began ("Began: …"). The saved title follows.
- Recap or full memory: Brad asked to weigh tokens and response time.
  A recap stays the choice for Kognit chat rows; a long chat's recap is now
  the user's last five requests, the last 6000 characters, and the path of
  a plain-text copy, `.kognit/chats/<id>.txt`, which the agent is told to
  search before reading. For the 16-message chat in testing that was about
  7,000 characters instead of 105,000. A short chat still goes whole, and
  the Claude Code row with the same session id is the full-memory choice
  (its tooltip now says it costs more on a long chat).
- `search_files` (API backend) searches a hidden folder when the glob
  starts in one, so `.kognit/chats/<id>.txt` can be searched; `.git` stays
  skipped. Transcripts name each reply's speaker, and drop Kognit's note
  from a first prompt saved by an older Kognit. Deleting a chat deletes its
  text copy.
- Files: `crates/kognit-app/src/chat.rs`, `chats.rs`, `workspace.rs`,
  `doc_tools.rs`; `docs/AGENT-GUIDE.md`, README, ARCHITECTURE, ROADMAP.

### Bookmarks in History, and Kognit chat rows that say what they are - commit: 666ed7e
- Brad's ask: a way to mark the right chat to resume, for Claude Code
  sessions and Kognit chats alike, and Kognit chat rows as informative as
  the Claude Code ones.
- Every History row has a ☆. A starred row moves to "★ Bookmarked" at the
  top (tagged "Claude Code" or "Kognit chat"); the menu stays open while
  starring or deleting. Bookmarks are per folder in
  `.kognit/bookmarks.json` (new `bookmarks.rs`); deleting a chat drops its
  bookmark.
- Kognit chat rows: local time, who it was with ("Claude Code",
  "Copilot", "Claude API"), message count, the last thing typed, the
  Claude Code session it ran in (`acp_session`, now saved with the chat),
  "open here", and a tooltip saying what clicking does and which Claude
  Code row resumes it with full memory. Sorted by last use.
- Older chats get the same details: titles and prompts skip turns the user
  did not type (a compaction summary), and replies saved without a speaker
  are named from the transcript's "Connected to X." line, so an old
  Copilot chat reads "Copilot" again. A replayed first prompt no longer
  shows Kognit's note.
- Files: `crates/kognit-app/src/bookmarks.rs`, `chats.rs`, `chat.rs`,
  `claude_sessions.rs`, `main.rs`; README, ARCHITECTURE, ROADMAP.

### The Open list's scroll bar no longer covers the close buttons - commit: d3fdc42
- egui's default scroll bar floats over the content, and in the side bar's
  Open list that is exactly where each row's × sits, so with more tabs
  than fit the × was hard to hit (Brad's screenshot). That list now uses a
  solid scroll bar, which takes a column of its own when it is needed.
  Checked with ten open files: the × sits beside the bar and closes the tab.
- Files: `crates/kognit-app/src/app.rs`.

### A resumed session shows its last reply straight away - commit: 57d10bf
- Found by Brad on the first resume of this conversation inside Kognit:
  the last reply was missing until he sent a message. A session load
  replays the history before `Ready`, and the final reply stayed in the
  streaming buffer, which is only drawn during a turn; the next prompt's
  events flushed it. `Ready` now folds it into the transcript, and
  `submit_acp` flushes before adding the user's message, so nothing can
  land after it. Regression test in `chat.rs`.
- Files: `crates/kognit-app/src/chat.rs`.

### Each reply keeps the name of the agent that wrote it - commit: 215297d
- The speaker label above a reply came from whichever agent was current,
  so switching from an ACP agent to the API backend relabelled the
  agent's earlier replies "Claude". Replies now carry their speaker,
  set when they arrive (saved chats from before load with none and show
  the current name). The agent's name is sent right after `initialize`
  (`AcpEvent::Agent`), so replies replayed by a session load are labelled
  too, and Claude Code's adapter is labelled "Claude", not "Claude-agent".
- Files: `crates/kognit-app/src/chat.rs`, `acp.rs`, `chats.rs`.

### The chat header wraps to fit a narrow pane - commit: 8b4966d
- In the Code first layout the chat pane is about 400 points wide and the
  ACP header (mode, model, thinking, backend, History, New chat) was
  wider. egui then laid out everything below at that width too, so
  transcript lines and the approval card ran off the right edge.
- The header now wraps: a dropdown that does not fit starts a new line,
  and History / New chat / Stop sit at the right of the last line when
  there is room (measured, with room kept for Stop so the header keeps
  its height when a turn starts), else on a line of their own. Checked
  live at 800, 1000, 1400, 2400 and 2700 points wide, ACP and API.
- Files: `crates/kognit-app/src/chat.rs`, `ARCHITECTURE.md`.

### History you can tell sessions apart in - commit: d887092
- After the teleport, Brad could not tell which History row was this
  conversation: three rows shared one title, times were UTC (01:22 for
  20:22), every session started from Kognit was titled "[Note from
  Kognit…", the list never refreshed, and clicking a Claude Code row
  while Copilot was set sent the session to Copilot ("Session … not
  found"). Then the resume opened a second copy beside the terminal one.
- Each Claude Code row now shows Claude Code's own title (`/rename`, else
  its generated one), the time in the local zone ("today 20:22",
  "yesterday 20:44"), the short id, and the last thing the user typed.
  Kognit's note and turns the user did not type are skipped. The list is
  re-read each time the menu opens. The open session is marked "open
  here"; one written to in the last two minutes that Kognit is not running
  is marked "⚠ open elsewhere?", with a tooltip about second copies.
- Picking a Claude Code session while another agent is set switches to
  Claude Code (installed adapter, else the registry's npx command), says
  so in the chat and saves it as the agent setting. Other agents' own
  `session/list` results get their own section, named for the agent.
- Kognit chats show local times too. New `timefmt.rs`; new dependency
  `chrono` (clock only). `AcpEvent::Ready` carries the session id and
  `AcpEvent::Sessions` the agent's name.
- Files: `crates/kognit-app/src/claude_sessions.rs`, `chat.rs`, `acp.rs`,
  `connect.rs`, `app.rs`, `timefmt.rs`, `main.rs`, `Cargo.toml`.

## 2026-11-07

### The review says what you decided - commit: e66cb02
- Each change's header now carries its decision in a glyph and a word:
  "● undecided", "✓ keep" / "✓ apply", "✗ revert" / "✗ skip", and a
  decided change dims a little. The finishing button is filled in the
  accent and named for what it does ("Finish: keep 1, revert 0"), since
  Accept and Reject only mark changes and that was easy to miss. Brad's
  note after Copilot's second edit.
- Files: `crates/kognit-app/src/review.rs`.

### Opening another folder clears finished Tasks rows and the Changes list - commit: 10b435a
- Seen in Copilot's first run: the Tasks pane still listed Claude Code's
  commands from the previous folder. Finished rows and the Changes list
  now go with the folder; running commands stay until they end.
- Files: `crates/kognit-app/src/app.rs`.

### The transcript names the agent that is speaking - commit: bb9f7dc
- Replies were headed "Claude" whatever the agent; with Copilot connected
  through Connect an assistant (the first non-Claude agent in Kognit),
  that read wrong. The speaker label, the input hint and the "changed n
  files" line now use the ACP agent's name, Claude on the API.
- Files: `crates/kognit-app/src/{chat,app}.rs`.

### The jumped-to line flashes - commit: 3a14927
- After a link, a Problems row or a Changes row jumps the editor to a
  line, that line carries a translucent accent band that fades over a
  second and a half, so the eye lands where the caret did.
- Files: `crates/kognit-app/src/editor.rs`.

### A project's own checker: kognit.toml, Run check, Godot and generic parsing - commit: 3cc0d81
- `kognit.toml` at the workspace root (committed) or `.kognit/kognit.toml`
  (personal, overrides) can name `[check] command = "..."`. It backs a
  **Run check** button in the Problems pane (a Tasks row, output in the
  Agent output tab) and the assistant's `get_diagnostics`, ahead of the
  cargo / tsc detection.
- The diagnostics parser also reads the common `file:line: level:
  message` shape and Godot's two-line `SCRIPT ERROR … at: (res://x.gd:12)`.
  The OFR agent's remaining wish from build 1.
- Files: `crates/kognit-app/src/{workspace,shell,bottom,app,doc_tools}.rs`,
  `docs/AGENT-GUIDE.md`, `README.md`.

### Header hints from the agent's own look at the window - commit: 53d331c
- The Mode picker shows a small "auto" tag when Settings' auto-approve is
  on, since Kognit then answers every question the mode asks with Allow.
- MCP tool rows read "egui: attach" instead of `mcp__egui__attach`, and
  the auto-approved line is quieter and uses the same name.
- The Mode and backend dropdowns have accessible names (hover text), so
  screen readers and the inspector can tell them apart. All from the
  Claude Code agent's first look at Kognit through the egui MCP server.
- Files: `crates/kognit-app/src/chat.rs`.

### Header options: no duplicate Mode, toggles carry their name - commit: a1d3324
- Claude Code lists its session mode among the config options too, so
  the header showed two Mode pickers; the option tagged "mode" is
  skipped. On/off options read "Fast mode: Off" instead of a bare "Off".
- Files: `crates/kognit-app/src/{acp,chat}.rs`.

### ACP agents' model and thinking choices in the chat header - commit: 376cad6
- On the API backend the header has model and effort pickers; over ACP it
  had only Mode. ACP agents expose their own options as "session config
  options" (a model select, a thinking level, booleans); Kognit now reads
  them at session start, shows each as a dropdown named after the option,
  sends a change between turns, and takes the agent's confirmed list
  back. The fake agent offers a model and a thinking toggle for the test.
  Brad's question on seeing the two headers side by side.
- Files: `crates/kognit-app/src/{acp,chat}.rs`, `tools/fake-acp-agent.py`.

### From the OFR agent's build 2: honest Tasks rows for the agent's own commands, session facts in the note - commit: abdc2b5
- The agent's own shell commands (Claude Code's Bash tool) showed as
  "agent command", 0.0s, exit 0: the row started and ended with the one
  output message that carried both. Each `execute` tool call now becomes
  a row under its title when the call appears, timed to its completion;
  output and an exit code attach when the adapter sends them, and a call
  that completes without one reads "done", not "exit 0".
- The Kognit note to an ACP agent ends with a "This session" block:
  workspace, whether `.kognit/memory.md` exists (and its contents when it
  does), whether the inspector port is open, and that build and test
  commands come from the project's own CLAUDE.md, not Kognit's `cargo`
  habits. The note also says the egui MCP server must be at user scope
  to be seen outside the Kognit repo, and asks for specific command
  titles.
- Changes pane: a run's header totals its lines ("6 files, +425 −6") and
  the L-number is a link too.
- Files: `crates/kognit-app/src/{app,chat,acp,tasks,changes}.rs`,
  `docs/AGENT-GUIDE.md`, `ROADMAP.md`.

### Line numbers; links and Problems rows scroll to their line; Diff works with auto-apply on - commit: fbfb0f9
- The editor paints line numbers in a gutter sized to the file.
- A `path:line` link, a Problems row or the Changes pane put the caret on
  the line but the view did not move (egui scrolls only to a caret the
  text box moved itself); the editor now scrolls the requested line to
  the middle on the next draw.
- Diff in the Changes pane showed nothing when "Auto-apply edits" was on,
  because every review auto-finished; a review the user asks for is shown
  regardless of that setting. All three from Brad's OFR session notes.
- Files: `crates/kognit-app/src/{editor,app,theme}.rs`.

### Connect an assistant: pick Claude or any ACP Registry agent in one window - commit: 862da87
- File ▸ Connect an assistant… (opens by itself on a first start with
  nothing configured; also from the chat's "no API key" label). Paste a
  Claude key, or pick an agent from the ACP Registry, the curated list of
  coding agents that speak the protocol (45 today: Claude Agent, Gemini
  CLI, Google Antigravity, Codex, GitHub Copilot, Qwen Code, Kilo, …).
  "Use" writes `npx -y <package> <args>` into the agent command, so it
  works wherever Node.js does, Windows included; agents shipped only as
  downloads get a Website button. A compiled-in snapshot covers offline
  starts; the live index is fetched in the background and cached.
- Signing in: an agent that answers "authentication required" is asked to
  authenticate with the first method it advertised, with a note in the
  chat, and the session is retried; that is how Gemini and Copilot log
  you in through a browser. The fake agent has an `--auth` mode for it.
- Files: `crates/kognit-app/src/{connect,acp,app,chat,config}.rs`,
  `assets/acp-registry.json`, `tools/fake-acp-agent.py`.

### Pictures in the chat are thumbnails; click to view full size - commit: 944a53c
- Screenshots the tool took, pictures you attached and images a reply
  names are drawn as thumbnails (at most 280 by 160) instead of filling
  the transcript. Clicking one opens it in a floating viewer sized to the
  window, scrollable beyond that, with the path and a Copy path button;
  Esc or the close button dismisses it. As VS Code does it.
- Files: `crates/kognit-app/src/chat.rs`.

### Review decisions and Settings are locked while an agent turn runs - commit: 6e8c6bf
- An agent that can drive the window through the inspector must not keep
  its own edits or flip auto-approve mid-turn, and neither should a stray
  click. While a turn runs the review pane's buttons are disabled with a
  note, and the Settings window does not open. The chat input and New
  chat were already disabled during a turn, so an agent cannot prompt
  itself. Brad's question after watching the OFR agent plan to use the
  inspector.
- Files: `crates/kognit-app/src/app.rs`, `docs/AGENT-GUIDE.md`.

### `path:line` in replies opens the editor there - commit: d19f061
- A mention like `src/ui/trade_panel.gd:505` (or `:505:12`) in a reply
  becomes a link when the file exists in the workspace; clicking it opens
  the file at that line. Inline-code mentions keep their backticks;
  fenced code blocks are left alone. Third item on the OFR agent's list.
- Files: `crates/kognit-app/src/{chat,app}.rs`, `docs/AGENT-GUIDE.md`.

### Settings ▸ Inspection: open the inspector port without the environment variable - commit: 8083b28
- A checkbox that does what `EGUI_INSPECTION=1` does: listen on
  127.0.0.1:5719 for egui-mcp. Turning it on takes effect at once (no
  restart); turning it off applies at the next start, since the listener
  thread lives for the process. The status bar shows "inspectable" while
  the port is open. Kognit now depends on `egui_inspection` directly for
  this, the same build eframe's feature uses.
- Files: `crates/kognit-app/src/{app,config}.rs`, `crates/kognit-app/Cargo.toml`.

### A Changes pane: the files the assistant touched, run by run - commit: 5d87393
- The second item on the OFR agent's list. After each turn the pane adds
  a run (time, who, n files) with one row per file: outcome glyph, name,
  `+added −removed`, the first changed line. Clicking a row opens the
  file at that line. The outcome fills in as you review: kept all,
  reverted all, a mix, or why a review was skipped. **Diff** shows the
  change again as a keep-or-revert review while the file still holds what
  the agent left. Ten runs are kept; Clear forgets them.
- The pane joins the bottom group; a saved layout gains it in place.
- Files: `crates/kognit-app/src/{changes,app,layout}.rs`, docs.

### A Tasks pane: every running command, with a clock and a Stop button - commit: 51dc996
- New pane (bottom group, next to Terminal) listing every command run under
  Kognit: the API assistant's tools (`run_command`, `run_tests`,
  `get_diagnostics`, git), an ACP agent's `terminal/create` commands, the
  commands an ACP agent runs in its own shell (mirrored, no Stop), and what
  each of the user's shell tabs has in the foreground (read from the PTY's
  process group and `/proc`). Each row: source, live elapsed time, state
  (running, exit code, timed out, stopped). Click a row for its output
  (streamed while it runs, with Copy); Stop kills a running one, Ctrl+C
  interrupts a shell's job, Show jumps to the Terminal tab.
- Stop and the timeout now kill the command's whole process group. Before,
  killing `sh` left the real command running as an orphan.
- The tool result of a stopped command ends with `[stopped by the user]`;
  the agent guide tells the model not to rerun it unasked.
- The status bar shows "● N commands running" (click to open the pane);
  palette: Show Tasks. A layout saved before this pane existed keeps its
  shape: the new pane joins the group holding the other bottom panes
  instead of the layout being reset.
- `tools/fake-claude.py --command "..."` picks the command its scripted
  turn runs, for testing slow commands. First item of the OFR agent's wish
  list.
- Files: `crates/kognit-app/src/tasks.rs` (new), `shell.rs`, `terminal.rs`,
  `layout.rs`, `app.rs`, `doc_tools.rs`, `chat.rs`, `palette.rs`,
  `Cargo.toml` (libc), docs.

### Any MCP agent can drive Kognit: egui_inspection on by request - commit: 05011a3, 04192db
- eframe's `inspection` feature is compiled in. Start Kognit with
  `EGUI_INSPECTION=1` and it listens on `127.0.0.1:5719` for egui's
  inspector protocol; the `egui-mcp` server (from the egui/Rerun team,
  `cargo install egui_mcp`) then lets Claude Code, Codex or any MCP client
  read Kognit's widget tree, click, type, scroll and take screenshots.
  Off unless the variable is set; loopback only. Verified end to end:
  attach, widget tree with labels and ids, typing into the chat box,
  clicking New chat, Ctrl+P, screenshots.
- `tools/egui-mcp-drive.py`: the same from a terminal (`widgets`, `click`,
  `type`, `key`, `shot`), a minimal MCP client over stdio. This is also a
  proper test harness: keyboard input never reached the window under the
  headless display, the inspector types directly.
- Files: `crates/kognit-app/Cargo.toml`, `tools/egui-mcp-drive.py`,
  `tools/agent-worktrees.sh`, `README.md`, `docs/AGENT-GUIDE.md`.

### The Editor tab comes forward when it is needed - commit: 717a86c
- With the Editor stacked behind another pane (Brad's first layout put it
  as a tab beside Chat), opening a file from the tree or the palette, or
  a review starting, now brings the Editor tab to the front.
- Files: `crates/kognit-app/src/app.rs`.

### UI overhaul phase 5: rearrangeable panes with two presets - commit: 9b4c21c
- Files, Editor, Chat, Terminal, Problems and Logs are now panes in an
  `egui_tiles` tree. Each has a tab bar that is its title and drag handle:
  drag to move, drop beside a pane to split, onto a tab bar to stack.
  The arrangement is saved on exit and restored on start.
- View ▸ Layout: **Code first** (the layout Kognit had, editor centred)
  and **Agent first** (chat centred, editor at the side), plus Reset. Also
  in the command palette. The Panels toggles hide and show panes as
  before; an emptied split hides with its panes.
- The bottom panel's own tab strip is gone: Terminal, Problems and Logs
  are three panes that start as a tab group under the editor. Errors
  still bring Problems forward.
- The chat header fits a narrow pane: History / New chat / Stop move to a
  second row under 620px instead of being pushed past the edge.
- Files: `crates/kognit-app/src/{layout,app,bottom,chat,config,palette}.rs`,
  `docs/UI-DESIGN.md`.

### From the first real agent session: catch every edit, say where you are - commit: 2506989
- An ACP agent that edits with sed or a script names no file, so Kognit
  showed no diff and the editor stayed on "untitled" through four edits.
  Now git is asked before and after each turn (`gitwatch.rs`): every file
  dirty afterwards that was not before, or whose text moved on, gets the
  keep-or-revert review, with git's copy as the "before" for files that
  were clean. Tool-call snapshots still win where they exist.
- A resumed Claude Code session never got the Kognit guide (the agent was
  started before the first prompt); it does now, so the agent knows what
  the user sees and that Kognit reviews its edits.
- Tool rows show how long a call took once it is over two seconds, live
  while it runs, so a five-minute suite reads differently from a grep.
- Replies that name an existing image file (`scratch/preview.png`) show
  the picture under the reply, up to four per message.
- Kognit says in the chat and the status line when it adds `.kognit/` to
  a repository's `.gitignore`, and the guide tells the agent that change
  is Kognit's; a careful agent used to stop and investigate it.
- The API turn cap is a setting (default 64, was 32): Settings ▸ Turn cap.
- Files: `crates/kognit-app/src/{gitwatch,app,chat,config,workspace}.rs`,
  `docs/AGENT-GUIDE.md`, `ROADMAP.md`.

### The Node K icon: window, title bar, desktop entry - commit: d214a9f
- Brad's icon set lives in `assets/icons/` (SVG master and size-specific
  drawings, nine PNG sizes, symbolic variant, generator scripts, design
  notes). Four of the pushed PNGs were WebP files with a .png name and five
  sizes were missing; all nine are re-rendered from the SVGs.
- The window carries the icon (taskbar, alt-tab) and declares app id
  `kognit`, which is how Wayland matches a window to `kognit.desktop`.
  The title bar shows the K at 18px left of the menus.
- `tools/install-desktop.sh`: release build to `~/.local/bin`, icons into
  the hicolor theme, desktop entry with the full binary path; no sudo.
- Files: `assets/icons/`, `crates/kognit-app/src/{main,app}.rs`,
  `tools/install-desktop.sh`, `.gitignore` (ignores the generated `dist/`).

### Plain Ctrl+V attaches a clipboard picture too - commit: 306f8c9
- Plain Ctrl+V did nothing: egui's window layer swallows it as a
  clipboard shortcut and raises a PasteImage event instead of a key press,
  so the chat now listens for that event. Ctrl+Shift+V (which egui passes
  through as a key) keeps working by reading the clipboard itself.
- Files: `crates/kognit-app/src/chat.rs`.

### Attach any picture, and stop re-sending old ones - commit: 13b4deb
- Pictures from other programs, e.g. a Spectacle shot of the app being
  built: Ctrl+V in the chat box with the picture on the clipboard, drag an
  image file onto the window ("Drop an image here to attach it"), or the
  paperclip button / "Chat: Attach Image File…" in the palette. PNG, JPEG,
  GIF, WebP and BMP are decoded, scaled to 1568px and saved as PNG under
  `.kognit/screenshots/` like a screenshot, so the rest is the same path.
- Token saving on the API backend: the whole history is re-sent every
  call and a picture costs ~1,500 tokens each time, so a picture now
  stays for the turn it was sent in and one follow-up, then becomes a
  short note in the history (the file name is kept in the message, and
  the transcript on screen still shows the picture). An Info line says
  when it happens. ACP agents keep their own history; nothing to prune.
- Files: `crates/kognit-app/src/{chat,screenshot,palette,app}.rs`.

### Screenshots: a `screenshot` tool for the model, a camera button for you - commit: 7bdb31c
- `screenshot()`: the API model photographs the Kognit window and gets the
  picture back as an image block in the tool result, so it can check a
  theme or layout it changed. Pure egui (`request_screenshot`), so it works
  on Wayland with no portal; only Kognit's own window is captured. The
  picture shows inline in the chat, and a PNG lands in
  `.kognit/screenshots/` (newest 20 kept). Scaled to 1568px on the long
  edge, the size Claude works at.
- Camera button beside Send (and "Chat: Attach Screenshot" in the palette):
  attach a screenshot of the window to your next message, with thumbnails
  you can remove. API: an image block before your text. ACP: an image block
  when the agent takes them (Claude Code does), else a note with the file
  path for the agent's own tools.
- Wire format: tool results can now be a list of blocks (text and image);
  saved chats with the old string shape still load.
- Files: `crates/kognit-app/src/{screenshot,doc_tools,chat,acp,palette,app}.rs`,
  `crates/kognit-ai/src/{types,tools,agent}.rs`, docs.

### Rosé Pine theme, from the two-agent theme round - commit: c2de3e0
- Both agents were given the same prompt ("add a Rosé Pine theme"). The
  API agent's version (branch `agent/theme`, commit 7a54840) is merged: it
  darkened Dawn's faint colours, which the ACP agent's (branch `agent/acp`,
  commit 7d8aa3f) kept as published, at 2.2:1 for strings. The two dark
  sides are the same bar one border shade. Credit to both; each also
  pointed out the contrast-check gap fixed above.
- A fifth shipped palette in View ▸ Theme ▸ Palette: Rosé Pine, with Main
  as the dark side and Dawn as the light side, plus full-colour syntax
  tokens for both (keywords pine, strings gold, types foam, functions rose,
  numbers iris).
- Dawn's gold, rose and muted are about 2:1 on its cream background, so the
  light `warn`, string, function and comment colours are darker shades of
  the same hues (3.2:1 or better). Main is used as published.
- Files: `assets/themes/rose-pine.toml`, `crates/kognit-app/src/theme.rs`.

### Stricter contrast check: status and syntax colours too - commit: 97be957
- `check_contrast` now also needs `ok`, `warn` and `err` at 3:1 on base
  and surface, and the six syntax colours at 3:1 on base. The ACP agent
  asked for this after its Rosé Pine Dawn passed the old check with gold
  strings at 2.2:1; the API agent spotted the same gap independently.
- The new rule caught two shipped themes: Nord's dark red was 2.5:1 on
  its surface (lifted a step), and Catppuccin Latte's green, yellow and
  peach were 2.3:1 to 3:1 (darker shades of the same hues).
- Files: `crates/kognit-app/src/theme.rs`, `assets/themes/{nord,catppuccin}.toml`.

### Flush fix from the agent round, and `kognit --check-theme` - commit: a44df8d
- Fixed: a file flushed to disk before one command was not flushed again
  after a further edit, so the next check still saw the old text (found by
  the API agent during the theme round). Kognit now remembers what it
  wrote and flushes again whenever the document differs from that.
- `kognit --check-theme <theme.toml>` prints every contrast ratio the app
  checks, for both sides and the syntax colours, and exits 1 on a failure.
  Both agents asked for a way to judge a theme without the GUI; the agent
  guide tells the assistant about it.
- Files: `crates/kognit-app/src/{doc_tools,theme,main}.rs`, `docs/AGENT-GUIDE.md`.

### View ▸ Panels toggles, remembered window size, and more vanishing-panel guards - commit: e38752c
- View ▸ Panels: Files (Ctrl+B), Chat (Ctrl+Shift+B) and the bottom Panel
  (Ctrl+`) each with a tick, plus Reset Layout, which forgets dragged
  panel sizes. Also in the command palette.
- The window is created no larger than the monitor (a frameless window
  could be, with its right-hand panels off screen) and its size and
  maximised state are remembered between runs.
- ACP tool rows show at most 90 characters of their title; a long command
  used to widen the chat panel.
- Files: `crates/kognit-app/src/{app,chat,config,main,palette}.rs`.

### Chat panel cannot vanish; long transcripts are windowed - commit: f43c9d0
- Reported once when loading a month-long Claude Code session: the chat
  panel disappeared. Two guards: the panel's width is now capped at 65% of
  the window (a right panel that grows past the edge looks gone), and the
  transcript's contents can no longer widen it (long code lines and URLs
  clip instead). Also, only the newest 300 entries are drawn, with a
  "Show earlier messages" button, and the whole-chat text for the copy menu
  is built only when a menu opens instead of every frame, which with
  thousands of turns was most of the frame time.
- Files: `crates/kognit-app/src/{chat,app}.rs`.

### UI overhaul phase 4: bottom panel with Terminal, Problems and Logs - commit: 929f718
- The terminal panel is now a bottom panel with three tabs. **Problems**
  holds the diagnostics from the last `get_diagnostics` and the failing
  tests from the last `run_tests` (at their panic location), each clickable
  to open the file at that line; errors bring the tab forward. **Logs**
  lists `.kognit/logs/`, follows the selected file as it grows (re-read on
  change, sticks to the bottom), and filters by substring. **Terminal** is
  unchanged. The active tab is remembered. View ▸ Show Panel, Ctrl+`.
- Files: `crates/kognit-app/src/{bottom,app,doc_tools,chat,config,palette,main}.rs`.

### Resume Claude Code sessions from the History menu - commit: 3bb1d04
- The History menu lists Claude Code's own sessions for the open folder
  (the `claude` CLI and the VS Code extension share one store under
  `~/.claude/projects/`). From the agent via ACP `session/list` when it is
  connected, else read from disk by `claude_sessions.rs`, which also
  reduces a transcript to turns for display.
- With the ACP backend, picking one starts the agent with `session/load`:
  the history replays into the chat (user turns included, a new
  `AcpEvent::UserText`) and the agent continues with full context. With
  the API backend the transcript is shown and the next message carries a
  recap. The fake agent lists and loads a session, covered by the
  round-trip test.
- Files: `crates/kognit-app/src/{claude_sessions,acp,chat,app,workspace,main}.rs`,
  `tools/fake-acp-agent.py`.

## 2026-11-06

### UI overhaul phase 3d: code colours from the theme, quiet by default - commits 929fd59, c79c24c
- Code is highlighted from the palette, so every theme colours code in
  its own colours, in the editor, the chat's code blocks and the Markdown
  preview. Two flavours in View ▸ Theme ▸ Code: **Quiet** (default:
  keywords and defined names bold in the text colour, using the bold
  JetBrains Mono now embedded; comments faded; strings in the accent;
  numbers in the warn hue; errors red) and **Full colour** (each token type
  in a colour from the palette's new `syntax` table, which shipped palettes
  set from their schemes and theme files may set; unset keys are derived).
- The editor runs syntect itself with the generated theme and caches the
  layout job until the text, language, theme or font size changes. The
  Markdown renderer gets the same mapping as a generated `.tmTheme`.
- Files: `crates/kognit-app/src/{code_theme,theme,editor,chat,app,fonts,config}.rs`,
  `assets/themes/*.toml`, `assets/fonts/JetBrainsMono-Bold.ttf` (now used).

### UI overhaul phase 3c: themes are data - commits ac43926, 68058b5
- `~/.config/kognit/theme.toml` (user) or `.kognit/theme.toml` (project,
  wins) override the built-in palettes: `[dark]` and `[light]` tables of
  `#rrggbb` colours, every key optional. The files are watched (mtime, once
  a second) and applied the moment they change, so the in-app assistant
  can write a project theme and the user sees it on accepting the review;
  the agent guide explains the keys. Settings ▸ Theme file shows which file
  is in use and can write the built-in colours out as a starting point.
- A contrast check (WCAG luminance ratios) warns in debug builds when a
  theme makes text, hover or active states hard to see; the built-ins
  are tested to pass.
- View ▸ Theme is a submenu: *Mode* (system / dark / light) and *Palette*
  (Kognit built-in; Nord, Catppuccin, Gruvbox and Tokyo Night, shipped as
  `assets/themes/*.toml` and tested against the contrast check; plus
  `theme.toml (user)` / `theme.toml (project)` when those files exist, and
  Automatic). The choice is saved as `theme_palette`.
- Files: `crates/kognit-app/src/{theme,app,config}.rs`, `assets/themes/`,
  `docs/AGENT-GUIDE.md`.

### UI overhaul phase 3b: command palette - commits 1122cb3, 4c142a5
- Ctrl+P opens a palette under the title bar that fuzzy-matches workspace
  files (characters in order; consecutive letters and word starts score
  higher; `dt` finds `doc_tools.rs`). `>` or Ctrl+Shift+P switches to
  commands: New, Open, Save, Save All, Close, Close Others, Close Saved,
  Next/Previous File, Find, Go to Line, Select All, Toggle Terminal, New
  Chat, Refresh Folder, Settings, Theme Dark/Light/System, Quit.
  Up/Down/Enter/Esc; click outside closes. The window title in the title
  bar is now a quiet box that opens the palette on click.
- Fixed after the first run: typing `>` into an open file list crashed
  (index out of bounds). The result list was built before the text box
  changed the query, so for the rest of that frame file indices were read
  as command indices. The list is now rebuilt right after the text box,
  tagged with the mode it was built for, and indexed defensively.
- Files: `crates/kognit-app/src/{palette,app,main}.rs`.

### UI overhaul phase 3a: Kognit's own title bar - commits ae6416a, bd02c59, 356229f, 550c430, 484121a
- The window is frameless by default and draws its own 36px title bar:
  menus left, "folder · file" in the middle, minimise / maximise / close
  right. The empty bar drags the window, double-click maximises, and the
  window edges and corners resize (cursor changes to match). Implemented
  with egui's viewport commands, which winit carries out on X11 and
  Wayland.
- Settings ▸ Window ▸ "Use the system title bar" restores decorations at
  once and is remembered (read in `main.rs` before the window is built).
- Fixed after the first KDE test: the centre title was a selectable label,
  which took the drag for text selection, so only the gap right of the
  View menu moved the window; and the resize strips lived in a foreground
  layer that egui never hit-tested because its area was empty. The label
  is now non-selectable and the strips are registered on the root ui at
  the end of the frame.
- Second KDE test: the right edge worked once, then the cursor and hover
  died until the next click. When the window manager runs a resize or
  move, the mouse release never reaches egui, which then believes a
  button is held and reports nothing as hovered. Kognit now resets egui's
  pointer state right after handing off a drag or resize, and judges the
  strips by pointer containment rather than hover. The border is 8px and
  corners 20px. Border diagnostics stay available at `RUST_LOG=kognit=debug`.
- Files: `crates/kognit-app/src/{app,config,main}.rs`.

### Preview tabs, pruning, and a foldable, resizable Open section - commits 73e407b, a4c6e87
- A single click in the folder tree opens a file as a preview (italic in
  the Open list); the next single click replaces it, so browsing does not
  pile up tabs. Double-click, middle-click, editing, saving, a review or
  the agent opening the file pins it. Previews are not restored next time.
- Row right-click menu and File menu: Keep open, Close, Close others,
  Close saved (dirty tabs always survive pruning).
- The Open section is a resizable top panel inside the side bar (drag its
  bottom edge; at most 60% of the bar) whose rows scroll, and clicking its
  title folds it to "OPEN (n)". The fold is remembered in settings.
- Files: `crates/kognit-app/src/{tabs,app,editor,file_tree,config}.rs`.

### UI overhaul phase 2: several open documents - commits 48357f6, 202e54d
- `tabs.rs`: the editor holds a list of open documents, each with its own
  undo stack, cursor and scroll position. The side bar gains an **Open**
  list above the folder tree (a vertical tab list: dot for unsaved, × to
  close, middle-click closes, the active row marked with an accent bar) and
  the editor's toolbar becomes a **header line**: file and git branch on the
  left, `Ln, Col`, language, Preview toggle and Save on the right, "Claude
  is editing" in accent while a run is on. Undo/Redo live in the Edit menu.
- Opening a file from the tree, a review, or the agent focuses its tab or
  adds one; the save-or-discard prompt between multi-file reviews is gone.
  Closing a dirty tab and quitting with dirty tabs ask instead. Ctrl+N,
  Ctrl+W, Ctrl+Tab / Ctrl+Shift+Tab, Ctrl+1..9. File ▸ Save All, Close File.
- The agent sees the other tabs' unsaved text (`open_buffers`), and ACP
  writes, native edits, renames and deletes update whichever tab holds the
  file. Open files are restored with the workspace.
- Code is set with a wider left margin and 1.35 line height.
- Files: `crates/kognit-app/src/{tabs,app,editor,file_tree,chat,doc_tools,config,theme,main}.rs`.

### UI overhaul phase 1: theme and spacing - commits 9e57229, b8ec187
- New `theme.rs`: one palette per theme built from layers (`base` for the
  editor and terminal, `surface` for side panels, `raised` for the menu,
  status bar, cards and inputs), a cyan accent for selection, focus and
  links, thin 1px borders instead of egui's two-tone separators, 4px widget
  and 6px window rounding, soft shadows, and roomier spacing. Every panel
  is edge to edge in its layer; the editor text sits directly on `base`
  with no box. Pane titles are small muted caps ("FILES", "CHAT"). Diff and
  tool-result colours come from the palette. Dark and light both covered;
  the View menu's theme choice still applies.
- `docs/UI-DESIGN.md` holds the plan for the remaining phases (tabs, title
  bar and command palette, bottom panel).
- Files: `crates/kognit-app/src/{theme,app,editor,chat,review,main}.rs`.

### A guide to Kognit for the assistant, on both backends - commit 1f8c724
- `docs/AGENT-GUIDE.md`: what Kognit is, how the review and approval flow
  works, the `.kognit/` folder, good habits, and a reference for every
  tool. Compiled into the binary. The API model gets the `common` and
  `api` sections in its system prompt (replacing the old one-paragraph
  summary); an ACP agent such as Claude Code, which has no system prompt
  from Kognit, gets `common` and `acp` at the top of its first prompt, so
  it learns that its edits are reviewed, where logs and memory live, and
  which Kognit tools it cannot call yet.
- README: the saved-conversations bullet was under Layout by mistake; moved
  to the feature list.
- Files: `docs/AGENT-GUIDE.md`, `crates/kognit-app/src/chat.rs`.

### Debug logging: run_command log_name/log_level and read_log - commit fbdeb62
- `run_command` takes `log_name`: the complete output is written to
  `.kognit/logs/<name>.log` as it arrives, each line prefixed with the
  seconds since the program started, with a header (command, cwd, start
  time, env) and a footer (exit code / timed out). Written during the run,
  so a hung program still leaves a full log. `log_level` sets `RUST_LOG` so
  Rust programs print their debug lines. The approval card shows both.
- New `read_log(name, filter, last, context)`: tail, or case-insensitive
  regex search with surrounding lines and `>` markers; no name lists the
  logs. No approval needed (reads only `.kognit/logs/`).
- Files: `crates/kognit-app/src/{shell,workspace,doc_tools,chat}.rs`.

### Partial output survives a command timeout - commits 467d531, 42b2213
- `run_shell` reads a command's output as it arrives instead of all at
  once when the command ends, so a command killed at the timeout returns
  what it printed first, then "(killed after Ns)". A command that exits but
  leaves a background child holding the pipe no longer blocks the tool: the
  pipes are drained for at most two seconds. Asked for by the ACP tester.
- Files: `crates/kognit-app/src/shell.rs`.

### `package` scope for get_diagnostics and run_tests - commit 02e18c4
- Both tools take an optional `package` (a crate name) and run `cargo check
  -p` / `cargo test -p` for just that crate, so the edit-check loop on a
  workspace stays fast. Names are validated (letters, digits, `-`, `_`)
  before they reach the shell. Asked for by both test agents.
- Files: `crates/kognit-app/src/{shell,doc_tools}.rs`.

### ACP session mode picker and a `git_commit` tool - commit 9b6cf41
- ACP: when the agent offers session modes (Claude Code: ask before edits,
  accept edits, plan, ...), a **Mode** dropdown appears in the chat header.
  Picking one sends `session/set_mode` between turns; the agent's
  confirmation (or a change it makes itself) shows as an info line. This
  replaces editing `~/.claude/settings.json` to control whether Claude Code
  asks before each edit. The fake agent offers two modes for testing.
- New tool `git_commit(message, paths)`: approval card with the message and
  file list; commits only the named paths (`git commit --only`), so files
  staged earlier stay out; refuses ignored files and secret-looking names
  (`key`, `token`, `.env`, `.pem`, ...); pending edits are flushed to disk
  first. Both test agents asked for this.
- Fixed: the command environment scrubber dropped `GIT_CONFIG_KEY_n`
  (because of "KEY") but kept its `VALUE` and `COUNT` partners, so git
  refused to run in CI-style environments that set them. `GIT_CONFIG_*`
  names are now left alone.
- Files: `crates/kognit-app/src/{acp,chat,doc_tools,app,shell}.rs`,
  `tools/fake-acp-agent.py`.

## 2026-11-05

### `.kognit/` is git-ignored automatically - commit 5f20bb1
- The first time Kognit writes into a workspace's `.kognit/` folder (a saved
  chat or a memory note), and the workspace is a git repository, it appends
  `.kognit/` to `.gitignore` unless a rule already covers the folder in some
  spelling. Saved chats contain code and file contents, so they should never
  land in a commit by accident. Kognit's own `.gitignore` now uses the same
  rule. Files: `crates/kognit-app/src/{workspace,chats}.rs`.

### Saved conversations, and a script for the two-agent experiment - commit b3ca6ac
- Chats are saved automatically to `.kognit/chats/<id>.json` in the
  workspace (or `~/.config/kognit/chats/` with no folder open) after every
  reply, on New chat and on exit. A **History** menu in the chat header
  lists them newest first with a delete button; picking one reloads it. API
  chats resume with their full message history; ACP chats, whose memory
  lives in the agent process, get a recap of the transcript in the next
  prompt. `.kognit/chats/` is in this repo's `.gitignore`.
- `tools/agent-worktrees.sh make|status|push|reset|remove`: the worktree
  setup for giving the API and ACP agents the same task on `agent/api` and
  `agent/acp` and comparing the results.
- Files: `crates/kognit-app/src/{chats,chat,app,workspace,main}.rs`,
  `tools/agent-worktrees.sh`.

### `run_tests`: structured test results for the AI - commits dc757f3, bd02093, 555ccda
- Built by two agents given the same prompt in separate worktrees: Claude
  (API backend) on `agent/api` (dc757f3) and Claude Code over ACP on
  `agent/acp` (348b056). The API branch is merged as the base: it tracks the
  test binary per failure, counts binaries that crash before their summary,
  keeps captured output, and wires the tool into the system prompt and chat.
  From the ACP branch: the refusal of a `filter` that starts with a dash (it
  would reach the test harness as a flag) and the ignored end-to-end test
  that builds a throwaway crate (`cargo test -p kognit-app -- --ignored
  run_tests_end_to_end`). Both branches stay in the repo for comparison.
- New tool `run_tests`: runs `cargo test --workspace --no-fail-fast` (with
  `-- <filter>` to run one test or module) behind the same approval card as
  `run_command`, pending edits flushed first. The model gets a summary
  instead of the raw log: passed / failed / ignored counts, and for each
  failing test its name, test binary, `file:line:col` and assertion message
  (plus captured output, capped). If nothing parses (a build error) or the
  run failed with no failing test (a crashed binary, a timeout), the last 40
  lines of the log are returned instead. A filter that matches nothing says so.
- `shell.rs`: `parse_cargo_test` for libtest's plain output (old and new
  panic formats, `should_panic`, binaries that crash before their summary),
  `run_shell_full` (no truncation, so the parser sees the whole log),
  `CommandResult::status`, `tail_lines`, `detect_test_runner`,
  `cargo_test_command`. Unit tests for all of them and for the report text.
- `get_diagnostics` now shows the "Wrote pending edits to disk first" note
  too, as `run_command` already did.
- The auto-approve setting's tooltip, the chat's tool summaries and the
  system prompt know about `run_tests`.
- Files: `crates/kognit-app/src/{shell,doc_tools,chat,app}.rs`.

### Commands see pending edits; search paging and brace globs; git ignored - commit d591dec
- `run_command` and `get_diagnostics` used to run against the disk while the
  model's edits were still waiting in the review, so a "no errors" result
  said nothing about the new code. Now the approval card lists the files
  with pending edits and approving writes them to disk first; the tool
  result starts with "Wrote pending edits to disk first: ...". Such files are
  reviewed afterwards in keep-or-revert mode, exactly like ACP edits, and
  their final text is written when the run ends. Declining writes nothing.
  New files land in folders that are created as needed.
- `search_files`: `{a,b}` globs, an `offset` for paging past the cap, a
  clear "No files match the glob" message, and "No matches in N files".
- `git_status` takes `ignored: true` to list ignored paths, so the model can
  confirm `key.txt` is ignored without a shell command.
- Memory notes are dated (`- 2026-11-05: ...`) so stale ones stand out.
- Roadmap: the wish lists from both test runs (structured test runner,
  language-server queries, background commands, multi-file review, exposing
  Kognit's tools to ACP agents over MCP, screenshots).
- Files: `crates/kognit-app/src/{doc_tools,workspace,app}.rs`.

### Tool fixes from the model's own test report - commit 0462829
- `search_files` now also searches buffers that are not on disk (files made
  with `open_file create: true`, the untitled document), as its description
  promised. `list_files` ends with a list of such unsaved buffers.
- `open_file("untitled")` returns to the untitled document, so the model can
  get back to the cursor's document; `insert_at_cursor`'s error names the
  exact call to make. Descriptions of `open_file`, `get_selection`,
  `insert_at_cursor` and `search_files` now say what really happens: open_file
  changes the document the tools act on, not the cursor, and the editor
  switches after the turn.
- Paths are normalised before the workspace check, so `../Kognit/src/x.rs`
  from a workspace called Kognit is accepted and `../other` still refused.
- `delete_file` on a missing file says "does not exist"; on a folder it says
  so and suggests `rmdir`.
- New: `edit_document` `replace_all`, `read_file` `start_line`/`end_line`
  (numbered lines), and a `forget` tool that removes memory notes.
- Files: `crates/kognit-app/src/{doc_tools,workspace}.rs`.

### Review edits Claude Code makes with its own tools; real clipboard - commit 8c037ea
- Claude Code's ACP adapter never calls Kognit's file or terminal methods: it
  reads, edits and runs commands itself, so its edits used to land on disk
  with no review. Now, when a tool call or permission request names files
  (`locations` or a diff), Kognit snapshots them before answering; when the
  turn ends it diffs the disk against the snapshots and opens the usual
  keep-or-revert review, reloading the file if it is the one open in the
  editor. Verified with `tools/fake-acp-agent.py --native`, which edits the
  file directly like Claude Code does.
- The "Connected to ..." line says what Kognit offered the agent and that
  native edits are still reviewed.
- Fixed: copy and paste between Kognit and other apps. eframe was built
  without its `clipboard` feature, so egui had only a private in-app
  clipboard; "Copy message", Ctrl+C in the chat and pasting from KDE into the
  chat box all silently did nothing (Edit > Paste in the editor worked
  because it reads arboard itself). Enabled `clipboard` and `links`.
- Files: `crates/kognit-app/Cargo.toml`, `crates/kognit-app/src/{acp,chat,app}.rs`,
  `tools/fake-acp-agent.py`.

### One "Agent output" tab for all mirrored command output - commit cbabd4c
- Output mirrored from commands the agent ran itself (Claude API tools and
  Claude Code's terminal-output extension) now all goes to the single
  "Agent output" tab, each command under a `$ command` header with its exit
  code. Real PTYs opened through ACP `terminal/create` keep their own tabs.
  Files: `crates/kognit-app/src/{app,terminal}.rs`.

### Copy chat messages, agent command output in the terminal, shell setting - commit 9f190ad
- Right-click any chat entry: "Copy message" or "Copy whole chat" (plain
  text, tool results included).
- Claude Code's adapter runs commands itself rather than through ACP
  `terminal/create`. Kognit now advertises its `_meta.terminal_output_delta`
  extension and streams each command's output and exit code into a log tab
  in the terminal panel, named after the command. (Read from the adapter's
  published source; verified by unit test, awaiting a live run.)
- Settings ▸ Terminal shell: fish, bash, zsh or a full path; blank uses
  `$SHELL`.
- Install script's PATH advice covers fish (`fish_add_path`).
- Files: `crates/kognit-app/src/{chat,acp,app,terminal,config}.rs`,
  `tools/install-deps-cachyos.sh`.

### ACP: find the agent binary outside PATH - commit 7fb5c0a
- Starting an ACP agent whose command was not on PATH failed with a bare
  "No such file or directory". Kognit now also looks in `~/.local/bin`,
  `~/.npm-global/bin`, nvm's per-version bin dirs, `~/.volta/bin`,
  `~/.bun/bin`, `/usr/local/bin` and `/opt/homebrew/bin`, uses the full path
  if found there, and otherwise explains what is missing and how to fix it.
  Files: `crates/kognit-app/src/{acp,chat}.rs`.
- Also: the log target is `kognit` (the binary name), not `kognit_app`;
  README and the default filter corrected (commit 72d5225).

### ACP terminal capability - commit 45e46d8
- Kognit now advertises `terminal: true` to ACP agents and serves
  `terminal/create`, `terminal/output`, `terminal/wait_for_exit`,
  `terminal/kill` and `terminal/release`. An agent's command runs in a PTY
  session in Kognit's terminal panel (a new tab, panel opens automatically),
  with a secret-scrubbed environment and a working directory inside the
  workspace. Output served back has escape codes stripped.
- Released terminals keep their tab so the user can read the output.
- `tools/fake-acp-agent.py` runs a command through the client terminal when
  offered; the round-trip test covers it end to end with real PTYs.
- Files: `crates/kognit-app/src/{acp,terminal,chat,app}.rs`, `tools/fake-acp-agent.py`.

### Built-in terminal - commit 6df378f
- Bottom panel with tabs (View ▸ Show Terminal, Ctrl+`): a real shell in
  the workspace folder via a pseudo-terminal (`portable-pty`), rendered
  from a VT100/xterm emulator (`vt100`) with 256 colours, bold, italics,
  underline, scrollback on the mouse wheel, and keyboard input mapped to
  terminal bytes (Ctrl+letter, arrows, Home/End, PageUp/Down, F1-F4).
- "Agent output" log tab: everything `run_command` and `get_diagnostics`
  run is mirrored there with its exit status, so the user sees what the
  model saw. Opens the panel automatically.
- Editor shortcuts (Ctrl+F etc.) are not stolen while the terminal has focus.
- `TermSession::command` runs an argv in a PTY with a scrubbed environment and
  keeps raw output; groundwork for the ACP terminal capability.
- Files: `crates/kognit-app/src/terminal.rs`, `app.rs`, `doc_tools.rs`,
  `chat.rs`, `config.rs`, `editor.rs`.

### Edit menu, find, go to line, context menu - commit 0cb97c8
- Edit menu: Undo, Redo, Cut, Copy, Paste, Select All, Find…, Go to Line…,
  Ask Claude about selection, with shortcut hints. The keyboard shortcuts
  themselves already worked inside the text widget; this makes them visible.
- Find bar (Ctrl+F, F3 / Shift+F3): case-insensitive by default, wraps,
  shows a match count, pre-fills from a single-line selection.
- Go to Line dialog (Ctrl+G).
- Right-click menu in the editor with the same operations.
- "Ask Claude about selection" pre-fills the chat box and turns on the
  attach-selection toggle.
- Paste from a menu reads the clipboard through `arboard`; copy uses egui.
- Files: `crates/kognit-app/src/{editor,app,chat}.rs`.

### ACP: honour line/limit on file reads - commit 7bdac45
- `fs/read_text_file` requests that ask for a window (`line`, `limit`) now
  get just those lines instead of the whole file. Verified against the real
  Claude Code adapter, which asks for windows. Files: `acp.rs`, `chat.rs`, `app.rs`.

### Agent Client Protocol backend - commit 9d5429c
- New backend: an external ACP agent (Claude Code via the
  `claude-agent-acp` adapter, Gemini CLI, or `tools/fake-acp-agent.py`)
  runs as a subprocess speaking JSON-RPC on stdio, using the official
  `agent-client-protocol` crate (v5, `process` feature). Picker in the chat
  header and in Settings (`backend`, `acp_command`).
- Kognit is the ACP *client*: it answers the agent's `fs/read_text_file`
  (editor text for the open file, disk otherwise, workspace-sandboxed),
  `fs/write_text_file` (written to disk and into the editor if open), and
  `session/request_permission` (shown on the usual approval card; "always
  allow" and auto-approve apply). Streamed text, thoughts, tool calls, and
  plans render in the transcript. Stop button cancels a turn.
- Files the agent wrote are reviewed after the turn in a new "applied" mode:
  hunks default to Accepted and rejecting reverts them (and saves).
- `tools/fake-acp-agent.py` for offline testing; an end-to-end test runs it.
- `tools/install-deps-cachyos.sh --acp` installs Node, Claude Code and the
  adapter.
- Files: `crates/kognit-app/src/{acp,chat,app,review,config}.rs`,
  `crates/kognit-ai/src/interact.rs`, `tools/`.

### Autonomy settings: auto-apply edits, auto-approve tools - commit b4de797
- New setting `auto_approve_tools` (default off, saved in config.toml):
  when on, approval cards for `run_command`, `get_diagnostics`,
  `rename_file` and `delete_file` are answered Allow automatically, with an
  "Auto-approved: ..." line in the transcript and an "auto-approve on"
  badge next to Send. `ask_user` questions still show.
- The existing `review_edits` setting is now presented as "Auto-apply
  edits (skip the diff review)" under an Autonomy heading in Settings.
- Settings window gains the API base URL row and the Autonomy rows, which an
  earlier patch had silently failed to add.
- Files: `crates/kognit-app/src/{config,chat,app}.rs`.

### Project instructions, memory, prompt caching - commit aea19d1
- `KOGNIT.md` (or `CLAUDE.md`, or `AGENTS.md`) in the workspace root is read
  into the system prompt on every send (capped at 16 KB).
- `remember` appends a note to `.kognit/memory.md`; `recall` reads it. The
  file is also included in the system prompt, so notes carry across
  conversations and sessions.
- The system prompt is sent with a `cache_control` breakpoint, so tools plus
  system prompt are cached between turns of a conversation.
- Files: `crates/kognit-app/src/{workspace,doc_tools,chat,app}.rs`,
  `crates/kognit-ai/src/anthropic.rs`.

### Model and effort pickers in the chat header - commit 2500873
- `Provider::list_models` (default empty) and the Claude implementation over
  `GET /v1/models`; fetched in the background when the provider is built and
  after Settings are saved.
- Chat header shows a model dropdown (live list, filtered to `claude-*`) and
  an effort dropdown. Changing either saves settings and rebuilds the
  provider; both are disabled while a run is in progress.
- Fake server answers `GET /v1/models`.
- Files: `crates/kognit-ai/src/{provider,anthropic,types}.rs`,
  `crates/kognit-app/src/{chat,app}.rs`, `tools/fake-claude.py`.

### Git tools, rename and delete - commit 162a2c5
- `git_status`, `git_diff` (optional path, staged), `git_log` (count, path):
  read-only, no approval, run through the shell runner.
- `rename_file` and `delete_file`: approval-gated; the editor follows a rename
  of the open file, a deleted open file becomes an untitled buffer with its
  text kept, and the file tree refreshes after any run that touched the disk
  (`FsEvent` in `doc_tools.rs`, applied in `app.rs`).
- `Document::save` creates missing parent folders; `Document::set_path`,
  `mark_dirty` added.
- Files: `crates/kognit-app/src/{doc_tools,shell,chat,app}.rs`,
  `crates/kognit-core/src/document.rs`.

### Commands with approval, diagnostics, ask_user - commit 304dc6e
- `ToolExecutor::execute` is now `async`, so a tool can wait on a subprocess
  or on the user without blocking the runtime.
- `kognit-ai/src/interact.rs`: request/reply channel for mid-run questions
  (approvals and clarifications). The chat panel shows a card with
  Allow/Deny or answer options; "Always allow this exact command this
  session" remembers approvals per command string.
- `run_command`: approval-gated `sh -c` in the workspace root, timeout
  (default 120s, max 600s), output head+tail capped, secrets stripped from
  the child's environment (`shell::is_secret_name`).
- `get_diagnostics`: runs `cargo check --message-format=short` or
  `npx tsc --noEmit --pretty false` (auto-detected, approval-gated) and
  returns `file:line:col: level: message` lines.
- `ask_user`: the model can pause and ask a question with optional options.
- Files: `crates/kognit-ai/src/{tools,interact,agent}.rs`,
  `crates/kognit-app/src/{shell,doc_tools,chat}.rs`.

### Search tool and selection awareness - commit 12391db
- `search_files` tool: regex search across the workspace (optional glob and
  case-insensitivity), results as `path:line: text`, capped per file and in
  total. Open documents are searched from their in-memory snapshot.
- Editor tracks the cursor and selection. New tools `get_selection` (what the
  user has highlighted, with line numbers) and `insert_at_cursor`.
- "Attach selection" toggle in the chat: when text is selected, it is sent
  along with the prompt, with its file and line range.
- Files: `crates/kognit-app/src/workspace.rs`, `doc_tools.rs`, `editor.rs`,
  `chat.rs`, `app.rs`.

## 2026-11-04

### Roadmap - commit 6b3bcf1
- `ROADMAP.md`: milestones, quick wins, AI tool backlog with safety rules.

### Embedded fonts - commits 234d1cc, 755152b, 7f675e8
- Noto Sans Symbols 2 embedded as a symbol fallback (234d1cc).
- JetBrains Mono Nerd Font, Regular and Bold committed by Brad (755152b) and
  the Nerd Font embedded as the code font (7f675e8). Disk search removed;
  `~/.config/kognit/fonts/` still adds fallbacks.
- Files: `crates/kognit-app/src/fonts.rs`, `assets/fonts/`.

### Workspace tools - commit 034465c
- `list_files`, `read_file`, `open_file` (with `create: true`). Paths are
  sandboxed to the workspace by `workspace::resolve_path`.
- Multi-file review queue: changed files reviewed one at a time.
- View menu theme entries; no empty "Claude" heading on tool-only turns.
- `tools/demo-workspace.sh`; fake server scripts a two-file edit.
- Files: `crates/kognit-app/src/workspace.rs`, `doc_tools.rs`, `app.rs`, `chat.rs`.

### Diff review - commit 59341e4
- `DiffReview` in `kognit-core/src/diff.rs` (hunks via the `similar` crate,
  partial application with `merged_text`).
- Review pane with Accept/Reject per hunk; applied as one undo step.
- Settings: `review_edits` toggle, `base_url`.
- `tools/fake-claude.py` offline API stand-in; `KOGNIT_DEV_PROMPT` dev hook.
- Files: `crates/kognit-core/src/diff.rs`, `crates/kognit-app/src/review.rs`.

### API key from file - commit 4cc3e13
- Key lookup order: Settings, `ANTHROPIC_API_KEY`, `./key.txt`,
  `~/.config/kognit/key.txt`. Key files ignored by git.
- Files: `.gitignore`, `crates/kognit-app/src/config.rs`.

### CachyOS install script - commit dc10d07
- `tools/install-deps-cachyos.sh`.

### Initial scaffold - commit c3b7a0f
- Workspace with `kognit-core` (Document, Edit, undo), `kognit-ai`
  (Provider trait, Claude SSE client, agent loop), `kognit-app` (egui UI:
  file tree, editor, Markdown preview, streaming chat, settings).
