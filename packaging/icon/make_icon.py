"""Build the app icons from the logo (temporary: the white logo on a dark rounded square).

Reads logo-white.png (white mark on transparency) and writes resincore-256.png,
resincore-512.png and resincore.ico next to this file, using only the Python standard library.
Run from anywhere:  python packaging/icon/make_icon.py
When the final logo exists, replace logo-white.png (or this script) and run it again.
"""

import os
import struct
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
SOURCE = os.path.join(HERE, "logo-white.png")
BG = (0x1F, 0x1A, 0x17)
LOGO_SCALE = 0.68  # the logo's longer side, as a share of the icon
SS = 3  # supersampling of the rounded-square edge


def read_rgba(path):
    """Decode an 8-bit, non-interlaced RGBA PNG into rows of bytearrays."""
    d = open(path, "rb").read()
    pos, idat, w, h = 8, b"", 0, 0
    while pos < len(d):
        n = struct.unpack(">I", d[pos:pos + 4])[0]
        kind, body = d[pos + 4:pos + 8], d[pos + 8:pos + 8 + n]
        if kind == b"IHDR":
            w, h, bd, ct, _, _, il = struct.unpack(">IIBBBBB", body)
            if (bd, ct, il) != (8, 6, 0):
                raise SystemExit(f"{path}: need 8-bit RGBA, non-interlaced")
        elif kind == b"IDAT":
            idat += body
        pos += 12 + n
    raw, stride, rows, prev, i = zlib.decompress(idat), w * 4, [], bytearray(w * 4), 0
    for _ in range(h):
        f, line = raw[i], bytearray(raw[i + 1:i + 1 + stride])
        i += 1 + stride
        for x in range(stride):
            a = line[x - 4] if x >= 4 else 0
            b = prev[x]
            c = prev[x - 4] if x >= 4 else 0
            if f == 1:
                line[x] = (line[x] + a) & 255
            elif f == 2:
                line[x] = (line[x] + b) & 255
            elif f == 3:
                line[x] = (line[x] + (a + b) // 2) & 255
            elif f == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[x] = (line[x] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        rows.append(line)
        prev = line
    return w, h, rows


def logo_alpha(w, h, rows, size):
    """Box-filter the logo's alpha down to a size x size coverage map, centred."""
    scale = size * LOGO_SCALE / max(w, h)
    lw, lh = w * scale, h * scale
    ox, oy = (size - lw) / 2, (size - lh) / 2
    cov = [[0.0] * size for _ in range(size)]
    cnt = [[0] * size for _ in range(size)]
    for y in range(h):
        ty = int(oy + (y + 0.5) * scale)
        for x in range(w):
            tx = int(ox + (x + 0.5) * scale)
            if 0 <= tx < size and 0 <= ty < size:
                cov[ty][tx] += rows[y][4 * x + 3] / 255
                cnt[ty][tx] += 1
    return [[cov[y][x] / cnt[y][x] if cnt[y][x] else 0.0 for x in range(size)] for y in range(size)]


def square_cover(x, y, size):
    r = size * 0.22
    hits = 0
    for sy in range(SS):
        for sx in range(SS):
            px, py = x + (sx + 0.5) / SS, y + (sy + 0.5) / SS
            cx, cy = min(max(px, r), size - r), min(max(py, r), size - r)
            hits += (px - cx) ** 2 + (py - cy) ** 2 <= r * r
    return hits / (SS * SS)


def render(size, logo):
    w, h, rows = logo
    a = logo_alpha(w, h, rows, size)
    out = []
    for y in range(size):
        row = bytearray([0])
        for x in range(size):
            sq = square_cover(x, y, size)
            k = a[y][x]
            rgb = tuple(int(c + (255 - c) * k) for c in BG)
            row += bytes(rgb + (int(255 * sq),))
        out.append(bytes(row))
    return b"".join(out)


def png(size, raw):
    def chunk(kind, data):
        c = kind + data
        return struct.pack(">I", len(data)) + c + struct.pack(">I", zlib.crc32(c) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


logo = read_rgba(SOURCE)
pngs = {}
for size in (256, 512):
    pngs[size] = png(size, render(size, logo))
    with open(os.path.join(HERE, f"resincore-{size}.png"), "wb") as f:
        f.write(pngs[size])
    print(f"resincore-{size}.png")

# Windows icon: one 256x256 PNG entry (width/height 0 mean 256).
data = pngs[256]
ico = struct.pack("<HHH", 0, 1, 1) + struct.pack("<BBBBHHII", 0, 0, 0, 0, 1, 32, len(data), 6 + 16) + data
with open(os.path.join(HERE, "resincore.ico"), "wb") as f:
    f.write(ico)
print("resincore.ico")
