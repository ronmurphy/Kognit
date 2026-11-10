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
- Fonts: `crates/kognit-app/src/fonts.rs`. JetBrains Mono Nerd Font and Noto
  Sans Symbols 2 are embedded, so Unicode symbols and Nerd Font icons are safe
  in labels.
- Docs: `README.md` (user-facing), `ARCHITECTURE.md` (design and reasoning),
  `ROADMAP.md` (milestones, ideas, AI tool backlog), `CHANGELOG.md` (one
  entry per feature commit, naming the commit hash; the newest entry says
  `commit: pending` and the next commit fills it in). Update them when
  behaviour changes; add new tool ideas to the roadmap's backlog.
  `docs/HOWTO.md` is the user's short how-to guide, shown by Help ▸ How
  to… (compiled in); when a change alters what the user does (a menu
  item, a setting's name, a workflow), update its entry or add one.
  `docs/AGENT-GUIDE.md` is what the in-app assistant reads about Kognit
  and its tools (compiled in); keep its tool list in step with `doc_tools.rs`.
