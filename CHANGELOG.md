# Changelog

Newest first. Every entry names the commit that added it, so a feature can be
traced with `git show <hash>` and a regression bisected with `git bisect`.
Because a commit's hash is only known after it is made, the newest entry says
`commit: pending` until the following commit fills it in.

To find the commit for a feature by words instead: `git log --oneline --grep="search_files"`.

## 2026-11-05

### Search tool and selection awareness - commit: pending
- `search_files` tool: regex search across the workspace (optional glob and
  case-insensitivity), results as `path:line: text`, capped per file and in
  total. Open documents are searched from their in-memory snapshot.
- Editor tracks the cursor and selection. New tools `get_selection` (what the
  user has highlighted, with line numbers) and `insert_at_cursor`.
- "Attach selection" toggle in the chat: when text is selected, it is sent
  along with the prompt, with its file and line range.
- Files: `crates/kognit-app/src/workspace.rs`, `doc_tools.rs`, `editor.rs`,
  `chat.rs`, `app.rs`.

## 2026-11-04

### Roadmap - commit 6b3bcf1
- `ROADMAP.md`: milestones, quick wins, AI tool backlog with safety rules.

### Embedded fonts - commits 234d1cc, 755152b, 7f675e8
- Noto Sans Symbols 2 embedded as a symbol fallback (234d1cc).
- JetBrains Mono Nerd Font, Regular and Bold committed by Brad (755152b) and
  the Nerd Font embedded as the code font (7f675e8). Disk search removed;
  `~/.config/kognit/fonts/` still adds fallbacks.
- Files: `crates/kognit-app/src/fonts.rs`, `assets/fonts/`.

### Workspace tools - commit 034465c
- `list_files`, `read_file`, `open_file` (with `create: true`). Paths are
  sandboxed to the workspace by `workspace::resolve_path`.
- Multi-file review queue: changed files reviewed one at a time.
- View menu theme entries; no empty "Claude" heading on tool-only turns.
- `tools/demo-workspace.sh`; fake server scripts a two-file edit.
- Files: `crates/kognit-app/src/workspace.rs`, `doc_tools.rs`, `app.rs`, `chat.rs`.

### Diff review - commit 59341e4
- `DiffReview` in `kognit-core/src/diff.rs` (hunks via the `similar` crate,
  partial application with `merged_text`).
- Review pane with Accept/Reject per hunk; applied as one undo step.
- Settings: `review_edits` toggle, `base_url`.
- `tools/fake-claude.py` offline API stand-in; `KOGNIT_DEV_PROMPT` dev hook.
- Files: `crates/kognit-core/src/diff.rs`, `crates/kognit-app/src/review.rs`.

### API key from file - commit 4cc3e13
- Key lookup order: Settings, `ANTHROPIC_API_KEY`, `./key.txt`,
  `~/.config/kognit/key.txt`. Key files ignored by git.
- Files: `.gitignore`, `crates/kognit-app/src/config.rs`.

### CachyOS install script - commit dc10d07
- `tools/install-deps-cachyos.sh`.

### Initial scaffold - commit c3b7a0f
- Workspace with `kognit-core` (Document, Edit, undo), `kognit-ai`
  (Provider trait, Claude SSE client, agent loop), `kognit-app` (egui UI:
  file tree, editor, Markdown preview, streaming chat, settings).
