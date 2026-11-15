# Kognit: how to

Short answers to "how do I…". Open this page any time from **Help ▸ How
to…**. The README has the full description of every feature.

## Folders and projects

### Open a project

**File ▸ Open Folder…**, or **File ▸ Open Recent** for one of the last
ten folders, or a project in the **Welcome** pane's Recent projects
(**File ▸ Welcome**). From a terminal: `kognit ~/my-project`.

Kognit brings back what was open in that folder the last time: its tabs
and its chat. A folder you open for the first time starts with an empty
chat.

### Start a new project

**File ▸ New Project…** (or New Project on the Welcome pane). Give it a
name, pick the folder to put it in, and a kind: Empty, Rust, Web page,
TypeScript, Python or Godot. Kognit makes the folder with its starting
files, a Run button that runs it, a README, a task list, notes for the
agent (`AGENTS.md` and `CLAUDE.md`), and a git repository if
**Start a git repository** is ticked. Then it opens it.

### Keep AI credit out of a project (No attribution)

Tick **No attribution** in New Project. Every agent is told that you
want no "Co-Authored-By: Claude", "Generated with…" or session lines,
Claude Code's own setting for them is turned off for the project, and
Kognit's commit tool refuses a message that has one. For a project you
already have, add `attribution = false` near the top of its
`kognit.toml`.

### Get a project from GitHub (Clone Repository)

**File ▸ Clone Repository…**: paste the address, pick the folder to put
it in, and Kognit clones it and opens it. A private repository needs
git to have your login already (Kognit cannot type a password for it).

### Pick up an old project (Welcome)

**File ▸ Welcome** shows your recent projects, newest first, with when
you last had each open, how it began and its last chat. Click one to
open it; × takes it off the list (the folder is not touched). Recent
files are on the right.

To start on Welcome instead of the last project, tick **Show Welcome
at start-up** at the bottom of the pane (or in **Settings ▸
Appearance**).

### Switch to another project

Open the other folder the same way. Kognit then:

1. saves the chat you were in and stops its agent,
2. closes the saved tabs (tabs with unsaved changes stay open),
3. brings up the other folder's own tabs and chat.

If the agent is still working, Kognit asks before it switches. A review
that is open is kept with the folder and comes back when you open the
folder again. Background commands keep running and stay listed in
**Tasks**.

To come back, use **File ▸ Open Recent** or the Welcome pane. Your chat
resumes by itself.

### Close a project

**File ▸ Close Folder and Chat**. The chat is kept and comes back when
you open the folder again.

### Work on two projects at once

Start a second Kognit on the other folder, from a terminal:

```
kognit ~/other-project
```

Each folder keeps its own tabs and chat, so the two windows do not
disturb each other, and a restart brings each window back to its own
folder.

Two things to remember:

- **One Kognit per folder.** Do not open the same folder in two windows.
- **Settings are shared.** Theme, agent, model and layouts are one file
  for all windows. Change settings in one window at a time; the other
  window picks them up after it restarts.

## The chat

### Continue an earlier conversation

Click **History** in the chat header and pick it. Sessions you had with
the `claude` program in this folder are listed too, and resume with the
agent's full memory. A star (☆) on a row bookmarks it to the top.

### Start a fresh conversation

Click **New chat** in the chat header.

### End a conversation

Type `/exit` (or `/quit`) in the chat, as in a terminal. The chat is
saved, its agent is stopped, and the folder stays open. **History**
brings the chat back; typing a message starts a new one.

### Choose the model or the mode

Use the dropdowns in the chat header. The **Mode** dropdown sets what
the agent must ask before doing (ask first, accept edits, plan). Your
picks are remembered and set again each time a session starts.

### See how much of the plan and the context is used

Look at the bars at the right of the status bar: **ctx** is how full
the agent's context window is, **5h** and **7d** are Claude Code's plan
limits. Hover them for the full card (when each resets, the session's
cost); click one to open the **Usage** pane.

### Send a picture from the chat to someone

Click the picture in the chat to open it full size, then **Copy
picture** and paste it into the other chat or mail. **Save as…** saves a
copy, **Show in folder** opens the file manager with it selected.

### Tell Kognit's notes from the agent's replies

Lines in a tinted card marked **Kognit** (with a coloured stripe down
the left) come from Kognit itself: "Connected to…", "Allowed: …", a
review's "applied 2, rejected 0". The agent did not write them and
never sees them, so they use no tokens. Your messages are the bubbles;
the agent's replies are the plain text under its name. To hide Kognit's
notes, untick **View ▸ Kognit's notes in chat** (or Ctrl+Shift+P,
"Kognit's notes").

