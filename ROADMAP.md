# Roadmap and ideas

A living list. Order within sections is rough priority. Done items stay for
history. See `ARCHITECTURE.md` for how things are built.

## Milestones

1. ~~Workspace, editor, Markdown preview, streaming chat, tool-based edits~~
2. ~~Diff review: accept or reject each hunk before it lands~~
3. ~~Workspace tools: list, read, open and create files anywhere in the folder~~
4. Agent Client Protocol client, so external agents (Claude Code first) can drive the editor
5. Multiple open documents (tabs); also removes the save prompt between multi-file reviews
6. Find and replace, go to line, basic editor niceties
7. A second API provider (OpenAI-compatible endpoint, which covers Ollama and friends)
8. A proper text view with a rope buffer, replacing egui's stock text widget

## Quick wins (small, high value)

- **Model switcher** in the chat header, fed live from the Models API, with
  effort next to it. Per-conversation choice.
- **Selection to chat.** Select text, right-click "Ask Claude about this" or
  "Edit this". The selection and its line range go in with the prompt.
- **Workspace instructions.** Read `KOGNIT.md` (or `CLAUDE.md`) from the
  folder root into the system prompt. Add prompt caching once the prompt grows.
- **Cost meter.** Session totals of tokens and dollars, priced per model.
- **Saved conversations** per workspace under `.kognit/`, resumable later.
- **Image attachments** in chat (paste a screenshot, ask about it).
- **Git awareness.** Modified markers in the file tree.
- **Command palette** (Ctrl+Shift+P) once there are enough commands.

## Tool backlog for the AI

The more the model can see and do, the less it guesses. Every tool follows
the same rules:

- Paths are relative to the workspace and go through `resolve_path`; nothing
  escapes the folder.
- Reads are free. Edits go through the diff review. Anything destructive or
  with side effects outside the editor (shell, git write, delete) needs an
  explicit per-call **Allow** click, with the exact action shown.
- Outputs are size-capped and say so when truncated, so a huge file or log
  cannot blow the context.
- Secrets never reach the model: the environment handed to any subprocess is
  scrubbed of `ANTHROPIC_API_KEY` and friends.

### Looking around

- `search_files` - regex search across the workspace with optional glob
  filter, returns `path:line: text`, capped. Stops the model reading whole
  files to find one function. *(first to build)*
- `get_selection` / `get_cursor_context` - what the user is looking at right
  now: file, selection, a few lines around the cursor.
- `list_symbols` - functions, types, headings in a file. Tree-sitter can do
  this cheaply; a language server does it better later.
- `read_image` - look at a PNG/JPEG/SVG in the workspace (the model is
  multimodal), useful for mockups and screenshots in docs.
- `get_diagnostics` - run `cargo check`, `tsc`, etc. and return structured
  errors (file, line, message). This is the tool that makes "fix the build"
  work in one turn. Starts as a wrapper over `run_command` with parsers.

### Changing things

- `create_file`, `rename_file`, `delete_file` - the last two approval-gated.
  (`open_file` with `create: true` already covers plain creation.)
- `insert_at_cursor` - put text where the user is, rather than searching for
  an anchor. Pairs with selection-to-chat.
- `format_document` - run the project formatter (rustfmt, prettier) and show
  the result as a review hunk like any other edit.
- `apply_patch` - accept a unified diff for larger multi-hunk edits in one
  call. Reuses `DiffReview` directly.

### Running things

- `run_command` - approval-gated shell command in the workspace with a
  timeout and captured output in a bottom panel. Presets for `cargo test`,
  `cargo clippy`, `npm test`. The foundation for `get_diagnostics`.
- `git_status`, `git_diff`, `git_log` - read-only, no approval.
- `git_commit` - approval-gated, shows the message and file list first.

### Talking to the user and remembering

- `ask_user` - a structured question with options that pauses the run until
  answered, so the model can clarify instead of guessing.
- `remember` / `recall` - a per-workspace notes file under `.kognit/` the
  model can append to: conventions it learned, decisions made. Loaded into
  the system prompt next session.
- `write_plan` - the model keeps a short checklist for long tasks; the UI
  shows it and ticks items off as the run progresses.

### Beyond the workspace

- `fetch_url` - read a web page or docs, with a domain allowlist in Settings.
  Or use the API's server-side web search and fetch tools, which need no
  client code.
- **MCP client.** Connect external Model Context Protocol servers from
  Settings and expose their tools to the model. One feature, unbounded tools:
  databases, issue trackers, browsers. Big multiplier.
- **Sub-agents.** Spawn a child run with a narrower tool set and a budget for
  a side task (e.g. "survey these 40 files and summarise"), returning only
  the summary to the main conversation.

## Editor and UI

- Tabs / MDI (milestone 5).
- Better text view: line numbers, current-line highlight, bracket matching,
  soft wrap toggle, minimap maybe. Eventually the rope-backed view.
- Split view: edit and preview side by side for Markdown.
- Bottom panel: command output, diagnostics, search results.
- Theme: KDE colour scheme pick-up when running under Plasma.
- Nerd Font file-type icons in the tree.
