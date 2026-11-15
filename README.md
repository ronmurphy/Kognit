# Kognit

A native desktop text and code editor with Claude built in. Written in Rust
with [egui](https://github.com/emilk/egui). Not a browser in a box.

Kognit is deliberately small. It is being built in the open as a learning
project: the code is commented for a reader who is new to Rust, and every
layer can be understood on its own.

New here, or forgot how something works? [docs/HOWTO.md](docs/HOWTO.md)
has short answers (open a project, switch between two, review changes,
use it from the phone). In the app it is **Help ▸ How to…**.

## What it does today

- Open a folder and browse it in a collapsible file tree. Right-click a
  file or folder for New file, New folder, Rename, Move to trash (with a
  yes first; it can be put back from the desktop's Trash), Copy path,
  Copy relative path, Open with the default program, Show in the file
  manager, Open a terminal here, and Add to .gitignore. Right-click the
  empty space below the tree for the same about the workspace folder.
- Edit files with syntax highlighting (Rust, JS, TS, Python, Markdown, TOML, JSON, HTML, CSS, and more),
  with an Edit menu, right-click menu (Cut, Copy, Paste, Select All, Ask
  Claude about the selection, and the look-ups: Look Up in the Web Pane
  and Who Uses This?), find (Ctrl+F), and go to line (Ctrl+G).
- Several files open at once. Open documents are listed at the top of the
  side bar (a vertical tab list, with a dot for unsaved changes); the header
  line above the text shows the file, the git branch, and the cursor
  position. A single click in the tree opens a file as a *preview* (shown
  in italics) that the next single click replaces, so looking around does
  not pile up tabs; double-click, middle-click, editing or saving keeps it.
  The list is a pane of its own, **Open**: it sits above Files and Git,
  stays in view when the sidebar shows Git, and can be dragged elsewhere
  like any pane (beside the editor, say). From eight open files on it
  has a filter box. **Close all** and **Close saved** buttons sit at its
  top (Close all asks once about unsaved files); right-click a row for
  Close, Close others, Close saved and Close all.
  **View ▸ Editor tabs** adds a tab strip along the top of the editor
  (off by default): a tab per open file, the same files and right-click
  menu, the unsaved ● on the tab, middle-click to close; the Open pane
  can stay or be hidden.
  Ctrl+N new, Ctrl+W close, Ctrl+Tab cycles, Ctrl+1..9 jumps. Open files
  come back with the folder next time.
- Preview Markdown, including images referenced relative to the file.
- Chat with Claude about the open document. Replies stream in as they are written.
  Your messages are in a bubble, the agent's are plain text under its
  name, and Kognit's own notes (an agent starting, a command you allowed,
  a review's results) are in a tinted card marked **Kognit**, with a
  stripe down its left side. Those notes are never sent to the agent, so
  they cost no tokens; **View ▸ Kognit's notes in chat** hides them.
- Let Claude edit the document through tools (`read_document`, `edit_document`,
  `write_document`), and work across the workspace with `search_files`,
  `list_files`, `read_file`, and `open_file`. Ask about any file by name;
  Claude will find it, switch the editor to it, and edit it there.
- Select text and ask about it: the selection goes along with your message
  (toggle under the chat box), and Claude can also ask for it with
  `get_selection` or add text at your cursor with `insert_at_cursor`.
- Conversations are saved automatically after every reply, per folder, in
  `.kognit/chats/`. When the folder is a git repository, Kognit quietly adds
  `.kognit/` to its `.gitignore` the first time it writes there, unless a
  rule already covers it. **History** in the chat header lists them; pick
  one to continue it. API chats come back with their full history, so
  Claude remembers everything. An ACP agent starts fresh, so the next
  message carries a recap: a short chat whole, a long one as your last
  five requests and how it ended, with the full transcript saved as
  `.kognit/chats/<id>.txt` for the agent to search when it needs
  something older. That keeps a resume quick and cheap however long the
  chat was.
- **Welcome** (File ▸ Welcome), a pane beside Editor and Web: Start
  links (New File, Open File, Open Folder, New Project, Clone
  Repository), your recent projects with when each was last open, how it
  began and its last chat's title, recent files, and Learn links (How
  to…, Commands, Settings, About). Its record is
  `~/.config/kognit/history.toml`. With **Show Welcome at start-up**
  ticked (on the pane, or Settings ▸ Appearance) Kognit starts there
  with no folder open; otherwise it resumes the last project.
- **File ▸ New Project…** makes a folder ready to work in: Empty, Rust,
  Web page, TypeScript, Python or Godot, each with its starting files, a
  `kognit.toml` whose Run button runs it, a README, a `TASKLIST.md`, a
  `.gitignore`, `AGENTS.md` (how to build and run it, and how Kognit
  works, for any agent) with a `CLAUDE.md` that imports it, and
  optionally `git init`. **No attribution** in the same dialog writes
  `attribution = false` to `kognit.toml` and Claude Code's own
  `.claude/settings.json` setting, tells every agent that the owner
  wants no AI credit, and makes `git_commit` refuse a message with an AI
  `Co-Authored-By:`, "Generated with" or session line. **File ▸ Clone
  Repository…** clones an address into a folder and opens it.
- One folder, one chat. A chat and its agent belong to the folder they
  ran in, so **File ▸ Open Folder** (or **Open Recent**, the last ten
  folders) saves the chat on screen, stops its agent, closes the saved
  tabs and brings up the new folder's own tabs and chat: those that were
  open when you last left that folder, the chat resumed as at start-up.
  A folder with no chat yet gets an empty one. **File ▸ Close Folder and
  Chat** does the same and leaves no folder open. Tabs with unsaved
  changes stay open, and Kognit asks first if the agent is still working
  or changed files still wait for review.
- Several Kognits at once, one per folder. Each folder keeps its own
  tabs and chat in its `.kognit/session.toml`, so `kognit ~/other-project`
  beside the Kognit you already have open brings that folder up as you
  left it, and neither window disturbs the other's. A restart returns to
  the window's own folder. Your preferences (theme, agent, layouts) are
  still one shared settings file: change them in one window at a time,
  since a window started earlier does not see the change until it
  restarts and writes its own copy back when it saves.
- A Tools menu for the project's own programs. A project names what its
  work needs ("Godot editor", "Run game", "Docs server"), each with its
  command, and they appear in **Tools** and in the command palette
  ("Tool: Run game"). One click starts a tool in the background, in the
  project folder, with a row in the Tasks pane to watch and stop it.
  **Tools ▸ Add a tool…** has a search over the programs installed on
  your computer to fill in the command. The agent sees the same list and
  can start a tool by name (after an approval card, unless approvals are
  off) or propose a new one (always a card), so "start the game" means
  the same command whoever says it. One tool can be the project's **Run
  button**: pick it in Tools ▸ Run button, and a ▶ appears beside the
  menus; **F5** starts it, and while it runs the button is a stop (■,
  **Shift+F5**). Whatever the project is written in,
  this is how Kognit fits it: nothing here is specific to one toolkit.
- A web server for web pages. In a folder with HTML in it, **Tools**
  has **Web server (built in)**: it serves the folder at
  `http://127.0.0.1:8000` (this computer only; the next port if that one
  is taken) and opens the page in the editor in the browser, or the
  folder's `index.html` (a folder without one gets a list of its files).
  **Live reload:** a page reloads by itself when a file it loaded
  changes on disk, whoever saved it. Pick it as the Run button for
  F5 / Shift+F5; while it runs, the address shows in the status bar
  (click it to open the page again). Files and folders starting with `.`
  (`.git`, `.env`) are never served. It serves files as they are: a
  TypeScript or bundled project (Vite, webpack) wants its own dev server,
  added as a tool (`npm run dev`).
- A code map for the agent. `code_map` answers in one call what
  otherwise takes a round of searches: who uses this function or type
  (files, counts, line numbers, the function each use is in), what a
  function calls in turn, what a file defines and which files it depends
  on, and which definitions nothing else mentions (suspects for dead
  code). It works by matching names across the project's code, with no
  compiler, for the languages the Outline knows (tried on real projects
  in Rust, GDScript, Kotlin, Visual Basic and JavaScript; between
  JavaScript modules it follows `import` and `export`), so it is quick and works on
  any of them, and it is approximate: same-named things are counted together and "unused" is
  something to check, not a verdict. Names a framework, an engine or a
  test runner calls for you (Godot's `_ready`, unittest's `setUp`,
  Django's `get_queryset`, Unity's `Update`, React's `componentDidMount`
  and the like) are not counted as unused. From a terminal:
  `kognit --code-map <folder> [unused | name <name> | file <path>]`.
- Exact answers from a language server, when the project names one.
  `go_to_definition` and `find_references` ask the same kind of program
  other editors use for this (rust-analyzer, typescript-language-server,
  pyright, gopls, clangd: any that speaks the Language Server Protocol),
  so the agent gets every use of *this* function, told apart from others
  with its name, and found through a trait or an alias. Kognit starts
  the server on the first question, after a card, waits until it has
  read the project, and keeps it running, so later questions take under
  a second. See `[language_servers]` below.
- `/exit` or `/quit` in the chat ends it, as in a terminal: the chat is
  saved, its agent stopped, the folder left open. No new agent starts
  until you type again, even with Remote Control on.
- Pick up where Claude Code left off. Sessions you had with the `claude`
  CLI or the VS Code extension in this folder appear in **History** too
  (they live under `~/.claude/projects/`). With the ACP backend, picking
  one loads it into Claude Code: the transcript replays into the chat and
  the agent continues with its full context, like `claude --resume`. With
  the API backend the transcript is shown and your next message carries a
  recap, since the API model has different tools. Each row shows Claude
  Code's own name for the session, when it was last used (in your time
  zone), its short id and the last thing you said in it, so copies of one
  conversation can be told apart. A session written to in the last two
  minutes is marked "open elsewhere?": it is probably running in a
  terminal, and resuming it here would start a second copy that cannot
  see the first. If another agent is set (Copilot, say), picking a Claude
  Code session switches the agent to Claude Code first; Connect an
  assistant switches back. Other agents that can store sessions get a
  list of their own above it.
