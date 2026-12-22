"""Builds crates/app/assets/icons.ttf: the icons Portius uses, taken from
Fluent UI System Icons (MIT) and put on the code points of Segoe Fluent Icons.
Windows brings that font along, Linux and macOS get this one.

    python tools/make-icon-font.py <folder with FluentSystemIcons-Regular/-Filled .ttf and .json>

Needs fonttools. Source: github.com/microsoft/fluentui-system-icons, folder fonts
"""

import json
import sys
from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont

OUT = Path(__file__).resolve().parent.parent / "crates/app/assets/icons.ttf"
EM = 2048
GROW = 1.15
ICONS = {
    0xE928: "fingerprint", 0xE721: "search", 0xE711: "dismiss", 0xE8BB: "dismiss",
    0xE710: "add", 0xE72E: "lock_closed", 0xE74D: "delete", 0xE70F: "edit",
    0xE768: "play", 0xE73E: "checkmark", 0xE7BA: "warning", 0xE789: "live",
    0xE713: "settings", 0xE898: "arrow_upload", 0xE896: "arrow_download",
    0xE8C8: "copy", 0xE72C: "arrow_clockwise", 0xE8B5: "arrow_import",
    0xE7B3: "eye", 0xED1A: "eye_off", 0xE735: "star:filled", 0xE8CB: "arrow_sort",
    0xE77F: "clipboard_paste", 0xE8B3: "select_all_on", 0xE7C3: "document",
    0xE946: "info", 0xE921: "subtract", 0xE922: "maximize", 0xE923: "square_multiple",
}


def main() -> None:
    src = Path(sys.argv[1])
    fonts = {}
    for style in ("Regular", "Filled"):
        base = src / f"FluentSystemIcons-{style}"
        fonts[style.lower()] = (TTFont(f"{base}.ttf"), json.loads(Path(f"{base}.json").read_text()))

    glyphs = {".notdef": TTGlyphPen(None).glyph()}
    cmap = {}
    for code, name in ICONS.items():
        name, _, style = name.partition(":")
        style = style or "regular"
        font, codes = fonts[style]
        glyph = font.getBestCmap()[codes[f"ic_fluent_{name}_20_{style}"]]
        # A bit larger, Segoe has less empty space around its icons
        scale = GROW * EM / font["head"].unitsPerEm
        # The icons sit on the square from descent to ascent
        edge = -(GROW - 1) / 2 * EM
        shift = edge - font["hhea"].descent * scale
        pen = TTGlyphPen(None)
        font.getGlyphSet()[glyph].draw(TransformPen(pen, (scale, 0, 0, scale, edge, shift)))
        glyphs[f"uni{code:04X}"] = pen.glyph()
        cmap[code] = f"uni{code:04X}"

    fb = FontBuilder(EM, isTTF=True)
    fb.setupGlyphOrder(list(glyphs))
    fb.setupCharacterMap(cmap)
    fb.setupGlyf(glyphs)
    fb.setupHorizontalMetrics({g: (EM, fb.font["glyf"][g].xMin if hasattr(fb.font["glyf"][g], "xMin") else 0) for g in glyphs})
    fb.setupHorizontalHeader(ascent=EM, descent=0)
    fb.setupNameTable({"familyName": "Portius Icons", "styleName": "Regular",
                       "copyright": "Copyright (c) 2020 Microsoft Corporation, MIT License"})
    fb.setupOS2(sTypoAscender=EM, sTypoDescender=0, usWinAscent=EM, usWinDescent=0)
    fb.setupPost(keepGlyphNames=False)
    fb.save(OUT)
    print(f"{len(cmap)} icons, {OUT.stat().st_size} bytes")


main()
