//! Fuzz target `cache_headers` (phase-3 design §18). P0 stub: WP-NE replaces the body with the
//! real target and its invariants.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = data;
});
