# Kognit: notes for AI assistants working in this repo

- Rust workspace, three crates: `kognit-core` (document model), `kognit-ai`
  (Claude client + agent loop), `kognit-app` (egui GUI). Dependencies flow
  app → ai → core only. Do not add egui to `kognit-ai` or network code to
  `kognit-core`.
- The owner is learning Rust. Prefer clear code with short explanatory
  comments over clever code. Explain non-obvious idioms in a comment.
- egui is at 0.37: panels are `egui::Panel::left/right/top/bottom(..).show(ui, ..)`,
  the app trait method is `fn ui(&mut self, ui: &mut Ui, frame: &mut Frame)`,
  menus use `egui::MenuBar::new().ui(ui, ..)` and `ui.close()`.
- Before pushing: `cargo build`, `cargo test`, `cargo clippy --all-targets`.
- Never commit API keys. Settings live in `~/.config/kognit/config.toml`.
- Fonts: `crates/kognit-app/src/fonts.rs`. Noto Sans Symbols 2 is embedded, so
  Unicode symbols are safe in labels; the code font is loaded from disk. Keep
  large font files out of the binary.
- Docs: `README.md` (user-facing), `ARCHITECTURE.md` (design and reasoning).
  Update them when behaviour changes.
