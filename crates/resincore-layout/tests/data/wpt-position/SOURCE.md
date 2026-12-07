# web-platform-tests: positioning and overflow (vendored)

Upstream: https://github.com/web-platform-tests/wpt (3-clause BSD, see `LICENSE.md`). Files are
copied unmodified, keeping their upstream paths.

| Files | Upstream commit |
|---|---|
| everything in this directory except `SOURCE.md` and `MANIFEST.sha256` | `77889c948cfaee768a59a901275acebc3f0ff3fe` |

Fetched 2026-12-07. The file list came from the GitHub git trees API
(`https://api.github.com/repos/web-platform-tests/wpt/git/trees/<sha>`: the commit's tree, then
the `css/css-position` and `css/css-overflow` subtrees);
every candidate file under `css/css-position/` and `css/css-overflow/` was then fetched from
`https://raw.githubusercontent.com/web-platform-tests/wpt/77889c948cfaee768a59a901275acebc3f0ff3fe/<path>`
to apply the selection rule below, together with the shared references and `LICENSE.md`. Only the
files listed at the end were kept.

## Selection

Candidates: every `<link rel="match">` reftest under `css/css-position/` and `css/css-overflow/`
at that commit (480). A test was kept only if its source uses no feature that
phase 3 does not implement or that this harness cannot run. The rule matched, case-insensitively,
on the test source:

- script, `reftest-wait`, print or paged media, `rel="mismatch"`;
- writing modes, `direction: rtl`, logical properties, transforms, grid, flex, tables,
  multicolumn, containment, animations, anchor positioning, top layer, clip-path, masks,
  filters, blending;
- `text-overflow` and line clamping, `overflow-clip-margin`, scrollbar styling and scroll snap;
- images, SVG, canvas, video, iframes, `url(...)`, `@font-face`, the Ahem font, form controls;
- generated content (`::before`, `::after`, `::marker`, `::first-line`, `::first-letter`),
  `calc()`/`min()`/`max()`/`clamp()`, `inset`, `border-radius`, shadows and outlines, `zoom`,
  `shape-outside`, `<details>`, ruby;
- XHTML (`.xht`) tests (references in XHTML are allowed).

That leaves 33 tests, all vendored and all run; the remaining files are their references and
the shared reference pages they link to.

Runner: `crates/resincore-render/tests/wpt_position.rs`. Each test and its reference are rendered at
800 x 600 and compared pixel for pixel (within the test's `<meta name="fuzzy">`, if any).

Result at the time of vendoring: 31 of 33 pass (93.9 %). The two failures are listed in the
runner's `KNOWN_FAILURES` with the reason:

- `css/css-position/position-absolute-fit-content.html`: `max-height: fit-content` is computed
  to `none` (intrinsic size keywords are not supported).
- `css/css-position/sticky/position-sticky-stacking-context-002.html`: needs `linear-gradient`
  backgrounds.

The XHTML references are parsed as HTML after removing `<![CDATA[` and `]]>` markers, which the
HTML parser would otherwise keep as text inside `<style>`.

## Files

- `LICENSE.md`
- `common/blank.html`
- `css/CSS2/reference/ref-filled-green-100px-square.xht`
- `css/reference/blank.html`
- `css/reference/ref-filled-green-100px-square-only.html`
- `css/reference/ref-filled-green-100px-square.xht`
- `css/css-overflow/`: `clip-001`, `clip-002`, `clip-004` (each with `-ref`), `clip-006`,
  `clip-007`, `overflow-body-propagation-002`, `-003`, `-007`, `-008`, `-009`, `-012` (the last
  four with `-ref`), `overflow-clipped-transparent-border-clip` (with `-ref`),
  `overflow-negative-margin`, `overflow-no-frameset-propagation`, `scrollbar-empty-001`,
  `single-axis-scroll-container-independent-formatting-context` (with `-ref`); all `.html`
- `css/css-position/`: `nested-inline-abspos-child`, `nested-inline-abspos-child-with-siblings`,
  `position-absolute-fit-content`, `position-absolute-in-inline-margin-top`,
  `position-relative-001`, `-002`, `-003`, `-006`, `position-relative-empty-inline`,
  `position-relative-root-percentage-top` (with `-ref`); all `.html`
- `css/css-position/static-position/`: `inline-level-absolute-in-block-level-context-013.html`,
  `-014.html`
- `css/css-position/sticky/`: `position-sticky-bottom-004.html`, `-005.html`, `-006.html`,
  `position-sticky-margins-003.html`, `position-sticky-stacking-context-002.html`

Integrity: `MANIFEST.sha256` (written by `cargo xtask vendor-check --write`, checked by `cargo xtask ci`).
