#!/usr/bin/env python3
"""Render the app icon.

The icon is a folded N: one strip of sheet, folded back at the top and
forward again at the bottom, so the diagonal shows the strip's rust-coloured
reverse side. It's a nod to the Neovim logo by Jason Long (CC BY 3.0), with
Rust's colour on the back. Rather than drawing the folds, this script builds
the strip in 3D (two cylindrical folds of a small radius), lights it, and
rasterises it, which is what makes the folds and the shading look natural.

The master is drawn on a 1024 grid with the tile inset the way macOS
expects (864px tile, 80px margin). Linux icons and the window icon crop to
the tile, because the margin wastes pixels at 16-48px.

Writes:
  packaging/icon/neovim-gpui.png            the 1024px master
  packaging/macos/AppIcon.icns              for the .app bundle
  packaging/linux/icons/hicolor/<n>x<n>/apps/neovim-gpui.png
  crates/app/assets/app-icon.png            the window icon (X11), 256px
  packaging/windows/neovim-gpui.ico         the .exe's icon (crates/app/build.rs)

Needs numpy and Pillow (pip install numpy pillow). Takes about a minute.

Usage: python3 scripts/build-app-icon.py
"""

import math
import pathlib

import numpy as np
from PIL import Image, ImageDraw, ImageFilter

ROOT = pathlib.Path(__file__).resolve().parent.parent
LINUX_SIZES = [16, 24, 32, 48, 64, 128, 256, 512]
ICNS_SIZES = [16, 32, 64, 128, 256, 512, 1024]
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]

# The design, in units of a 512 grid.
STRIP_WIDTH = 80.0
FOLD_RADIUS = 3.0
CREASE_RISE = 22.0  # how much the folds rise across the strip's width
DIAGONAL = 300.0  # distance between the two folds, across them
UPRIGHT = 250.0  # length of each upright, from its fold
BOX = (128, 112, 384, 400)  # where the N sits
TILE = (40, 40, 472, 472, 96)  # x0, y0, x1, y1, corner radius

FRONT = [(0, "#2cb7f7"), (0.5, "#1fa5b8"), (1, "#8fd347")]  # left to right
BACK = [(0, "#4a1406"), (0.4, "#a8381a"), (0.75, "#e8642a"), (1, "#ffb46a")]  # top left to bottom right
TILE_TOP, TILE_BOTTOM = "#1a2331", "#0a0f17"
LIGHT = (-0.35, -0.55, 0.76)  # screen space, y down, z towards the viewer
AMBIENT, SPECULAR, SHININESS = 0.55, 0.35, 40
SHADOW = 0.55  # how dark the uprights' shadow on the diagonal is
SHADOW_BLUR, SHADOW_OFFSET = 10, (4, 6)


def hex_rgb(h):
    return np.array([int(h[i : i + 2], 16) / 255 for i in (1, 3, 5)])


def gradient(t, stops):
    t = np.clip(t, 0, 1)
    out = np.zeros(np.shape(t) + (3,))
    for (o0, c0), (o1, c1) in zip(stops, stops[1:]):
        m = (t >= o0) & (t <= o1)
        f = ((t - o0) / (o1 - o0))[..., None]
        out[m] = (hex_rgb(c0) * (1 - f) + hex_rgb(c1) * f)[m]
    return out


