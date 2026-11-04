# Fonts

Kognit's UI font setup (see `crates/kognit-app/src/fonts.rs`):

| File | Role | Where it comes from |
|---|---|---|
| `NotoSansSymbols2-Regular.ttf` | Fallback for symbols (arrows, check marks, folder icons) | Embedded in the binary. Committed here. OFL. |
| `JetBrainsMonoNerdFontMono-Regular.ttf` | Code font, plus Nerd Font developer icons | **Not committed.** Loaded from disk if found. |

## Getting the Nerd Font

Any one of these works; Kognit checks them all at startup:

- Arch / CachyOS: `sudo pacman -S ttf-jetbrains-mono-nerd` (installs to `/usr/share/fonts/TTF/`).
- Download `JetBrainsMono.zip` from <https://github.com/ryanoasis/nerd-fonts/releases/latest>,
  and copy `JetBrainsMonoNerdFontMono-Regular.ttf` into this folder or into
  `~/.config/kognit/fonts/`.

The plain (non-Nerd) `JetBrainsMono-Regular.ttf` is accepted too; you just
won't get the extra icons.

## Your own fonts

Any `.ttf` or `.otf` dropped into `~/.config/kognit/fonts/` is added as a
fallback for both the proportional and monospace families.

## Licences

- JetBrains Mono: SIL Open Font License 1.1 (`JetBrainsMono-OFL.txt`).
- Nerd Fonts patches: see `NerdFonts-LICENSE.txt`.
- Noto Sans Symbols 2: SIL Open Font License 1.1 (`NotoSansSymbols2-OFL.txt`).
