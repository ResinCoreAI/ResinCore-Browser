# WPT css-tables reftests (vendored, unmodified, tests only)

Selected no-script reftests of `css/css-tables` from https://github.com/web-platform-tests/wpt
at commit `77889c948cfaee768a59a901275acebc3f0ff3fe` (master on 2026-12-07), with their
references and the support files they link, in the WPT directory layout. Run by
`crates/resincore-render/tests/wpt_tables.rs` (phase-3 design §19, §20.3 L3; ADR 0022). Every
file is checked against `MANIFEST.sha256` by `cargo xtask vendor-check`.

License: BSD-3-Clause, the license of the WPT repository (`LICENSE.md`, copied unmodified from
the same commit).

## Where the files come from

- The file list: `https://api.github.com/repos/web-platform-tests/wpt/git/trees/<tree of
  css/css-tables>` at the commit above (through `gh api`).
- Each file: `https://raw.githubusercontent.com/web-platform-tests/wpt/77889c948cfaee768a59a901275acebc3f0ff3fe/<path>`,
  where `<path>` is the file's path below this directory: `css/css-tables/...`,
  `css/reference/ref-filled-green-100px-square.xht`,
  `css/reference/ref-filled-green-100px-square-only.html`,
  `css/reference/ref-filled-green-200px-square.html`, `fonts/ahem.css` and `LICENSE.md`.

No file is changed. The runner reads `.xht` references as HTML after removing the CDATA
markers around their style sheets (the engine has no XML parser).

## Selection rule (`tests.txt`, 83 tests)

Candidates: every file under `css/css-tables/` with `<link rel="match">` (174), except the
`crashtests/`, `animations/` and `parsing/` directories. Dropped, in this order:

1. uses `<script>`;
2. `tentative` in the name;
3. `-print` in the name (paged media);
4. writing modes or right-to-left: `rtl` or `vertical` in the name, or `writing-mode`,
   `direction: rtl`, `dir=rtl` in the file;
5. `background-image` or `box-shadow`;
6. `display: contents`;
7. `quirks` in the name (no quirks mode);
8. `calc(` (not parsed by `resincore-css`).

The 83 that remain are listed in `tests.txt`; the references and support files they link
(`<link href>`, `src=`, `url(...)`) were vendored with them.

## Denominator (ADR 0022 rule 3)

Tests that need a feature outside phase 3 are listed in the runner's `SKIP` as `OutOfPhase`
and are not counted in the pass rate:

| Test | Feature outside phase 3 |
|---|---|
| `table-intrinsic-size-001.html`, `table-intrinsic-size-002.html` | logical properties (`inline-size`, `max-inline-size`, `border-inline`, `margin-inline`) |
| `rules-groups.html` | the `rules` attribute and logical border properties (`border-block-*`) |
| `percent-height-replaced-in-percent-cell-002.html`, `-003.html`, `-004.html` | `<canvas>` as a replaced element |
| `visibility-collapse-border-spacing-001.html` | `outline` painting |
| `min-max-size-table-content-box.html` | `display: grid` |

That leaves 75 in-scope tests. Every other failing test is listed as `Fail` with its reason
and counts as a failure.

## Configuration

Pages are rendered at 800 × 600 through `Page::from_document_with`, with the embedded fonts
plus the Ahem test font (`resincore_text::font::test_fonts::with_ahem`, which `fonts/ahem.css`
names), and with `Page`'s defaults, which turn presentational hints on.
