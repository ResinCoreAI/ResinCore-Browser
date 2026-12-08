# Brotli static dictionary (vendored, unmodified, compiled into the binary)

| File | Bytes | SHA-256 | Source |
|---|---|---|---|
| `dictionary.bin` | 122,784 | `20e42eb1b511c21806d4d227d07e5dd06877d8ce7b3a817f378f313653f35c70` | `c/common/dictionary.bin` of https://github.com/google/brotli at tag `v1.1.0` (commit `ed738e842d2fbdf2d6459e39267a633c4a9b2f5d`), fetched 2026-12-08 |

This is the static dictionary of RFC 7932 Appendix A as raw bytes (the RFC prints the same
bytes in hex).
`src/dictionary.rs` embeds it with `include_bytes!`; `cargo xtask vendor-check` checks it
against `MANIFEST.sha256`.

License: MIT, `LICENSE` is the `LICENSE` file of the same tag, unmodified.

Not taken: the rest of the brotli repository. The transform and context tables in
`src/tables.rs` were generated from `c/common/transform.c` and `c/common/context.c` of the same
commit (they equal RFC 7932 Appendix B and §7.1).
