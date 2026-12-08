# test262 (vendored subset: parse-only and runtime runners)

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

## Runtime additions (phase 4, WP-VM1; ADR 0023)

Same upstream commit. Files were taken byte-exact from `git archive` of that commit (a Windows
checkout with `core.autocrlf` would turn LF into CRLF). Run by
`crates/resincore-script/tests/test262_run.rs`, together with the `test/language/**` and
`test/annexB/language/**` files above.

- `harness/`: the 17 harness files named by `includes:` of any vendored test, plus `assert.js`,
  `sta.js` and `doneprintHandle.js` (84,376 bytes).
- `test/built-ins/**` and `test/annexB/built-ins/**`: 4,226 files, 3,458,564 bytes, chosen as:
  1. Directories of the builtins WP-VM1 implements: `Object`, `Function`, `Array`, `String`,
     `Number`, `Boolean`, `Symbol`, `Math`, `JSON`, `Error`, `NativeErrors`, `parseInt`,
     `parseFloat`, `isNaN`, `isFinite`, `decodeURI`, `decodeURIComponent`, `encodeURI`,
     `encodeURIComponent`, `eval`, `global`, `undefined`, `NaN`, `Infinity`,
     `ArrayIteratorPrototype`, `StringIteratorPrototype`, `ThrowTypeError`; and
     `annexB/built-ins/{escape,unescape,String,Object,Function}`.
  2. Drop files whose `features:` name a feature newer than ES2020 (the runners' shared
     `tests/common/post_es2020.rs`).
  3. `Object`, `Array`, `String`, `Function` (9,339 candidates): per directory, sorted by file name,
     keep a file when its index is a multiple of 3, or when the directory has at most 3 files.
     Every other directory: keep all files.
  4. Exclude files larger than 32 KiB (2), files whose upstream path is longer than 140 characters
     (none), and files matching `claude|anthropic` case-insensitively (2).

The whole directory is now 10,677,670 bytes (10.2 MiB) without `MANIFEST.sha256`, over the phase-2 ~8 MiB figure: ADR 0023 allows ~4 MiB per
builtin work package and asks for a review past ~20 MiB.

## Runtime additions (phase 4, WP-B1; ADR 0023)

Same upstream commit, same byte-exact `git archive` source and selection steps 2 and 4 as the
WP-VM1 additions.

- `test/built-ins/**`: 1,754 files, 1,613,639 bytes, every in-scope file (no sampling) of the
  directories WP-B1 implements: `Promise`, `Map`, `Set`, `WeakMap`, `WeakSet`,
  `MapIteratorPrototype`, `SetIteratorPrototype`, `Reflect`, `Proxy`, `GeneratorPrototype`,
  `GeneratorFunction`, `AsyncGeneratorPrototype`, `AsyncGeneratorFunction`, `AsyncFunction`,
  `AsyncFromSyncIteratorPrototype`, `AsyncIteratorPrototype`. None was excluded by size, path
  length or banned words.
- `harness/promiseHelper.js` (2,411 bytes), named by `includes:` of the new files; every other
  harness file they name was already vendored.

## Additions for the ES2021–ES2023 syntax and library (phase 4, WP-B4; ADR 0023)

Same upstream commit and byte-exact `git archive` source. WP-B4 takes the features below out of
the runners' `tests/common/post_es2020.rs` list: `logical-assignment-operators`,
`numeric-separator-literal`, `Promise.any`, `AggregateError`, `WeakRef`,
`FinalizationRegistry`, `String.prototype.replaceAll`, `class-fields-public`,
`class-fields-private`, `class-methods-private`, `class-static-fields-public`,
`class-static-fields-private`, `class-static-methods-private`, `class-static-block`,
`class-fields-private-in`, `error-cause`, `Object.hasOwn`, `Array.prototype.at`,
`String.prototype.at`, `hashbang`, `array-find-from-last`.

Candidates: files that name at least one of those features and no feature still on the list.
Files already vendored are left as they are.

- `test/language/**` and `test/annexB/language/**`: every negative test with `phase: parse` or
  `phase: early` (904 files, 1,138,160 bytes); positive tests per directory, sorted by file name,
  every 7th or all when a directory has at most 3 (653 files, 1,535,795 bytes).
