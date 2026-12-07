"""Regenerate benches/data/static-10-l6/*.gz for the `inflate.mb_s` benchmark.

Each static-10 page is compressed on its own as a gzip member at zlib level 6 (the level
web servers use by default), with MTIME 0 and no optional header fields, so the output only
depends on the page bytes and the zlib version. Python standard library only:

    python benches/data/gen_static10_gz.py

`resincore-bench inflate` checks that every file decompresses to the current page bytes and
reports an error naming this script when a page has changed.
"""

import pathlib
import zlib

ROOT = pathlib.Path(__file__).resolve().parents[2]
PAGES = ROOT / "tests" / "data" / "static-10"
OUT = ROOT / "benches" / "data" / "static-10-l6"


def gzip_l6(data: bytes) -> bytes:
    c = zlib.compressobj(6, zlib.DEFLATED, 31, 8, zlib.Z_DEFAULT_STRATEGY)
    return c.compress(data) + c.flush()


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for old in OUT.glob("*.gz"):
        old.unlink()
    for page in sorted(PAGES.glob("*.html")):
        data = page.read_bytes()
        packed = gzip_l6(data)
        assert zlib.decompress(packed, 31) == data
        (OUT / (page.name + ".gz")).write_bytes(packed)
        print(f"{page.name}: {len(data)} -> {len(packed)} bytes")
    print(f"zlib {zlib.ZLIB_VERSION}")


if __name__ == "__main__":
    main()
