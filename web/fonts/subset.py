"""Cut the browser demo's fonts from the upstream releases.

    uv run --with fonttools python web/fonts/subset.py CASCADIA_ZIP INTER_ZIP

Inter 4.1        https://github.com/rsms/inter/releases/tag/v4.1
Cascadia 2407.24 https://github.com/microsoft/cascadia-code/releases/tag/v2407.24

Both use the SIL Open Font License, which is in LICENSE.txt. "Cascadia Code" is a reserved
name there, so the modified files carry another one.
"""
import io
import pathlib
import sys
import zipfile

from fontTools import subset
from fontTools.ttLib import TTFont

HERE = pathlib.Path(__file__).parent
# Latin, Greek and Cyrillic, punctuation, currency, arrows and a few signs the app draws.
TEXT = "0020-007E 00A0-017F 0192 02C6 02DC 0370-03FF 0400-045F 2010-2027 2030-203A 2044 20AC 2116 2122 2190-2199 21A9 21B5 2212 221E 2248 2260 2264 2265 25CF FFFD"
# The terminal also needs lines, blocks, shapes and Braille for charts.
GRID = TEXT + " 2196-21FF 2500-259F 25A0-25FF 2713 2717 2800-28FF"


def ranges(text):
    for part in text.split():
        low, _, high = part.partition("-")
        yield from range(int(low, 16), int(high or low, 16) + 1)


def cut(data, name, family, chars):
    options = subset.Options(hinting=False, layout_features=["kern", "mark", "mkmk", "ccmp", "locl"])
    options.name_IDs = [0, 1, 2, 3, 4, 5, 6, 7, 13, 14]
    font = TTFont(io.BytesIO(data))
    cutter = subset.Subsetter(options)
    cutter.populate(unicodes=ranges(chars))
    cutter.subset(font)
    for record in font["name"].names:
        if record.nameID in (1, 3, 4, 6):
            record.string = family.replace(" ", "") if record.nameID in (3, 6) else family
    font.save(HERE / name)
    print(name, (HERE / name).stat().st_size)


cascadia, inter = (zipfile.ZipFile(p) for p in sys.argv[1:])
cut(inter.read("extras/ttf/Inter-Regular.ttf"), "sans.ttf", "Pirogue Web Sans", TEXT)
cut(inter.read("extras/ttf/Inter-SemiBold.ttf"), "sans-semibold.ttf", "Pirogue Web Sans SemiBold", TEXT)
cut(cascadia.read("ttf/static/CascadiaMono-Regular.ttf"), "mono.ttf", "Pirogue Web Mono", GRID)
cut(cascadia.read("ttf/static/CascadiaMono-Bold.ttf"), "mono-bold.ttf", "Pirogue Web Mono Bold", GRID)