### Let the agent work without asking each time

Pick a less strict mode in the **Mode** dropdown. To skip the diff
review as well, tick **Auto-apply edits** in **Settings ▸ Assistant**.

## Reviewing changes

When the agent has changed files, each file is shown as a diff.

1. Mark each change **Accept** or **Reject** (or use **Accept all** /
   **Reject all**).
2. Click **Finish**. Nothing is decided until you do.
3. If more files were changed, the next one appears. The line "Queued
   edits: file 1 of 3" says how many are left.

When more files are waiting, **Accept all files** finishes this one and
all of them at once: everything you have not decided is accepted, and
what you rejected in the file on screen stays rejected. **Reject all
files** turns every change down in this file and the rest; it asks you
to click a second time, since it undoes a whole run of work.

Rejected changes are put back as they were, and the agent is told which
ones.

A review is kept across a restart: the files still waiting come back,
with each change marked as you left it. A file that has changed on disk
in the meantime is left out (Kognit says so), since the review no longer
describes it.

## Away from the computer

### Use Kognit from your phone

Tick **Turn on Claude Code's Remote Control in each chat** in **Settings
▸ Remote**. Each chat then shows a link to continue it from claude.ai or
the Claude phone app. What the agent changes while you are away waits in
the review until you are back.

A reopened chat or a restart gets a new session of the same name in the
Claude app; pick the one that is online. Kognit archives the old one as it
lets the agent go, so it leaves the list.

### Know when the agent is done without watching it

While the agent works you can switch to another window. When its turn
ends, or it needs an approval or an answer from you, a desktop
notification says so; click it to bring Kognit back. Nothing is shown
while Kognit is the window you are using. To turn this off, untick
**Settings ▸ Notifications**.

### Keep it running while the screen is locked

Tick **Keep the computer awake while Kognit runs** in **Settings ▸
Remote** so the computer does not sleep. The screen still locks. While it is locked Kognit's window is
paused, but the agent keeps working; its changes are reviewed when you
unlock.

## Kognit itself

### Run a new build

After installing a new build, choose **File ▸ Restart Kognit**. It comes
back with the same folder, tabs and chat. Kognit asks first about
unsaved files, and about background commands that are still running:
closing Kognit stops them.

### Save a window layout

Arrange the panes, then **View ▸ Layout**: type a name and click **Save
layout**. Saved layouts are listed in the same menu.

### Read a web page or search

The **Web** tab beside the editor shows pages as plain text. A site's
own search box appears above the page. For sites that need a real
browser (Google's results, anything you log in to), click **Open in
browser**.

### Start a project's own programs (the Tools menu)

List the programs a project needs (its game, an editor, a server) once,
then start them with a click.

- **Tools ▸ Add a tool…**: give it a name and a command. Typing in
  **Find a program** searches what is installed on your computer; click
  a match to fill both fields, then adjust the command if needed.
- **Tools ▸ (the tool's name)** starts it. It runs in the project
  folder, in the background; the **Tasks** pane shows it and has a Stop
  button. Tools are also in the command palette as "Tool: …".
- **Tools ▸ Remove a tool** takes one out. **Edit the tools file**
  opens the list as text.
- **Tools ▸ Run button (F5)**: pick the tool you start most (the game,
  the app). A ▶ then sits beside the menus: click it or press **F5** to
  start that tool. While it runs the button is ■: click it or press
  **Shift+F5** to stop.

The agent can use the same tools: ask it to "start the game" and it runs
the project's tool, after asking you on a card (unless you turned
approvals off). It can also suggest adding a tool; that always asks.

Each project has its own list. Yours is kept in `.kognit/tools.toml`. To
share tools with everyone on the project, put them in a `[tools]` table
in `kognit.toml` instead.

### Look at a web page you are writing in the browser

In a folder with HTML files, open the page and choose **Tools ▸ Web
server (built in)**. Kognit serves the folder at
`http://127.0.0.1:8000` and opens the page in your browser; from then on
the page reloads by itself whenever you save. To do it with **F5**, pick
it in **Tools ▸ Run button (F5)**; **Shift+F5** or **Tools ▸ Stop the
web server** stops it. For a TypeScript project built with Vite or
similar, add its own dev server as a tool instead (**Tools ▸ Add a
tool…**, command `npm run dev`).

### Run a project's tests

Open the **Problems** tab and click **Run tests**. The failing tests are
listed there; click one to go to the line it failed on. The agent runs
the same thing when you ask it to run the tests.

Kognit knows the usual command for Rust (Cargo), Go, a `package.json`
test script and pytest. For anything else, or to choose your own, put it
in a file named `kognit.toml` in the project folder:

```toml
[test]
command = "pytest -q"
filter = "pytest -q -k {filter}"
```

`filter` is optional: it is the command for running only some tests,
with `{filter}` where the name goes. A run is stopped after ten minutes;
if your tests take longer, add `timeout_secs = 1200` (twenty minutes,
say; an hour at most). The same file can name the
project's checker for the **Run check** button, under `[check]`.
Without one, Run check finds cargo, TypeScript's tsc, ESLint (when the
project has its settings file and eslint installed), and ruff for
Python (plus mypy when the project sets it up).

