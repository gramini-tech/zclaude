#!/usr/bin/env python3
"""Draw cdeck's logo, favicon and extension icon from the terminal banner's glyphs.

The glyphs live in rust/src/ui/banner.rs and nowhere else. Run it after changing them; it needs
rsvg-convert for the extension's icon.png.
"""

import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CELL = 10
BLUE = ("#5ec4ff", "#7c8aff")
WARM = ("#ffb86c", "#ec6654")


def glyphs():
    """The banner's letters: each twelve rows of eight cells."""
    source = (ROOT / "rust/src/ui/banner.rs").read_text()
    found = re.findall(r"const ([A-Z]): \[&str; 12\] = \[(.*?)\];", source, re.S)
    return {name.lower(): re.findall(r'"([#.]+)"', rows) for name, rows in found}


def runs(rows):
    """Each row's stretches of filled cells, as (column, row, length)."""
    for y, row in enumerate(rows):
        for match in re.finditer("#+", row):
            yield match.start(), y, len(match.group())


def rects(shapes, fill, dx=0, dy=0):
    return "".join(
        f'<rect x="{(x + dx) * CELL}" y="{(y + dy) * CELL}" width="{n * CELL}" height="{CELL}" fill="{fill}"/>'
        for x, y, n in shapes
    )


def gradient(name, x1, x2, colours):
    return (
        f'<linearGradient id="{name}" gradientUnits="userSpaceOnUse" x1="{x1}" y1="0" x2="{x2}" y2="0">'
        f'<stop offset="0" stop-color="{colours[0]}"/><stop offset="1" stop-color="{colours[1]}"/></linearGradient>'
    )


def logo(letters):
    width = len(letters["c"][0])
    first = list(runs(letters["c"]))
    rest, at = [], width + 3
    start = at
    for letter in "deck":
        rest += [(x + at, y, n) for x, y, n in runs(letters[letter])]
        at += width + 2
    end = at - 2
    w, h = (end + 1) * CELL, 13 * CELL
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" '
        'role="img" aria-label="cdeck" shape-rendering="crispEdges">\n<title>cdeck</title>\n<defs>'
        + gradient("cdeck-c", 0, width * CELL, BLUE)
        + gradient("cdeck-deck", start * CELL, end * CELL, WARM)
        + '</defs>\n<g opacity="0.45">'
        + rects(first + rest, "#6b6b78", 1, 1)
        + "</g>\n"
        + rects(first, "url(#cdeck-c)")
        + rects(rest, "url(#cdeck-deck)")
        + "\n</svg>\n"
    )


def favicon(letters):
    mark = list(runs(letters["c"][4:]))
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120" shape-rendering="crispEdges">\n<defs>'
        + gradient("cdeck-fav", 20, 100, BLUE)
        + '</defs>\n<rect width="120" height="120" rx="20" fill="#16151c"/>\n'
        + rects(mark, "url(#cdeck-fav)", 2, 2)
        + "\n</svg>\n"
    )


def main():
    letters = glyphs()
    (ROOT / "site/logo.svg").write_text(logo(letters))
    icon = favicon(letters)
    for path in ("site/favicon.svg", "rust/assets/favicon.svg"):
        (ROOT / path).write_text(icon)
    subprocess.run(
        ["rsvg-convert", "-w", "128", "-h", "128", ROOT / "site/favicon.svg", "-o", ROOT / "extension/icon.png"],
        check=True,
    )


if __name__ == "__main__":
    main()
