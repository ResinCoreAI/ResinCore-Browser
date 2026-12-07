//! The vendored image corpus (`tests/data/images`, ADR 0022): PngSuite, libjpeg-turbo, libwebp,
//! image-webp and image-gif samples. Design §20.3 row IM.

use std::path::{Path, PathBuf};

use resincore_image::resample::fnv1a64;
use resincore_image::{Format, ImageError, Limits, decode, fuzzing, probe};

fn dir(sub: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/images")
        .join(sub)
}

/// `(file name, bytes)` of every file in `sub` with extension `ext`, sorted by name.
fn files(sub: &str, ext: &str) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir(sub))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == ext))
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read(&p).unwrap())
        })
        .collect();
    out.sort();
    out
}

fn read(sub: &str, name: &str) -> Vec<u8> {
    std::fs::read(dir(sub).join(name)).unwrap()
}

#[test]
fn pngsuite_valid_decode_and_corrupt_fail() {
    let all = files("pngsuite", "png");
    let (corrupt, valid): (Vec<_>, Vec<_>) = all.iter().partition(|(n, _)| n.starts_with('x'));
    // PngSuite 2017jul19: 176 PNG files, 14 of them deliberately corrupt (`x*`).
    assert_eq!(all.len(), 176);
    assert_eq!(corrupt.len(), 14);
    for (name, bytes) in &valid {
        let info = probe(bytes).unwrap_or_else(|e| panic!("{name}: probe {e}"));
        let b = decode(bytes, None, &Limits::default())
            .unwrap_or_else(|e| panic!("{name}: decode {e}"));
        assert_eq!((info.width, info.height), (b.width, b.height), "{name}");
        assert_eq!(info.format, Format::Png);
        assert_eq!(b.rgba.len(), (b.width * b.height * 4) as usize, "{name}");
        // The size is in the file name's family: most PngSuite images are 32×32; the `s*`
        // family is 1..40 px square.
        if name.starts_with("bas") {
            assert_eq!((b.width, b.height), (32, 32), "{name}");
        }
        if let Some(n) = name.strip_prefix('s').and_then(|r| r.get(..2)) {
            if let Ok(side) = n.parse::<u32>() {
                assert_eq!((b.width, b.height), (side, side), "{name}");
            }
        }
    }
    for (name, bytes) in &corrupt {
        assert!(
            decode(bytes, None, &Limits::default()).is_err(),
            "{name}: corrupt file decoded"
        );
    }
}

#[test]
fn pngsuite_interlaced_equals_progressive() {
    // `basi*` (Adam7) and `basn*` (not interlaced) of the same colour type and depth hold the
    // same pixels.
    let mut pairs = 0;
    for (name, bytes) in files("pngsuite", "png") {
        let Some(rest) = name.strip_prefix("basi") else {
            continue;
        };
        let plain = read("pngsuite", &format!("basn{rest}"));
        let a = decode(&bytes, None, &Limits::default()).unwrap();
        let b = decode(&plain, None, &Limits::default()).unwrap();
        assert_eq!(a, b, "{name}");
        pairs += 1;
    }
    assert_eq!(pairs, 15);
}

#[test]
fn pngsuite_pixels_known() {
    // basn2c08: 8-bit RGB, opaque. basn6a08: RGBA; tbbn3p08: palette with tRNS.
    let b = decode(&read("pngsuite", "basn2c08.png"), None, &Limits::default()).unwrap();
    assert!(b.rgba.chunks_exact(4).all(|p| p[3] == 255));
    let b = decode(&read("pngsuite", "basn6a08.png"), None, &Limits::default()).unwrap();
    assert!(b.rgba.chunks_exact(4).any(|p| p[3] == 0));
    assert!(b.rgba.chunks_exact(4).any(|p| p[3] == 255));
    // Premultiplied: a fully transparent pixel has zero colour.
    for p in b.rgba.chunks_exact(4) {
        assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
    }
    let b = decode(&read("pngsuite", "tbbn3p08.png"), None, &Limits::default()).unwrap();
    assert!(b.rgba.chunks_exact(4).any(|p| p == [0, 0, 0, 0]));
    // 16-bit is reduced to 8 bits: basn0g16 (gray ramp) is gray.
    let b = decode(&read("pngsuite", "basn0g16.png"), None, &Limits::default()).unwrap();
    assert!(
        b.rgba
            .chunks_exact(4)
            .all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 255)
    );
}

