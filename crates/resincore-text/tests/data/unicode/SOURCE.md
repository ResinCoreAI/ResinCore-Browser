# Unicode conformance tests for line breaking and grapheme clusters (ADR 0019)

| File | Source | Version | Source SHA-256 |
|---|---|---|---|
| `LineBreakTest.txt` | https://www.unicode.org/Public/18.0.0/ucd/auxiliary/LineBreakTest.txt | 18.0.0 | `fd9ff9eca411080085b41471bba79ae19d9db2e16924f9770b8509f1affd3f95` |
| `GraphemeBreakTest.txt` | https://www.unicode.org/Public/18.0.0/ucd/auxiliary/GraphemeBreakTest.txt | 18.0.0 | `b0cf047ee94485bbdc846de2b902f5f8a815f6b674f9d04223cddadd91c9df31` |
| `WordBreakTest.txt` | https://www.unicode.org/Public/18.0.0/ucd/auxiliary/WordBreakTest.txt | 18.0.0 | `3dd70c071781276067c680d87303f60434adce7b067bd063194af374edad86a5` |
| `LICENSE` | https://www.unicode.org/license.txt (Unicode License v3, SPDX `Unicode-3.0`) | fetched 2026-12-07 | `e7a93b009565cfce55919a381437ac4db883e9da2126fa28b91d12732bc53d96` |

- Fetched 2026-12-07. The source hashes are pinned in `xtask/data-sources.lock`
  (trust-on-first-use over HTTPS).
- The two test files are written by `cargo xtask gen linebreak` from the cached sources: every
  test line (19,346 and 853) is kept; the per-line comments with character names and rule
  numbers are removed, which shrinks `LineBreakTest.txt` from 3.1 MB to 0.55 MB. The header of
  each file records the source hash, and `cargo xtask gen linebreak --check` compares the files
  with the cache, or the recorded hash with the lock when the cache is missing.
- `WordBreakTest.txt` (phase 3, WP-IX) is written the same way by `cargo xtask gen wordbreak`
  (1,944 test lines) and checked by the conformance test in `src/segment/word.rs`.
- The tests in `crates/resincore-text` read the full files from `target/data-cache/` when they are
  there (the comments name the rule that decides each position) and these copies otherwise.
