"""Draw the placeholder app icon (an amber resin drop on a dark rounded square).

Writes resincore-256.png and resincore-512.png next to this file using only the Python
standard library. Run from anywhere:  python packaging/icon/make_icon.py
Replace with the real brand icon when there is one; the packaging only needs the PNGs.
"""

import os
import struct
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
BG = (0x1F, 0x1A, 0x17)
DROP_TOP = (0xF6, 0xB3, 0x3C)
DROP_BOTTOM = (0xC9, 0x6A, 0x12)
SHINE = (0xFF, 0xE7, 0xB0)
SS = 4  # supersampling per axis


def inside_rounded_square(x, y, size):
    r = size * 0.22
    lo, hi = r, size - r
    cx = min(max(x, lo), hi)
    cy = min(max(y, lo), hi)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r


def drop(x, y, size):
    """0 outside, 1 body, 2 highlight."""
    cx, cy, r = size * 0.5, size * 0.6, size * 0.25
    apex = size * 0.14
    inside = (x - cx) ** 2 + (y - cy) ** 2 <= r * r
    if not inside and apex <= y <= cy:
        t = (y - apex) / (cy - apex)
        half = r * (t ** 0.8)
        inside = abs(x - cx) <= half
    if not inside:
        return 0
    hx, hy, hr = cx - r * 0.38, cy - r * 0.22, r * 0.22
    return 2 if (x - hx) ** 2 + (y - hy) ** 2 <= hr * hr else 1


def render(size):
    rows = []
    for py in range(size):
        row = bytearray([0])
        for px in range(size):
            acc = [0, 0, 0, 0]
            for sy in range(SS):
                for sx in range(SS):
                    x = px + (sx + 0.5) / SS
                    y = py + (sy + 0.5) / SS
                    if not inside_rounded_square(x, y, size):
                        continue
                    d = drop(x, y, size)
                    if d == 0:
                        c = BG
                    elif d == 2:
                        c = SHINE
                    else:
                        t = y / size
                        c = tuple(int(a + (b - a) * t) for a, b in zip(DROP_TOP, DROP_BOTTOM))
                    acc[0] += c[0]
                    acc[1] += c[1]
                    acc[2] += c[2]
                    acc[3] += 255
            n = SS * SS
            a = acc[3] // n
            if a:
                row += bytes((acc[0] * 255 // acc[3], acc[1] * 255 // acc[3], acc[2] * 255 // acc[3], a))
            else:
                row += b"\0\0\0\0"
        rows.append(bytes(row))
    return b"".join(rows)


def png(size, raw):
    def chunk(kind, data):
        c = kind + data
        return struct.pack(">I", len(data)) + c + struct.pack(">I", zlib.crc32(c) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


pngs = {}
for size in (256, 512):
    pngs[size] = png(size, render(size))
    with open(os.path.join(HERE, f"resincore-{size}.png"), "wb") as f:
        f.write(pngs[size])
    print(f"resincore-{size}.png")

# Windows icon: one 256x256 PNG entry (width/height 0 mean 256).
data = pngs[256]
ico = struct.pack("<HHH", 0, 1, 1) + struct.pack("<BBBBHHII", 0, 0, 0, 0, 1, 32, len(data), 6 + 16) + data
with open(os.path.join(HERE, "resincore.ico"), "wb") as f:
    f.write(ico)
print("resincore.ico")