#[test]
fn jpeg_samples() {
    let orig = read("jpeg", "testorig.jpg");
    let info = probe(&orig).unwrap();
    assert_eq!(
        (info.width, info.height, info.format),
        (227, 149, Format::Jpeg)
    );
    let b = decode(&orig, None, &Limits::default()).unwrap();
    assert_eq!((b.width, b.height), (227, 149));
    assert!(b.rgba.chunks_exact(4).all(|p| p[3] == 255));
    // Not a flat image.
    assert!(b.rgba.chunks_exact(4).any(|p| p[0] != b.rgba[0]));
    let int = decode(&read("jpeg", "testimgint.jpg"), None, &Limits::default()).unwrap();
    assert_eq!((int.width, int.height), (227, 149));
    // Arithmetic coding is not supported by the codec: an error, not a panic.
    let ari = decode(&read("jpeg", "testimgari.jpg"), None, &Limits::default());
    assert!(ari.is_err(), "{ari:?}");
}

/// `testorig.jpg` with an `APP1 Exif` segment carrying `orientation` right after SOI.
fn with_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
    let mut tiff = b"MM\0\x2a\0\0\0\x08\0\x01".to_vec();
    tiff.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1]);
    tiff.extend_from_slice(&orientation.to_be_bytes());
    tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    let mut out = jpeg[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((2 + 6 + tiff.len()) as u16).to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(&tiff);
    out.extend_from_slice(&jpeg[2..]);
    out
}

#[test]
fn jpeg_exif_orientation() {
    let orig = read("jpeg", "testorig.jpg");
    let base = decode(&orig, None, &Limits::default()).unwrap();
    let (w, h) = (base.width as usize, base.height as usize);
    let px = |b: &resincore_image::Bitmap, x: usize, y: usize| {
        let i = (y * b.width as usize + x) * 4;
        b.rgba[i..i + 4].to_vec()
    };
    for o in 1..=8u16 {
        let bytes = with_orientation(&orig, o);
        let info = probe(&bytes).unwrap();
        let b = decode(&bytes, None, &Limits::default()).unwrap();
        let (ew, eh) = if o >= 5 { (h, w) } else { (w, h) };
        assert_eq!(
            (info.width as usize, info.height as usize),
            (ew, eh),
            "probe {o}"
        );
        assert_eq!(
            (b.width as usize, b.height as usize),
            (ew, eh),
            "decode {o}"
        );
        // Displayed (dx, dy) shows stored (sx, sy).
        for (dx, dy) in [(0, 0), (ew - 1, 0), (0, eh - 1), (17, 5)] {
            let (sx, sy) = match o {
                1 => (dx, dy),
                2 => (w - 1 - dx, dy),
                3 => (w - 1 - dx, h - 1 - dy),
                4 => (dx, h - 1 - dy),
                5 => (dy, dx),
                6 => (dy, h - 1 - dx),
                7 => (w - 1 - dy, h - 1 - dx),
                _ => (w - 1 - dy, dx),
            };
            assert_eq!(
                px(&b, dx, dy),
                px(&base, sx, sy),
                "orientation {o} at {dx},{dy}"
            );
        }
        // The target refers to the displayed orientation.
        let t = decode(&bytes, Some((50, 40)), &Limits::default()).unwrap();
        assert_eq!((t.width, t.height), (50, 40));
    }
}

#[test]
fn webp_samples() {
    let expect: &[(&str, (u32, u32), u32)] = &[
        ("color_index.webp", (0, 0), 1),
        ("dispose_background.webp", (200, 150), 6),
        ("lossless_indexed_1bit_palette.webp", (0, 0), 1),
        ("lossless_indexed_2bit_palette.webp", (0, 0), 1),
        ("lossless_indexed_4bit_palette.webp", (0, 0), 1),
        ("random_lossless.webp", (64, 63), 3),
        ("random_lossy.webp", (99, 87), 4),
        ("reset_animation.webp", (6, 2), 3),
        ("test.webp", (128, 128), 1),
    ];
    let all = files("webp", "webp");
    assert_eq!(all.len(), expect.len());
    for ((name, bytes), (ename, size, frames)) in all.iter().zip(expect) {
        assert_eq!(name, ename);
        let info = probe(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        let b = decode(bytes, None, &Limits::default()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((info.width, info.height), (b.width, b.height), "{name}");
        if *size != (0, 0) {
            assert_eq!((b.width, b.height), *size, "{name}");
        }
        assert_eq!(info.frames, *frames, "{name}");
        for p in b.rgba.chunks_exact(4) {
            assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3], "{name}");
        }
    }
    // reset_animation: only the first frame (the red 2×2 block at x 0..2) is drawn. Its canvas
    // has no alpha flag, so the codec fills the rest with opaque black.
    let b = decode(
        &read("webp", "reset_animation.webp"),
        None,
        &Limits::default(),
    )
    .unwrap();
    let px = |x: usize, y: usize| b.rgba[(y * 6 + x) * 4..(y * 6 + x) * 4 + 4].to_vec();
    assert_eq!(px(0, 0), [255, 0, 0, 255]);
    assert_eq!(px(1, 1), [255, 0, 0, 255]);
    assert_eq!(px(2, 0), [0, 0, 0, 255]);
    assert_eq!(px(5, 1), [0, 0, 0, 255]);
}

