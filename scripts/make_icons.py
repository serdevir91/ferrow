"""Draws the Ferrow mark into assets/: a white wireframe globe (the web) whose equator is an arrow
that leaves the globe (Ferrow), on a sky-to-blue gradient. Same 108-unit geometry as
android/app/src/main/res/drawable/ic_launcher_foreground.xml."""
import sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

OUT = Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent / "assets")
TOP, BOTTOM = (56, 189, 248), (37, 99, 235)   # #38BDF8 -> #2563EB, top-left to bottom-right
WHITE = (255, 255, 255, 255)
SS = 4  # supersampling for smooth edges
CX, CY, R = 45, 54, 22          # globe
MER_RX = 9                       # meridian ellipse half-width
LAT_DY = 11                     # latitude lines above/below the equator
RING, LINE, SHAFT = 4.5, 3, 5  # stroke widths
SHAFT_END = 76                   # arrow shaft (the equator) runs from the globe's left edge to here
HEAD = [(73, 45), (87, 54), (73, 63)]


def ellipse(d, s, cx, cy, rx, ry, w):
    d.ellipse([(cx - rx) * s, (cy - ry) * s, (cx + rx) * s, (cy + ry) * s], outline=WHITE, width=round(w * s))


def mark(size: int, rounded: bool = True, background: bool = True) -> Image.Image:
    big = size * SS
    s = big / 108
    im = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    if background:
        grad = Image.new("RGBA", (big, big))
        gd = ImageDraw.Draw(grad)
        for i in range(2 * big):  # diagonal gradient
            t = i / (2 * big - 1)
            gd.line([(i, 0), (0, i)], fill=tuple(round(a + (b - a) * t) for a, b in zip(TOP, BOTTOM)) + (255,), width=2)
        mask = Image.new("L", (big, big), 0)
        ImageDraw.Draw(mask).rounded_rectangle([0, 0, big - 1, big - 1], radius=int(24 * s) if rounded else 0, fill=255)
        im.paste(grad, (0, 0), mask)
    # Grid lines inside the globe, clipped to its disc.
    grid = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    g = ImageDraw.Draw(grid)
    ellipse(g, s, CX, CY, MER_RX, R, LINE)                  # meridian
    for dy in (-LAT_DY, LAT_DY):                            # latitudes
        g.line([((CX - R) * s, (CY + dy) * s), ((CX + R) * s, (CY + dy) * s)], fill=WHITE, width=round(LINE * s))
    disc = Image.new("L", (big, big), 0)
    ImageDraw.Draw(disc).ellipse([(CX - R) * s, (CY - R) * s, (CX + R) * s, (CY + R) * s], fill=255)
    im.paste(grid, (0, 0), Image.composite(grid.getchannel("A"), Image.new("L", (big, big), 0), disc))
    d = ImageDraw.Draw(im)
    ellipse(d, s, CX, CY, R, R, RING)                       # globe outline
    d.line([((CX - R) * s, CY * s), (SHAFT_END * s, CY * s)], fill=WHITE, width=round(SHAFT * s))  # equator = arrow
    d.polygon([(x * s, y * s) for x, y in HEAD], fill=WHITE)
    return im.resize((size, size), Image.LANCZOS)


def mac_icon(size: int = 1024) -> Image.Image:
    """macOS app icon: the mark at 824/1024 with a transparent margin (Apple's icon grid)."""
    im = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    inner = round(size * 824 / 1024)
    off = (size - inner) // 2
    im.paste(mark(inner), (off, off))
    return im


