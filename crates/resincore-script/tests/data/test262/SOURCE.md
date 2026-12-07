# test262 (vendored, parse-only subset)

Upstream: https://github.com/tc39/test262 (BSD licence, see `LICENSE`, copied unmodified from the
upstream root). Test files are copied unmodified, frontmatter included; `test/` mirrors the
upstream `test/` directory.

| Upstream commit | Commit date | Fetched |
|---|---|---|
| `b0f0d0972a66d8d35665c16edba725889faef15b` | 2026-12-04 | 2026-12-07 |

Contents: 5,487 test files (`test/language/**` 5,335, `test/annexB/language/**` 152) plus
`LICENSE`, 7,134,730 bytes without this file and `MANIFEST.sha256`. Run by `crates/resincore-script/tests/test262.rs`.

## Selection rule

The in-scope upstream set is 18,206 files and about 29 MiB, over the 8 MiB budget for vendored
data, so a deterministic subset is vendored:

1. Candidates: every `*.js` file under `test/language/` and `test/annexB/language/`, except
   `*_FIXTURE.js` (module fixtures, not tests).
2. Drop files whose `features:` list names a feature newer than ES2020 (the runner's
   `POST_ES2020_FEATURES` list). Counts at this commit (a file can count under more than one):
   `class-fields-public` 2158, `class-methods-private` 1707, `class-static-methods-private` 1511,
   `class-fields-private` 1141, `class-static-fields-private` 345, `class-static-fields-public`
   295, `top-level-await` 276, `import-defer` 252, `source-phase-imports` 243,
   `explicit-resource-management` 190, `numeric-separator-literal` 114,
   `logical-assignment-operators` 111, `source-phase-imports-module-source` 108,
   `import-attributes` 101, `regexp-modifiers` 83, `class-static-block` 66, `hashbang` 29,
   `decorators` 24, `class-fields-private-in` 19, `arbitrary-module-namespace-names` 16,
   `json-modules` 14, `resizable-arraybuffer` 7, `import-text` 6, `immutable-arraybuffer` 5,
   `import-bytes` 5, `promise-with-resolvers` 4, `nonextensible-applies-to-private` 3,
   `AggregateError` 2, `WeakRef` 2.
3. Keep every negative test with `phase: parse` or `phase: early` (3,086 files).
4. Positive tests: group by directory and sort by file name; keep a file when its index in that
   list is a multiple of 7, or when the directory has at most 3 in-scope files (2,440 of 15,120
   files).
5. Exclude positive files larger than 32 KiB (30 files: the `start-unicode-*` identifier tables,
   the `S11.7.*_A4_T*` shift tables and two `bigint-arithmetic.js` files). They are covered by
   the full-checkout run below.
6. Exclude files whose upstream path (`test/…`) is longer than 140 characters, so that the
   repository path stays at most 180 characters and fits the Windows 260-character limit from
   a checkout or worktree directory up to 80 characters deep: 39 files (15 negative, 24
   positive), mostly `forbidden-ext/` class-method tests and `dynamic-import/syntax/invalid/`.
7. Exclude files containing words on the project's banned-word list (case-insensitive): none
   at this commit.

Result: 3,071 negative files (3,181,734 bytes) and 2,416 positive files (3,950,783 bytes).

## Full suite

`cargo test -p resincore-script --test test262 full_checkout -- --ignored` with
`RESINCORE_TEST262_DIR=<checkout>/test` runs the whole in-scope set from an upstream checkout.

Integrity: `MANIFEST.sha256` (written by `cargo xtask vendor-check --write`, checked by
`cargo xtask ci`).
