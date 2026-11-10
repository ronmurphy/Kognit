# Kognit UI overhaul: design

The plan for turning Kognit's working-but-plain window into the editor in
the mock-up (dark, layered, tabbed, a command palette in the title bar).
Written before the code so the order and the trade-offs are agreed first.

The blueprint it answers proposed four changes: a custom title bar, tabs,
spacing and dividers, and colour layering. All four are in. The order is
different, two things are added (a command palette and a bottom panel with
Problems and Logs), and the title bar is opt-out. Reasons below.

**Revision after a look around (Nov 6).** Rather than copy the Zed layout,
Kognit takes its look from Nicolas Rougier's "On the design of text
editors" and NANO Emacs, plus patterns from Rerun's `re_ui`:

- **No tab strip.** Open files are a list at the top of the side bar
  (vertical "tabs": screens are wider than tall, so the room is there).
  A **header line** above the text carries the primary information on the
  left (file, dirty dot, branch) and secondary on the right (position,
  language, what the AI is doing). The document model is the same as the
  tabs plan below; only the bar differs.
- **Colour belongs to the AI.** Code is set quietly; the accent marks only
  what Claude is touching: proposed hunks, approval cards, the file being
  edited, the working indicator. Six attention "faces" (default, strong,
  salient, popout, faded, critical) drive a quiet two-tone highlighting
  by weight, with full syntect colour as an option.
- **Margins and line spacing** like a page: a wide left margin, 1.3 line
  height.
- **Themes are data.** The palette moves to `~/.config/kognit/theme.toml`
  (built-in dark and light as the defaults), so a theme needs no rebuild
  and the assistant can write one on request. A debug-build contrast check
  warns when a theme makes a hover state invisible.
- **Rearrangeable panes** with `egui_tiles` later: users arrange, export and
  share layouts. A later layer on the same model.

Phases 3 and 4 stay as written; the theme file and faces join phase 3;
`egui_tiles` becomes phase 5.

## Order of work

Each phase ends with a working app, green tests and a commit, so `main` is
always usable. Work happens on the `ui-overhaul` branch and merges to
`main` after each phase.

1. **Theme and spacing** (small). Visible improvement for little risk, and
   everything after it is drawn in the new palette rather than restyled
   later.
2. **Tabs** (large). The structural change; everything else is cosmetic by
   comparison. Doing it second means the title bar and palette are built on
   the final document model.
3. **Title bar and command palette** (medium). Frameless window, drag and
   resize regions, window buttons, the search box that opens files and runs
   commands.
4. **Bottom panel** (medium). Terminal, Problems, Logs as tabs in one panel.

## 1. Theme and spacing

A `theme.rs` module owns every colour and spacing value: one `Palette` for
dark and one for light, applied to `egui::Visuals` and `Style` whenever the
resolved theme changes (the View menu keeps its System / Dark / Light
choice). No panel or widget sets its own colour; they read tokens.

Layers, dark palette:

| Token | Use | Dark |
|---|---|---|
| `base` | editor and terminal background, the deepest layer | `#161616` |
| `surface` | file tree, chat, bottom panel | `#1e1e1e` |
| `raised` | title bar, tab bar, cards, inputs | `#252525` |
| `hover` / `active` | hover and pressed widget fills | `#2c2c2c` / `#333333` |
| `border` | the 1px separators between panes | `#2a2a2a` |
| `accent` | active tab line, focus rings, selection, links | `#4fc1e9` |
| `text` / `muted` | normal and secondary text | `#e6e6e6` / `#9a9a9a` |
| `ok` / `warn` / `err` | status colours (diff, tool results) | green / amber / red |

Spacing: `item_spacing` 8→10, `button_padding` (4,1)→(10,5), window and
menu margins 6→10, `interact_size` height 18→24 so rows breathe. Corner
radius 4 on widgets, 6 on windows and the palette, 0 on panels (panels are
edge-to-edge). Separators are drawn as 1px `border` lines, not egui's
default two-tone stroke. The editor's `TextEdit` frame is removed so code
sits directly on `base` with a left gutter.

Light palette mirrors the same layers in reverse (base `#ffffff`, surface
`#f5f5f5`, raised `#ececec`, accent `#1a73e8`).

## 2. Tabs (done: `tabs.rs`, Open list, header line)

### Model

Today `KognitApp` has one `EditorPane`, and everything (agent context,
review queue, ACP writes, file tree clicks, the dirty-check dialog) assumes
it. The change:

```rust
struct Tabs { panes: Vec<EditorPane>, active: usize }
```

`EditorPane` already holds a `Document` with its own undo stack, caret,
find state and view mode, so a tab *is* an `EditorPane`. The app gets
`self.tabs.active()` / `active_mut()` where it used `self.editor`, and three
operations: `open(path)` (focus the tab that has it, else push one),
`close(i)` (save prompt if dirty, keep at least one tab, fix `active`), and
`find(path)`.

The one-document assumptions, and what each becomes:

