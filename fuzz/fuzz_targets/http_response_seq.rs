#![no_main]
//! Fuzz target `http_response_seq` (phase-1 design §13). Stub until its work package lands.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|_data: &[u8]| {});
