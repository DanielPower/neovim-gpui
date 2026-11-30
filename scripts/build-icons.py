#!/usr/bin/env python3
"""Bundle the Lucide icons the chrome uses.

The chrome around the editor draws its icons as SVGs from Lucide
(https://lucide.dev, ISC licensed); see docs/design.md. Only the icons
listed here are bundled. Plugins can use any of them by name
(`icon = "folder"`), so add to the list rather than drawing a glyph when the
chrome or a bundled plugin needs a new one.

The stroke is thinned from Lucide's 2 to 1.75 so 16px icons sit with 13px
text the way Lucide's own small sizes do.

Usage: python3 scripts/build-icons.py
"""

import io
import pathlib
import re
import tarfile
import urllib.request

VERSION = "0.460.0"
URL = f"https://registry.npmjs.org/lucide-static/-/lucide-static-{VERSION}.tgz"
OUT = pathlib.Path(__file__).resolve().parent.parent / "crates/app/assets/icons"
STROKE = "1.75"

ICONS = [
    # Chrome
    "chevron-down", "chevron-right", "chevrons-down-up", "x", "plus", "minus",
    "check", "circle-x", "triangle-alert", "info", "circle-help",
    "circle-check", "file", "folder", "panels-top-left", "ellipsis",
    "panel-left", "panel-right", "panel-bottom",
    # Completion kinds
    "square-function", "variable", "tag", "box", "component", "list", "type",
    "hash", "package", "key", "sigma", "scissors", "text", "link", "zap",
    "palette",
    # LSP symbol kinds (gui.symbol_icon), with the completion kinds above
    "hammer", "list-minus", "quote", "brackets", "circle-slash", "ruler",
    # For plugins (and listed in docs/api/colours-and-icons.md; a test checks it)
    "arrow-left", "arrow-right", "arrow-right-left", "at-sign", "book-open",
    "bot", "copy", "download", "eye", "file-diff", "file-plus", "folder-tree",
    "git-branch", "git-commit-horizontal", "globe", "history", "lightbulb",
    "lock", "message-square", "pencil", "refresh-cw", "search", "send",
    "settings", "sparkles", "square", "square-terminal", "terminal",
    "trash-2", "undo-2", "wrench",
    # Running, testing, debugging
    "play", "pause", "square-play", "circle-play", "circle-pause",
    "circle-stop", "skip-forward", "skip-back", "fast-forward",
    "step-forward", "repeat", "shuffle", "rotate-ccw", "rotate-cw",
    "loader-circle", "flask-conical", "test-tube", "test-tube-diagonal",
    "bug", "bug-play", "activity", "gauge", "target", "crosshair", "rocket",
    "cog", "command", "workflow", "power", "plug", "unplug",
    # Status
    "circle", "circle-dot", "circle-alert", "circle-minus", "circle-plus",
    "octagon-alert", "square-check", "square-dashed", "ban", "shield",
    "shield-check", "star", "heart", "flag", "bookmark", "pin", "pin-off",
    "bell", "trophy", "gift", "sparkle", "wand-sparkles", "sun", "moon",
    # Time
    "calendar", "calendar-days", "clock", "timer", "hourglass",
    # Lists, sorting, filtering
    "filter", "list-filter", "arrow-up-down", "arrow-down-up",
    "arrow-down-wide-narrow", "list-checks", "list-todo", "list-ordered",
    "list-tree", "text-search", "file-search", "replace", "whole-word",
    "case-sensitive", "regex", "chevron-up", "chevron-left",
    "chevrons-up-down", "arrow-up", "arrow-down", "grip-vertical", "move",
    "menu", "ellipsis-vertical", "sliders-horizontal", "toggle-left",
    "toggle-right", "maximize-2", "minimize-2", "layers", "layout-grid",
    "columns-2", "rows-2",
    # Files and code
    "save", "folder-open", "folder-plus", "folder-git-2", "file-code",
    "file-text", "files", "external-link", "code", "code-xml", "braces",
    "binary", "scroll-text", "notebook-pen", "book", "clipboard",
    "clipboard-check", "clipboard-copy", "archive", "inbox", "boxes",
    "puzzle", "tags", "tree-pine",
    # Version control
    "git-pull-request", "git-merge", "git-compare", "git-fork", "git-graph",
    "diff", "split", "merge",
    # Places and things
    "cloud", "database", "server", "cpu", "container", "monitor",
    "smartphone", "laptop", "keyboard", "house", "map-pin", "user", "users",
    "mail", "send-horizontal", "share", "share-2", "upload",
    "chart-bar", "chart-line", "chart-no-axes-column",
]


def main() -> None:
    data = urllib.request.urlopen(URL).read()
    archive = tarfile.open(fileobj=io.BytesIO(data))
    OUT.mkdir(parents=True, exist_ok=True)
    for old in OUT.glob("*.svg"):
        old.unlink()
    for name in ICONS:
        svg = archive.extractfile(f"package/icons/{name}.svg").read().decode()
        svg = re.sub(r"<!--.*?-->\s*", "", svg, flags=re.S)
        svg = re.sub(r'\s*class="[^"]*"', "", svg)
        svg = svg.replace('stroke-width="2"', f'stroke-width="{STROKE}"')
        # GPUI draws the shape as a mask in the text colour.
        svg = svg.replace('stroke="currentColor"', 'stroke="#000"')
        (OUT / f"{name}.svg").write_text(svg)
    (OUT / "LICENSE").write_bytes(archive.extractfile("package/LICENSE").read())
    # The list crates/app/src/icons.rs includes.
    rows = "".join(f'    ("{n}", include_bytes!("{n}.svg")),\n' for n in sorted(ICONS))
    (OUT / "icons.rs").write_text(
        "// Generated by scripts/build-icons.py.\n"
        f"pub const ICONS: &[(&str, &[u8])] = &[\n{rows}];\n"
    )
    print(f"wrote {len(ICONS)} icons to {OUT}")


if __name__ == "__main__":
    main()
