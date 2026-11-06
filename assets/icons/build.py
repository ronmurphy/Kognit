#!/usr/bin/env python3
"""
Kognit app icon generator.

Mark: a "K" drawn as a knowledge graph. One stem (the line of code), two
branches; the upper branch terminates in a lit node -- the AI that reads along
with you. Vector only, and size-adaptive: 16/24 px drop the fine detail and
thicken strokes so the silhouette survives.
"""
import os

OUT = os.path.dirname(os.path.abspath(__file__))
SVG_DIR = os.path.join(OUT, "svg")
os.makedirs(SVG_DIR, exist_ok=True)

INK_TOP = "#2C3446"
INK_BOT = "#0D1017"
IVORY = "#FFFFFF"
IVORY_DEEP = "#D7DCE6"
AMBER = "#FF9A4D"

# --- geometry (512 grid) -------------------------------------------------
STEM_X = 176
STEM_TOP, STEM_BOT = 142, 370
ARM_TOP = ((196, 250), (312, 158))
ARM_BOT = ((196, 262), (330, 366))
NODE = (330, 146)


def tile_svg(radius=110, pad=20, gradient=True, highlight=True):
    x, y = pad, pad
    s = 512 - 2 * pad
    fill = "url(#tile)" if gradient else INK_BOT
    parts = [
        f'<rect x="{x}" y="{y}" width="{s}" height="{s}" rx="{radius}" ry="{radius}" fill="{fill}"/>'
    ]
    if highlight:
        parts.append(
            f'<rect x="{x + 1.5}" y="{y + 1.5}" width="{s - 3}" height="{s - 3}" '
            f'rx="{radius - 1.5}" ry="{radius - 1.5}" fill="none" '
            f'stroke="url(#rim)" stroke-width="2.4"/>'
        )
    return "\n    ".join(parts)


def glyph_svg(stroke=42, node_r=27, node=True, scale=1.0, mark="url(#mark)", accent=AMBER):
    g = []
    if scale != 1.0:
        g.append(f'<g transform="translate(256 256) scale({scale}) translate(-256 -256)">')
    g.append(
        f'<g fill="none" stroke="{mark}" stroke-width="{stroke}" '
        f'stroke-linecap="round" stroke-linejoin="round">'
    )
    g.append(f'<path d="M{STEM_X} {STEM_TOP} L{STEM_X} {STEM_BOT}"/>')
    g.append(f'<path d="M{ARM_TOP[0][0]} {ARM_TOP[0][1]} L{ARM_TOP[1][0]} {ARM_TOP[1][1]}"/>')
    g.append(f'<path d="M{ARM_BOT[0][0]} {ARM_BOT[0][1]} L{ARM_BOT[1][0]} {ARM_BOT[1][1]}"/>')
    g.append("</g>")
    if node:
        g.append(f'<circle cx="{NODE[0]}" cy="{NODE[1]}" r="{node_r}" fill="{accent}"/>')
    if scale != 1.0:
        g.append("</g>")
    return "\n    ".join(g)


DEFS = f"""<defs>
      <linearGradient id="tile" gradientUnits="userSpaceOnUse" x1="70" y1="20" x2="430" y2="492">
        <stop offset="0" stop-color="{INK_TOP}"/>
        <stop offset="1" stop-color="{INK_BOT}"/>
      </linearGradient>
      <linearGradient id="rim" gradientUnits="userSpaceOnUse" x1="0" y1="20" x2="0" y2="492">
        <stop offset="0" stop-color="#FFFFFF" stop-opacity="0.22"/>
        <stop offset="0.55" stop-color="#FFFFFF" stop-opacity="0.04"/>
        <stop offset="1" stop-color="#FFFFFF" stop-opacity="0.10"/>
      </linearGradient>
      <linearGradient id="mark" gradientUnits="userSpaceOnUse" x1="150" y1="130" x2="350" y2="390">
        <stop offset="0" stop-color="{IVORY}"/>
        <stop offset="1" stop-color="{IVORY_DEEP}"/>
      </linearGradient>
    </defs>"""


def app_icon(size_class="large"):
    if size_class == "large":      # 32 px and up
        tile = tile_svg(radius=110, pad=20, gradient=True, highlight=True)
        glyph = glyph_svg(stroke=42, node_r=27)
    elif size_class == "small":    # 24 px
        tile = tile_svg(radius=108, pad=20, gradient=True, highlight=False)
        glyph = glyph_svg(stroke=50, node_r=34, scale=0.97)
    else:                          # 16 px
        tile = tile_svg(radius=104, pad=18, gradient=False, highlight=False)
        glyph = glyph_svg(stroke=58, node_r=40, scale=0.95)
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" width="512" height="512">
    {DEFS}
    {tile}
    {glyph}
  </svg>
"""


def symbolic():
    """Monochrome panel/tray icon (KDE -symbolic convention)."""
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" width="512" height="512">
    {glyph_svg(stroke=52, node_r=34, mark="currentColor", accent="currentColor")}
  </svg>
"""


def glyph_only():
    """Transparent-background mark: docs, website, README. Assumes dark bg."""
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" width="512" height="512">
    {DEFS}
    {glyph_svg(stroke=42, node_r=27)}
  </svg>
"""


if __name__ == "__main__":
    files = {
        "kognit.svg": app_icon("large"),
        "kognit-24.svg": app_icon("small"),
        "kognit-16.svg": app_icon("tiny"),
        "kognit-symbolic.svg": symbolic(),
        "kognit-mark.svg": glyph_only(),
    }
    for name, content in files.items():
        with open(os.path.join(SVG_DIR, name), "w") as f:
            f.write(content)
        print("wrote", name, len(content), "bytes")
