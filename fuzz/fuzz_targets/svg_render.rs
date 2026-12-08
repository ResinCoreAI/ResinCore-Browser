#![no_main]
//! Fuzz target `svg_render` (static SVG): `resincore_svg::sniff`, `Svg::parse` and `render` at
//! the intrinsic size under small limits (`resincore_svg::fuzzing::limits`).
//!
//! Invariants (`resincore_svg::fuzzing::run`): no panic, no hang; the output has the size
//! asked for (within the side and pixel limits), `width * height * 4` bytes, and every pixel
//! is premultiplied.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    resincore_svg::fuzzing::run(data);
});