- Bookmark the conversations worth going back to. Every History row has a
  ☆; a starred row moves to **★ Bookmarked** at the top of the menu, for
  Claude Code sessions and Kognit chats alike. Bookmarks are kept per
  folder in `.kognit/bookmarks.json`. A Kognit chat row is titled by the
  last thing you said in it, so several resumes of one conversation read
  differently, and shows who the chat was with, how many messages, and
  how it began; a chat that
  ran in a Claude Code session shows that session's short id, and its
  tooltip says that the Claude Code row with that id resumes it with the
  agent's full memory (the Kognit row reloads the transcript and gives a
  fresh agent a recap).
- Debug logging for whatever you are building: ask Claude to run your
  program with a log name and it saves the complete output, a timestamp on
  every line, under `.kognit/logs/`, even if the program hangs and has to be
  killed. `read_log` then tails or searches it (regex, with context), so
  the add-a-print, run, read loop stays inside the chat. A log level turns
  on a Rust program's `tracing`/`log` output (`RUST_LOG`).
- Background commands: `start_command` starts a dev server, a watcher or a
  long build that keeps running after the call returns (after a few
  seconds, with its first output). It is listed in the Tasks pane, where
  you can stop it, and its output is logged. `read_command_output` gives
  the agent what it printed since its last look; `stop_command` ends it.
  Starting one shows an approval card, as `run_command` does.
- Let Claude run commands, check the build and run the tests. `run_command`,
  `get_diagnostics` (cargo check, tsc, ESLint, or ruff and mypy for
  Python, parsed into file:line errors), `format_document` (the same
  formatter as Edit ▸ Format Document, the result reviewed like an edit) and
  `run_tests` (the project's tests, whatever it is written in, summarised
  as counts plus each failing test with its reason; a filter reruns one)
  each
  show an approval card with the exact command; nothing runs until you click
  Allow. If Claude has edits waiting, the card says so and approving writes
  them to disk first so the check covers them; you still review them after
  (reject reverts). Secrets are stripped from the command's environment.
  `ask_user` lets Claude pause and ask you a question instead of guessing.
  `screenshot` photographs the Kognit window and hands Claude the picture,
  so it can check a theme or a layout it changed; the picture shows in the
  chat and a PNG goes to `.kognit/screenshots/`. The camera button beside
  Send attaches a screenshot to your own message, on either backend. A
  picture of anything else, say a Spectacle shot of the program you are
  building, goes in three ways: Ctrl+V in the chat box with the picture on
  the clipboard, drag the file onto the window, or the paperclip button.
  Pictures are expensive to keep re-sending (the API gets the whole
  conversation every turn), so each one is sent with its own turn and the
  next, then replaced by a note naming the file. Click a picture in the
  chat to view it full size, with buttons to pass it on: **Copy picture**
  (paste it straight into another chat or a mail), **Save as…**, **Open**
  in the desktop's viewer, **Show in folder**, **Copy path**, and
  **100% / Fit**.
