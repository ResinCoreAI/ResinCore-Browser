#!/usr/bin/env python3
"""Maintenance tool for the static-10 page set (docs/design/phase-1.md §11.5).

The page files are the source of truth; this script never regenerates them. It only checks them,
keeps MANIFEST.toml in step, and converts the two legacy-encoded pages to and from UTF-8 for editing.

    python tools/build.py check             verify every rule below (exit 1 on any failure)
    python tools/build.py update            rewrite the sha256 values in MANIFEST.toml, then check
    python tools/build.py decode PAGE OUT   write PAGE (a file name from the manifest) to OUT as UTF-8
    python tools/build.py encode IN PAGE    encode UTF-8 file IN with PAGE's manifest encoding into PAGE

Checks: the manifest lists exactly the *.html files of this directory with every field filled in;
hashes match; each page is 30-150 KiB and the set is at most 1 MiB; each page decodes strictly with
its expected encoding (no U+FFFD, no undecodable byte); no runnable script (only
<script type="application/ld+json">), no on* event-handler attributes and no javascript: URLs; the
legacy pages contain the windows-874 / windows-1252 bytes 0x80, 0x85 and 0x91-0x97; and a simplified
re-implementation of the sniffing order of §5.3 agrees with expected_encoding and expected_source.

Requires Python 3.11 or newer (tomllib). Uses only the standard library.
"""

import hashlib
import pathlib
import re
import sys
import tomllib

HERE = pathlib.Path(__file__).resolve().parent.parent
MANIFEST = HERE / "MANIFEST.toml"
FIELDS = ["file", "sha256", "encoding", "content_type", "host", "expected_encoding",
          "expected_source", "text_source", "license"]
SOURCES = {"Bom", "Transport", "MetaPrescan", "Utf8Heuristic", "TldDefault", "LocaleDefault", "Fallback"}
CODEC = {"UTF-8": "utf-8", "windows-874": "cp874", "windows-1252": "cp1252"}
# The labels this page set uses, mapped as the Encoding Standard does. Python's cp874 and cp1252
# agree with the WHATWG indexes for every byte they can decode, so a strict decode is a valid check.
LABELS = {"utf-8": "UTF-8", "utf8": "UTF-8", "unicode-1-1-utf-8": "UTF-8",
          "tis-620": "windows-874", "windows-874": "windows-874", "iso-8859-11": "windows-874",
          "dos-874": "windows-874", "iso8859-11": "windows-874", "iso885911": "windows-874",
          "windows-1252": "windows-1252", "iso-8859-1": "windows-1252", "latin1": "windows-1252",
          "ascii": "windows-1252", "us-ascii": "windows-1252", "cp1252": "windows-1252"}
MIN_SIZE, MAX_SIZE, MAX_TOTAL = 30 * 1024, 150 * 1024, 1024 * 1024
LEGACY_BYTES = [0x80, 0x85] + list(range(0x91, 0x98))


def load():
    with open(MANIFEST, "rb") as f:
        return tomllib.load(f)["page"]


def label_to_encoding(label):
    return LABELS.get(label.strip().lower())


def transport_label(content_type):
    m = re.search(r";\s*charset\s*=\s*\"?([^\s;\"]+)", content_type, re.I)
    return m.group(1) if m else None


def prescan(head):
    """Rough approximation of "prescan a byte stream to determine its encoding" (enough for these pages)."""
    text = head[:1024].decode("latin-1")
    for tag in re.finditer(r"<meta\b([^>]*)>", text, re.I):
        attrs = tag.group(1)
        m = re.search(r"\bcharset\s*=\s*[\"']?([^\s\"'>;/]+)", attrs, re.I)
        if m and not re.search(r"\bcontent\s*=", attrs, re.I):
            return label_to_encoding(m.group(1))
        if re.search(r"http-equiv\s*=\s*[\"']?content-type", attrs, re.I):
            c = re.search(r"content\s*=\s*([\"'])(.*?)\1", attrs, re.I | re.S)
            if c:
                m = re.search(r"charset\s*=\s*[\"']?([^\s\"';]+)", c.group(2), re.I)
                if m:
                    return label_to_encoding(m.group(1))
    return None


def sniff(data, content_type, host):
    if data.startswith(b"\xef\xbb\xbf"):
        return "UTF-8", "Bom"
    if data.startswith((b"\xfe\xff", b"\xff\xfe")):
        return "UTF-16", "Bom"
    label = transport_label(content_type)
    if label and label_to_encoding(label):
        return label_to_encoding(label), "Transport"
    meta = prescan(data)
    if meta:
        return meta, "MetaPrescan"
    if any(b >= 0x80 for b in data):
        try:
            data.decode("utf-8")
            return "UTF-8", "Utf8Heuristic"
        except UnicodeDecodeError:
            pass
    if host.lower().rstrip(".").endswith((".th", ".xn--o3cw4h")):
        return "windows-874", "TldDefault"
    return "windows-1252", "Fallback"


