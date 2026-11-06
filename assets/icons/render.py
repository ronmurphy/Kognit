#!/usr/bin/env python3
"""Rasterize the Kognit SVGs into the standard Linux icon sizes."""
import os
from playwright.sync_api import sync_playwright

BASE = os.path.dirname(os.path.abspath(__file__))
SVG = os.path.join(BASE, "svg")
PNG = os.path.join(BASE, "png")
os.makedirs(PNG, exist_ok=True)

JOBS = [(16, "kognit-16.svg"), (24, "kognit-24.svg")]
JOBS += [(s, "kognit.svg") for s in (32, 48, 64, 128, 256, 512)]


def launch(p):
    for opts in ({}, {"executable_path": "/usr/bin/chromium"}, {"channel": "chrome"}):
        try:
            return p.chromium.launch(**opts)
        except Exception:
            continue
    raise RuntimeError("no chromium")


def inline(svg_text, size):
    svg_text = svg_text.replace('width="512" height="512"',
                                f'width="{size}" height="{size}"', 1)
    return svg_text


with sync_playwright() as p:
    browser = launch(p)
    for size, svg_name in JOBS:
        src = open(os.path.join(SVG, svg_name)).read()
        page = browser.new_page(viewport={"width": size + 60, "height": size + 60},
                                device_scale_factor=1)
        page.set_content(
            f"""<html><body style="margin:0;background:transparent">
            <div id="i" style="width:{size}px;height:{size}px;margin:30px;line-height:0">
            {inline(src, size)}
            </div></body></html>""",
            wait_until="load",
        )
        page.wait_for_timeout(80)
        out = os.path.join(PNG, f"kognit_{size}.png")
        page.locator("#i").screenshot(path=out, omit_background=True)
        page.close()
        print("rendered", out)
    browser.close()
