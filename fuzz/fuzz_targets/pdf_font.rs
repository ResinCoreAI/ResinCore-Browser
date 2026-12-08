#![no_main]
//! Fuzz target `pdf_font` (PDF viewer, ADR 0028): CFF font programs (Type 2 charstrings)
//! and `ToUnicode` CMaps straight from bytes.
//!
//! Invariants (`resincore_pdf::fuzzing::font`): no panic, no hang under
//! `resincore_pdf::fuzzing::limits`; rendered pages have `width * height * 4` bytes within
//! the side limit.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    resincore_pdf::fuzzing::font(data);
});
