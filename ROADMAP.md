# Roadmap and ideas

A living list. Order within sections is rough priority. Done items stay for
history. See `ARCHITECTURE.md` for how things are built.

## Milestones

1. ~~Workspace, editor, Markdown preview, streaming chat, tool-based edits~~
2. ~~Diff review: accept or reject each hunk before it lands~~
3. ~~Workspace tools: list, read, open and create files anywhere in the folder~~
4. ~~Agent Client Protocol client, so external agents (Claude Code first) can drive the editor~~ (done, including the terminal capability; session resume still to do)
5. Multiple open documents (tabs); also removes the save prompt between multi-file reviews
6. Find and replace (find and go-to-line are done), basic editor niceties
7. A second API provider (OpenAI-compatible endpoint, which covers Ollama and friends)
8. A proper text view with a rope buffer, replacing egui's stock text widget

## Quick wins (small, high value)

- ~~**Model switcher**~~ done (header dropdowns for model and effort).
- ~~**Selection to chat.**~~ done (toggle under the chat box). A right-click
  menu entry in the editor would be a nice shortcut.
- ~~**Workspace instructions.**~~ done, with prompt caching on the system prompt.
- **Cost meter.** Session totals of tokens and dollars, priced per model.
- **Saved conversations** per workspace under `.kognit/chats/`, with a
  picker to reopen one and continue it. For the API backend the message
  history is replayed; for ACP a new session is started with a summary of
  the old one (ACP session resume where the agent supports it). *(requested)*
- ~~**Edit menu and editor basics.**~~ done (menu, context menu, find, go
  to line). Find-and-replace is the natural next step.
- ~~**Built-in terminal.**~~ done: user shell (configurable), `run_command`
  mirror, the ACP `terminal/*` capability, and Claude Code's terminal-output
  extension. Still to do: text selection and copy in the terminal, search in
  scrollback, clickable file paths.
- **Image attachments** in chat (paste a screenshot, ask about it).
- **Git awareness in the UI.** Modified markers in the file tree (the model
  side is done).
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

- ~~`search_files`~~ done. Context lines (`-C 2`) would save a `read_file`.
- ~~`get_selection`~~ done; `get_cursor_context` (a few lines around the
  cursor) could follow.
- `list_symbols` - functions, types, headings in a file. Tree-sitter can do
  this cheaply; a language server does it better later.
- `read_image` - look at a PNG/JPEG/SVG in the workspace (the model is
  multimodal), useful for mockups and screenshots in docs.
- ~~`get_diagnostics`~~ done (cargo, tsc). More checkers (eslint, clippy,
  pytest) are a matter of adding a detector and a regex.

### Changing things

- ~~`rename_file`, `delete_file`~~ done (approval-gated). `open_file` with
  `create: true` covers creation. Still missing (from the model's own tool
  test): deleting an empty folder, `list_buffers` for what is open but
  unsaved (today `list_files` appends them), and `save_document` /
  `close_document` so scratch work can be cleaned up without the user. The
  last two need a GUI round trip like `ask_user`, because closing may hit
  the Save/Discard dialog. Related option: save a reviewed file to disk on
  accept, so the next `run_command` sees the change.
- ~~`insert_at_cursor`~~ done.
- `format_document` - run the project formatter (rustfmt, prettier) and show
  the result as a review hunk like any other edit.
- `apply_patch` - accept a unified diff for larger multi-hunk edits in one
  call. Reuses `DiffReview` directly.

### Running things

- ~~`run_command`~~ done (approval card, timeout, secret scrubbing). Still
  to do: a bottom output panel and presets; long-running commands with
  streamed output.
- ~~`git_status`, `git_diff`, `git_log`~~ done.
- `git_commit` - approval-gated, shows the message and file list first.

### Talking to the user and remembering

- ~~`ask_user`~~ done.
- ~~`remember` / `recall` / `forget`~~ done (`.kognit/memory.md`, loaded
  into the system prompt). A UI to view and prune the notes would help.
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

- Tabs / MDI (milestone 5). *(requested; also removes the save prompt
  between multi-file reviews.)*
- Better text view: line numbers, current-line highlight, bracket matching,
  soft wrap toggle, minimap maybe. Eventually the rope-backed view.
- Split view: edit and preview side by side for Markdown.
- Bottom panel: command output, diagnostics, search results.
- Theme: KDE colour scheme pick-up when running under Plasma.
- Nerd Font file-type icons in the tree.
