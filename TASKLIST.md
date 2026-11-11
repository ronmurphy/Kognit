# To do

Finished items are taken off this list; `CHANGELOG.md` keeps what was done and when.

## Next (agreed 2026-11-10)


## Later

- [ ] language servers, what is left: GDScript (Godot's server is inside the editor and listens on a network port, so `lsp.rs` needs a second way to connect beside starting a program); a try with pyright, gopls and clangd, none of which is installed here; rename; the user's own go-to-definition in the editor (F12) from the same servers
- [ ] `code_map`: more ties read from the text, as JavaScript's `import` now is: Python's `from x import y`, CommonJS `require`, the imports inside `.vue` and `.svelte` files; and a list of module files that nothing imports (entry points, or dead files)
- [ ] a node graph of the files: a node per file, a line where one uses another's code, thicker for more uses
- [ ] a MRU item, a blank Untitled Kognit tab shows basic instructions, this could be used to show recently opened files or folders. (File ▸ Open Recent now lists recent folders, from `recent_folders` in the settings; the start tab could show the same list.)
- [ ] code folding (waits for Kognit's own text view: egui's TextEdit, which the editor is built on, cannot hide lines; the Outline pane covers finding your way meanwhile)