# File types Ferrow opens: Explorer shows what the file is, not which app opens it.
DOCS = {"pdf": ("PDF", (220, 38, 38)), "html": ("HTML", (37, 99, 235)), "svg": ("SVG", (217, 119, 6)), "torrent": ("", (5, 150, 105))}
FONT = "/System/Library/Fonts/Supplemental/Arial Bold.ttf"
ICO = (16, 20, 24, 32, 40, 48, 64, 128, 256)
# Explorer's lists use 16, 20 and 24 px. Scaled-down letters are mush there, so these are set pixel by pixel.
# Icon size: (height of the label, {letter: rows}). HTML does not fit into 16 px: that one gets "<>".
PIXELS = {
    16: (7, {"P": "##. #.# ##. #.. #..", "D": "##. #.# #.# #.# ##.", "F": "### #.. ##. #.. #..",
             "S": ".## #.. .#. ..# ##.", "V": "#.# #.# #.# #.# .#.", "G": ".## #.. #.# #.# .##",
             "<": "..# .#. #.. .#. ..#", ">": "#.. .#. ..# .#. #.."}),
    20: (9, {"P": "###. #..# #..# ###. #... #...", "D": "###. #..# #..# #..# #..# ###.", "F": "#### #... ###. #... #... #...",
             "S": ".### #... .##. ...# ...# ###.", "V": "#..# #..# #..# #..# .##. .##.", "G": ".### #... #... #.## #..# .###",
             "H": "#.# #.# ### #.# #.# #.#", "T": "### .#. .#. .#. .#. .#.", "M": "#...# ##.## #.#.# #.#.# #...# #...#", "L": "#.. #.. #.. #.. #.. ###"}),
    24: (11, {"P": "####. ##.## ##.## ####. ##... ##... ##...", "D": "####. ##.## ##.## ##.## ##.## ##.## ####.", "F": "##### ##... ##... ####. ##... ##... ##...",
              "S": ".#### ##... ##... .###. ...## ...## ####.", "V": "##.## ##.## ##.## ##.## ##.## .###. ..#..", "G": ".#### ##... ##... ##.## ##.## ##.## .####",
              "H": "#..# #..# #..# #### #..# #..# #..#", "T": "##### ..#.. ..#.. ..#.. ..#.. ..#.. ..#..", "M": "#...# ##.## #.#.# #.#.# #...# #...# #...#", "L": "#... #... #... #... #... #... ####"}),
}


