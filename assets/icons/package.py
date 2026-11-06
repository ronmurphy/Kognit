#!/usr/bin/env python3
"""Assemble the KDE/freedesktop icon theme tree, a multi-size .ico, and a tarball."""
import os, shutil, tarfile
from PIL import Image

BASE = os.path.dirname(os.path.abspath(__file__))
PNG = os.path.join(BASE, "png")
SVG = os.path.join(BASE, "svg")
DIST = os.path.join(BASE, "dist")
HICOLOR = os.path.join(DIST, "hicolor")

SIZES = [16, 22, 24, 32, 48, 64, 128, 256, 512]

if os.path.isdir(DIST):
    shutil.rmtree(DIST)

for s in SIZES:
    d = os.path.join(HICOLOR, f"{s}x{s}", "apps")
    os.makedirs(d, exist_ok=True)
    shutil.copy(os.path.join(PNG, f"kognit_{s}.png"), os.path.join(d, "kognit.png"))

scalable = os.path.join(HICOLOR, "scalable", "apps")
os.makedirs(scalable, exist_ok=True)
shutil.copy(os.path.join(SVG, "kognit.svg"), os.path.join(scalable, "kognit.svg"))
shutil.copy(os.path.join(SVG, "kognit-symbolic.svg"), os.path.join(scalable, "kognit-symbolic.svg"))

# --- multi-resolution .ico (Windows tray, Qt tools, some package tooling) ---
ico_sizes = [16, 24, 32, 48, 64, 128, 256]
imgs = [Image.open(os.path.join(PNG, f"kognit_{s}.png")).convert("RGBA") for s in ico_sizes]
imgs[0].save(os.path.join(DIST, "kognit.ico"), format="ICO",
             sizes=[(s, s) for s in ico_sizes], append_images=imgs[1:])

# --- macOS-style rounded .icns is out of scope for a Linux-only app ---

# --- tarball that mirrors $XDG_DATA_HOME/icons ---
tar_path = os.path.join(DIST, "kognit-icons.tar.gz")
with tarfile.open(tar_path, "w:gz") as tar:
    tar.add(HICOLOR, arcname="hicolor")

print("sizes:", SIZES)
for root, _, files in os.walk(DIST):
    for f in sorted(files):
        print(os.path.relpath(os.path.join(root, f), BASE))