def strip():
    """The folded strip as a grid of 3D points (rows run along the strip).

    The flat strip is vertical, x in [0, w]. Both creases are parallel lines
    across it; everything past a crease is wrapped round a cylinder of radius
    r and then continues flat, 2r behind. The far fold is applied first, then
    the near one moves everything past it as one rigid piece.
    """
    w, r, k = STRIP_WIDTH, FOLD_RADIUS, CREASE_RISE
    along = np.array([w, -k]) / math.hypot(w, k)
    n = np.array([along[1], -along[0]])
    if n[1] > 0:
        n = -n  # n points up the strip, past the crease
    p1 = np.array([0.0, k])
    p2 = p1 + n * DIAGONAL
    arc = math.pi * r
    ts = np.unique(
        np.concatenate(
            [
                np.linspace(-UPRIGHT, 0, 60),
                np.linspace(0, arc, 40),
                np.linspace(arc, DIAGONAL, 120),
                np.linspace(DIAGONAL, DIAGONAL + arc, 40),
                np.linspace(DIAGONAL + arc, DIAGONAL + arc + UPRIGHT, 60),
            ]
        )
    )
    u, t = np.meshgrid(np.linspace(0, w, 24), ts)
    pts = np.stack([u, k + (t - u * n[0]) / n[1], np.zeros_like(u)], -1)

    def fold(q, origin, dist):
        q = q.copy()
        d = (q[..., 0] - origin[0]) * n[0] + (q[..., 1] - origin[1]) * n[1]
        foot = q[..., :2] - n * d[..., None]
        wrap = (dist > 0) & (dist <= arc)
        a = dist / r
        wrapped = foot + n * (r * np.sin(a))[..., None]
        q[wrap, :2] = wrapped[wrap]
        q[wrap, 2] = -(r - r * np.cos(a))[wrap]
        rigid = dist > arc  # rotate 180 degrees about the fold's axis
        moved = foot + n * (arc - d)[..., None]
        q[rigid, :2] = moved[rigid]
        q[rigid, 2] = (-2 * r - q[..., 2])[rigid]
        return q

    pts = fold(pts, p2, t - DIAGONAL)
    return fold(pts, p1, t)


def render_n(size):
    """The N alone on a transparent square, `size` px for the 512 grid."""
    q = strip()
    xs, ys = q[..., 0], q[..., 1]
    bx0, by0, bx1, by1 = BOX
    s = min((bx1 - bx0) / np.ptp(xs), (by1 - by0) / np.ptp(ys))
    scale = size / 512
    X = ((xs - (xs.max() + xs.min()) / 2) * s + (bx0 + bx1) / 2) * scale
    Y = ((ys - (ys.max() + ys.min()) / 2) * s + (by0 + by1) / 2) * scale
    Z = q[..., 2] * s * scale
    gx = (X / scale - bx0) / (bx1 - bx0)
    gy = gx * 0.5 + (Y / scale - by0) / (by1 - by0) * 0.5

    img = np.zeros((size, size, 3))
    alpha = np.zeros((size, size))
    zbuf = np.full((size, size), -1e9)
    front_mask = np.zeros((size, size))
    back_mask = np.zeros((size, size))
    light = np.array(LIGHT) / np.linalg.norm(LIGHT)
    half = (light + [0, 0, 1]) / np.linalg.norm(light + [0, 0, 1])

    rows, cols = X.shape
    for i in range(rows - 1):
        for j in range(cols - 1):
            for tri in (((i, j), (i + 1, j), (i, j + 1)), ((i + 1, j), (i + 1, j + 1), (i, j + 1))):
                p = np.array([[X[a], Y[a], Z[a]] for a in tri])
                normal = np.cross(p[1] - p[0], p[2] - p[0])
                length = np.linalg.norm(normal)
                if length == 0:
                    continue
                normal /= length
                front = normal[2] > 0
                if not front:
                    normal = -normal
                x0, x1 = max(0, math.floor(p[:, 0].min())), min(size - 1, math.ceil(p[:, 0].max()))
                y0, y1 = max(0, math.floor(p[:, 1].min())), min(size - 1, math.ceil(p[:, 1].max()))
                if x1 < x0 or y1 < y0:
                    continue
                px, py = np.meshgrid(np.arange(x0, x1 + 1) + 0.5, np.arange(y0, y1 + 1) + 0.5)
                den = (p[1, 1] - p[2, 1]) * (p[0, 0] - p[2, 0]) + (p[2, 0] - p[1, 0]) * (p[0, 1] - p[2, 1])
                if abs(den) < 1e-12:
                    continue
                l0 = ((p[1, 1] - p[2, 1]) * (px - p[2, 0]) + (p[2, 0] - p[1, 0]) * (py - p[2, 1])) / den
                l1 = ((p[2, 1] - p[0, 1]) * (px - p[2, 0]) + (p[0, 0] - p[2, 0]) * (py - p[2, 1])) / den
                l2 = 1 - l0 - l1
                z = l0 * p[0, 2] + l1 * p[1, 2] + l2 * p[2, 2]
                sub = zbuf[y0 : y1 + 1, x0 : x1 + 1]
                m = (l0 >= -1e-6) & (l1 >= -1e-6) & (l2 >= -1e-6) & (z > sub)
                if not m.any():
                    continue
                if front:
                    base = gradient(l0 * gx[tri[0]] + l1 * gx[tri[1]] + l2 * gx[tri[2]], FRONT)
                else:
                    base = gradient(l0 * gy[tri[0]] + l1 * gy[tri[1]] + l2 * gy[tri[2]], BACK)
                diffuse = max(0.0, float(normal @ light))
                spec = max(0.0, float(normal @ half)) ** SHININESS
                colour = np.clip(base * (AMBIENT + (1 - AMBIENT) * diffuse) + SPECULAR * spec, 0, 1)
                sub[m] = z[m]
                img[y0 : y1 + 1, x0 : x1 + 1][m] = colour[m]
                alpha[y0 : y1 + 1, x0 : x1 + 1][m] = 1
                front_mask[y0 : y1 + 1, x0 : x1 + 1][m] = 1.0 if front else 0.0
                back_mask[y0 : y1 + 1, x0 : x1 + 1][m] = 0.0 if front else 1.0

    # The uprights' soft shadow on the diagonal behind them.
    shadow = Image.fromarray((front_mask * 255).astype(np.uint8)).filter(
        ImageFilter.GaussianBlur(SHADOW_BLUR * scale)
    )
    shadow = np.roll(
        np.asarray(shadow) / 255.0,
        (int(SHADOW_OFFSET[1] * scale), int(SHADOW_OFFSET[0] * scale)),
        (0, 1),
    )
    img *= (1 - SHADOW * shadow * back_mask)[..., None]
    return Image.fromarray((np.dstack([img, alpha]) * 255).astype(np.uint8), "RGBA")


