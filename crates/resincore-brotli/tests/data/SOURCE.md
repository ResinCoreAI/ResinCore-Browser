# Brotli test vectors (vendored, unmodified, tests only)

Files from `tests/testdata/` of https://github.com/google/brotli at tag `v1.1.0` (commit
`ed738e842d2fbdf2d6459e39267a633c4a9b2f5d`), fetched 2026-12-08. Each `<name>.compressed`
(and `<name>.compressed.NN`, alternative encodings of the same data) must decode to `<name>`
(`tests/vectors.rs`). Checked against `MANIFEST.sha256` by `cargo xtask vendor-check`.

Taken: `10x10y`, `64x`, `alice29.txt`, `backward65536`, `compressed_file`,
`compressed_repeated`, `cp1251-utf16le`, `cp852-utf8`, `empty` (with `.compressed.00`–`.16`),
`monkey`, `quickfox`, `quickfox_repeated`, `random_org_10k.bin`, `ukkonooa`, `x` (with
`.compressed.00`–`.03`), `xyzzy`, `zeros`. Together they exercise uncompressed and metadata
meta-blocks, all window sizes the encoder picks, block switching, context modelling, distance
codes past the window and the static dictionary with transforms.

Not taken: the larger corpus files (`asyoulik.txt`, `lcet10.txt`, `plrabn12.txt`,
`mapsdatazrh`, `bb.binast`, `empty.compressed.17`/`.18`, `random_chunks`): they add size, not
coverage beyond the files above.

License: MIT, `LICENSE` is the `LICENSE` file of the same tag, unmodified.