#[test]
fn gif_samples() {
    for (name, size) in [
        ("2x2.gif", (2, 2)),
        ("alpha_gif_a.gif", (256, 256)),
        ("anim-gr.gif", (100, 50)),
        ("beacon.gif", (6, 6)),
        ("interlaced.gif", (540, 330)),
        ("sample_1.gif", (10, 10)),
    ] {
        let bytes = read("gif", name);
        let info = probe(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        let b = decode(&bytes, None, &Limits::default()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((b.width, b.height), size, "{name}");
        assert_eq!((info.width, info.height), size, "{name}");
        assert!(b.rgba.chunks_exact(4).any(|p| p[3] == 255), "{name}");
    }
    assert!(probe(&read("gif", "anim-gr.gif")).unwrap().frames > 1);
    // Upstream crash and stall cases: an error or an image, never a panic or a hang.
    for name in [
        "issue-117-out-of-range.gif",
        "issue-96-small-codesize.gif",
        "issue-96-small-codesize-2.gif",
        "issue-101-infinite-empty-loop.gif",
    ] {
        let _ = probe(&read("gif", name));
        let _ = decode(&read("gif", name), None, &Limits::default());
    }
    // 6727 × 65351 screen: over the side cap, refused from the header.
    assert_eq!(
        decode(
            &read("gif", "issue-101-infinite-empty-loop.gif"),
            None,
            &Limits::default()
        ),
        Err(ImageError::TooLarge)
    );
}

/// One sample per codec, for the cap tests.
fn one_per_format() -> Vec<(&'static str, Vec<u8>, (u32, u32))> {
    vec![
        ("png", read("pngsuite", "basn6a08.png"), (32, 32)),
        ("jpeg", read("jpeg", "testorig.jpg"), (227, 149)),
        ("webp", read("webp", "test.webp"), (128, 128)),
        ("gif", read("gif", "interlaced.gif"), (540, 330)),
    ]
}

#[test]
fn caps_side_pixels_bytes_per_codec() {
    for (fmt, bytes, (w, h)) in one_per_format() {
        let ok = decode(&bytes, None, &Limits::default()).unwrap();
        assert_eq!((ok.width, ok.height), (w, h), "{fmt}");
        let side = Limits {
            max_side: w.max(h) - 1,
            ..Limits::default()
        };
        assert_eq!(
            decode(&bytes, None, &side),
            Err(ImageError::TooLarge),
            "{fmt} side"
        );
        let exact_side = Limits {
            max_side: w.max(h),
            ..Limits::default()
        };
        assert!(
            decode(&bytes, None, &exact_side).is_ok(),
            "{fmt} side exact"
        );
        let pixels = Limits {
            max_pixels: u64::from(w * h) - 1,
            ..Limits::default()
        };
        assert_eq!(
            decode(&bytes, None, &pixels),
            Err(ImageError::TooLarge),
            "{fmt} pixels"
        );
        let bytes_cap = Limits {
            max_bytes: u64::from(w * h) * 4 - 1,
            ..Limits::default()
        };
        assert_eq!(
            decode(&bytes, None, &bytes_cap),
            Err(ImageError::TooLarge),
            "{fmt} bytes"
        );
        let exact = Limits {
            max_side: w.max(h),
            max_pixels: u64::from(w * h),
            max_bytes: u64::from(w * h) * 4,
        };
        assert!(decode(&bytes, None, &exact).is_ok(), "{fmt} exact");
    }
}

/// A PNG of `width × height` that is only an IHDR (with a correct CRC) and an empty IDAT.
fn png_header_only(width: u32, height: u32) -> Vec<u8> {
    fn crc(data: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = b"IHDR".to_vec();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(&ihdr);
    out.extend_from_slice(&crc(&ihdr).to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(b"IDAT");
    out.extend_from_slice(&crc(b"IDAT").to_be_bytes());
    out
}

#[test]
fn caps_from_headers_without_allocating() {
    // Design caps: 16,384 px side, 64 Mi pixels, 256 MiB. Crafted headers claim huge sizes;
    // decode refuses them before allocating anything.
    let l = Limits::default();
    assert_eq!(
        probe(&png_header_only(16_385, 1)).map(|i| i.width),
        Ok(16_385)
    );
    assert_eq!(
        decode(&png_header_only(16_385, 1), None, &l),
        Err(ImageError::TooLarge)
    );
    assert_eq!(
        decode(&png_header_only(1, 16_385), None, &l),
        Err(ImageError::TooLarge)
    );
    assert_eq!(
        decode(&png_header_only(16_384, 16_384), None, &l),
        Err(ImageError::TooLarge)
    );
    assert_eq!(
        decode(&png_header_only(8_193, 8_192), None, &l),
        Err(ImageError::TooLarge)
    );
    assert_eq!(
        decode(&png_header_only(0x7FFF_FFFF, 0x7FFF_FFFF), None, &l),
        Err(ImageError::TooLarge)
    );
    // Within the caps the header passes and the (missing) data is the error.
    assert_eq!(
        decode(&png_header_only(8_192, 8_192), None, &l),
        Err(ImageError::Malformed)
    );

    // JPEG: patch the SOF0 of testorig to claim 20000 × 149.
    let mut j = read("jpeg", "testorig.jpg");
    let sof = j.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
    j[sof + 7..sof + 9].copy_from_slice(&20_000u16.to_be_bytes());
    assert_eq!(decode(&j, None, &l), Err(ImageError::TooLarge));

    // GIF: a 20000 × 2 logical screen.
    let mut g = read("gif", "2x2.gif");
    g[6..8].copy_from_slice(&20_000u16.to_le_bytes());
    assert_eq!(decode(&g, None, &l), Err(ImageError::TooLarge));
}

#[test]
fn target_reduces_deterministically() {
    // Reduction goes through the integer box filter for every codec; these hashes are the same
    // on every OS (CI runs on Windows, Linux and macOS). Lossless sources only, so the hash
    // pins our filter and not a lossy decoder's IDCT.
    let cases: [(&str, &str, (u32, u32), u64); 3] = [
        ("pngsuite", "basn6a08.png", (10, 7), 0xa685_f86e_2801_20a9),
        ("gif", "interlaced.gif", (97, 61), 0xd493_2208_70f4_86c4),
        (
            "webp",
            "random_lossless.webp",
            (31, 30),
            0xa328_0244_b04b_adf7,
        ),
    ];
    for (sub, name, (w, h), want) in cases {
        let b = decode(&read(sub, name), Some((w, h)), &Limits::default()).unwrap();
        assert_eq!((b.width, b.height), (w, h), "{name}");
        assert_eq!(fnv1a64(&b.rgba), want, "{name}");
    }
    // Never enlarged; a zero target side counts as 1.
    let b = decode(
        &read("pngsuite", "basn6a08.png"),
        Some((100, 0)),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!((b.width, b.height), (32, 1));
}

fn corpus() -> Vec<(Format, String, Vec<u8>)> {
    let mut out = Vec::new();
    for (sub, ext, fmt) in [
        ("pngsuite", "png", Format::Png),
        ("jpeg", "jpg", Format::Jpeg),
        ("webp", "webp", Format::WebP),
        ("gif", "gif", Format::Gif),
    ] {
        for (name, bytes) in files(sub, ext) {
            out.push((fmt, name, bytes));
        }
    }
    out
}

#[test]
fn fuzz_bodies_over_corpus() {
    // The `image_*` fuzz targets run `fuzzing::run`; run it over every corpus file, and over
    // the files without their signature (the target adds it back).
    for (fmt, _name, bytes) in corpus() {
        fuzzing::run(fmt, &bytes);
        fuzzing::run(fmt, bytes.get(4..).unwrap_or_default());
    }
}

#[test]
fn truncations_and_flips_never_panic() {
    for (_fmt, name, bytes) in corpus() {
        let n = bytes.len();
        // Up to 48 cut points and 48 flipped bytes per file, spread over the file.
        let step = (n / 48).max(1);
        for cut in (0..n).step_by(step) {
            fuzzing::check(&bytes[..cut]);
        }
        for (k, at) in (0..n).step_by(step).enumerate() {
            let mut b = bytes.clone();
            b[at] ^= [0xFF, 0x01, 0x80, 0x10][k % 4];
            fuzzing::check(&b);
        }
        let _ = name;
    }
}