- **Agent context** (`agent_context`): the active tab is "the document";
  unchanged in meaning. Other open tabs are offered to the model as
  "open buffers" so unsaved text in a background tab is seen by
  `read_file` and `search_files` (the snapshot overlay already supports
  this; it just needs every tab's text, not one).
- **Review queue**: `advance_review` opens each changed file; with tabs it
  switches to or opens a tab, with no "save or discard" prompt in between,
  which is the single biggest usability win of the whole phase. The review
  pane replaces the editor area for the active tab only.
- **ACP writes and native edits**: `acp_write` and `collect_native_edits`
  update the tab holding the file if any, not only the active one.
- **File tree click**: opens a tab, never replaces the current one; a
  second click on the same file focuses it.
- **Dirty handling**: closing a tab, closing the window (`on_exit` already
  exists; a close-request check is added) and opening a folder each ask per
  dirty tab. `File ▸ New` makes a new untitled tab.
- **Rename and delete events** (`apply_fs_events`): follow or close the
  affected tab.
- **Session**: each folder's `.kognit/session.toml` keeps its tabs and
  its chat, so both come back with the folder (at start-up and from File
  ▸ Open Folder), and two Kognits on two folders do not share them. The
  settings file keeps `last_workspace`, and `recent_folders` for File ▸
  Open Recent. Leaving a folder closes its
  saved tabs and its chat (File ▸ Close Folder and Chat leaves none open).

### Open list and header line (replaces the tab bar)

**Open list**: a pane of its own (`Pane::Open`; until 2026-11-10 a
section at the top of the Files pane), above Files and Git by default and
draggable like any pane, to sit beside the editor for instance. It stays
in view when the sidebar shows Git, and has its own View toggle. One row
per open document: name, dirty dot, close `×` on hover, the active row in `raised`
with an `accent` bar on its left edge. Middle-click closes. Ctrl+Tab /
Ctrl+Shift+Tab cycle, Ctrl+W closes, Ctrl+1..9 jump.

Two things keep the list from eating the side bar. **Preview tabs**: a
single click in the tree opens into one reusable preview slot (italic);
the next single click replaces it; double-click, middle-click, editing,
saving, a review or the agent asking for the file pins it. Plus **Close
others** / **Close saved** in the row menu and File menu. The rows
scroll inside the pane, whose height is the divider's to drag, and from
eight open documents on a **filter box** appears above them. Previews are
not restored on restart.

**Header line**: one row above the text in `raised`. Left: file name, dirty
dot, git branch. Right: `Ln 12, Col 4`, language, the Preview toggle for
Markdown, Save when dirty, and the AI indicator ("Claude is editing" in
accent while a run touches this file, "2 changes to review" when it is done).
The editor's own title row and buttons go away; Undo/Redo stay in the Edit
menu and on the keyboard.

## 3. Title bar and command palette

### Title bar (done)

`ViewportBuilder::with_decorations(false)` and a 36px top panel drawn in
`raised`: menus on the left (the same `MenuBar`), the palette box centred,
and minimise / maximise / close glyphs on the right. Empty areas of the bar
are a drag region (`ViewportCommand::StartDrag` on drag), a double-click
toggles maximise, and a 6px border around the whole window is a resize
region (`ViewportCommand::BeginResize`). egui 0.37 supports all of these
and winit implements them on Wayland and X11.

Opt-out: Settings ▸ "Use the system title bar" restores decorations. The
reason is practical: some compositors and tiling window managers behave
better with server-side decorations, and a frameless window has no shadow
or rounded corners on KDE Wayland. Default is the custom bar, as in the
mock-up.

### Outline pane (done: `outline.rs`)

A tab beside Files and Git: the open document's functions and types, or
its headings, indented as they nest; a filter box; the cursor's row
marked; click to jump. Movable like any pane (under the Open list is
Godot's arrangement).

### Search pane (done: `search_pane.rs`)

A tab in the bottom panel. One line of controls: the query, three small
switches (Aa, ab, .*), an "In files" box, and at the right the count
("342 lines in 28 files (0.01 s)") and a refresh button. Below, one
list: a row per file (name in bold, its count), under it a row per
matching line, the line number then the line in the small monospace
face with each match on the "active" colour. Rows never wrap. A click
on a line opens the editor there; on a file, at its first match.

### Code map pane (done: `codemap_pane.rs`)

A tab in the bottom panel. One line of controls: a search box, three
lists to choose from (Names, Files, "Unused? (n)"), and at the right how
much is mapped and a refresh button. Below, a list on the left (two
fifths of the width) and what the map knows about the picked row on the
right. Everything on the right that names a place is a link: a line
number opens the editor there, a name or a file becomes the pick. A
single click picks, a double click opens the definition. Shift+F12 in
the editor fills the search box with the word at the cursor and shows
its users. The bottom panel is where it goes because a link opens the
file above it, as a row of the Problems tab does, and the list stays in
view.

### Help menu (done)

**Help ▸ How to…** opens `docs/HOWTO.md` (compiled in, written beside the
settings so a tab can show it) as rendered Markdown; also a palette
command. **Help ▸ About Kognit** shows the version and the repository.

### Command palette (Ctrl+P, Ctrl+Shift+P) (done: `palette.rs`)

One floating box under the title bar: typing filters files in the
workspace (fuzzy, from `walk_files`, capped at 20k files); a leading `>`
filters commands (New, Open, Save, Save All, Close, Close Others, Close
Saved, Next/Previous File, Find, Go to Line, Select All, Toggle Terminal,
New Chat, Remote Control: Turn On/Off (only the one that applies), Refresh Folder, Settings, Theme, Restart Kognit, Quit). Up/Down/Enter/Esc, click
outside closes. Clicking the window title in the title bar opens it. The
fuzzy match is a small function here, no crate: characters in order,
bonus for consecutive matches and word starts, slight preference for
short names.

Follow-up: the menus still carry their own click handlers; `run_command`
is the single place a command happens, so the menus can be generated from
`COMMANDS` later and the two lists cannot drift.

## 4. Bottom panel (done: `bottom.rs`)

The terminal panel becomes a bottom panel with three tabs:

- **Terminal**: what exists now (shells, Agent output).
- **Problems**: the last `get_diagnostics` result as a list of
  `file:line:col level message`; clicking one opens the file in a tab at
  that line. Diagnostics are already parsed; this just keeps the last set in
  the app and draws it.
- **Logs**: the files under `.kognit/logs/`; selecting one follows it
  (re-read on change), with a filter box. The read side of the debug-log
  feature, for the user.

## 5. Rearrangeable panes (egui_tiles) (done: `layout.rs`)

Files, Git, Editor, Web, Chat, Terminal, Tasks, Changes, Problems, Logs, Memory, To do and MCP are panes in an
`egui_tiles` tree (0.18, built against egui 0.37). Every pane keeps a tab
bar, which is its title and its drag handle: drag a tab to move the pane,
drop it beside another pane to split, or onto a tab bar to stack. The
tree is data (layouts saved by name in View ▸ Layout are more of the same JSON, in `saved_layouts`): it is saved in Settings as JSON on exit and loaded on start,
falling back to a preset when it is missing or unparsable. A saved tree
from before a pane kind existed keeps its shape: the new pane is added to
the container holding the other bottom panes (the Tasks and Changes
panes arrived this way). Two presets ship, View ▸ Layout: **Code first** (Files | Editor
over the Terminal/Tasks/Problems/Logs group | Chat, the layout before
tiles) and **Agent first** (Files | Chat over the group | Editor).

What stays outside the tree: the title bar and menus, the status line,
the command palette, dialogs. The review pane replaces the editor's
content inside the Editor pane. The View ▸ Panels toggles hide and show
panes; a container whose panes are all hidden hides too. A new panel is
one more `Pane` variant plus its body in `KognitApp::draw_pane`.

Rules learned: preset shares stay near 1.0 per child, because a dropped
pane arrives with share 1.0; the chat header has to fit a narrow pane, so
it wraps its buttons onto a second row under 620px. Per-workspace layouts
and exporting a layout as a file are still to do.

## 6. Settings window (done: `app/settings_ui.rs`)

One resizable window instead of one long form. Pages are listed down the
left (Assistant, Claude API, Remote Control, Appearance, Terminal,
Advanced), each with a heading, a line saying what it is for, and its
settings in a two-column grid (name, control) that scrolls on its own.
Switches take effect and are saved as they change; Save, at the bottom,
also closes the window and rebuilds the provider. The window is built
from panels (bottom for Save, left for the page list, central for the
page), because a plain layout grew taller than the screen and hid Save.
Idle checkboxes are drawn on the darker field colour: in this theme the
window's fill and an idle widget's fill were the same, so an empty
checkbox was invisible.

## 7. Git and Web panes (done: `git_pane.rs`, `web_pane.rs`)

- **Git** is a tab beside Files and shows and hides with the sidebar.
  Top to bottom: the branch name (a menu: switch, track a remote branch,
  make a new one) with ahead/behind counts and Fetch, Pull, Push; the
  last command's one-line report (all of git's text on hover); a banner
  while a merge, rebase, cherry-pick or revert waits (Continue, Abort);
  the message box and Commit; Staged and Changes lists (a coloured
  letter, the path, + / − / undo buttons); the selected file's or
  commit's diff, with Keep mine / Take theirs / Ask the agent above a
  conflicted file's; History, folded. The file tree shows the same status
  as coloured names with a small letter (M, A, U, !).
- **Web** is a tab beside the Editor. A row of Back, Forward, Reload, a
  Web/Crates choice and the address box (which takes words to search);
  under it the page's title with Open in browser and Copy, and one row
  per search box the page has (a text box and Search); then the page as
  Markdown. Links open in the pane; Ctrl+click goes to the browser.
- Icons come from Font Awesome code points in the embedded Nerd Font
  (refresh, undo, branch, arrows, tick, warning): the arrow characters
  ↻ and ↶ have no glyph in the bundled fonts and showed as boxes.

## Not in this overhaul

- A rope-based text view with virtual scrolling (milestone 8). The stock
  `TextEdit` is kept; large files stay slow.
- Split panes. Tabs first; splits are a later layer on the same model.
- Icons in the file tree beyond folder/file glyphs; an icon font per file
  type can come with a theme pass later.
