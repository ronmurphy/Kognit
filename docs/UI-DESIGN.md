# Kognit UI overhaul: design

The plan for turning Kognit's working-but-plain window into the editor in
the mock-up (dark, layered, tabbed, a command palette in the title bar).
Written before the code so the order and the trade-offs are agreed first.

The blueprint it answers proposed four changes: a custom title bar, tabs,
spacing and dividers, and colour layering. All four are in. The order is
different, two things are added (a command palette and a bottom panel with
Problems and Logs), and the title bar is opt-out. Reasons below.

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

## 2. Tabs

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
- **Settings**: `last_workspace` gains `open_files` so tabs come back on
  the next start.

### Tab bar

A row above the editor: for each tab, its file name, a dirty dot, a close
`×` on hover, the active tab drawn in `raised` with a 2px `accent` line at
the bottom. Middle-click closes. Ctrl+Tab / Ctrl+Shift+Tab cycle,
Ctrl+W closes, Ctrl+1..9 jump. Overflow scrolls horizontally; the row never
wraps.

## 3. Title bar and command palette

### Title bar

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

### Command palette (Ctrl+P, Ctrl+Shift+P)

One floating window with a text box: typing filters files in the workspace
(fuzzy, from `walk_files`, capped); a leading `>` filters commands (Save,
Save All, Close Tab, Toggle Terminal, New Chat, Settings, Go to Line,
Find, Reload Folder, Switch Theme, ...). Up/Down/Enter/Esc. Commands are a
`Vec<Command { name, shortcut, run }>` so the menus and the palette share
one list, which also means every menu item becomes reachable by keyboard.

## 4. Bottom panel

The terminal panel becomes a bottom panel with three tabs:

- **Terminal**: what exists now (shells, Agent output).
- **Problems**: the last `get_diagnostics` result as a list of
  `file:line:col level message`; clicking one opens the file in a tab at
  that line. Diagnostics are already parsed; this just keeps the last set in
  the app and draws it.
- **Logs**: the files under `.kognit/logs/`; selecting one follows it
  (re-read on change), with a filter box. The read side of the debug-log
  feature, for the user.

## Not in this overhaul

- A rope-based text view with virtual scrolling (milestone 8). The stock
  `TextEdit` is kept; large files stay slow.
- Split panes. Tabs first; splits are a later layer on the same model.
- Icons in the file tree beyond folder/file glyphs; an icon font per file
  type can come with a theme pass later.