def check(pages):
    errors = []
    names = [p.get("file") for p in pages]
    on_disk = sorted(x.name for x in HERE.glob("*.html"))
    if sorted(names) != on_disk:
        errors.append(f"manifest files {sorted(names)} differ from *.html on disk {on_disk}")
    if len(pages) != 10:
        errors.append(f"expected 10 pages, manifest has {len(pages)}")
    total = 0
    for p in pages:
        name = p.get("file", "?")
        missing = [f for f in FIELDS if f not in p or (f != "content_type" and not str(p[f]).strip())]
        if missing:
            errors.append(f"{name}: missing fields {missing}")
            continue
        path = HERE / name
        if not path.exists():
            errors.append(f"{name}: file not found")
            continue
        data = path.read_bytes()
        total += len(data)
        if not MIN_SIZE <= len(data) <= MAX_SIZE:
            errors.append(f"{name}: size {len(data)} outside {MIN_SIZE}..{MAX_SIZE}")
        if hashlib.sha256(data).hexdigest() != p["sha256"]:
            errors.append(f"{name}: sha256 mismatch (run tools/build.py update)")
        if p["expected_source"] not in SOURCES:
            errors.append(f"{name}: unknown expected_source {p['expected_source']}")
        if p["encoding"] != p["expected_encoding"]:
            errors.append(f"{name}: encoding on disk {p['encoding']} != expected {p['expected_encoding']}")
        codec = CODEC.get(p["expected_encoding"])
        if codec is None:
            errors.append(f"{name}: no codec for {p['expected_encoding']}")
            continue
        body = data[3:] if data.startswith(b"\xef\xbb\xbf") else data
        try:
            text = body.decode(codec)
        except UnicodeDecodeError as e:
            errors.append(f"{name}: does not decode as {p['expected_encoding']}: {e}")
            continue
        if "�" in text:
            errors.append(f"{name}: contains U+FFFD")
        for tag in re.finditer(r"<script\b([^>]*)>", text, re.I):
            if not re.search(r"type\s*=\s*[\"']?application/ld\+json", tag.group(1), re.I):
                errors.append(f"{name}: runnable <script> at offset {tag.start()}")
        if re.search(r"<[a-z][^>]*\son[a-z]+\s*=", text, re.I):
            errors.append(f"{name}: event-handler attribute found")
        if re.search(r"javascript:", text, re.I):
            errors.append(f"{name}: javascript: URL found")
        if codec != "utf-8":
            absent = [hex(b) for b in LEGACY_BYTES if b not in data]
            if absent:
                errors.append(f"{name}: legacy bytes absent: {absent}")
        enc, src = sniff(data, p["content_type"], p["host"])
        if (enc, src) != (p["expected_encoding"], p["expected_source"]):
            errors.append(f"{name}: sniff simulation gives {enc} via {src}, manifest says "
                          f"{p['expected_encoding']} via {p['expected_source']}")
    if total > MAX_TOTAL:
        errors.append(f"total size {total} exceeds {MAX_TOTAL}")
    for e in errors:
        print("FAIL", e)
    print(f"{len(pages)} pages, {total} bytes in total, {len(errors)} problem(s)")
    return not errors


def update(pages):
    text = MANIFEST.read_text(encoding="utf-8")
    for p in pages:
        digest = hashlib.sha256((HERE / p["file"]).read_bytes()).hexdigest()
        pat = re.compile(r'(file = "' + re.escape(p["file"]) + r'"\nsha256 = ")[0-9a-f]*(")')
        text, n = pat.subn(lambda m: m.group(1) + digest + m.group(2), text)
        if n != 1:
            sys.exit(f"could not find the sha256 line of {p['file']} (it must follow the file line)")
    MANIFEST.write_bytes(text.encode("utf-8"))


def page_codec(pages, name):
    for p in pages:
        if p["file"] == name:
            return CODEC[p["encoding"]]
    sys.exit(f"{name} is not in MANIFEST.toml")


def main(argv):
    pages = load()
    cmd = argv[1] if len(argv) > 1 else "check"
    if cmd == "check":
        return 0 if check(pages) else 1
    if cmd == "update":
        update(pages)
        return 0 if check(load()) else 1
    if cmd == "decode" and len(argv) == 4:
        data = (HERE / argv[2]).read_bytes()
        pathlib.Path(argv[3]).write_bytes(data.decode(page_codec(pages, argv[2])).encode("utf-8"))
        return 0
    if cmd == "encode" and len(argv) == 4:
        text = pathlib.Path(argv[2]).read_bytes().decode("utf-8")
        (HERE / argv[3]).write_bytes(text.encode(page_codec(pages, argv[3])))
        return 0
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