### Tidy a file's layout (format it)

**Edit ▸ Format Document** (Ctrl+Shift+I) tidies the file in the editor:
spacing, indentation, line breaks. Ctrl+Z takes it back. To have it done
every time you save, tick **Edit ▸ Format on Save**.

JavaScript, TypeScript, JSON and Markdown are formatted by Kognit
itself, keeping what the file already does (tabs or spaces, single or
double quotes, semicolons or none). Rust, Python, Go, GDScript, TOML and
C are formatted by their usual program if you have it installed
(rustfmt, ruff or black, gofmt, gdformat, taplo, clang-format).

The assistant can do the same to a file (`format_document`), after
writing it; you review the change as you do its edits.

A project can choose its own formatter in `kognit.toml`, by file ending:

```toml
[format]
py = "black -q -"
"js,ts" = "prettier --stdin-filepath {file}"
md = ""
```

The command is given the text and must print it formatted; `{file}`
stands for the file's name. An empty command (`md = ""`) means "do not
format these".

### Let the agent look code up exactly (a language server)

The agent can ask "where is this defined?" and "where is this used?" of
a language server, the program other editors use for the same thing. It
is exact where the Code map goes by names. Install the server for your
language, then name it in `kognit.toml` in the project folder:

```toml
[language_servers.rust]
command = "rust-analyzer"
extensions = ["rs"]
```

For JavaScript and TypeScript: `command = "typescript-language-server"`,
`args = ["--stdio"]`, `extensions = ["js", "ts", "jsx", "tsx"]`. Python
(`pyright-langserver --stdio`), Go (`gopls`) and C (`clangd`) are named
the same way.

For Godot (GDScript) the server is inside the Godot editor, so give its
port instead of a command:

```toml
[language_servers.gdscript]
port = 6005
extensions = ["gd"]
```

Keep the project open in Godot; Kognit connects to it (Tools ▸
**Connect to gdscript**). To have Kognit start Godot without a window
when the editor is closed, add `command = "godot"` and `args =
["--headless", "--editor", "--path", ".", "--lsp-port", "6005"]`.

The first time the agent asks, a card asks you whether the server may
start; the first answer takes a while (the server reads the project).
After that it keeps running and answers at once. It has a row in the
**Tasks** tab, with **Stop**; it also stops by itself when you close
Kognit, open another folder, or fifteen minutes pass without a question.

### Get completions as you type

In the code editor (**View ▸ New code editor**, on by default), as you
type a name, a list of completions opens: arrows to choose, Enter or Tab to take one, Escape to
close it, Ctrl+Space to ask for it. Rest the pointer on a name to see
what it is. With nothing more, the list offers the words already in the
file. For real completions (methods after a `.`, a function's
signature), name a language server in `kognit.toml` (see above) and
pick it in the **Tools** menu (**Start rust-analyzer**, for one); it reads the project first
(a while, the first time). To have it start by itself whenever you open
one of its files, tick **Settings ▸ Advanced ▸ Language servers**; the
first time, Kognit shows the command and asks (**Start and remember**). Problems from the last check are underlined
in red and yellow; rest the pointer on one for its message.

### Give a project's commands their own settings

A project can ask for the same environment variables on every command
Kognit runs in it (tests, builds, the checker). Put them in a file named
`kognit.toml` in the project folder:

```toml
[env]
XDG_DATA_HOME = "${workspace}/.kognit/test-data/${run}"
```

`${workspace}` stands for the project folder and `${run}` for a name
that is new each time, so every run gets a folder of its own. The
approval card shows the variables in front of the command. This covers
commands run through Kognit's tools and the **Run check** button, not
ones the agent types into its own shell.

### Look something up

