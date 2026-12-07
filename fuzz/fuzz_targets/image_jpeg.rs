#![no_main]
//! Fuzz target `image_jpeg` (phase-3 design §18): `patina_image::probe` and `decode` (with and
//! without a display size, EXIF orientation included) on JPEG input under small limits. Input
//! without the SOI marker gets it prepended. Seed corpus:
//! `crates/patina-image/tests/data/images/jpeg`.
//!
//! Invariants (`patina_image::fuzzing::check`): no panic, no hang; a decoded bitmap has
//! `width * height * 4` bytes, respects the limits, is premultiplied, has the size `probe`
//! reports, and reduces to exactly the requested display size.

use libfuzzer_sys::fuzz_target;
use patina_image::{Format, fuzzing};

fuzz_target!(|data: &[u8]| {
    fuzzing::run(Format::Jpeg, data);
});
