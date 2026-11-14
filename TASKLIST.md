# To do

Finished items are taken off this list; `CHANGELOG.md` keeps what was done and when.

## Next (agreed 2026-11-10)

- [ ] Brad: file the Remote Control issue at https://github.com/agentclientprotocol/claude-agent-acp/issues/new (title and text in `docs/issues/claude-agent-acp-remote-control-reattach.md`)

## Later

- [ ] language servers, what is left: GDScript (Godot's server is inside the editor and listens on a network port, so `lsp.rs` needs a second way to connect beside starting a program); a try with pyright, gopls and clangd, none of which is installed here; rename; the user's own go-to-definition in the editor (F12) from the same servers
- [ ] a node graph of the files: a node per file, a line where one uses another's code, thicker for more uses

## New code editor (egui-pop, View ▸ New code editor)

- [ ] stage 2: the right-click menu (Cut, Copy, Paste, Ask Claude about selection, look-ups) on the new editor
- [ ] stage 3: the minimap and the jump flash beside the new editor; Kognit's Quiet code colours in it
- [ ] stage 4: completion from the language servers through egui-pop's assist provider; diagnostics from the checker in its gutter
- [ ] stage 5: make it the default once it has been used day to day, and keep the old editor as the fallback
- [ ] watch egui-pop-editors' releases (https://crates.io/crates/egui-pop-editors/versions, pinned at 0.9.0 with egui-pop-core 0.9.3): read what changed, move the pins in a commit of its own, and check folding, colours and Find in the test copy

## Next (Brad and Gabe, 2026-11-11)
- [x] Open pane: a Close all button in its header (and in the right-click menu), asking once about unsaved files
- [x] Picture viewer: header buttons: open with the default app, show in the file manager, copy the picture, save as…, fit / 100%
- [x] Files pane right-click menu: new file, new folder, rename, delete (to the trash), copy path / relative path, show in file manager, open a terminal here, add to .gitignore
- [x] Editor tabs (Gabe): a tab strip above the editor over the open files Kognit already keeps, switchable in View (two files side by side is an idea in ROADMAP.md, for later)
