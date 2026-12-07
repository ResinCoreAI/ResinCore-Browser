#![no_main]
//! Fuzz target `image_png` (phase-3 design §18): `resincore_image::probe` and `decode` (with and
//! without a display size) on PNG input under small limits. Input without the PNG signature
//! gets it prepended. Seed corpus: `crates/resincore-image/tests/data/images/pngsuite`.
//!
//! Invariants (`resincore_image::fuzzing::check`): no panic, no hang; a decoded bitmap has
//! `width * height * 4` bytes, respects the limits, is premultiplied, has the size `probe`
//! reports, and reduces to exactly the requested display size.

use libfuzzer_sys::fuzz_target;
use resincore_image::{Format, fuzzing};

fuzz_target!(|data: &[u8]| {
    fuzzing::run(Format::Png, data);
});
