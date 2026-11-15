# To do

Finished items are taken off this list; `CHANGELOG.md` keeps what was done and when.

## Next (agreed 2026-11-10)


## Later

- [ ] language servers, what is left: GDScript (Godot's server is inside the editor and listens on a network port, so `lsp.rs` needs a second way to connect beside starting a program); a try with pyright, gopls and clangd, none of which is installed here; rename; the user's own go-to-definition in the editor (F12) from the same servers
- [ ] a node graph of the files: a node per file, a line where one uses another's code, thicker for more uses

## New code editor (egui-pop, View ▸ New code editor)

- [ ] later, not needed to switch: the minimap beside the new editor (needs its scroll position: ask egui-pop for it, or work it out from the cursor)
- [ ] later: icons for problems in the new editor's gutter (egui-pop draws them only with its breakpoint column, which Kognit has no use for; ask egui-pop for the one without the other); go to definition (F12) and signature help from the language server, which egui-pop's assist provider also asks for
- [ ] watch egui-pop-editors' releases (https://crates.io/crates/egui-pop-editors/versions, pinned at 0.9.0 with egui-pop-core 0.9.3): read what changed, move the pins in a commit of its own, and check folding, colours and Find in the test copy
