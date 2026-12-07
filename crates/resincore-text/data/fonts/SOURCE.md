# Fonts (vendored, unmodified)

Used by `resincore-text`: the two Noto faces are embedded in the binary (ADR 0017), Sarabun is a
second Thai reference font that only tests load. All three are TrueType (`glyf`) fonts, fetched
2026-12-07 over HTTPS and checked against `MANIFEST.sha256` by `cargo xtask vendor-check`.

| File | Bytes | Version (`name` ID 5) | Source |
|---|---|---|---|
| `NotoSansThai-Regular.ttf` | 20,960 | Version 2.002 | `NotoSansThai/unhinted/ttf/` in https://github.com/notofonts/thai/releases/download/NotoSansThai-v2.002/NotoSansThai-v2.002.zip (zip SHA-256 `af889cc673fc714060ce5e4e088fbad32aa4c0571a19958efeaff128a22da485`) |
| `NotoSans-Regular.ttf` | 431,364 | Version 2.015 | `NotoSans/unhinted/ttf/` in https://github.com/notofonts/latin-greek-cyrillic/releases/download/NotoSans-v2.015/NotoSans-v2.015.zip (zip SHA-256 `0c34df072a3fa7efbb7cbf34950e1f971a4447cffe365d3a359e2d4089b958f5`) |
| `Sarabun-Regular.ttf` | 90,220 | Version 1.000; ttfautohint (v1.6) | `ofl/sarabun/` of https://github.com/google/fonts at commit `0e4aaa3b703482fef38ee7385c92084070befd99` (upstream project https://github.com/cadsondemak/Sarabun, commit `854cdbc6afa002ff8c2ce6aa7b86f99c7f71c9eb`; the upstream has no tagged releases) |

License files: `OFL-NotoSansThai.txt` and `OFL-NotoSans.txt` are the `OFL.txt` of each Noto
release zip; `OFL-Sarabun.txt` is `ofl/sarabun/OFL.txt` at the commit above. See `LICENSE`.

Not taken: the other weights, widths, hinted/"full"/variable/OTF builds, and the HTML/metadata
files of each release. The unhinted Noto builds were chosen because the rasterizer does no
hinting (ARCHITECTURE §10.2) and they are the smallest. The Noto Sans Thai unhinted build covers
Thai only (140 glyphs); Latin comes from Noto Sans.
