# Kognit — app icon

**The Node K.** A "K" built as a knowledge graph: one stem for the line of code,
two branches, and the upper branch terminating in a lit node — the AI reading
along with you. It stays a letter at every size, which is what a taskbar and a
window title actually need, but the node terminals make it more than a typeface.

![Kognit icon preview](https://private-us-east-1.manuscdn.com/sessionFile/SzDCzUuYsyqDpfhJfXg0Sk/sandbox/prUOj9ViH0miTbpQ9KL2qQ-images_1794006830218_na1fn_L2hvbWUvdWJ1bnR1L2tvZ25pdC1pY29uL2tvZ25pdC1pY29uLXByZXZpZXc.png?Policy=eyJTdGF0ZW1lbnQiOlt7IlJlc291cmNlIjoiaHR0cHM6Ly9wcml2YXRlLXVzLWVhc3QtMS5tYW51c2Nkbi5jb20vc2Vzc2lvbkZpbGUvU3pEQ3pVdVlzeXFEcGZoSmZYZzBTay9zYW5kYm94L3ByVU9qOVZpSDBtaVRicFE5S0wycVEtaW1hZ2VzXzE3OTQwMDY4MzAyMThfbmExZm5fTDJodmJXVXZkV0oxYm5SMUwydHZaMjVwZEMxcFkyOXVMMnR2WjI1cGRDMXBZMjl1TFhCeVpYWnBaWGMucG5nIiwiQ29uZGl0aW9uIjp7IkRhdGVMZXNzVGhhbiI6eyJBV1M6RXBvY2hUaW1lIjoxNzk2MDgzMjAwfX19XX0_&Key-Pair-Id=K2QY5QTL8JSY6C&Signature=MEUCIQC22MafMEzOMDgEMDymlqntVvKXUK~sQenzypCesFrE~QIgMO9I2mpGgMN~iMM6BaV7WGzY~ebLgqejbx4qkuUBgGw_)

## Files

| File | What it is |
| --- | --- |
| `svg/kognit.svg` | **Master.** 512 grid, pure vector, no text, no raster effects. Use this for anything ≥ 32 px. |
| `svg/kognit-24.svg` | Simplified drawing for 22–24 px: no rim highlight, heavier strokes. |
| `svg/kognit-16.svg` | Simplified drawing for 16 px: flat tile, no node, heavier strokes. |
| `svg/kognit-symbolic.svg` | Monochrome mark using `currentColor`, for the KDE panel / tray. |
| `svg/kognit-mark.svg` | Mark only, transparent background (docs, website, README). Assumes a dark backdrop. |
| `png/kognit_16…512.png` | Raster exports at 16, 22, 24, 32, 48, 64, 128, 256, 512. |
| `dist/hicolor/…` | Drop-in freedesktop icon theme tree. |
| `dist/kognit-icons.tar.gz` | The same tree, for packaging. |
| `dist/kognit.ico` | Multi-size ICO (16–256), for Qt tooling and cross-platform bits. |
| `kognit.desktop` | Sample desktop entry (`Icon=kognit`). |
| `install.sh` | Installs into `~/.local/share/icons` (or `--system`). |

## Install on KDE

```bash
./install.sh            # per-user, no sudo
./install.sh --system   # /usr/share/icons
```

Then point the desktop entry at it:

```ini
Icon=kognit
```

Copy `kognit.desktop` to `~/.local/share/applications/`. If the panel still
shows the old icon, run `kbuildsycoca6 --noincremental` or log out and back in.

## Using it inside the app (Rust)

`winit` wants an RGBA buffer for the window icon, so embed the 256 px PNG:

```rust
let icon = {
    let bytes = include_bytes!("../assets/icons/kognit_256.png");
    let img = image::load_from_memory(bytes)?.into_rgba8();
    let (w, h) = img.dimensions();
    winit::window::Icon::from_rgba(img.into_raw(), w, h)?
};
window.set_window_icon(Some(icon));
```

For the taskbar entry to pick up the themed icon instead of a generic one, set
`StartupWMClass` (or `WM_CLASS` via `with_name("kognit", "Kognit")`) to match the
desktop file.

## Design rules

- **Safe area:** the tile is inset 20/512 from the canvas; the K stays inside a
  200 × 272 box centred on the tile. Nothing bleeds to the edge.
- **Never recolour the tile to match a light theme.** The dark tile *is* the
  contrast that makes the ivory K work on any panel colour.
- **Ember is a single accent.** `#FF9A4D` appears once, on the node. Resist
  adding a second warm element — it competes at 16 px.
- **16 and 24 px are drawn, not downscaled.** If you change the master, change
  those two too, then re-run `python3 build.py && python3 render.py`.

## Palette

| Colour | Hex | Role |
| --- | --- | --- |
| Graphite | `#2C3446` | tile, top of gradient |
| Ink | `#0D1017` | tile, bottom of gradient |
| Ivory | `#FFFFFF` | the K |
| Cool white | `#D7DCE6` | K gradient end |
| Ember | `#FF9A4D` | the lit node |

## Rebuilding

```bash
python3 build.py      # writes svg/
python3 render.py     # writes png/ (headless Chromium)
python3 package.py    # writes dist/
python3 make_preview.py
```
