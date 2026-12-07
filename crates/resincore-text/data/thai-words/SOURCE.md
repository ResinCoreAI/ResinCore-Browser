# Thai word list of the segmenter (ADR 0018)

`cargo xtask gen thaidict` builds `crates/resincore-text/src/segment/dict_table.rs` (a static
double-array trie) from two lists:

| List | Where | License |
|---|---|---|
| ICU `thaidict.txt`, release 79.1 | fetched by `cargo xtask fetch-data` into `target/data-cache/icu-79.1/thaidict.txt`, pinned in `xtask/data-sources.lock` (sha256 `3166abde40c0f44ab91c28f5ce96d7d1472cb7882e1c0bda0a72f8f69dba4274`) | Unicode License v3 (`Unicode-3.0`); the IBM portion (2006–2015) under the ICU 1.8.1–57.1 license. Both notices: `LICENSE-ICU` |
| `supplement.txt` | this directory | repository license (team-written) |

- Source URL: https://raw.githubusercontent.com/unicode-org/icu/release-79.1/icu4c/source/data/brkitr/dictionaries/thaidict.txt
- The ICU list is not committed; only the trie generated from it is, with the source hash in
  its header. The trie is distributed in the binary, so `LICENSE-ICU` (the first two sections of
  ICU's `LICENSE` file at release-79.1, sha256 of the whole file
  `e09827667e0bb3c808b2a463548ba814a5e6249b67353234d70c8dfc2bcc417d`) must ship with the
  binary's notices.
- Verification of the license header is recorded in ADR 0018, section "Verified".