Put the cursor on a word in your code and press **F1** (or right-click
it, **Look Up in the Web Pane**). Kognit searches
the web for it, with the file's language in front ("rust retain"), and
shows the results in the **Web** tab. Click the **Editor** tab to return
to your file.

### Switch between open files

The **Open** pane lists every open file; click one to bring it to the
front (Ctrl+Tab cycles through them). With many files open, a filter box
appears above the list. The pane can be moved like any other: drag its
"Open" tab beside the editor, for instance, and save the arrangement in
**View ▸ Layout**. **View ▸ Open files** hides or shows it.

### Have tabs along the top of the editor

Tick **View ▸ Editor tabs**. Each open file gets a tab: click to show
it, middle-click or × to close it, right-click for Close others, Close
saved and Close all. A file with unsaved changes shows ● on its tab.
The Open pane lists the same files; hide it with **View ▸ Open files**
if the tabs are enough.

### Close all open files

Click **Close all** at the top of the **Open** pane (or **File ▸ Close
All Files**). If any have unsaved changes, it asks once: save them all,
close without saving, or cancel. **Close saved** closes only the files
with nothing unsaved. Right-click a file in the list for Close others.

### Fold blocks of code

An arrow by a line number folds the block under it (Ctrl+Shift+[ folds
where the cursor is, Ctrl+Shift+] unfolds); a folded block shows `…`.
This is the new code editor (**View ▸ New code editor**, on by
default). It has no minimap yet; untick it for the old editor, which
has one but does not fold.

### Find a function or a heading in a file

Click the **Outline** tab beside Files and Git. It lists the functions
and types of the file in the editor (or the headings of a Markdown
file). Click one to go to it; type in the filter box to narrow the list.

### Make, rename or delete a file

Right-click it in the **Files** pane (or the empty space below the tree,
for the workspace folder). **New file…** opens the new file; **Rename…**
keeps any open tab of it; **Move to trash…** asks first, and the file
can be put back from the desktop's Trash. The same menu copies a path,
opens a terminal in that folder, or adds the file to `.gitignore`.

### Find text in all the project's files

Press **Ctrl+Shift+F** (or Edit ▸ Find in Files). The **Search** tab
opens with the cursor in its box; if you had text selected in the
editor, it looks for that. Type, and the matching lines appear grouped
by file a moment after you stop. Click a line to open the editor there.

**Aa** makes upper and lower case count, **ab** finds whole words only,
and **.\*** reads what you typed as a regular expression. The second box
narrows the search to some files: `src/`, `*.rs`, or `!*.md` to leave
files out, with commas between several. Files that git ignores (build
output, downloaded packages) are not searched. Press Enter or the
refresh button to search again after files have changed.

### Go to where something is defined

Put the cursor on a name and press **F12** (or right-click it, **Go to
Definition**; in the new code editor, Ctrl+click it). Kognit opens the
file it is defined in and selects it there; **Alt+Left** (or the back
arrow) returns. With the project's language server running, the answer
is exact; without one, Kognit goes by the name, and the status line
says so (and how many there are, when several share it).

### See who uses a function, and what looks unused

Put the cursor on a function's or a type's name and press **Shift+F12**
(or right-click it, **Who Uses This?**).
The **Code map** tab (with Terminal, Problems and the others) shows where
it is defined, every file that uses it, and what it calls. Each line
number is a link that opens the editor there; click a name or a file to
look at that one next.

The tab's own search box finds any function, type or file in the
project. **Files** lists the code files: pick one to see which files it
uses and which use it. **Unused?** lists what nothing else names: these
are suspects, so check each before removing it. Kognit finds all of this
by matching names, with no compiler, so two things with one name can be
counted together.

### Get back to where you were

When a link in the chat, a problem or a change takes you to another
place, press **Alt+Left** to go back and **Alt+Right** to go forward
again. The two arrows at the left of the editor's header line do the
same, and so do the side buttons of a mouse.

### Find a command

**Ctrl+Shift+P** opens the command palette, which lists everything the
menus do. **Ctrl+P** opens a file by name.

## Where Kognit keeps things

- `~/.config/kognit/config.toml`: your settings, shared by all windows.
- `.kognit/` in each project folder (git-ignored):
  - `session.toml`: the tabs and chat that were open,
  - `tools.toml`: the project's tools you added (the Tools menu),
  - `chats/`: saved conversations,
  - `memory.md`: notes the assistant keeps about the project,
  - `logs/`: output of commands run with a log name.
- `TASKLIST.md` in the project folder: the shared to-do list.
- `kognit.toml` in the project folder (optional): the project's checker
  command, environment variables and shared tools.
