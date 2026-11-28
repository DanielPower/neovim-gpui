#!/usr/bin/env python3
"""Build the bundled icon font from Nerd Fonts' "Symbols Nerd Font Mono".

GPUI refuses to load any font without an `m` glyph (it measures with `m`), and
the symbols-only Nerd Font has no letters at all. So we add an empty `m`, and
rename the family so it can't clash with a Nerd Font the user installed.

Usage: python3 scripts/build-icon-font.py   (needs `pip install fonttools`)
"""

import io
import pathlib
import urllib.request
import zipfile

from fontTools.ttLib import TTFont
from fontTools.ttLib.tables._g_l_y_f import Glyph

VERSION = "v3.5.1"
URL = f"https://github.com/ryanoasis/nerd-fonts/releases/download/{VERSION}/NerdFontsSymbolsOnly.zip"
FAMILY = "Neovim GPUI Symbols"
OUT = pathlib.Path(__file__).resolve().parent.parent / "crates/app/assets/fonts"


def main() -> None:
    archive = zipfile.ZipFile(io.BytesIO(urllib.request.urlopen(URL).read()))
    font = TTFont(io.BytesIO(archive.read("SymbolsNerdFontMono-Regular.ttf")))

    # An empty `m`, one em-advance wide like the font's other glyphs.
    advance = font["hhea"].advanceWidthMax
    order = font.getGlyphOrder()
    if "m" not in order:
        font["glyf"].glyphs["m"] = Glyph()
        font["hmtx"].metrics["m"] = (advance, 0)
        font.setGlyphOrder(order + ["m"])
    for table in font["cmap"].tables:
        if table.isUnicode():
            table.cmap[ord("m")] = "m"

    name = font["name"]
    for record in list(name.names):
        if record.nameID in (1, 16):
            name.setName(FAMILY, record.nameID, record.platformID, record.platEncID, record.langID)
        elif record.nameID in (4,):
            name.setName(f"{FAMILY} Regular", 4, record.platformID, record.platEncID, record.langID)
        elif record.nameID == 6:
            name.setName("NeovimGPUISymbols-Regular", 6, record.platformID, record.platEncID, record.langID)

    OUT.mkdir(parents=True, exist_ok=True)
    font.save(OUT / "NeovimGPUISymbols-Regular.ttf")
    (OUT / "NerdFonts-LICENSE").write_bytes(archive.read("LICENSE"))
    print(f"wrote {OUT / 'NeovimGPUISymbols-Regular.ttf'} from Nerd Fonts {VERSION}")


if __name__ == "__main__":
    main()
