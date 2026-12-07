#![no_main]
//! Several HTTP/1.1 responses back to back on one reader (keep-alive):
//! the parser never reads past the end of a response, the result does not
//! depend on how the bytes arrive, and "reusable" agrees with the framing.

use std::io::BufReader;

use libfuzzer_sys::fuzz_target;
use resincore_net::{Method, http1};

const MAX_RESPONSES: usize = 16;

fuzz_target!(|data: &[u8]| {
    let Some((&control, data)) = data.split_first() else {
        return;
    };
    let method = if control & 1 == 0 { Method::Get } else { Method::Head };
    let read_size = usize::from(control >> 1) + 1;
    let limits = http1::Limits {
        max_head_bytes: 4096,
        max_headers: 32,
        max_body_bytes: 8192,
        ..Default::default()
    };

    let mut rest = data;
    for _ in 0..MAX_RESPONSES {
        let before = rest;
        let Ok(r) = http1::read_response(&mut rest, method, &limits) else {
            break;
        };
        let consumed = before.len() - rest.len();
        assert!(r.body.len() <= limits.max_body_bytes);
        assert!(r.head.headers.len() <= limits.max_headers);

        // The bytes consumed are exactly one response: parsing them alone
        // gives the same result and uses all of them.
        let mut alone = &before[..consumed];
        let again = http1::read_response(&mut alone, method, &limits).expect("prefix parses");
        assert_eq!(again, r);
        assert!(alone.is_empty());

        // Arrival in small pieces changes nothing.
        let mut chunked = BufReader::with_capacity(read_size, before);
        let pieces = http1::read_response(&mut chunked, method, &limits).expect("chunked parses");
        assert_eq!(pieces, r);

        // Framing and reusability agree.
        match r.framing {
            http1::Framing::UntilClose => {
                assert!(!r.reusable);
                assert!(rest.is_empty());
            }
            http1::Framing::NoBody => assert!(r.body.is_empty()),
            http1::Framing::ContentLength(n) => assert_eq!(r.body.len() as u64, n),
            http1::Framing::Chunked => {}
        }
        if r.reusable {
            assert_ne!(r.head.status, 101);
            assert!(r.head.minor_version >= 1 || r.head.headers.contains("connection"));
        }
        if method == Method::Head {
            assert_eq!(r.framing, http1::Framing::NoBody);
        }
        if !r.reusable {
            break; // the connection would be closed here
        }
    }
});