- The web, for the Claude API assistant (Claude Code brings its own):
  `web_search` (DuckDuckGo or crates.io) and `fetch_url` (a page as
  Markdown, the same reader as the Web pane). Documentation and code
  sites are read at once; any other site asks you first, since an address
  can carry data out. Addresses on your computer or local network are
  refused, redirects included.
- Git awareness: `git_status`, `git_diff`, `git_log`, `git_show` (a commit,
  or a file as it was) and `git_blame` (a line range) are read-only and
  need no approval. `git_commit` commits only the files it names, refuses
  ignored and secret-looking files, and shows you the message and file list
  before anything happens. `rename_file` and `delete_file` ask first, and the editor
  follows a rename of the open file.
- Project context: a `KOGNIT.md` (or `CLAUDE.md`) in the folder root is read
  into Claude's instructions, and Claude can keep notes between sessions in
  `.kognit/memory.md` with `remember`, `forget` and `recall`. The `.kognit/`
  folder is git-ignored automatically; remove that line if you would rather
  commit the memory file for your team.
- The **Memory** pane (beside Terminal, Tasks and Logs; View ▸ Memory goes
  straight to it) lists those notes
  with their date and age, and about how many tokens they add to every new
  conversation. Add a note, edit one (it takes today's date) or delete one
  (click ✕, then Delete); notes over 30 days old are marked, as worth a
  second look. Notes an agent writes appear as they land.
- The **To do** pane (View ▸ To do) is a checklist you and the agent
  share, kept as `TASKLIST.md` in the folder root: plain Markdown
  (`- [ ] item`, `- [x] done`, `##` headings to group), so it reads well on
  GitHub and you can commit it for a team. Add, tick, edit and delete items
  there, hide the done ones or clear them. Agents add and tick items with
  Kognit's `todo_add` and `todo_done` tools (shown here at once, with no
  review to go through), and every new conversation is told which items
  are open. While the agent is
  working the list is read-only, so your changes are not mistaken for the
  agent's in its review. Memory is what is true about the project; To do
  is what is still to be done.
