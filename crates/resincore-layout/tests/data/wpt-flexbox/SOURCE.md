# WPT css-flexbox reftests (vendored)

Upstream: https://github.com/web-platform-tests/wpt (3-Clause BSD, see `LICENSE.md`). Files are
copied unmodified and keep their upstream paths, so relative links between them still resolve.

| Files | Upstream commit | Fetched |
|---|---|---|
| everything in this directory except `SOURCE.md` and `MANIFEST.sha256` | `77889c948cfaee768a59a901275acebc3f0ff3fe` | 2026-12-07 |

Fetched as a blobless sparse clone of `https://github.com/web-platform-tests/wpt.git`.

## Selection

- Every file under `css/css-flexbox/` (subdirectories included) that is a reftest — it links a
  reference with `<link rel="match">` or `<link rel="mismatch">` — and that neither it nor any
  of its references contains `<script`. Crash tests, `support/` and `resources/` are not tests.
- Plus every file those tests and references load: references, style sheets, images and other
  support files under `css/css-flexbox/`, `css/reference/`, `css/support/`, `fonts/ahem.css`
  and `common/blank.html`.
- Not vendored: font files. The Ahem test font comes from WP-FT
  (`crates/resincore-text/data/test-fonts`); until it is there, tests that use it are reported as
  "needs Ahem" and do not count against the pass rate over tests without Ahem.
- Not vendored: tests that use script (testharness.js tests, `reftest-wait`, checkLayout).

## Running

The runner is `crates/resincore-render/tests/wpt_flexbox.rs`. It renders each test and its
reference at 800x600 and compares pixels. Two adaptations are made in the runner, not in these
files: `.xht`/`.xhtml` pages are converted to HTML syntax before parsing (comments and CDATA
markers dropped, `<x/>` of non-void elements expanded to `<x></x>`), since ResinCore has no XML
parser; and a byte order mark is removed. The expected failures and the tests out of scope are
listed, each with a reason, in `crates/resincore-layout/tests/wpt-flexbox-skip.txt`.

Images are loaded the way the browser loads them: the runner gives the page the base URL
`http://wpt.test/<path of the test>`, reads `pending_resources()` and answers each request with
the vendored file at that path through `resource_arrived` (`ImageState`); nothing is fetched.
A test whose image is not vendored fails as "broken".

## Scope (phase 3)

Out of scope, by the feature the test or its reference uses (design §6.1, §1), as recorded by
WP-L2b on 2026-12-07:

| Feature | Tests | Failing then | Passing anyway |
|---|---|---|---|
| vertical `writing-mode`, `direction: rtl`, multi-column layout, `<iframe>`/`<object>`/`<video>`/`<embed>` | 130 | 92 | 38 |
| SVG content | 9 | 8 | 1 |

They stay vendored and are rendered (a crash still fails the run) but do not count in the pass
rate; each has an `out-of-scope` line in the skip file.

## Licence

`LICENSE.md` is the upstream licence file, copied unmodified (3-Clause BSD, "W3C Test Suite
License" / "W3C 3-clause BSD License"). Some tests also carry a CC0 public-domain dedication in
their header comment.

Integrity: `MANIFEST.sha256` (written by `cargo xtask vendor-check --write`, checked by `cargo xtask ci`).
