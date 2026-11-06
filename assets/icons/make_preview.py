#!/usr/bin/env python3
"""Render a presentation sheet for the icon set (HTML -> PNG)."""
import base64, os
from playwright.sync_api import sync_playwright

BASE = os.path.dirname(os.path.abspath(__file__))
PNG = os.path.join(BASE, "png")


def b64(name):
    with open(os.path.join(PNG, name), "rb") as f:
        return "data:image/png;base64," + base64.b64encode(f.read()).decode()


SIZES = [16, 22, 24, 32, 48, 64, 128, 256, 512]

ladder = "".join(
    f'<div class="step"><div class="box" style="width:{max(s, 40)}px;height:{max(s, 40)}px">'
    f'<img src="{b64(f"kognit_{s}.png")}" width="{s}" height="{s}" alt="{s}"></div>'
    f'<span>{s}</span></div>'
    for s in SIZES
)

palette = [
    ("#2C3446", "Graphite", "tile top"),
    ("#0D1017", "Ink", "tile bottom"),
    ("#FFFFFF", "Ivory", "the K"),
    ("#D7DCE6", "Cool white", "K gradient end"),
    ("#FF9A4D", "Ember", "the lit node"),
]
swatches = "".join(
    f'<div class="sw"><div class="chip" style="background:{c}"></div>'
    f'<b>{n}</b><span>{c} &middot; {u}</span></div>'
    for c, n, u in palette
)

