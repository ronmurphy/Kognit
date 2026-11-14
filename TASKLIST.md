# To do

Finished items are taken off this list; `CHANGELOG.md` keeps what was done and when.

## Next (agreed 2026-11-10)

- [ ] Brad: file the Remote Control issue at https://github.com/agentclientprotocol/claude-agent-acp/issues/new (title and text in `docs/issues/claude-agent-acp-remote-control-reattach.md`)

## Later

- [ ] language servers, what is left: GDScript (Godot's server is inside the editor and listens on a network port, so `lsp.rs` needs a second way to connect beside starting a program); a try with pyright, gopls and clangd, none of which is installed here; rename; the user's own go-to-definition in the editor (F12) from the same servers
- [x] `code_map`: the names a language or framework calls for you, read from their documentation (Python's special methods, Django and Flask, Vue's and Svelte's lifecycle hooks, React's class methods, Godot's callbacks, test runners), so they stop showing as "unused"; each list in the code with a test and the documentation it came from
- [ ] a node graph of the files: a node per file, a line where one uses another's code, thicker for more uses
- [ ] code folding (waits for Kognit's own text view: egui's TextEdit, which the editor is built on, cannot hide lines; the Outline pane covers finding your way meanwhile)

## Next (Brad and Gabe, 2026-11-11)
- [x] Open pane: a Close all button in its header (and in the right-click menu), asking once about unsaved files
- [x] Picture viewer: header buttons: open with the default app, show in the file manager, copy the picture, save as…, fit / 100%
- [x] Files pane right-click menu: new file, new folder, rename, delete (to the trash), copy path / relative path, show in file manager, open a terminal here, add to .gitignore
- [x] Editor tabs (Gabe): a tab strip above the editor over the open files Kognit already keeps, switchable in View (two files side by side is an idea in ROADMAP.md, for later)
