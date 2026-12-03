"""Build the app icon and logo from brand/icon-source.png."""

from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

OUT = Path(__file__).resolve().parent.parent
INK = (30, 41, 59, 255)


def tile(size: int) -> Image.Image:
    with Image.open(
        Path(__file__).resolve().parents[2] / "brand" / "icon-source.png"
    ) as source:
        return source.convert("RGBA").resize((size, size), Image.LANCZOS)


def font(size: int) -> ImageFont.ImageFont:
    for name in ("segoeuib.ttf", "DejaVuSans-Bold.ttf", "arialbd.ttf"):
        try:
            return ImageFont.truetype(name, size)
        except OSError:
            continue
    return ImageFont.load_default(size)


def main() -> None:
    tile(128).save(OUT / "icon.png")
    logo = Image.new("RGBA", (250, 100), (0, 0, 0, 0))
    logo.alpha_composite(tile(64), (8, 18))
    d = ImageDraw.Draw(logo)
    f = font(24)
    d.text((82, 50), "App Builder", font=f, fill=INK, anchor="lm")
    logo.save(OUT / "logo.png")


if __name__ == "__main__":
    main()
