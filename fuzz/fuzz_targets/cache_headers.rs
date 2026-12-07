//! Fuzz target `cache_headers` (phase-3 design §18): `Cache-Control`, freshness, age,
//! storability, lookup/revalidation and the on-disk index parser
//! (`patina_net::cache::fuzz_cache_headers`).
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    patina_net::cache::fuzz_cache_headers(data);
});
