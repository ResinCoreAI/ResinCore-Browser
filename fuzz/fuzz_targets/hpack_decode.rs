//! HPACK decoder fed hostile header blocks: no panics, the header list and
//! dynamic table limits hold, and Huffman coding round-trips.
#![no_main]
use libfuzzer_sys::fuzz_target;
use resincore_net::h2::hpack::{self, Decoder, DecoderLimits, HpackError};

fuzz_target!(|data: &[u8]| {
    let limits = DecoderLimits {
        max_table_size: 256,
        max_list_size: 2048,
        max_fields: 32,
    };
    let mut d = Decoder::new(limits);
    let mut out = Vec::new();
    // Several blocks against one table: split at 0xff bytes.
    for block in data.split(|&b| b == 0xff) {
        match d.decode(block, &mut out) {
            Ok(()) | Err(HpackError::ListTooLarge) => {
                let size: usize = out.iter().map(|(n, v)| n.len() + v.len() + 32).sum();
                assert!(size <= limits.max_list_size);
                assert!(out.len() <= limits.max_fields);
            }
            Err(_) => break, // the connection would be closed
        }
        assert!(d.table_size() <= limits.max_table_size);
    }
    let mut decoded = Vec::new();
    if hpack::huffman_decode(data, &mut decoded).is_ok() {
        let mut enc = Vec::new();
        hpack::huffman_encode(&decoded, &mut enc);
        let mut again = Vec::new();
        hpack::huffman_decode(&enc, &mut again).unwrap();
        assert_eq!(again, decoded);
    }
});
