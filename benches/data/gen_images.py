"""Regenerate benches/data/images/* for the `image.decode_mpx_ms` benchmark (phase-3 design §17).

The design asks for the decode time per megapixel of JPEG, PNG and WebP at a realistic size.
The test corpus of `resincore-image` only has small files (a 128 x 128 lossy WebP), where the
fixed cost of a decode dominates, so this script draws one synthetic "photo" (smooth colour
fields, soft shapes and fine noise, from a fixed seed) and one synthetic "graphic" (flat
colours, text-like strokes: what PNG is used for on the web), and encodes them the way web
pages usually ship them:

    photo.jpg   1600 x 1000, baseline JPEG, quality 85, 4:2:0
    photo.webp  1600 x 1000, lossy WebP, quality 80
    graphic.png 1200 x 800, RGBA PNG, zlib level 6
    graphic.webp 1200 x 800, lossless WebP

The pictures are made here, so they carry this repository's license. Requires Pillow with
WebP support (`python -m pip install pillow`):

    python benches/data/gen_images.py

The committed files are what the benchmark reads; encoder versions change the bytes, so only
re-run this when the set itself has to change (and say so in the PR).
"""

import math
import pathlib
import random

from PIL import Image, ImageDraw, ImageFilter

ROOT = pathlib.Path(__file__).resolve().parents[2]
OUT = ROOT / "benches" / "data" / "images"
SEED = 3_172_026


def photo(w: int, h: int, rng: random.Random) -> Image.Image:
    # Low-frequency colour field: a few sinusoids per channel on a small grid, upscaled.
    gw, gh = 64, 40
    base = Image.new("RGB", (gw, gh))
    waves = [[(rng.uniform(0.5, 3.0), rng.uniform(0.5, 3.0), rng.uniform(0, 6.3)) for _ in range(3)] for _ in range(3)]
    px = base.load()
    for y in range(gh):
        for x in range(gw):
            c = []
            for ch in range(3):
                v = 0.0
                for fx, fy, ph in waves[ch]:
                    v += math.sin(fx * x / gw * 6.28 + fy * y / gh * 6.28 + ph)
                c.append(int(128 + 40 * v))
            px[x, y] = tuple(max(0, min(255, v)) for v in c)
    img = base.resize((w, h), Image.BICUBIC)
    # Soft shapes.
    layer = Image.new("RGB", (w, h))
    draw = ImageDraw.Draw(layer)
    for _ in range(60):
        r = rng.randint(20, 200)
        x, y = rng.randint(0, w), rng.randint(0, h)
        col = tuple(rng.randint(0, 255) for _ in range(3))
        draw.ellipse((x - r, y - r, x + r, y + r), fill=col)
    layer = layer.filter(ImageFilter.GaussianBlur(12))
    img = Image.blend(img, layer, 0.45)
    # Sharp detail: many small hard-edged shapes and lines (foliage, edges, text on signs).
    draw = ImageDraw.Draw(img)
    for _ in range(4000):
        x, y = rng.randint(0, w), rng.randint(0, h)
        col = tuple(rng.randint(0, 255) for _ in range(3))
        if rng.random() < 0.5:
            r = rng.randint(1, 6)
            draw.ellipse((x - r, y - r, x + r, y + r), fill=col)
        else:
            draw.line((x, y, x + rng.randint(-25, 25), y + rng.randint(-25, 25)), fill=col, width=rng.randint(1, 2))
    # Fine grain, as from a camera sensor.
    noise = Image.merge("RGB", [Image.effect_noise((w, h), 40) for _ in range(3)])
    img = Image.blend(img, noise, 0.10).filter(ImageFilter.GaussianBlur(0.5))
    return img


def graphic(w: int, h: int, rng: random.Random, photo_img: Image.Image) -> Image.Image:
    # Vertical gradient background (alpha 255) with a transparent margin.
    img = Image.new("RGBA", (w, h), (255, 255, 255, 0))
    draw = ImageDraw.Draw(img)
    for y in range(16, h - 16):
        t = y / h
        draw.line((16, y, w - 17, y), fill=(int(240 - 40 * t), int(244 - 20 * t), 250, 255))
    palette = [tuple(rng.randint(0, 255) for _ in range(3)) + (255,) for _ in range(8)]
    for _ in range(40):
        x0, y0 = rng.randint(0, w - 40), rng.randint(0, h - 40)
        x1, y1 = x0 + rng.randint(30, 300), y0 + rng.randint(20, 160)
        draw.rounded_rectangle((x0, y0, x1, y1), radius=rng.randint(0, 16), fill=rng.choice(palette))
    # Text-like strokes in rows.
    for row in range(0, h, 22):
        x = 12
        while x < w - 40:
            word = rng.randint(12, 70)
            draw.rectangle((x, row + 6, x + word, row + 15), fill=(30, 30, 30, 255))
            x += word + rng.randint(6, 14)
        if rng.random() < 0.3:
            row += 22
    # Photo thumbnails, as on a news or shop page.
    for _ in range(8):
        tw, th = rng.randint(120, 260), rng.randint(80, 170)
        sx, sy = rng.randint(0, photo_img.width - tw), rng.randint(0, photo_img.height - th)
        thumb = photo_img.crop((sx, sy, sx + tw, sy + th)).convert("RGBA")
        img.paste(thumb, (rng.randint(0, w - tw), rng.randint(0, h - th)))
    return img


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    rng = random.Random(SEED)
    p = photo(1600, 1000, rng)
    p.save(OUT / "photo.jpg", quality=85, subsampling=2, optimize=False, progressive=False)
    p.save(OUT / "photo.webp", quality=80, method=4)
    g = graphic(1200, 800, rng, p)
    g.save(OUT / "graphic.png", compress_level=6)
    g.save(OUT / "graphic.webp", lossless=True, quality=80, method=4)
    for f in sorted(OUT.iterdir()):
        print(f"{f.name}: {f.stat().st_size} bytes")


if __name__ == "__main__":
    main()
