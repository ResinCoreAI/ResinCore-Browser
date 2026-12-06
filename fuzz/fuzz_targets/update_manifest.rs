//! Manifest verification with arbitrary manifest/signature bytes: no panics,
//! and nothing verifies against the real release key.
#![no_main]
use libfuzzer_sys::fuzz_target;
use patina_update::{Manifest, keys::TRUSTED_KEYS};

fuzz_target!(|data: &[u8]| {
    let split = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    let (manifest, sig) = data.split_at(split);
    assert!(Manifest::verify_and_parse(manifest, sig, TRUSTED_KEYS).is_err());
    let _ = patina_update::Version::parse(&String::from_utf8_lossy(manifest));
    let _ = patina_update::encoding::base64_decode(&String::from_utf8_lossy(sig));
});
