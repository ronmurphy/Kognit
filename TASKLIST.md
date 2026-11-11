# To do

Finished items are taken off this list; `CHANGELOG.md` keeps what was done and when.

## Next (agreed 2026-11-10)


## Later

- [ ] `code_map`: more ties read from the text, as JavaScript's `import` now is: Python's `from x import y`, CommonJS `require`, the imports inside `.vue` and `.svelte` files; and a list of module files that nothing imports (entry points, or dead files)
- [ ] a node graph of the files: a node per file, a line where one uses another's code, thicker for more uses
- [ ] a MRU item, a blank Untitled Kognit tab shows basic instructions, this could be used to show recently opened files or folders. (File ▸ Open Recent now lists recent folders, from `recent_folders` in the settings; the start tab could show the same list.)
- [ ] code folding (waits for Kognit's own text view: egui's TextEdit, which the editor is built on, cannot hide lines; the Outline pane covers finding your way meanwhile)
