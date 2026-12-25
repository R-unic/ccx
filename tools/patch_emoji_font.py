"""Make the bundled emoji font work with DirectWrite and ccx's themes (crates/ccx-app/assets/fonts/README.md).

    pip install fonttools
    python tools/patch_emoji_font.py twemoji-colrv0.ttf crates/ccx-app/assets/fonts/twemoji-colrv0.ttf

DirectWrite does not hand U+FE0F to a font's ligatures, so every sequence that contains one (heart on fire, the
rainbow flag) gets a second ligature without it. Near-black text symbols are recoloured grey.
"""
import sys

from fontTools.ttLib import TTFont
from fontTools.ttLib.tables import otTables


def add_ligatures_without(font, selector):
    """For each ligature whose components include `selector`'s glyph, add the same ligature without it."""
    skip = font.getBestCmap()[selector]
    added = 0
    for lookup in font["GSUB"].table.LookupList.Lookup:
        for table in lookup.SubTable:
            table = getattr(table, "ExtSubTable", table)
            for first, ligatures in getattr(table, "ligatures", {}).items():
                known = {tuple(ligature.Component) for ligature in ligatures}
                for ligature in list(ligatures):
                    short = tuple(glyph for glyph in ligature.Component if glyph != skip)
                    if len(short) == len(ligature.Component) or short in known:
                        continue
                    if not short:
                        continue
                    twin = otTables.Ligature()
                    twin.Component = list(short)
                    twin.CompCount = len(short) + 1
                    twin.LigGlyph = ligature.LigGlyph
                    ligatures.append(twin)
                    known.add(short)
                    added += 1
                # The first match wins, so longer ligatures go first.
                ligatures.sort(key=lambda ligature: -len(ligature.Component))
    return added


# Symbols that read as text (✔ ✖ ➕ ➖ ➗ ➰ ➿ 〰 💱 💲). Twemoji draws them nearly black, lost on a dark theme.
SYMBOLS = (0x2714, 0x2716, 0x2795, 0x2796, 0x2797, 0x27B0, 0x27BF, 0x3030, 0x1F4B1, 0x1F4B2)
NEAR_BLACK = (0x31, 0x37, 0x3D)
GREY = (0x88, 0x99, 0xA6)


def recolour_symbols(font):
    """Draw the near-black layers of `SYMBOLS` in a grey that reads on dark and light."""
    palette = font["CPAL"].palettes[0]
    grey = len(palette)
    palette.append(type(palette[0])(blue=GREY[2], green=GREY[1], red=GREY[0], alpha=255))
    font["CPAL"].numPaletteEntries += 1
    cmap = font.getBestCmap()
    changed = 0
    for code in SYMBOLS:
        for layer in font["COLR"].ColorLayers.get(cmap.get(code), []):
            colour = palette[layer.colorID]
            if (colour.red, colour.green, colour.blue) == NEAR_BLACK:
                layer.colorID = grey
                changed += 1
    return changed


def main():
    source, out = sys.argv[1], sys.argv[2]
    font = TTFont(source, recalcTimestamp=False)
    print("ligatures added without U+FE0F:", add_ligatures_without(font, 0xFE0F))
    print("symbol layers recoloured:", recolour_symbols(font))
    font.save(out)


if __name__ == "__main__":
    main()
