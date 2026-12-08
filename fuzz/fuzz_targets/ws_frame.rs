//! WebSocket frame parser and message assembler fed hostile bytes: no
//! panics, limits hold, and encoding round-trips.
#![no_main]
use libfuzzer_sys::fuzz_target;
use resincore_net::ws::{self, Assembler, Message, WsLimits};

fuzz_target!(|data: &[u8]| {
    let limits = WsLimits {
        max_frame_size: 4096,
        max_message_size: 8192,
    };
    for masked in [false, true] {
        let mut asm = Assembler::new(limits);
        let mut rest = data;
        while let Ok(Some((f, n))) = ws::parse_frame(rest, &limits, masked) {
            assert!(n <= rest.len() && f.payload.len() <= limits.max_frame_size);
            let mut enc = Vec::new();
            ws::encode_frame(&mut enc, f.fin, f.opcode, &f.payload, masked.then_some([1, 2, 3, 4]));
            let (again, m) = ws::parse_frame(&enc, &limits, masked).unwrap().unwrap();
            assert_eq!((again, m), (f.clone(), enc.len()));
            match asm.push(f) {
                Ok(Some(Message::Text(t))) => assert!(t.len() <= limits.max_message_size),
                Ok(Some(Message::Binary(b))) => assert!(b.len() <= limits.max_message_size),
                Ok(_) => {}
                Err(_) => break,
            }
            rest = &rest[n..];
        }
    }
});
