# Kognit

A native desktop text and code editor with Claude built in. Written in Rust
with [egui](https://github.com/emilk/egui). Not a browser in a box.

Kognit is deliberately small. It is being built in the open as a learning
project: the code is commented for a reader who is new to Rust, and every
layer can be understood on its own.

## What it does today

- Open a folder and browse it in a collapsible file tree.
- Edit files with syntax highlighting (Rust, JS, TS, Python, Markdown, TOML, JSON, HTML, CSS, and more).
- Preview Markdown, including images referenced relative to the file.
- Chat with Claude about the open document. Replies stream in as they are written.
- Let Claude edit the document through tools (`read_document`, `edit_document`,
  `write_document`), and work across the workspace with `list_files`,
  `read_file`, and `open_file`. Ask about any file by name; Claude will find
  it, switch the editor to it, and edit it there.
- Review Claude's changes as a diff before they land: accept or reject each
  hunk, then apply. Applied changes are one undo step. When several files
  changed, they are reviewed one at a time. (Reviews can be turned off in
  Settings if you prefer edits to land immediately.)
- Settings window for API key, model, effort level, thinking display, review
  mode, and API base URL.

## Running it

You need a Rust toolchain (<https://rustup.rs>) and an Anthropic API key.

On CachyOS or any other Arch-based distro, `tools/install-deps-cachyos.sh`
installs rustup, the stable toolchain, and the system libraries egui and the
file dialogs need. Pass `--dev` to add rust-analyzer and the mold linker.

```bash
export ANTHROPIC_API_KEY=sk-ant-...
cargo run --release -p kognit-app -- /path/to/a/folder
```

Kognit looks for the key in this order, so pick whichever is convenient:

1. The **File ▸ Settings** window (saved to `~/.config/kognit/config.toml`).
2. The `ANTHROPIC_API_KEY` environment variable.
3. A `key.txt` file in the directory you launch Kognit from (the repo root
   when using `cargo run`). It is in `.gitignore`.
4. `~/.config/kognit/key.txt`.

The key file is just the key on one line.

On Linux, the native file dialogs use the XDG desktop portal, which every
modern desktop (KDE, GNOME, etc.) provides.

### Fonts

A symbols fallback font is embedded, so icons and arrows always render. For
the code font, Kognit looks for JetBrains Mono Nerd Font (or Fira Code Nerd
Font, or plain JetBrains Mono) in `assets/fonts/`, `~/.config/kognit/fonts/`,
and the system font directories. On Arch or CachyOS:

```bash
sudo pacman -S ttf-jetbrains-mono-nerd
```

See `assets/fonts/README.md` for other options. The Settings window shows
which code font was picked up.

### Just the Claude client, no GUI

```bash
ANTHROPIC_API_KEY=sk-ant-... cargo run -p kognit-ai --example ask -- "Say hi in five words"
```

## Layout

| Crate | What it is |
|---|---|
| `crates/kognit-core` | Document model: text, edits, undo/redo. No UI, no network. |
| `crates/kognit-ai` | `Provider` trait, Claude client (streaming over raw HTTP), agent loop, tool interface. |
| `crates/kognit-app` | The egui application: panels, chat, editor, settings. |

See [ARCHITECTURE.md](ARCHITECTURE.md) for how the pieces fit and why.

## Development

```bash
cargo test            # unit tests across all crates
cargo clippy          # lints
RUST_LOG=kognit_ai=debug cargo run -p kognit-app   # verbose logging
```

### Working on the UI without spending credits

`tools/fake-claude.py` is a stand-in for the Anthropic API that streams a
scripted conversation: two edits to the open document, an `open_file` of
`main.rs`, an edit there, and a closing message. The whole chat, tool, and
multi-file review pipeline runs for real with no network. Start it, then point
Kognit at it in **File ▸ Settings ▸ API base URL** (`http://127.0.0.1:8787`,
any key). `tools/demo-workspace.sh` creates a folder with the files the script
expects:

```bash
./tools/demo-workspace.sh
python3 tools/fake-claude.py
```

```bash
cargo run -p kognit-app -- demo-workspace/notes.md
```

`KOGNIT_DEV_PROMPT="some prompt" cargo run -p kognit-app -- notes.md` sends
that prompt as soon as the window opens, which is handy for scripted
screenshots and quick iteration.

## Roadmap

Rough order, subject to change:

1. ~~Workspace, editor, Markdown preview, streaming chat, tool-based edits~~ (done)
2. ~~Diff view: show what Claude changed, accept or reject per hunk~~ (done)
3. ~~Workspace tools: Claude can list, read, open and create files anywhere in the folder~~ (done)
4. Agent Client Protocol client, so external agents (Claude Code first) can drive the editor
5. Multiple open files (tabs)
6. Find and replace, go to line, basic editor niceties
7. A second API provider (OpenAI-compatible endpoint, which covers Ollama and friends)
8. A proper text view with a rope buffer, replacing egui's stock text widget

## License

MIT
