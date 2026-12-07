//! GitHub API response handling with arbitrary JSON: no panics.
#![no_main]
use libfuzzer_sys::fuzz_target;
use resincore_update::{Channel, github};

fuzz_target!(|data: &[u8]| {
    let _ = github::pick_release(data, Channel::Stable);
    let _ = github::pick_release(data, Channel::Beta);
});
