"""Crops a full-window screenshot for the docs (see run.sh).

usage: crop.py full.png out.png "<shot spec>" scale

Sizes below are in logical pixels of the 1280x800 window; run.sh opens the
right dock 360 wide and the bottom dock 260 tall.
"""
import sys

from PIL import Image

full, out, spec, scale = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
opts = dict(kv.split("=", 1) for kv in spec.split())
img = Image.open(full).convert("RGB")
W, H = 1280, 800
STATUS = 28  # the status bar's height


def trim_bottom(box, pad=16, min_h=60):
    """Cuts the empty space below the content of a dock box."""
    x0, y0, x1, y1 = [v * scale for v in box]
    region = img.crop((x0, y0, x1, y1))
    bg = region.getpixel((region.width - 2, region.height - 2))
    px = region.load()
    last = 0
    for y in range(region.height):
        if any(px[x, y] != bg for x in range(4, region.width - 4, 2)):
            last = y
    bottom = min(region.height, max(last + pad * scale, min_h * scale))
    return region.crop((0, 0, region.width, bottom))


mode = opts.get("crop", "window")
if "rect" in opts:
    x, y, w, h = (int(v) for v in opts["rect"].split(","))
    shot = img.crop((x * scale, y * scale, (x + w) * scale, (y + h) * scale))
elif mode == "right":
    shot = trim_bottom((W - 361, 0, W, H - STATUS))
elif mode == "bottom":
    shot = img.crop((0, (H - STATUS - 261) * scale, W * scale, (H - STATUS) * scale))
elif mode == "status":
    shot = img.crop((0, (H - STATUS - 1) * scale, W * scale, H * scale))
else:
    shot = img.crop((0, 0, W * scale, H * scale))
shot.save(out, optimize=True)
