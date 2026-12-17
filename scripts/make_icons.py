"""Draws the Ferrow mark (arrow-shaped "f", rust orange on near-black) into assets/."""
import sys
from pathlib import Path
from PIL import Image, ImageDraw

OUT = Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent / "assets")
BG, FG, TIP = (21, 23, 26, 255), (255, 122, 26, 255), (255, 178, 122, 255)


def mark(size: int) -> Image.Image:
    s = size / 108  # same 108-unit grid as the Android vector icon
    im = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    d.rounded_rectangle([0, 0, size - 1, size - 1], radius=int(24 * s), fill=BG)
    d.rectangle([44 * s, 46 * s, 55 * s, 80 * s], fill=FG)                 # stem
    d.pieslice([44 * s, 30 * s, 76 * s, 62 * s], 180, 270, fill=FG)       # top curve
    d.pieslice([55 * s, 40 * s, 67 * s, 52 * s], 180, 270, fill=BG)       # inner curve
    d.rectangle([60 * s, 30 * s, 70 * s, 40 * s], fill=FG)                 # top bar
    d.rectangle([38 * s, 50 * s, 64 * s, 60 * s], fill=FG)                 # cross bar
    d.polygon([(64 * s, 47 * s), (80 * s, 55 * s), (64 * s, 63 * s)], fill=TIP)  # arrow tip
    return im


OUT.mkdir(parents=True, exist_ok=True)
big = mark(512)
big.save(OUT / "ferrow.png")
big.save(OUT / "ferrow.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
print("wrote", OUT / "ferrow.png", OUT / "ferrow.ico")