def pixel_label(im: Image.Image, size: int, label: str, color) -> Image.Image:
    """The label of a small icon: a full-width band with pixel letters, straight on the finished icon."""
    height, font = PIXELS[size]
    if any(c not in font for c in label):
        label = "<>"
    glyphs = [font[c].split() for c in label]
    width = sum(len(g[0]) for g in glyphs) + len(glyphs) - 1
    d = ImageDraw.Draw(im)
    pad = max(0, min(1, (size - width) // 2 - 1))
    top = round(size * 0.63) - height // 2
    d.rectangle([pad, top, size - 1 - pad, top + height - 1], fill=color + (255,))
    for x in (pad, size - 1 - pad):  # softened corners
        for y in (top, top + height - 1):
            im.putpixel((x, y), color + (110,))
    x = (size - width) // 2
    for g in glyphs:
        for dy, row in enumerate(g):
            for dx, c in enumerate(row):
                if c == "#":
                    im.putpixel((x + dx, top + 1 + dy), WHITE)
        x += len(g[0]) + 1
    return im


def doc(kind: str, size: int) -> Image.Image:
    """A sheet of paper with a folded corner and a coloured label, drawn for this size."""
    label, color = DOCS[kind]
    big = size * SS
    u = big / 64
    im = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    x0, y0, x1, y1, fold = 10 * u, 2 * u, 54 * u, 62 * u, 14 * u
    if size in PIXELS:  # on whole pixels, or the edges blur
        x0, y0, x1, y1, fold = (round(v / SS) * SS for v in (x0, 0, x1, big, fold))
    sheet = [(x0, y0), (x1 - fold, y0), (x1, y0 + fold), (x1, y1), (x0, y1)]
    edge = max(SS, round(1.2 * u))
    d.polygon(sheet, fill=(255, 255, 255, 255))
    d.line(sheet + [sheet[0], sheet[1]], fill=(148, 163, 184, 255), width=edge, joint="curve")
    d.polygon([(x1 - fold, y0), (x1 - fold, y0 + fold), (x1, y0 + fold)], fill=(203, 213, 225, 255))
    if kind == "torrent":  # a download arrow over a tray
        w = max(5 * u, 1.5 * SS)
        d.line([(32 * u, 20 * u), (32 * u, 38 * u)], fill=color, width=round(w))
        d.polygon([(21 * u, 34 * u), (43 * u, 34 * u), (32 * u, 46 * u)], fill=color)
        d.line([(20 * u, 52 * u), (44 * u, 52 * u)], fill=color, width=round(w))
    elif size in PIXELS:
        return pixel_label(im.resize((size, size), Image.LANCZOS), size, label, color)
    else:
        d.rounded_rectangle([2 * u, 28 * u, 62 * u, 53 * u], radius=3 * u, fill=color)
        pt = 30 * u
        while True:
            f = ImageFont.truetype(FONT, round(pt))
            l, t, r, b = d.textbbox((0, 0), label, font=f)
            if r - l <= 53 * u and b - t <= 17 * u:
                break
            pt *= 0.96
        d.text((32 * u - (l + r) / 2, 40.5 * u - (t + b) / 2), label, font=f, fill=WHITE)
    return im.resize((size, size), Image.LANCZOS)


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    big = mark(512)
    big.save(OUT / "ferrow.png")
    big.save(OUT / "ferrow.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    mark(512, rounded=False).convert("RGB").save(OUT / "ferrow-square.png")
    # macOS .icns source sizes (scripts/build_mac.sh runs iconutil on them).
    iconset = OUT / "ferrow.iconset"
    iconset.mkdir(exist_ok=True)
    for pt in (16, 32, 128, 256, 512):
        mac_icon(pt).save(iconset / f"icon_{pt}x{pt}.png")
        mac_icon(pt * 2).save(iconset / f"icon_{pt}x{pt}@2x.png")
    # MSIX (Microsoft Store) logos: plain name = scale-200 copy for packages without resources.pri.
    msix = Path(__file__).resolve().parent.parent / "packaging/msix/Assets"
    msix.mkdir(parents=True, exist_ok=True)
    def tile(w, h, frac):
        im = Image.new("RGBA", (w, h), (0, 0, 0, 0))
        side = round(min(w, h) * frac)
        im.paste(mark(side), ((w - side) // 2, (h - side) // 2))
        return im
    for name, (w, h), frac in (("StoreLogo", (50, 50), 1.0), ("Square44x44Logo", (44, 44), 1.0),
                               ("Square150x150Logo", (150, 150), 0.66), ("Wide310x150Logo", (310, 150), 0.66)):
        for sc in (100, 200, 400):
            tile(w * sc // 100, h * sc // 100, frac).save(msix / f"{name}.scale-{sc}.png")
        tile(w * 2, h * 2, frac).save(msix / f"{name}.png")
    for ts in (16, 24, 32, 48, 256):
        for alt in ("", "_altform-unplated"):
            tile(ts, ts, 1.0).save(msix / f"Square44x44Logo.targetsize-{ts}{alt}.png")
    docs = OUT / "filetypes"
    docs.mkdir(exist_ok=True)
    for k in DOCS:
        doc(k, 256).save(docs / f"{k}.ico", sizes=[(n, n) for n in ICO], append_images=[doc(k, n) for n in ICO[:-1]])
        # "unplated": without it the Store version's icons sit small on a plate in the accent colour (blue by default).
        for n in ICO:
            for alt in ("", "_altform-unplated", "_altform-lightunplated"):
                doc(k, n).save(msix / f"File-{k}.targetsize-{n}{alt}.png")
        doc(k, 44).save(msix / f"File-{k}.png")
    print("wrote", OUT / "ferrow.png", OUT / "ferrow.ico", OUT / "ferrow-square.png", iconset, msix)
