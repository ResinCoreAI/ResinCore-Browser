# html5lib-tests (vendored)

Upstream: https://github.com/html5lib/html5lib-tests (MIT, see `LICENSE`). Files are copied unmodified.

| Directory | Upstream commit | Date |
|---|---|---|
| `tokenizer/`, `encoding/`, `LICENSE` | `c5495c539ca8a79c3c5107f5f14010bcff9a35d5` | 2026-11-05 |
| `tree-construction/` | `9329e64694e7835d0dcff9811e22856ef6ad16f9` | last commit before upstream `224991e` removed the directory |

Fetched 2026-12-06.

## Notes

- Upstream commit `224991e` ("Tree construction tests have moved to WPT", 2026-06-26) deleted
  `tree-construction/`. Phase 1 pins the last revision that still had it, so the suite is fixed
  and reproducible. Moving to the WPT copy is a separate PR that shows the change in case counts.
- `tree-construction/scripted/` is vendored for phase 4; the phase 1 runner does not read it.
- Not vendored: `serializer/`, `lint/`, `lint_lib/`, Python tooling (not used by ResinCore).
- `tokenizer/xmlViolation.test` is vendored but not run (XML behaviour, not the HTML parser).

Integrity: `MANIFEST.sha256` (written by `cargo xtask vendor-check --write`, checked by `cargo xtask ci`).
