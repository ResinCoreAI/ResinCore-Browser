#![no_main]
//! Fuzz target `pdf_render` (PDF viewer, ADR 0028): the content interpreter, fonts, images
//! and the rasterizer, on the first two pages at a small scale.
//!
//! Invariants (`resincore_pdf::fuzzing::render`): no panic, no hang under
//! `resincore_pdf::fuzzing::limits`; rendered pages have `width * height * 4` bytes within
//! the side limit.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    resincore_pdf::fuzzing::render(data);
});
