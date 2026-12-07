#![no_main]
//! Fuzz target `encoding_decode` (phase-1 design §13).
//!
//! Byte 0 selects the encoding (all 40, including those without a decoder), byte 1 selects a
//! split point. Invariants: decoding in two chunks (and byte by byte) equals decoding the
//! whole input; every call appends at most `max_utf8_len` bytes; the malformed flag agrees.

use libfuzzer_sys::fuzz_target;
use resincore_encoding::Encoding;

fuzz_target!(|data: &[u8]| {
    let [sel, split, rest @ ..] = data else { return };
    let all = Encoding::all();
    let enc = all[usize::from(*sel) % all.len()];
    let (whole, whole_replaced) = enc.decode(rest);

    let at = usize::from(*split).min(rest.len());
    let (a, b) = rest.split_at(at);
    let mut d = enc.new_decoder();
    let mut out = String::new();
    let mut replaced = false;
    for (chunk, last) in [(a, false), (b, true)] {
        let bound = d.max_utf8_len(chunk.len());
        let before = out.len();
        replaced |= d.decode_to_string(chunk, &mut out, last);
        assert!(out.len() - before <= bound, "max_utf8_len exceeded");
    }
    assert_eq!(out, whole, "split decode differs");
    assert_eq!(replaced, whole_replaced, "malformed flag differs");

    let mut d = enc.new_decoder();
    let mut out = String::new();
    for byte in rest.chunks(1) {
        let bound = d.max_utf8_len(1);
        let before = out.len();
        d.decode_to_string(byte, &mut out, false);
        assert!(out.len() - before <= bound, "max_utf8_len exceeded");
    }
    let bound = d.max_utf8_len(0);
    let before = out.len();
    d.decode_to_string(&[], &mut out, true);
    assert!(out.len() - before <= bound, "max_utf8_len exceeded at flush");
    assert_eq!(out, whole, "byte-by-byte decode differs");
});
