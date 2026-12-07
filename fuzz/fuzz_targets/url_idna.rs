#![no_main]
//! Fuzz target `url_idna` (phase-1 design §13): domain to ASCII (UTS #46).
//!
//! The input becomes the host of `https://<host>/`, once percent-encoded byte by
//! byte (the host parser percent-decodes it, so arbitrary text reaches domain to
//! ASCII) and once as is. The parser must not panic, an accepted host must be
//! ASCII, and parsing the resulting host again must give the same host.

use libfuzzer_sys::fuzz_target;
use resincore_url::Url;

fn check(host_input: &str) {
    let Ok(url) = Url::parse(&format!("https://{host_input}/")) else {
        return;
    };
    let host = url.host_str().unwrap_or("").to_owned();
    assert!(host.is_ascii(), "non-ASCII host {host:?}");
    let again = Url::parse(&format!("https://{host}/")).expect("an ASCII host must re-parse");
    assert_eq!(again.host_str(), Some(host.as_str()), "domain to ASCII is not idempotent");
}

fuzz_target!(|data: &[u8]| {
    if data.len() > 4096 {
        return;
    }
    let mut encoded = String::with_capacity(data.len() * 3);
    for b in data {
        encoded.push_str(&format!("%{b:02X}"));
    }
    check(&encoded);
    if let Ok(s) = std::str::from_utf8(data) {
        check(s);
    }
});