- The **Git** pane, a tab beside Files (View ▸ Git, or Show Git in the
  palette), runs your system `git`: the branch with how far it is ahead of
  or behind its upstream, the staged files and the other changes (+ to
  stage, − to unstage, the undo icon twice to discard a file's unstaged
  changes), the diff of whichever file or commit you click, a message box
  and Commit, the last 30 commits, and Fetch, Pull (fast-forward only) and
  Push. Click the branch name for the branch menu: switch to another
  branch, track a remote one (`origin/x` becomes your `x`), or type a name
  to make a new branch here. Git carries uncommitted changes across a
  switch when they don't clash, and refuses (saying which files) when they
  do. When a merge, rebase, cherry-pick or revert stops on conflicts, a
  banner says so, with Abort (click twice) and, once the conflicts are
  resolved, Continue (a merge finishes with Commit, its message already
  filled in). Click a conflicted file (marked !) for Keep mine, Take
  theirs (either one takes that side's whole file and stages it), or Ask
  the agent, which writes a request in the chat box for you to send.
  Double-click a file to open it. Git runs in the background, so a
  slow push never stalls the window, and it never prompts: a push that
  needs a password reports git's message instead. While an agent works,
  the pane only reads, as the To do pane does. The file tree marks what
  git sees, even with the Git tab hidden: a changed file's name in the
  accent colour with **M**, a new one in green with **A** (staged) or
  **U** (not in git yet), a conflict in red with **!**, and a folder
  holding any of them in the same colour. Hover a mark for what it means.
- The **Web** pane, a tab beside the Editor (View ▸ Web), reads the web
  as text without a browser engine: pages are fetched and turned into
  Markdown, and links open in the pane (Ctrl+click or middle click sends
  one to your browser). Type an address, or words to search the web
  (DuckDuckGo) or crates.io (the menu beside the address). A crate's page
  is built from crates.io's API: description, the `Cargo.toml` line,
  docs.rs and repository links, downloads, versions and the README.
  A page's own search box (docs.rs's "Find crate", a wiki's search) is
  shown above the page: type in it and press Enter to search that site.
  docs.rs and other documentation read well; pages built by JavaScript,
  logins and other forms do not, and **Open in browser** hands those to
  your default browser. **Copy** puts the page on
  the clipboard as Markdown, ready to paste into the chat. Pictures are
  left out.
- Review Claude's changes as a diff before they land: accept or reject each
  hunk, then apply. Applied changes are one undo step. When several files
  changed, they are reviewed one at a time: the header says which file of
  how many is showing, and Finish brings up the next. **Accept all files**
  finishes the file on screen and every file still waiting, accepting
  what you have not decided (a change you rejected in the file on screen
  stays rejected); **Reject all files** rejects them all, and asks for a
  second click first.
  (Reviews can be turned off in Settings if you prefer edits to land
  immediately.)
- A bottom panel (View ▸ Show Panel, Ctrl+`) with three tabs. **Problems**
  lists the errors and warnings from Claude's last project check and the
  failing tests from its last test run; click one to jump to the file and
  line. It comes forward by itself when a check finds errors. **Logs** shows
  the debug logs under `.kognit/logs/` and follows the selected one as the
  program writes it, with a filter box. **Terminal** is below.
- A built-in terminal (the Terminal tab of that panel): a real shell in your
  workspace folder, an "Agent output" tab that mirrors every command Claude
  runs with its exit status, and, for ACP agents such as Claude Code, the
  commands they run appear as live tabs. The shell for new tabs is a setting;
  blank means `$SHELL`.
- Model and effort pickers in the chat header, fed from the live model list.
- A second backend: any Agent Client Protocol agent, such as Claude Code
  through its ACP adapter, running on your Claude subscription instead of API
  credits. Kognit stays the editor and the safety layer: the agent reads and
  writes files through Kognit, its permission requests show on the same
  approval card, and what it wrote is reviewable hunk by hunk afterwards.
- Autonomy is your call, in Settings ▸ Assistant and saved: "Auto-apply edits" skips the
  diff review, and "Auto-approve commands and file operations" skips the
  Allow/Deny cards. Both are off by default, and a badge shows when
  auto-approve is on.
- A Settings window with its pages listed down the left: Assistant (backend,
  agent command, thinking, autonomy, turn cap), Claude API (key, model,
  effort, output tokens, base URL), Remote (Remote Control, keeping the
  computer awake), Appearance (theme, title bar, fonts), Terminal (shell) and
  Advanced (inspection, where the file is). Changes show at once. Switches
  that act on the system (title bar, Remote Control, sleep, inspection) are
  saved as you flip them, without closing the window; Save keeps the rest.

### Themes

**View ▸ Theme** has three parts. *Mode* is dark, light or follow the system.
*Code* is how code is coloured: **Quiet** (the default) sets keywords and
names in bold, strings in the accent, comments faded and numbers in the
warn hue, so code reads like a page and colour is kept for what the AI is
doing; **Full colour** gives every token type its own colour. Both come
from the palette, in the editor, the chat's code blocks and the Markdown
preview alike, so a Nord theme colours code in Nord. A theme file can set
the full-colour tokens in a `[dark.syntax]` / `[light.syntax]` table
(`keyword`, `string`, `number`, `type`, `function`, `comment`); unset ones
are derived from the palette.
*Palette* is the colour set: Kognit's own, or Nord, Catppuccin, Gruvbox,
Tokyo Night and Rosé Pine, which ship as plain files under `assets/themes/`
(each with a dark and a light side). Themes are data: Settings ▸ Appearance ▸ **Create
theme.toml** writes the built-in colours to `~/.config/kognit/theme.toml`,
it then appears in the Palette list, and anything you change in it applies
the moment you save, no restart. A `[dark]` and a `[light]` table, twelve
`#rrggbb` keys, all optional, so a file can change only the accent. A
project can carry its own at `.kognit/theme.toml`, which also shows up in
the menu and wins in "Automatic", and that is a file Kognit's Claude can
write: ask it for a theme and accept the review. In debug builds a contrast
check warns when a theme makes text or hover states hard to see; the
shipped palettes are tested against it. `kognit --check-theme <file>` prints
the same ratios for any theme file and exits non-zero on a failure, so a
theme can be checked from a terminal or by an agent that cannot see the
window.

### Command palette

Ctrl+P opens a box under the title bar: type a few letters of a file name
and press Enter to open it (fuzzy: `dt` finds `doc_tools.rs`). Type `>`
first, or press Ctrl+Shift+P, to run a command by name instead: Save All,
Close Saved Files, Close All Files, Toggle Terminal, New Chat, Settings, Theme, and the
rest. Clicking the window title in the title bar opens it too.

### Indent guides

In code, a faint vertical line marks each level of indentation, so a
block can be followed down the page; the lines run through blank lines
inside a block and stop where it ends. Two-space and four-space (or tab)
indentation are told apart. **View ▸ Indent guides** turns them off.

### Minimap

**View ▸ Minimap** draws the whole file small in a strip at the right of
the editor, a thin bar per line, with a box over the part on screen;
click or drag in it to scroll. It is off by default because it takes
width from the text, and Kognit's editor shares the window with the chat.

### New code editor (folding)

The code editor is built on egui-pop's code editor (**View ▸ New code
editor**, on by default; untick it for the old one). Blocks fold: click the arrow by a line
number (or Ctrl+Shift+[ to fold and Ctrl+Shift+] to unfold where the
cursor is), and a folded block shows `…`. Matching brackets are marked,
and only the lines on screen are drawn, so long files stay quick. It
uses your theme's colours and Settings ▸ Code colours (Quiet without its
bold and italic: the new editor colours code but has no bold). It
completes as you type (Enter or Tab takes the choice, Ctrl+Space asks)
and shows what is under the pointer when it rests: from the project's
language server when one is running (Tools ▸ Start rust-analyzer, say; see
`[language_servers]` below), else from the words of the file. The
checker's problems are underlined, with the message on hover. **F12**
(or Ctrl+click) on a name goes to its definition, from the language
server when one is running, else by name from the code map; Alt+Left
comes back (F12 works in the old editor too). Find, Go
to line, the Ln/Col display, the selection (for "Attach selection" and
the agent) and the right-click menu work with it. The minimap does not
yet (the old editor has it), and Ctrl+Z inside it undoes in its own
history (Edit ▸ Undo is Kognit's).

### Outline

The **Outline** tab, beside Files and Git, lists what is in the open
document: functions and types for code (Rust, Python, GDScript,
JavaScript, TypeScript, C#, Java, C, C++, Visual Basic, Go, Kotlin,
Swift, PHP, Ruby, Lua, shell), headings for Markdown, tables for TOML,
indented as they nest. Click a row to go there; the row the cursor
is in is marked, and a filter box narrows the list. It reads the text
line by line (no compiler), so it is instant and works on unsaved text,
and may miss a definition written in an unusual way.

### Back and forward

A `path:line` link in the chat, a row in Problems or Changes, the palette
or Go to Line can take you far from where you were. **Alt+Left** goes
back to the place you left and **Alt+Right** forward again, like a web
browser; so do a mouse's side buttons, the two arrows at the left of the
editor's header line, and Edit ▸ Back / Forward. Only jumps are
remembered (up to fifty), not ordinary typing and scrolling.

### Look up (F1)

With the cursor on a word (or a short selection), **F1** searches the
web for it and shows the results in the Web pane, where pages read as
plain text. The file's language goes in front of the word (`retain` in
a `.rs` file is searched as "rust retain"), so the answer is about that
language. Also Edit ▸ Look Up in the Web Pane and the palette.

### Format (Ctrl+Shift+I, and on save)

**Edit ▸ Format Document** tidies the layout of the file in the editor
as one step that Undo takes back; **Edit ▸ Format on Save** (off by
default) does it each time you save. What formats a file, by its ending:

1. The project's own command, from `kognit.toml`:

   ```toml
   [format]
   py = "black -q -"
   "js,ts" = "prettier --stdin-filepath {file}"
   md = ""                 # empty: do not format these
   line_width = 100        # for the built-in formatter; also
                           # indent_width and quotes = "single"
   ```

   A command is a filter: it gets the text on its standard input and
   prints it formatted. `{file}` stands for the file's path. It runs in
   the project folder and has five seconds.
