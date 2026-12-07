#![no_main]
//! Fuzz target `image_gif` (phase-3 design §18): `resincore_image::probe` and `decode` (with and
//! without a display size) on GIF input under small limits, exercising the in-house LZW
//! decoder. Input without a GIF signature gets `GIF89a` prepended. Seed corpus:
//! `crates/resincore-image/tests/data/images/gif`.
//!
//! Invariants (`resincore_image::fuzzing::check`): no panic, no hang; a decoded bitmap has
//! `width * height * 4` bytes, respects the limits, is premultiplied, has the size `probe`
//! reports, and reduces to exactly the requested display size.

use libfuzzer_sys::fuzz_target;
use resincore_image::{Format, fuzzing};

fuzz_target!(|data: &[u8]| {
    fuzzing::run(Format::Gif, data);
});