html = f"""<!doctype html><html><head><meta charset="utf-8"><style>
* {{ box-sizing: border-box }}
body {{ margin:0; background:#EDEFF3; color:#141821;
  font-family:"Noto Sans","DejaVu Sans",system-ui,sans-serif; -webkit-font-smoothing:antialiased }}
main {{ width:1360px; padding:64px 68px 60px; }}
.eyebrow {{ font-size:15px; letter-spacing:.22em; text-transform:uppercase; color:#8A93A5; font-weight:600 }}
h1 {{ font-size:58px; line-height:1.05; margin:14px 0 10px; letter-spacing:-.02em; font-weight:700 }}
.sub {{ font-size:20px; line-height:1.5; color:#5A6373; max-width:820px; margin:0 }}
.hero {{ display:flex; gap:56px; align-items:center; margin:52px 0 0 }}
.hero .big {{ width:340px; flex:0 0 340px; filter:drop-shadow(0 26px 40px rgba(14,17,24,.26)) }}
.hero .big img {{ width:340px; height:340px; display:block }}
.notes {{ flex:1 }}
.notes h2 {{ font-size:24px; margin:0 0 14px; font-weight:700 }}
.notes p {{ font-size:17px; line-height:1.62; color:#4C5566; margin:0 0 14px }}
.notes ul {{ margin:0; padding-left:20px; color:#4C5566; font-size:17px; line-height:1.66 }}
.notes li {{ margin-bottom:7px }}
.card {{ background:#fff; border:1px solid #E1E5EC; border-radius:22px; padding:34px 38px; margin-top:44px }}
.card h2 {{ font-size:15px; letter-spacing:.18em; text-transform:uppercase; color:#8A93A5; margin:0 0 26px; font-weight:700 }}
.ladder {{ display:flex; align-items:flex-end; gap:30px }}
.step {{ display:flex; flex-direction:column; align-items:center; gap:12px }}
.step .box {{ display:flex; align-items:center; justify-content:center; }}
.step span {{ font-size:13px; color:#8A93A5; font-variant-numeric:tabular-nums }}
.sws {{ display:flex; gap:16px }}
.sw {{ flex:1; background:#F7F8FA; border:1px solid #EBEEF3; border-radius:14px; padding:14px }}
.sw .chip {{ height:56px; border-radius:9px; border:1px solid rgba(0,0,0,.08) }}
.sw b {{ display:block; font-size:15px; margin:12px 0 3px }}
.sw span {{ font-size:12.5px; color:#7C8598; font-variant-numeric:tabular-nums }}
.context {{ display:flex; gap:34px }}
.ctx {{ flex:1 }}
.ctx h3 {{ font-size:13px; letter-spacing:.16em; text-transform:uppercase; color:#9AA2B2; margin:0 0 14px; font-weight:700 }}
.panel {{ background:linear-gradient(#1A1F2B,#141821); border-radius:12px; height:52px; display:flex;
  align-items:center; gap:12px; padding:0 14px; box-shadow:inset 0 1px 0 rgba(255,255,255,.06) }}
.panel img {{ width:32px; height:32px }}
.panel .t {{ color:#E7EAF0; font-size:14px }}
.panel .dot {{ width:6px; height:6px; border-radius:50%; background:#FF9A4D; margin-left:auto }}
.win {{ background:#1B1F28; border-radius:12px; overflow:hidden; border:1px solid #2A3040 }}
.win .bar {{ height:34px; background:#20242E; display:flex; align-items:center; gap:9px; padding:0 12px }}
.win .bar img {{ width:18px; height:18px }}
.win .bar span {{ color:#C9CFDA; font-size:12.5px }}
.win .body {{ padding:16px; display:flex; flex-direction:column; gap:9px }}
.win .body i {{ display:block; height:7px; border-radius:4px; background:#2C3242 }}
.files {{ background:#FBFCFD; border:1px solid #E6EAF0; border-radius:12px; padding:8px 12px }}
.frow {{ display:flex; align-items:center; gap:10px; padding:6px 0; font-size:13.5px; color:#3D4657 }}
.frow img {{ flex:0 0 auto }}
.frow .m {{ color:#98A1B1; font-size:12px; margin-left:auto }}
.light {{ background:#F4F5F7; border:1px solid #E4E8EE; border-radius:12px; padding:18px;
  display:flex; align-items:center; gap:20px }}
.light span {{ font-size:13px; color:#7C8598 }}
.foot {{ margin-top:40px; font-size:14px; color:#8A93A5; line-height:1.6 }}
</style></head><body><main>

<div class="eyebrow">Kognit &middot; icon system</div>
<h1>The Node&nbsp;K</h1>
<p class="sub">A K drawn as a knowledge graph: one stem for the line of code, two branches,
and the upper branch lit at its end &mdash; the AI reading along with you. Vector master,
nine raster sizes, one monochrome panel variant.</p>

<div class="hero">
  <div class="big"><img src="{b64('kognit_512.png')}" alt="Kognit 512"></div>
  <div class="notes">
    <h2>Why this shape</h2>
    <p>A letter mark stays legible in a taskbar, a window title, and a file list &mdash; the
    three places a Linux editor is actually seen. The two node terminals turn that letter into
    something more specific than a typeface: branches meeting at a point, one of them active.</p>
    <ul>
      <li><b>Graphite tile</b> matches the editor&rsquo;s own dark chrome, so the icon sits in the same family as the app.</li>
      <li><b>Ember node</b> is the single warm note &mdash; a nod to Rust without a crab or a gear.</li>
      <li><b>Ivory K</b> keeps contrast high at 16&nbsp;px, where gradients and detail disappear.</li>
    </ul>
  </div>
</div>

<div class="card">
  <h2>Standard sizes &mdash; shown at actual pixel size</h2>
  <div class="ladder">{ladder}</div>
</div>

<div class="card">
  <h2>Palette</h2>
  <div class="sws">{swatches}</div>
</div>

<div class="card">
  <h2>In place</h2>
  <div class="context">
    <div class="ctx">
      <h3>KDE panel, 32&nbsp;px</h3>
      <div class="panel"><img src="{b64('kognit_32.png')}" alt=""><span class="t">kognit &mdash; src/main.rs</span><i class="dot"></i></div>
      <h3 style="margin-top:22px">Window title bar, 18&nbsp;px</h3>
      <div class="win"><div class="bar"><img src="{b64('kognit_22.png')}" alt=""><span>main.rs &mdash; kognit</span></div>
        <div class="body"><i style="width:62%"></i><i style="width:78%"></i><i style="width:44%"></i><i style="width:70%"></i></div></div>
    </div>
    <div class="ctx">
      <h3>File manager list, 16 / 22 / 24&nbsp;px</h3>
      <div class="files">
        <div class="frow"><img src="{b64('kognit_16.png')}" width="16" height="16" alt="">kognit.desktop<span class="m">1.2 kB</span></div>
        <div class="frow"><img src="{b64('kognit_22.png')}" width="22" height="22" alt="">kognit.desktop<span class="m">1.2 kB</span></div>
        <div class="frow"><img src="{b64('kognit_24.png')}" width="24" height="24" alt="">kognit.desktop<span class="m">1.2 kB</span></div>
      </div>
      <h3 style="margin-top:22px">Light background check</h3>
      <div class="light"><img src="{b64('kognit_64.png')}" width="64" height="64" alt=""><span>The tile carries its own contrast, so it needs no dark theme.</span></div>
    </div>
  </div>
</div>

<p class="foot">Master: <code>kognit.svg</code> (512 grid, no text, no raster effects) &middot;
16 and 24&nbsp;px are drawn as separate simplified files, not downscaled &middot;
monochrome <code>kognit-symbolic.svg</code> follows the KDE <code>-symbolic</code> convention.</p>

</main></body></html>"""

out_html = os.path.join(BASE, "preview.html")
open(out_html, "w").write(html)

with sync_playwright() as p:
    browser = p.chromium.launch(executable_path="/usr/bin/chromium")
    page = browser.new_page(viewport={"width": 1360, "height": 1200}, device_scale_factor=2)
    page.goto("file://" + out_html)
    page.wait_for_timeout(500)
    page.locator("main").screenshot(path=os.path.join(BASE, "kognit-icon-preview.png"))
    browser.close()
print("preview written")
