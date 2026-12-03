#!/usr/bin/env python3
"""Build the bundled UI font from Inter.

The chrome around the editor (docks, tabs, status bar, popups) is set in a
proportional UI font; see docs/design.md. We bundle Inter, cut down to the
Latin, Greek and Cyrillic ranges plus punctuation, arrows and a few symbols,
and renamed so it can't clash with an Inter the user installed (a different
version could mix weights from both).

Characters outside the subset fall back to the platform's fonts as usual.

Usage: python3 scripts/build-ui-font.py   (needs `pip install fonttools`)
"""

import io
import pathlib
import urllib.request
import zipfile

from fontTools import subset
from fontTools.ttLib import TTFont

VERSION = "4.1"
URL = f"https://github.com/rsms/inter/releases/download/v{VERSION}/Inter-{VERSION}.zip"
FAMILY = "Neovim GPUI Sans"
OUT = pathlib.Path(__file__).resolve().parent.parent / "crates/app/assets/fonts"
STYLES = ["Regular", "Italic", "Medium", "SemiBold", "Bold", "BoldItalic"]
UNICODES = [
    *range(0x20, 0x7F),  # ASCII
    *range(0xA0, 0x250),  # Latin-1, Latin Extended-A and B
    *range(0x370, 0x400),  # Greek
    *range(0x400, 0x500),  # Cyrillic
    *range(0x2000, 0x2070),  # General punctuation
    *range(0x20A0, 0x20C0),  # Currency
    *range(0x2100, 0x2150),  # Letterlike symbols
    *range(0x2190, 0x2200),  # Arrows
    *range(0x2200, 0x2300),  # Mathematical operators
    *range(0x2300, 0x2400),  # Miscellaneous technical (⌘ ⌥ ⏎)
    *range(0x25A0, 0x2600),  # Geometric shapes (● ○ ▸)
    0x2713, 0x2717, 0x2715,  # ✓ ✗ ✕
]


def main() -> None:
    archive = zipfile.ZipFile(io.BytesIO(urllib.request.urlopen(URL).read()))
    OUT.mkdir(parents=True, exist_ok=True)
    for style in STYLES:
        font = TTFont(io.BytesIO(archive.read(f"extras/ttf/Inter-{style}.ttf")))
        options = subset.Options()
        # Keep kerning, tabular figures and contextual alternates, and the
        # l with a tail (cv05) that key hints use, so `l` and `I` differ.
        options.layout_features = ["kern", "liga", "calt", "tnum", "case", "ccmp", "locl", "mark", "mkmk", "cv05"]
        options.name_IDs = ["*"]
        options.notdef_outline = True
        subsetter = subset.Subsetter(options)
        subsetter.populate(unicodes=UNICODES)
        subsetter.subset(font)
        name = font["name"]
        sub = style if style != "Regular" else "Regular"
        for record in name.names:
            text = record.toUnicode()
            if record.nameID in (1, 16):
                record.string = FAMILY
            elif record.nameID == 4:
                record.string = f"{FAMILY} {sub}" if sub != "Regular" else FAMILY
            elif record.nameID == 6:
                record.string = f"NeovimGPUISans-{style}"
            elif record.nameID == 3:
                record.string = f"{FAMILY} {style} {VERSION}"
            else:
                record.string = text
        path = OUT / f"NeovimGPUISans-{style}.ttf"
        font.save(path)
        print(f"wrote {path} ({path.stat().st_size // 1024} KB)")
    (OUT / "Inter-LICENSE.txt").write_bytes(archive.read("LICENSE.txt"))


if __name__ == "__main__":
    main()
