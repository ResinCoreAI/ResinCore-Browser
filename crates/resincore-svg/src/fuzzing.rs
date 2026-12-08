//! Fuzzing support (fuzz target `svg_render`): parse and render arbitrary bytes under small
//! limits and check the invariants every render must keep.

use crate::{Limits, Svg};

/// Limits for fuzzing: small enough that every input finishes in milliseconds.
pub fn limits() -> Limits {
    Limits {
        max_bytes: 64 << 10,
        max_elements: 2_000,
        max_depth: 64,
        max_attr_bytes: 16 << 10,
        max_points: 50_000,
        max_work: 2_000_000,
        max_side: 256,
        max_pixels: 64 << 10,
    }
}

/// Runs one input. Panics if an invariant breaks: the output size is the requested size
/// clamped to the limits, the buffer is `width * height * 4` bytes, and every pixel is
/// premultiplied (no channel above alpha).
pub fn run(data: &[u8]) {
    let l = limits();
    let _ = crate::sniff(data);
    let Ok(svg) = Svg::parse(data, &l) else {
        return;
    };
    let _ = svg.title();
    let (w, h) = svg.pixel_size(&l);
    assert!(w >= 1 && h >= 1 && w <= l.max_side && h <= l.max_side);
    assert!(u64::from(w) * u64::from(h) <= l.max_pixels.max(u64::from(l.max_side)));
    let img = svg.render(w, h, &l).expect("render at the pixel size");
    assert_eq!((img.width, img.height), (w, h));
    assert_eq!(img.rgba.len(), w as usize * h as usize * 4);
    for p in img.rgba.chunks_exact(4) {
        assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3], "{p:?}");
    }
}
