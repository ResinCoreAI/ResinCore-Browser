//! Fuzz target `cookie_parse` (phase-3 design §18): `Set-Cookie` parsing, the cookie date
//! algorithm and the cookie jar's storage and retrieval, with their invariants
//! (`patina_net::cookie::fuzz_cookie_parse`).
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    patina_net::cookie::fuzz_cookie_parse(data);
});