def render_tile(size):
    x0, y0, x1, y1, radius = (v * size / 512 for v in TILE)
    ramp = np.linspace(0, 1, size)[:, None, None]
    colours = hex_rgb(TILE_TOP) * (1 - ramp) + hex_rgb(TILE_BOTTOM) * ramp
    fill = np.broadcast_to(colours, (size, size, 3))
    mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(mask).rounded_rectangle((x0, y0, x1, y1), radius, fill=255)
    tile = Image.fromarray((fill * 255).astype(np.uint8), "RGB").convert("RGBA")
    tile.putalpha(mask)
    edge = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(edge).rounded_rectangle(
        (x0, y0, x1, y1), radius, outline=(255, 255, 255, 31), width=max(1, size // 512)
    )
    tile.alpha_composite(edge)
    return tile


def main():
    big = 2048  # drawn at twice the master's size, for antialiasing
    icon = render_tile(big)
    icon.alpha_composite(render_n(big))
    master = icon.resize((1024, 1024), Image.LANCZOS)
    master.save(ROOT / "packaging/icon/neovim-gpui.png", optimize=True)

    out = ROOT / "packaging/macos/AppIcon.icns"
    out.parent.mkdir(parents=True, exist_ok=True)
    master.save(out, sizes=[(s, s) for s in ICNS_SIZES])

    x0, y0, x1, y1, _ = (round(v * big / 512) for v in TILE)
    tight = icon.crop((x0, y0, x1, y1))
    for size in LINUX_SIZES:
        path = ROOT / f"packaging/linux/icons/hicolor/{size}x{size}/apps/neovim-gpui.png"
        path.parent.mkdir(parents=True, exist_ok=True)
        tight.resize((size, size), Image.LANCZOS).save(path, optimize=True)
    tight.resize((256, 256), Image.LANCZOS).save(ROOT / "crates/app/assets/app-icon.png", optimize=True)
    ico = ROOT / "packaging/windows/neovim-gpui.ico"
    ico.parent.mkdir(parents=True, exist_ok=True)
    tight.resize((256, 256), Image.LANCZOS).save(ico, sizes=[(s, s) for s in ICO_SIZES])


if __name__ == "__main__":
    main()
