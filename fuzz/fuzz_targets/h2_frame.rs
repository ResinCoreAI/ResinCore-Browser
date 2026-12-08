//! HTTP/2 frame parser fed hostile bytes: no panics, every frame stays
//! inside the input and inside the frame size limit.
#![no_main]
use libfuzzer_sys::fuzz_target;
use resincore_net::h2::frame::{self, Frame};

fuzz_target!(|data: &[u8]| {
    let mut rest = data;
    while let Ok(Some((f, n))) = frame::decode(rest, frame::DEFAULT_MAX_FRAME_SIZE) {
        assert!(n >= frame::HEADER_LEN && n <= rest.len());
        assert!(n - frame::HEADER_LEN <= frame::DEFAULT_MAX_FRAME_SIZE as usize);
        match f {
            Frame::Data { data, flow_len, .. } => assert!(data.len() <= flow_len as usize),
            Frame::Headers { fragment, .. }
            | Frame::Continuation { fragment, .. }
            | Frame::PushPromise { fragment, .. } => assert!(fragment.len() < n),
            Frame::WindowUpdate { increment, .. } => {
                assert!(increment > 0 && increment <= frame::MAX_WINDOW)
            }
            Frame::Settings { ack, params } => assert!(!ack || params.is_empty()),
            _ => {}
        }
        rest = &rest[n..];
    }
});
