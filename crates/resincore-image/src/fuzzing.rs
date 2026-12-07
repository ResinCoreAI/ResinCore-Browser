//! Bodies of the `image_*` fuzz targets (design §18), here so that the `#![no_main]` fuzz
//! binaries and ordinary tests run the same code. Not part of the API.

use crate::{Format, Limits, decode, probe};

/// Limits for fuzzing: small enough that every input decodes quickly.
pub const FUZZ_LIMITS: Limits = Limits {
    max_side: 4096,
    max_pixels: 1 << 22,
    max_bytes: 1 << 24,
};

/// Signature put in front of fuzz input that lacks it, so the fuzzer spends its time inside
/// the codec of `format`.
fn signature(format: Format) -> &'static [u8] {
    match format {
        Format::Png => b"\x89PNG\r\n\x1a\n",
        Format::Jpeg => &[0xFF, 0xD8, 0xFF],
        Format::Gif => b"GIF89a",
        Format::WebP => b"RIFF",
    }
}

/// Runs `probe` and `decode` (with and without a target size) on `data` as `format` and
/// checks the invariants of every successful result. Panics only if an invariant breaks.
pub fn run(format: Format, data: &[u8]) {
    let owned;
    let bytes = if Format::sniff(data) == Some(format) {
        data
    } else {
        let sig = signature(format);
        let mut v = Vec::with_capacity(sig.len() + data.len());
        v.extend_from_slice(sig);
        if format == Format::WebP {
            // RIFF size, then the form type.
            v.extend_from_slice(&(data.len() as u32).wrapping_add(4).to_le_bytes());
            v.extend_from_slice(b"WEBP");
        }
        v.extend_from_slice(data);
        owned = v;
        &owned
    };
    check(bytes);
}

/// The invariants on one input of any format.
pub fn check(bytes: &[u8]) {
    let info = probe(bytes);
    let full = decode(bytes, None, &FUZZ_LIMITS);
    if let Ok(b) = &full {
        assert_bitmap(b);
        assert!(b.width <= FUZZ_LIMITS.max_side && b.height <= FUZZ_LIMITS.max_side);
        // A decodable image has readable headers giving the same size.
        let info = info.expect("decode succeeded but probe failed");
        assert_eq!(
            (info.width, info.height),
            (b.width, b.height),
            "probe vs decode size"
        );
        // A display size reduces with the box filter.
        let (tw, th) = (b.width.div_ceil(3), b.height.div_ceil(2));
        let small = decode(bytes, Some((tw, th)), &FUZZ_LIMITS).expect("second decode failed");
        assert_bitmap(&small);
        assert_eq!((small.width, small.height), (tw, th));
    }
}

fn assert_bitmap(b: &crate::Bitmap) {
    assert!(b.width >= 1 && b.height >= 1);
    assert_eq!(b.rgba.len(), b.width as usize * b.height as usize * 4);
    for p in b.rgba.chunks_exact(4) {
        assert!(
            p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3],
            "not premultiplied: {p:?}"
        );
    }
}
