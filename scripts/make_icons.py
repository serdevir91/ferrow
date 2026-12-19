"""Draws the Ferrow mark into assets/: a white wireframe globe (the web) whose equator is an arrow
that leaves the globe (Ferrow), on a sky-to-blue gradient. Same 108-unit geometry as
android/app/src/main/res/drawable/ic_launcher_foreground.xml."""
import sys
from pathlib import Path
from PIL import Image, ImageDraw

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
    print("wrote", OUT / "ferrow.png", OUT / "ferrow.ico", OUT / "ferrow-square.png", iconset, msix)
