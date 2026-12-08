//! A client HTTP/2 connection driven by a hostile server: no panics, the
//! unsent-output limit holds, and every stream ends in a defined state.
#![no_main]
use libfuzzer_sys::fuzz_target;
use resincore_net::Headers;
use resincore_net::h2::{Config, Connection, Poll, RequestHead};

fuzz_target!(|data: &[u8]| {
    let config = Config {
        max_pending_output: 64 * 1024,
        max_header_list_size: 4096,
        ..Config::default()
    };
    let mut c = Connection::new(config);
    c.take_output();
    let h = Headers::new();
    let mut ids = Vec::new();
    for (method, body) in [("GET", None), ("POST", Some(vec![7u8; 70_000])), ("HEAD", None)] {
        let head = RequestHead {
            method,
            scheme: "https",
            authority: "example.com",
            path: "/",
            headers: &h,
        };
        if let Ok(id) = c.send_request(&head, body, method == "HEAD") {
            ids.push(id);
        }
    }
    c.take_output();
    // Feed in chunks whose sizes come from the input itself.
    let mut rest = data;
    while !rest.is_empty() {
        let n = (usize::from(rest[0]) * 7 + 1).min(rest.len());
        let _ = c.receive(&rest[..n]);
        rest = &rest[n..];
        for &id in &ids {
            if let Poll::Data(d) = c.poll(id) {
                assert!(d.len() <= config.stream_window as usize * 2);
            }
        }
        assert!(c.take_output().len() <= config.max_pending_output + 64 * 1024);
    }
    c.transport_closed();
    for id in ids {
        for _ in 0..4 {
            match c.poll(id) {
                Poll::End | Poll::Failed(_) => break,
                _ => {}
            }
        }
        assert!(matches!(c.poll(id), Poll::Failed(_)), "the stream is forgotten");
    }
});
