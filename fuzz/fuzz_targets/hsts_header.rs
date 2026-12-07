//! Fuzz target `hsts_header` (phase-3 design §18): `Strict-Transport-Security` parsing and its
//! effect on the HSTS store (`resincore_net::hsts::fuzz_hsts_header`).
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    resincore_net::hsts::fuzz_hsts_header(data);
});
