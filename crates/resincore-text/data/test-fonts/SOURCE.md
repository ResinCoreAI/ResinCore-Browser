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

Not taken: the other fonts of WPT `fonts/` (no test of ours uses them yet), `fonts/ahem.css`.

## Web font containers (WOFF 1.0 / WOFF 2.0)

| File | Bytes | SHA-256 | Source |
|---|---|---|---|
| `LexendZetta-latin.woff2` | 45,404 | `84a71bb5e2d57980ae80e75d5d57f4fd7cabaa737fa0d7e030332448ec531821` | Lexend Zetta (`name` ID 5 "Version 1.007"), the `latin` subset that Google Fonts serves for `https://fonts.googleapis.com/css2?family=Lexend+Zetta:wght@500` to a Chromium user agent: `https://fonts.gstatic.com/s/lexendzetta/v32/ll87K2KYXje7CdOFnEWcU8sYkS4f.woff2`, fetched 2026-12-08, unmodified. A variable font (`wght` 100–900, default 400) with the WOFF2 `glyf`/`loca` transform; 290 glyphs. |
| `Ahem.woff2` | 2,864 | `82636d58295015593262e81381ce3a3c9ec99480c92d1b5c9d5b9d024f42d586` | `Ahem.ttf` above re-wrapped as WOFF 2.0 with fontTools 4.60.1 and the brotli 1.1.0 Python module (`TTFont.flavor = "woff2"`, default transforms: `glyf`/`loca`). Container change only. |
| `Ahem-hmtx.woff2` | 2,812 | `296430242b3e24e8a543725642735ec60be0d94116249aecb444e67cd7a85155` | as above with `WOFF2FlavorData(transformedTables={"glyf", "loca", "hmtx"})` (adds the `hmtx` transform). |
| `Ahem.woff` | 4,304 | `6f3dd21ba4c190ba17f9298c9ba02195785f726a695d57f1af39906f249b716b` | `Ahem.ttf` re-wrapped as WOFF 1.0 with fontTools 4.60.1 (`TTFont.flavor = "woff"`, zlib per table). Container change only. |

The Ahem conversions decode back to the same outlines, advances and tables as `Ahem.ttf`
(`woff` tests in `src/font/woff.rs`). Lexend Zetta is the WOFF2 fixture of the `@font-face`
render test (`crates/resincore-render/tests/web_fonts.rs`): it is much wider than the
embedded Noto Sans, so a page that loads it lays out differently from the fallback.

License: Lexend Zetta is under the SIL Open Font License 1.1, `OFL-LexendZetta.txt` is
`ofl/lexendzetta/OFL.txt` of https://github.com/google/fonts at commit
`1179807583d55291a13604e30b6affd988d08bb4`. Its Reserved Font Name is "RevReading Lexend"; the
file is redistributed unmodified under its own name, as OFL §1–2 allow. The Ahem conversions
keep Ahem's public-domain status.
