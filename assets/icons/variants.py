#!/usr/bin/env python3
"""Compare K-mark treatments at several sizes on one sheet."""
import os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import build as B
from playwright.sync_api import sync_playwright

BASE = os.path.dirname(os.path.abspath(__file__))


def variant(kind):
    tile = B.tile_svg(radius=110, pad=20, gradient=True, highlight=True)
    if kind == "A":  # nodes r30 (current)
        g = B.glyph_svg(stroke=44, dot_r=30, dots=True, scale=1.0)
    elif kind == "B":  # bigger nodes, arms pulled back
        g = (f'<g fill="none" stroke="url(#mark)" stroke-width="40" stroke-linecap="round">'
             f'<path d="M176 146 L176 366"/>'
             f'<path d="M192 246 L310 158 M192 266 L310 354"/></g>'
             f'<circle cx="338" cy="140" r="38" fill="#FF9A4D"/>'
             f'<circle cx="338" cy="372" r="38" fill="url(#mark)"/>')
    elif kind == "C":  # clean K, no nodes
        g = (f'<g fill="none" stroke="url(#mark)" stroke-width="46" stroke-linecap="round">'
             f'<path d="M176 146 L176 366"/>'
             f'<path d="M196 246 L332 148 M196 266 L332 364"/></g>')
    elif kind == "D":  # clean K, square-ish caps via butt + notch, slimmer arms
        g = (f'<g fill="none" stroke="url(#mark)" stroke-width="42" stroke-linecap="round">'
             f'<path d="M176 142 L176 370"/>'
             f'<path d="M196 250 L330 146 M196 262 L330 366"/></g>'
             f'<circle cx="330" cy="146" r="21" fill="#FF9A4D"/>')
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" width="512" height="512">
    {B.DEFS}
    {tile}
    {g}
  </svg>"""


rows = []
for kind in ("A", "B", "C", "D"):
    svg = variant(kind)
    cells = []
    for size in (256, 96, 48, 32, 16):
        s = svg.replace('width="512" height="512"', f'width="{size}" height="{size}"', 1)
        cells.append(f'<div class="cell"><div style="width:{size}px;height:{size}px;line-height:0">{s}</div>'
                     f'<span>{size}</span></div>')
    rows.append(f'<div class="row"><h2>{kind}</h2>{"".join(cells)}</div>')

html = f"""<html><head><style>
body{{margin:0;background:#f4f5f7;font:13px/1.3 Inter,system-ui,sans-serif;padding:28px}}
.row{{display:flex;align-items:flex-end;gap:26px;margin-bottom:26px}}
.row h2{{width:24px;margin:0;color:#6b7280;font-weight:600}}
.cell{{display:flex;flex-direction:column;align-items:center;gap:8px}}
.cell span{{color:#8b93a1;font-size:11px}}
</style></head><body>{''.join(rows)}</body></html>"""

page_html = os.path.join(BASE, "variants.html")
open(page_html, "w").write(html)

with sync_playwright() as p:
    browser = p.chromium.launch()
    page = browser.new_page(viewport={"width": 760, "height": 900}, device_scale_factor=2)
    page.goto("file://" + page_html)
    page.wait_for_timeout(300)
    page.screenshot(path=os.path.join(BASE, "variants.png"), full_page=True)
    browser.close()
print("ok")
