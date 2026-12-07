//! HTTP/1.1 response parser fed hostile bytes: no panics, limits hold.
#![no_main]
use libfuzzer_sys::fuzz_target;
use resincore_net::{Method, http1};

fuzz_target!(|data: &[u8]| {
    let limits = http1::Limits {
        max_head_bytes: 4096,
        max_headers: 32,
        max_body_bytes: 8192,
        ..Default::default()
    };
    for method in [Method::Get, Method::Head] {
        if let Ok(http1::ParsedResponse { head, body, .. }) =
            http1::read_response(&mut &data[..], method, &limits)
        {
            assert!(body.len() <= limits.max_body_bytes);
            assert!(head.headers.len() <= limits.max_headers);
            assert!((100..1000).contains(&head.status));
        }
    }
});
