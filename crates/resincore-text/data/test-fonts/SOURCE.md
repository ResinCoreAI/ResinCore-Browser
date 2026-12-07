# Test fonts (vendored, unmodified, tests only)

Fonts that only tests load. **Nothing in this directory is embedded in the shipped binary**: no
`include_bytes!` names these files; tests read them at run time through
`resincore_text::font::test_fonts` (see `src/font/test_fonts.rs`). Checked against
`MANIFEST.sha256` by `cargo xtask vendor-check`.

| File | Bytes | Version (`name` ID 5) | SHA-256 | Source |
|---|---|---|---|---|
| `Ahem.ttf` | 21,768 | Version 1.50 | `b719ecb31c5b21fc573c03f6421c74ac63c271a5a3ff841e34f9705fb94b8448` | `fonts/Ahem.ttf` of https://github.com/web-platform-tests/wpt at commit `77889c948cfaee768a59a901275acebc3f0ff3fe` (fetched 2026-12-07 from `https://raw.githubusercontent.com/web-platform-tests/wpt/77889c948cfaee768a59a901275acebc3f0ff3fe/fonts/Ahem.ttf`; the file last changed upstream in commit `986881aaf27ffc441f67dd9e5595e797141b1f40`, "Update Ahem to latest from AhemMaker") |

Ahem is the CSS test font of WPT reftests (phase-3 design §1, §19; ADR 0022): TrueType (`glyf`),
1000 units per em, ascent 800, descent 200; most printable ASCII characters are a full 1 em
square (the font's `name` ID 10 lists the exceptions) and space is an empty 1 em advance.
Family name (`name` ID 1) `Ahem`, so `font-family: Ahem` selects it once a test registers it.

License: public domain with a CC0 fallback, as stated in the font's own `name` ID 0; the
repository it comes from is BSD-3-Clause. See `LICENSE`.

Not taken: the other fonts of WPT `fonts/` (no test of ours uses them yet), `fonts/ahem.css`
(no `@font-face` support in phase 3).
