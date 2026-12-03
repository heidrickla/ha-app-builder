"""Build the in-repo brand images for the integration.

Home Assistant serves custom_components/<domain>/brand/ at
/api/brands/integration/<domain>/<file>. Sizes are exact requirements:

    icon.png       256x256
    icon@2x.png    512x512
    logo.png       shortest side 128-256
    logo@2x.png    shortest side 256-512

The icons use brand/icon-source.png. The wide logos keep the app-tile grid.

    python tools/make_brand.py
"""

from __future__ import annotations

import os
import sys

from PIL import Image, ImageDraw

BG = (17, 24, 39, 255)
TILE = (71, 85, 105, 255)
ACCENT = (56, 189, 248, 255)
PLUS = (17, 24, 39, 255)

OUT = os.path.join(
    os.path.dirname(os.path.abspath(__file__)),
    "..",
    "custom_components",
    "app_builder",
    "brand",
)
SPECS = {
    "icon.png": (256, 256),
    "icon@2x.png": (512, 512),
    "logo.png": (512, 256),
    "logo@2x.png": (1024, 512),
}


def draw(size: tuple[int, int]) -> Image.Image:
    """A 3x3 tile grid centred on the canvas; the last tile is the accent."""
    w, h = size
    img = Image.new("RGBA", size, BG)
    d = ImageDraw.Draw(img)
    side = min(w, h) * 0.72
    gap = side * 0.08
    tile = (side - 2 * gap) / 3
    x0 = (w - side) / 2
    y0 = (h - side) / 2
    radius = tile * 0.24
    for row in range(3):
        for col in range(3):
            x = x0 + col * (tile + gap)
            y = y0 + row * (tile + gap)
            accent = (row, col) == (2, 2)
            d.rounded_rectangle(
                (x, y, x + tile, y + tile),
                radius=radius,
                fill=ACCENT if accent else TILE,
            )
            if accent:
                cx, cy, arm = x + tile / 2, y + tile / 2, tile * 0.26
                bar = max(2, int(tile * 0.12))
                d.line((cx - arm, cy, cx + arm, cy), fill=PLUS, width=bar)
                d.line((cx, cy - arm, cx, cy + arm), fill=PLUS, width=bar)
    return img


def main() -> int:
    os.makedirs(OUT, exist_ok=True)
    source = os.path.join(
        os.path.dirname(os.path.abspath(__file__)), "..", "brand", "icon-source.png"
    )
    with Image.open(source) as original:
        approved_icon = original.convert("RGBA")
    for name, size in SPECS.items():
        image = (
            approved_icon.resize(size, Image.LANCZOS)
            if name.startswith("icon")
            else draw(size)
        )
        image.save(os.path.join(OUT, name), "PNG")
    ok = True
    for name, (want_w, want_h) in SPECS.items():
        with Image.open(os.path.join(OUT, name)) as im:
            w, h = im.size
        short = min(w, h)
        if name.startswith("icon"):
            good = (w, h) == (want_w, want_h)
        else:
            good = 256 <= short <= 512 if "@2x" in name else 128 <= short <= 256
        print(f"{name:14s} {w}x{h} {'ok' if good else 'FAILS THE RULE'}")
        ok &= good
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
