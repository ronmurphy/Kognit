# To do

Finished items are taken off this list; `CHANGELOG.md` keeps what was done and when.

## Next (agreed 2026-11-10)

- [ ] a Code map pane for the user: the same as clickable lists (pick a function, see its users; pick a file, see what it depends on; the suspects). With it, keep the map in memory: built in the background when a folder opens, with a fingerprint of the files (path, size, modified time) so it is rebuilt only when something changed; the agent's tool shares it
- [ ] `run_tests` for any project: a `[test]` command in `kognit.toml`, like `[check]`, so the agent can run pytest, `npm test` or a Godot suite, with the failures in the Problems tab
- [ ] Find in files: search the whole project from the window (today there is only Ctrl+F in one file and Ctrl+P for file names)
- [ ] format on save: a `[format]` command in `kognit.toml` (black, ruff, rustfmt, prettier if installed). Built in for JavaScript, TypeScript, JSON and Markdown is possible with no program to install: dprint's formatters are Rust crates (`dprint-plugin-typescript`, `-json`, `-markdown`, all current); its style is close to prettier's, not identical
- [ ] a desktop notification when the agent's turn ends or an approval card waits and Kognit is not the window in front
- [ ] check what happens to a job the agent started in the background when Kognit restarts or changes folder, and warn before either when one is known to be running
- [ ] keep an open review across a restart (today the changes stay on disk but the review is lost)

## Later

- [ ] `code_map`: more ties read from the text, as JavaScript's `import` now is: Python's `from x import y`, CommonJS `require`, the imports inside `.vue` and `.svelte` files; and a list of module files that nothing imports (entry points, or dead files)
- [ ] a node graph of the files: a node per file, a line where one uses another's code, thicker for more uses
- [ ] a MRU item, a blank Untitled Kognit tab shows basic instructions, this could be used to show recently opened files or folders. (File ▸ Open Recent now lists recent folders, from `recent_folders` in the settings; the start tab could show the same list.)
- [ ] code folding (waits for Kognit's own text view: egui's TextEdit, which the editor is built on, cannot hide lines; the Outline pane covers finding your way meanwhile)
