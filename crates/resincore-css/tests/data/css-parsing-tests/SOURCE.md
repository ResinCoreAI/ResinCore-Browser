# css-parsing-tests (vendored)

Upstream: https://github.com/SimonSapin/css-parsing-tests (CC0, see `LICENSE`). Files are copied
unmodified.

| Files | Upstream commit | Date |
|---|---|---|
| `*.json`, `LICENSE`, `README.rst` | `203ce36bffd617db7f118c551e32794561fb273d` | 2025-09-24 |

Fetched 2026-12-07.

## Licence

```text
Written in 2013 by Simon Sapin.

To the extent possible under law, the author(s) have dedicated all copyright
and related and neighboring rights to this work to the public domain worldwide.
This work is distributed without any warranty.

See the CC0 Public Domain Dedication:
http://creativecommons.org/publicdomain/zero/1.0/
```

## Notes

- Not vendored: `generate_color_json.py` (upstream tooling, not used by ResinCore).
- The runner is `crates/resincore-css/tests/css_parsing_tests.rs`; files that are vendored but not
  run are listed there (`NOT_RUN`) with the reason.

Integrity: `MANIFEST.sha256` (written by `cargo xtask vendor-check --write`, checked by `cargo xtask ci`).
