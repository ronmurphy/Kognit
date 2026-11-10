# To do

- [x] make a "restart Kognit" option in the File menu that exits and re-starts Kognit
- [ ] a MRU item, a blank Untitled Kognit tab shows basic instructions, this could be used to show recently opened files or folders. (File ▸ Open Recent now lists recent folders, from `recent_folders` in the settings; the start tab could show the same list.)
- [x] look in to using the git2 crate for a Kognit Git implementation, or use duct for native git
- [x] a `[tools]` table in `kognit.toml`: a project lists its own programs ("Godot editor", "Run game", a designer) and Kognit shows them in a Tools menu and the palette (see ROADMAP, "A GUI designer")
- [x] make a web browser panel for online searching
- [x] see how to enable /remote-control for the claude session as an option
- [x] File ▸ Restart reopens the chat that was open (resume its Claude Code session, or the saved API chat)
- [x] Remote Control in Settings (turn on with each new Claude Code session)
- [x] Remote Control in the palette (on/off), with a phone marker while it is on
- [x] add in a 'save layout' option in the view > layout menu, and restore it when it is clicke din the menu
- [x] possible settings ui layout overhaul, everything is just in one modal, not really organized.

## From the Godot screenshot (2026-11-10)

- [x] back and forward after a jump: buttons (and keys) that return to where the cursor was before a `path:line` link, a Problems or Changes row, or the palette moved it
- [x] a Run button: pin one project tool as the project's "Run", with play and stop in the title bar
- [x] docs for the word under the cursor: a key that sends it to the Web pane (docs.rs for Rust, a web search otherwise)
- [x] a problem count for the open file in the editor's header line, clicking through to the Problems tab
- [x] severity toggles with counts (errors, warnings, notes) in the Problems tab
- [x] the Open list as a pane of its own, so it can sit beside the editor (Godot style) or above the folder tree, and stays visible when the left pane shows Git; with a filter box
- [x] an outline under the Open list: functions for code, headings for Markdown
- [x] indent guides in the editor
- [ ] code folding (waits for Kognit's own text view: egui's TextEdit, which the editor is built on, cannot hide lines; the Outline pane covers finding your way meanwhile)
- [x] minimap (a maybe: it costs width)

## Code map (2026-11-10)

- [x] `code_map` for the agent: who uses a function or type, what a file depends on, what looks unused
- [ ] a Code map pane for the user: the same as clickable lists (pick a function, see its users; pick a file, see what it depends on; the suspects)
- [ ] a node graph of the files: a node per file, a line where one uses another's code, thicker for more uses