2. Kognit's built-in formatter for JavaScript, TypeScript, JSON and
   Markdown: dprint's formatters, compiled in, so there is nothing to
   install. Its style is close to Prettier's and not identical. It keeps
   the choices a file has already made (tabs or spaces and how many,
   single or double quotes, semicolons or none) and wraps at 80 columns
   unless the project says otherwise, so formatting existing code tidies
   it without restyling it. A project that uses Prettier should name
   Prettier as in the example, so everyone's files come out the same.
3. The language's usual formatter if it is installed: rustfmt (with the
   crate's edition), ruff or black, gofmt, gdformat, taplo, clang-format.

A formatter that fails (most often because the text does not parse yet)
never stops a save: the file is saved as it is and the status line says
why. Nothing is formatted while the agent's turn runs or a review is
open, and the agent's own edits are never reformatted by this.

### Notifications

When the agent's turn ends, or an approval card or a question is
waiting, and Kognit is not the window in front, the desktop shows a
notification ("Claude has finished", "Claude is waiting for you", with
the folder's name; another agent goes by its own name, as in the chat). A click on it brings Kognit forward, as far as the
desktop allows a program to do that. Nothing is shown while you are
using Kognit, for a request that "always allow" or auto-approve answers
by itself, or for a turn you started from your phone. Settings ▸
Notifications turns it off.

### Find in files (Ctrl+Shift+F)

The **Search** tab, in the bottom panel, finds text in every file of
the project: type, and a moment after you stop the matching lines are
listed by file, the matches picked out; a click opens the editor at the
line. Three switches (**Aa** case, **ab** whole words, **.\*** regular
expression) and an "In files" box (`src/`, `*.rs`, `!*.md`, with commas
between) narrow it. Ctrl+Shift+F shows the tab and looks for the
editor's selection, if there is one. It searches the files git tracks
or would track, so ignored folders (build output, `node_modules`) are
left out, as are files that are not text or are over 4 MB; a search
stops listing at 5,000 lines. It reads the files on disk, so text you
have typed and not saved is not in it, and after files change the list
is as it was until you press Enter or the refresh button.

### Code map (Shift+F12)

The **Code map** tab, in the bottom panel, is the project's code as
lists to click through. **Names** has every function and type, the most
used first; **Files** every code file; **Unused?** what nothing else
names (suspects for dead code, to check before removing anything). Pick
one and the right-hand side shows what is known: for a name, where it is
defined, each file that uses it with the lines as links, and what it
calls; for a file, the files it uses, the files that use it, and what it
defines. Names and files in there are links too, so one can walk from a
function to its callers to their files. **Shift+F12** in the editor
asks about the word at the cursor; a search box finds anything by name.

It is the same map the agent's `code_map` tool reads, kept in memory:
read in the background when a folder opens, and again only when a file
has changed. It matches names with no compiler (see the tool's notes
above), follows `import` and `export` between JavaScript modules (and
Node's `require`), ties files by Python's imports and those in `.vue`
and `.svelte` components, and leaves third-party folders out of the
lists unless searched for. The **Unused?** tab ends with the files
nothing imports: entry points, or files nobody needs any more.

### The window

Kognit draws its own title bar: the menus on the left, the folder and file
in the middle, minimise / maximise / close on the right. Drag the empty
part of the bar to move the window, double-click it to maximise, and drag
any window edge to resize. If your desktop handles windows better with its
own decorations (some tiling window managers do), turn on **Settings ▸
Appearance ▸ Use the system title bar**; it applies at once and is remembered.
The window size is remembered too, and is never larger than the screen.

**View ▸ Panels** lists the parts of the window with a tick each: Files
(Ctrl+B), Chat (Ctrl+Shift+B) and the bottom Panel (Ctrl+`); the editor is
always shown. **View ▸ Reset Layout** forgets dragged panel sizes if one has
ended up somewhere silly.

## Running it

You need a Rust toolchain (<https://rustup.rs>) and an Anthropic API key.

On CachyOS or any other Arch-based distro, `tools/install-deps-cachyos.sh`
installs rustup, the stable toolchain, and the system libraries egui and the
file dialogs need. Pass `--dev` to add rust-analyzer and the mold linker.

```bash
export ANTHROPIC_API_KEY=sk-ant-...
cargo run --release -p kognit-app -- /path/to/a/folder
```

The window is made of panes (Files, Editor, Chat, Terminal, Tasks,
Changes, Problems, Logs, Memory, To do, MCP, Usage, Code map, Search) you can rearrange: drag a pane by its tab, drop it beside
another pane to split or onto a tab bar to stack. View ▸ Layout has two
presets, **Code first** (editor in the middle) and **Agent first** (chat
in the middle), and Reset. The arrangement is remembered. To keep one of
your own, type a name in View ▸ Layout and press **Save layout**; it is
listed there under Saved, to come back to with a click (× forgets it).

**Tasks** lists every command running under Kognit: the assistant's
(`run_command`, tests, checks, git), an ACP agent's, and whatever your own
shell tabs have in the foreground, each with a live clock and, once done,
its exit code. A running one has a Stop button (Ctrl+C for your shells);
clicking a row shows its output. What is meant to keep running (a
language server, a background command, a project's server or game) is
listed apart at the top, under **Running in the background**, so it does
not get lost among commands that come and go. The status bar says "● 1
command running" whenever a command is, and "◆ 1 in the background" for
those; clicking either opens the pane.

**Usage.** With an ACP agent running, the status bar shows small bars:
how full its context window is ("ctx ▬▬ 62%"; near the limit Claude Code
compacts the conversation, summarising older turns), and Claude Code's
claude.ai plan limits ("5h", "7d", and any other once it is close).
Amber from 80%, red when used up. Hover for a card with each one in full:
the token counts, when each limit resets, and the session's cost at API
prices; click to open the **Usage** pane (a tab of the bottom panel). It
has the same card, and Claude Code's tokens on this computer for the
last 5 hours, the last 7 days and each day: replies, input, output, and
the prompt cache's writes and reads, counted from its transcripts in
`~/.claude/projects`.

**Problems** shows the last check's diagnostics, click one to jump to it.
The editor's header line says how many of them are in the open file ("2
errors, 1 warning"; a click shows the tab), and the tab's header has a
toggle per kind with its count, to hide the warnings and see only the
errors, say.
A project names its own checker in a committed `kognit.toml` at the root
(a personal `.kognit/kognit.toml` overrides it):

```toml
[check]
command = "godot --headless --check-only"
```

That command then backs the pane's **Run check** button and the
assistant's `get_diagnostics`. Without it Kognit finds the usual ones:
cargo; tsc (with a `tsconfig.json`) and ESLint (with its settings file and
eslint in `node_modules`), run together when both are there; ruff for a
Python project (from its `.venv` or installed), with mypy when the
project has settings for it.

The tests are named the same way:

```toml
[test]
command = "godot --headless -s tests/run_tests.gd"
filter = "godot --headless -s tools/run_one_test.gd -- {filter}"   # optional
timeout_secs = 1200                                                # optional
watch = ["^PROBLEM: "]                                             # optional
show = ["^player files untouched"]                                 # optional
```

`command` backs the pane's **Run tests** button and the assistant's
`run_tests`; `filter`, with `{filter}` where a test's name goes, is how
one test or group is run again; `timeout_secs` gives a long suite more
than the ten minutes a run gets otherwise (an hour at most); `watch`
lists lines of the output that must always be reported, as regular
expressions, for what a project's own runner prints when something is
wrong that is not a failing test; `show` lists lines that belong in
every run's summary, good or bad (what you read to trust a green run),
and are not problems. Without
`[test]`, Kognit uses the usual
command for what the folder holds: Cargo, Go, a `package.json` test
script, pytest. The failing tests land in Problems, each at the line its
failure points to when the output says, and the agent gets the counts and
the failures in place of the whole log. Kognit reads the marks test
runners share (pytest, Jest, Vitest, Node's own runner, Go, TAP, and
home-made ones that print `FAIL name`); when it can read no failing test
from a failed run, it shows the end of the log. `kognit --run-tests
<folder> [filter]` does the same from a terminal, for trying a project's
settings.

The same file can set environment variables for every command Kognit's
tools run in the project (`run_command`, `start_command`, `run_tests`,
the checker), so a rule like "tests never touch my real save files" does
not depend on anyone remembering it:

```toml
[env]
XDG_DATA_HOME = "${workspace}/.kognit/test-data/${run}"
```

`${workspace}` is the project folder; `${run}` is a new name for each
command, so every run can have a folder of its own. The approval card
shows the variables in front of the command. Names that look like
secrets are not set from here.

And it can list the project's tools for the Tools menu:

```toml
[tools]
"Godot editor" = "godot --editor --path ."
"Run game" = "godot --path ."
```

Kognit's own [`kognit.toml`](kognit.toml) is a working example: its
Tools menu installs a new build and starts and stops the test copy.

And it can name a language server per language, for the assistant's
`go_to_definition` and `find_references`, and for completion and hovers
in the new code editor:

```toml
[language_servers.rust]
command = "rust-analyzer"
extensions = ["rs"]

[language_servers.typescript]
command = "typescript-language-server"
args = ["--stdio"]
extensions = ["js", "jsx", "mjs", "ts", "tsx"]
```

The name after the dot is yours to choose; `extensions` says which files
the server is asked about. Any server that speaks the Language Server
Protocol over its standard input and output fits (`pyright-langserver
--stdio`, `gopls`, `clangd`); it has to be installed, Kognit does not
fetch it. Kognit starts the program itself, with no shell, in the
project folder, the first time the assistant asks about one of its
files, and asks you first on a card: a language server reads the whole
project and may run its build scripts. It then stays, with a row in the
Tasks pane and a Stop button, until Kognit closes, another folder is
opened, or fifteen minutes pass without a question. The **Tools**
menu has an item for each server named here (**Start rust-analyzer**),
to start it yourself (one click, as a project tool: the command is on
its hover; "rust-analyzer Running" once it is), for the new editor's
completion before the assistant has asked anything. Or tick **Settings
▸ Advanced ▸ Language servers** ("Start a project's language server when
one of its files is opened", off by default): opening a `.rs` file then
starts rust-analyzer. The first time, Kognit shows the command and asks
(**Start and remember** or **Not now**); the yes is kept in your own
settings, not the project, and Kognit asks again if the project's
command changes. Two more keys are
there for a server that needs them: `initialization_options` (a table
passed to the server as it starts) and `open_files = true` (show the
server every code file in the project, for one that otherwise only
knows the files it was shown; Kognit already does both as needed for
typescript-language-server).

**Godot (GDScript).** Godot's language server is inside the Godot
editor and listens on a network port (6005, Editor Settings ▸ Network ▸
Language Server) instead of being a program to start. Give the port:

```toml
[language_servers.gdscript]
port = 6005
extensions = ["gd"]
```

With the Godot editor open on the project, Kognit connects to it (Tools
▸ **Connect to gdscript (port 6005)**, or by itself with the setting
above: connecting runs nothing, so it does not ask). To have Kognit
start Godot without a window when the editor is not open, add `command
= "godot"` and `args = ["--headless", "--editor", "--path", ".",
"--lsp-port", "6005"]`; that is a program, so it asks first like any
other. Godot answers about the one project it has open: if that is
another one, Kognit says so. To try a project's settings from a
terminal: `kognit --references <folder> <file> <line> <name>` and
`kognit --definition ...`.
A line `run_tool = "Run game"` above the tables makes that tool the
Run button (F5) for everyone; Tools ▸ Run button sets your own choice.
Tools written here are the team's (the file is committed). The ones you
add from the menu, or the agent adds, go to `.kognit/tools.toml`, which
has the same table; move a line into `kognit.toml` to share it.
Output is parsed for cargo, tsc, ESLint, ruff, mypy, the common
`file:line: level:` shape and Godot's script errors.

A `path:line` in a reply (`src/main.rs:42`) is a link when the file
exists; click it and the editor opens there.

**Changes** lists the files the assistant touched, run by run: each with
its added and removed line counts, the line of the first change, and
what you decided in the review (kept, reverted, a mix, or still waiting).
Click a row to open the file at the change; **Diff** shows the review
again while the file still holds what the agent left.

To have Kognit in your application menu and taskbar with its icon (the
Node K, see `assets/icons/`), install it for your user, no sudo:

```bash
tools/install-desktop.sh
```

That builds a release binary into `~/.local/bin`, puts the icons in the
hicolor theme and writes `~/.local/share/applications/kognit.desktop`.
Run it again after pulling changes, then use **File ▸ Restart Kognit** (or
`Restart Kognit` in the command palette): Kognit quits as usual, asking
about unsaved files and about background commands that are still
running (closing Kognit stops them, with everything they started), and
starts the new build with the same folder, files, layout and chat. A
review that was open comes back too, with each change marked as you
left it; a file that has changed on disk since is left out of it. Any start reopens the chat that was open: a Claude Code
chat carries on in its own session with its full memory, an API chat from
its saved file. An ACP agent can restart Kognit too, with the
`restart_kognit` tool, when you ask it to (from your phone, say).

Kognit looks for the key in this order, so pick whichever is convenient:

1. The **File ▸ Settings** window (saved to `~/.config/kognit/config.toml`).
2. The `ANTHROPIC_API_KEY` environment variable.
3. A `key.txt` file in the directory you launch Kognit from (the repo root
   when using `cargo run`). It is in `.gitignore`.
4. `~/.config/kognit/key.txt`.

The key file is just the key on one line.

On Linux, the native file dialogs use the XDG desktop portal, which every
modern desktop (KDE, GNOME, etc.) provides.

### Fonts

JetBrains Mono Nerd Font (code and icons) and Noto Sans Symbols 2 (symbol
fallback) are embedded in the binary, so nothing needs installing. Fonts
dropped into `~/.config/kognit/fonts/` are added as extra fallbacks. See
`assets/fonts/README.md`.

### Using Claude Code through ACP

Install Node.js, Claude Code and the adapter (on CachyOS,
`./tools/install-deps-cachyos.sh --acp` does all three), log Claude Code in
once with `claude` and `/login`, then pick **ACP agent** in the chat header.
Settings holds the agent command, default `claude-agent-acp`. Kognit finds it
on PATH or in the usual npm install locations such as `~/.local/bin`; a full
path works too. Any other ACP agent works the same way;
`tools/fake-acp-agent.py` is a scripted one for trying the flow offline
(`--native` makes it edit files directly, as Claude Code does).

Claude Code edits and runs commands with its own tools rather than through
Kognit. Kognit still shows a keep-or-revert review of every file Claude Code
told it about after each turn, and mirrors command output into the terminal
panel's "Agent output" tab. Whether Claude Code asks before each edit is
decided by Claude Code's permission mode, which you can now switch from the
**Mode** dropdown in the chat header (ask first, accept edits, plan, and so
on; it takes effect between turns), and by Kognit's
auto-approve switch below the chat box: with auto-approve on, Kognit answers
every request itself and logs an "Auto-approved:" line instead of a card.
The card for a command shows the whole command (it scrolls when long) and,
in its heading, what the agent says the command is for.

Kognit also hands the agent its own tools, as an MCP server that lives
inside Kognit (localhost only, with a secret token only that agent gets).
Claude Code sees them as `mcp__kognit__run_command` and so on:
`run_command` runs in Kognit's terminal with a row in the Tasks pane you can
watch and stop, and an optional log for `read_log`; `start_command`,
`read_command_output` and `stop_command` do the same for servers and
watchers that run on in the background; `get_diagnostics` and
`run_tests` fill the Problems tab; `unsaved_files` shows the agent what
you have typed in the editor and not saved yet (its own file tools only
see the disk); `insert_at_cursor` puts text at your cursor as a proposal
you review when the turn ends; `git_status`, `git_diff`, `git_log`,
`git_show` and `git_blame` read the repository without asking;
`git_commit` commits only the files it names, after a card, and refuses
secrets; `git_fetch` says how far the branch is ahead of or behind its
remote, and `git_push` pushes it (never forced) after a card listing the
commits; `project_tools`, `run_project_tool`, `add_project_tool` and
`remove_project_tool` list, start and change the project's Tools menu;
`code_map` says who uses what across the project's code;
`go_to_definition` and `find_references` ask the project's language
server for the exact answer;
`get_selection`, `screenshot`
and the memory tools (`remember`, `forget`, `recall`) work as they do for
the built-in assistant. Commands still ask you first on the usual card. Nothing
to set up: an agent that can connect to MCP servers over HTTP gets them.
The **MCP** pane (View ▸ MCP, a tab in the bottom panel) shows what is
going on: whether the server is running, which agent connected, and every
call it makes, newest first, with its arguments, a clock while it runs,
how it ended and how long it took. Click a call to see the arguments and
the result the agent got back.

**Working from your phone.** Claude Code's Remote Control works inside
Kognit. Send `/remote-control` in the chat (with Claude Code as the
agent, signed in with your claude.ai subscription), or tick **Settings ▸
Remote ▸ Remote Control** to have Kognit send it as the first message of every
Claude Code chat, under a name you choose (blank means "Kognit: <folder>").
The reply is a link that opens the same conversation in the Claude app or
at claude.ai/code. While it is on, the status bar shows a phone and
"Remote Control"; click it for the link, a Copy button, a QR code to scan
with the phone, and Turn off. The palette has "Remote Control: Turn On"
or "…: Turn Off", whichever applies. With the setting on, Kognit starts
the agent at launch even with no chat to reopen, and again when you click
New chat, so you can reach it from the phone straight away. Messages you type there run on this
computer, with Kognit open:
- In Kognit's chat, the message shows with a phone icon, and the reply
  appears as it comes.
- Commands show in the Tasks pane, and files Claude changes wait in the
  review for when you are back.
- Claude Code's own permission prompts appear on your phone. Answer them
  there, and the card in Kognit closes by itself.
- Kognit's own tools that ask on a card (`run_command`, `git_commit`,
  `git_fetch`, `git_push` and the checks) can't be answered from the phone. During a phone turn they
  tell Claude to use its own Bash instead.
- `/remote-control off` disconnects. The computer has to stay awake:
  **Settings ▸ Remote ▸ Keep the computer awake while Kognit runs** stops
  it sleeping (the screen still locks). Closing a laptop's lid may still
  put it to sleep, by your desktop's power settings.
- Ask Claude to build or install a new Kognit and restart it: it calls
  `restart_kognit`, which works with the screen locked. The new Kognit
  reopens the chat and, with the setting on, turns Remote Control back on
  in a new session of the same name; pick that one in the Claude app.
- Each start of the agent (a new chat, a chat reopened, a restart) gets a
  new session in the Claude app: Claude Code's ACP adapter does not
  reattach the old one. When Kognit lets an agent go it turns Remote
  Control off first, so the old session is archived (claude.ai keeps it
  among your archived sessions) and the list keeps one per running chat.
  It won't restart while a file has unsaved changes in the editor.
- A locked screen is fine for chatting and editing. Kognit's window
  pauses while locked and catches up when you unlock. Meanwhile Kognit's
  card tools and screenshots answer at once that you're away, instead of
  waiting. Edits the agent made while it was locked are in the review when
  you unlock, as usual; if several turns ran meanwhile, their changes are
  reviewed together, with each file shown once (unless Kognit was
  restarted before you unlocked; then check `git diff`).
- While connected, the conversation is also stored on Anthropic's
  servers, as with any Remote Control session.

```bash
npm install -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp
```

### Just the Claude client, no GUI

```bash
ANTHROPIC_API_KEY=sk-ant-... cargo run -p kognit-ai --example ask -- "Say hi in five words"
```

## Layout

| Crate | What it is |
|---|---|
| `crates/kognit-core` | Document model: text, edits, undo/redo. No UI, no network. |
| `crates/kognit-ai` | `Provider` trait, Claude client (streaming over raw HTTP), agent loop, tool interface. |
| `crates/kognit-app` | The egui application: panels, chat, editor, settings. |

See [ARCHITECTURE.md](ARCHITECTURE.md) for how the pieces fit and why.

## Choosing an assistant

**File ▸ Connect an assistant…** (it opens by itself on a first start with
nothing configured) is the one place to pick what Kognit talks to:

- **Claude through the API**: paste a key. Paid per use.
- **Any agent from the ACP Registry**, the curated list of coding agents
  that speak the Agent Client Protocol: Claude Agent (your Claude Code
  login), Gemini CLI and Google Antigravity (a Google account), Codex,
  GitHub Copilot, Qwen Code, Kilo and some forty more. Most run through
  Node's `npx`, so one **Use** click sets them up on Linux, macOS or
  Windows; the first message downloads the agent, which can take a
  minute. Agents shipped only as downloads get a link to their site.

An agent's own options (its model, a thinking level, toggles) appear as
dropdowns in the chat header next to the Mode picker, when it offers any;
Claude Code and most registry agents do. Kognit remembers what you pick
there and sets it again whenever a session starts (after a restart, or
New chat), before Remote Control comes on, so the agent does not fall
back to its own default model.

Each agent signs you in its own way the first time; when it asks, Kognit
tells it to and says so in the chat, and a browser window or terminal
prompt appears. The list is refreshed from the registry when the window
opens and cached; a built-in copy covers a first start offline.

## Letting an agent drive Kognit (egui-mcp)

Kognit compiles in egui's inspection plugin. Tick **Settings ▸ Advanced ▸ Inspection**
and it listens on `127.0.0.1:5719` for an inspector from then on (a second
Kognit running beside it takes 5720, and so on; Settings shows the port,
and the agent is told it. Turning it on works at once; turning it off
applies at the next start), or start
it with the variable set for one run:

```bash
EGUI_INSPECTION=1 kognit
```

The status bar says "inspectable" while the port is open.

The `egui-mcp` server from the egui/Rerun team turns that into MCP tools
(widget tree, click, type, scroll, press keys, screenshot, resize), so
Claude Code, Codex or any other MCP client can operate the window:

```bash
cargo install egui_mcp
```

```bash
claude mcp add egui egui-mcp
```

Then tell the agent "attach to Kognit and look at the chat panel". The
same server works from a terminal through `tools/egui-mcp-drive.py`
(`widgets`, `click`, `type`, `key`, `shot`), which is how Kognit's own
headless checks type into it. Inspection is off unless the variable is
set, and binds to loopback only.

## Development

What the assistant knows about Kognit comes from
[docs/AGENT-GUIDE.md](docs/AGENT-GUIDE.md): the API model gets it in its
system prompt, and so does an ACP agent that takes one (Claude Code does);
any other agent gets it at the top of its first prompt. Edit that file
to change how the assistant behaves; it is compiled into the binary.

```bash
cargo test            # unit tests across all crates
cargo clippy          # lints
RUST_LOG=kognit=debug,kognit_ai=debug cargo run -p kognit-app   # verbose logging (app + Claude client)
```

### A test copy beside your Kognit

`tools/test-copy/run.sh` builds the debug binary and starts a second
Kognit inside a headless gamescope: invisible on the desktop, still drawing
while the screen is locked, with the egui inspector on port 5720 (yours
uses 5719). It has its own settings and a small scratch git workspace,
kept in `tools/test-copy/home` and `ws` (git-ignored, so they survive a
reboot), and starts with the fake ACP agent and Remote Control on.
`run.sh stop` stops it. An agent drives it with the egui MCP server.

### Two agents, same prompt

A way to get features built and reviewed: give Kognit's own agents the same
task in separate checkouts and compare. `tools/agent-worktrees.sh make`
creates `../Kognit-api` on branch `agent/api` and `../Kognit-acp` on
`agent/acp` (git worktrees: one repository, two folders). Open each in its
own Kognit, set one to the API backend and one to ACP, paste the same prompt
with the branch name filled in, and let them work. `status` shows what each
committed, `push` pushes both branches for review, `reset` returns a worktree
to `main`, `remove` deletes the folders. Branches stay for comparison. Best
done after a batch of improvements rather than after every change.

### Working on the UI without spending credits

`tools/fake-claude.py` is a stand-in for the Anthropic API that streams a
scripted conversation: two edits to the open document, an `open_file` of
`main.rs`, an edit there, and a closing message. The whole chat, tool, and
multi-file review pipeline runs for real with no network. Start it, then point
Kognit at it in **File ▸ Settings ▸ Claude API ▸ Base URL** (`http://127.0.0.1:8787`,
any key). `tools/demo-workspace.sh` creates a folder with the files the script
expects:

```bash
./tools/demo-workspace.sh
python3 tools/fake-claude.py
```

```bash
cargo run -p kognit-app -- demo-workspace/notes.md
```

`KOGNIT_DEV_PROMPT="some prompt" cargo run -p kognit-app -- notes.md` sends
that prompt as soon as the window opens, which is handy for scripted
screenshots and quick iteration.

## Roadmap

See [ROADMAP.md](ROADMAP.md): milestones, quick wins, and the backlog of
tools the AI should get (search, run commands with approval, git, diagnostics,
MCP, and more).

## License

MIT
