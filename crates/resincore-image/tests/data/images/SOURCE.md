# Image test corpus (vendored)

Test images for `resincore-image` (phase-3 design §19, ADR 0022, WP-IM). Every file is copied
unmodified from the upstream named below; the licence texts are in `LICENSE` (all of them) and
next to the files they cover. Fetched 2026-12-07.

| Directory | Upstream | Pinned at | Licence |
|---|---|---|---|
| `pngsuite/` | PngSuite by Willem van Schaik, <http://www.schaik.com/pngsuite/PngSuite-2017jul19.tgz> | release 2017jul19, archive SHA-256 `0294b244c95a8342c01b00010cf34abdcabc7c6a34fd0fe1bd963917537bfdc8` | PngSuite licence (`pngsuite/PngSuite.LICENSE`): use, copy, modify, distribute for any purpose |
| `jpeg/` | libjpeg-turbo, <https://github.com/libjpeg-turbo/libjpeg-turbo>, `testimages/` | commit `33a062fc202a30aa32aaeee9debc9e4143f70716` | `testorig*`/`testimg*` are IJG software, IJG License (`jpeg/LICENSE.txt`, `jpeg/README.ijg` "LEGAL ISSUES") |
| `webp/test.webp` | libwebp, <https://github.com/webmproject/libwebp>, `examples/test.webp` | commit `7d2ef0b3c2fa2a04d9419c3030b0fb4e8043a280` | BSD-3-Clause (`webp/COPYING-libwebp`) |
| `webp/` (other files) | image-webp, <https://github.com/image-rs/image-webp>, `tests/images/animated/` and `tests/images/regression/` | commit `a82237884975794e69cdeee16226ab0c7be20c6c` | MIT OR Apache-2.0, used under MIT (`webp/LICENSE-MIT-image-webp`) |
| `gif/` | image-gif, <https://github.com/image-rs/image-gif>, `tests/samples/`, `tests/crashtest/`, `tests/stall/` | commit `a5f89ddc2b29424334244c97456b4a26e208aa7d` | MIT OR Apache-2.0, used under MIT (`gif/LICENSE-MIT-image-gif`) |

## Selection

- `pngsuite/`: the whole suite (176 PNG files: 162 valid, 14 deliberately corrupt `x*` files)
  plus its `PngSuite.LICENSE` and `PngSuite.README`.
- `jpeg/`: `testorig.jpg` (baseline 227×149), `testimgint.jpg` (same image with restart
  intervals), `testimgari.jpg` (arithmetic coding, which `zune-jpeg` does not support: an
  error case). EXIF orientation cases are built at test time by inserting an `APP1` segment
  into `testorig.jpg` (no extra files).
- `webp/`: libwebp's lossy `test.webp`; from image-webp only the files its `tests/CREDITS.md`
  says were made by the project (animated: ImageMagick/Pillow/webpmux; regression: built by
  hand or with GIMP). Not taken: `gallery1/2` (Google's sample photos, licence not stated in
  the repository), `regression/tiny.webp` and `dark.webp` (origin not documented).
  `libwebp-test-data` was not used: the repository has no licence file.
- `gif/`: small samples (`2x2`, `alpha_gif_a`, `anim-gr`, `beacon`, `interlaced`,
  `sample_1`) and the upstream crash/stall regressions (`issue-*`). Larger samples
  (`gifplayer-muybridge`, `moon_impact`, `sample_big`) are left out for size.
  Caveat: unlike image-webp, the image-gif repository has no `CREDITS` file, so the origin of
  these samples is not documented; they are used on the strength of the repository's MIT
  licence only. If that is not enough, every GIF case can be replaced by the GIFs that
  `gif.rs` builds in its own tests (LZW encoder plus GIF builder) without losing coverage of
  the decoder paths; only the third-party corpus check would go.

Total size about 530 KiB. Test runner: `crates/resincore-image/tests/corpus.rs`. Integrity:
`MANIFEST.sha256` (`cargo xtask vendor-check`).
