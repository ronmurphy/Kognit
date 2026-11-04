# Fonts

Both fonts below are embedded in the Kognit binary at build time
(`crates/kognit-app/src/fonts.rs`), so the app renders the same everywhere.

| File | Role | Licence |
|---|---|---|
| `JetBrainsMonoNerdFont-Regular.ttf` | Code font, plus Nerd Font developer icons; fallback for UI text | OFL (`JetBrainsMono-OFL.txt`) + `NerdFonts-LICENSE.txt` |
| `NotoSansSymbols2-Regular.ttf` | Fallback for Unicode symbols (arrows, check marks, shapes) | OFL (`NotoSansSymbols2-OFL.txt`) |

`JetBrainsMono-Regular.ttf` and `JetBrainsMono-Bold.ttf` are the plain
(non-Nerd) weights, kept for future use (headings, bold code).

## Your own fonts

Any `.ttf` or `.otf` dropped into `~/.config/kognit/fonts/` is added as a
fallback for both the proportional and monospace families. No rebuild needed.
