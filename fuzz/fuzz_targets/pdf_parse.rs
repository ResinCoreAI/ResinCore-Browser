#![no_main]
//! Fuzz target `pdf_parse` (PDF viewer, ADR 0028): the file structure (xref tables and
//! streams, object streams, the rebuild scan, filters) and the page tree.
//!
//! Invariants (`resincore_pdf::fuzzing::parse`): no panic, no hang under
//! `resincore_pdf::fuzzing::limits`; rendered pages have `width * height * 4` bytes within
//! the side limit.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    resincore_pdf::fuzzing::parse(data);
});