- `test/built-ins/**` and `test/annexB/built-ins/**`: every candidate (480 files, 542,053 bytes).
- Excluded: 83 files whose upstream path is longer than 140 characters (generated
  `class/elements/` and `class/subclass` names), 2 positive files larger than 32 KiB, none for
  banned words. No new harness file is needed.

Total: 2,037 files, 3,216,008 bytes. The directory is now about 15 MiB, under the ~20 MiB review
point of ADR 0023.

## Additions for RegExp, Date and Annex B (phase 4, WP-B2; ADR 0023)

Same upstream commit and byte-exact `git archive` source. WP-B2 takes `regexp-match-indices`
(the `d` flag) out of the runners' `tests/common/post_es2020.rs` list.

- `test/built-ins/**` and `test/annexB/built-ins/**`: every in-scope file (no sampling) of
  `RegExp` (1,507 files, 2,321,474 bytes), `Date` (602, 694,308), `RegExpStringIteratorPrototype`
  (17, 16,126), `annexB/built-ins/RegExp` (35, 36,794) and `annexB/built-ins/Date` (24, 19,158).
- Excluded: 397 files that name a feature still on the list (mostly `regexp-v-flag`,
  `regexp-modifiers`, `regexp-duplicate-named-groups`, `RegExp.escape`) and 10 files larger
  than 32 KiB (`property-escapes/generated/` tables); none for path length or banned words.
- `harness/`: `assertRelativeDateMs.js`, `compareIterator.js`, `dateConstants.js`,
  `deepEqual.js`, `regExpUtils.js` (19,448 bytes), named by `includes:` of the new files.

Total: 2,190 files, 3,107,308 bytes. The directory is now about 18 MiB, under the ~20 MiB review
point of ADR 0023.

The `property-escapes/generated/` tests at this commit check Unicode 17; the engine's tables are
Unicode 18 (the version the rest of the repository pins), so the files that list a code point
whose property changed in 18 are expected failures.

## Additions for BigInt, binary data and modules (phase 4, WP-B3; ADR 0023)

Same upstream commit and byte-exact source. WP-B3 takes `TypedArray.prototype.at` out of the
runners' `tests/common/post_es2020.rs` list, and the runtime runner now runs `flags: [module]`
tests and `import()` through a file-backed module host (`FileModules` in `test262_run.rs`).

Candidates: every in-scope file under `test/built-ins/{ArrayBuffer,DataView,BigInt,TypedArray,TypedArrayConstructors}`;
elsewhere in `test/built-ins/**`, files whose `features:` name `BigInt`, `TypedArray`,
`ArrayBuffer`, `DataView`, `dynamic-import` or `import.meta`; in `test/language/**` and
`test/annexB/language/**`, files with one of those features or the `module` flag. Files already
vendored are left as they are.

- Dropped: files whose `features:` name `SharedArrayBuffer` or `Atomics`, and `test/built-ins/Atomics/**`
  (331 files; out of scope for WP-B3), files larger than 32 KiB, files whose upstream path is
  longer than 140 characters. No file matched the banned-word check.
- `test/built-ins/**`: 2,396 files, 2,990,932 bytes (`TypedArray` 1,121, `TypedArrayConstructors`
  672, `DataView` 438, `ArrayBuffer` 81, `BigInt` 77, others 7).
- `test/language/**`: positive tests per directory, every 7th or all when a directory has at most
  3 (40 files, 69,400 bytes); every parse/early negative was already vendored.
- Module fixtures (`*_FIXTURE.js`) imported by the new tests, followed transitively: 11 files,
  2,587 bytes.
- `harness/byteConversionValues.js` (20,501 bytes); every other harness file the new tests name
  was already vendored.

- Module fixtures that tests vendored earlier import but that were never vendored (the runner did
  not load modules before WP-B3): 35 files, 7,808 bytes, under `test/language/` (mostly
  `expressions/dynamic-import/` and `module-code/`).

Total: 2,483 files, 3,091,228 bytes. The directory is now about 24.2 MB (23.1 MiB) with
`MANIFEST.sha256`, over the ~20 MiB review point of ADR 0023 (WP-B2 and WP-B3 together added
about 6 MiB); the review is open.
