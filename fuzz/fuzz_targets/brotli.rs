#![no_main]
//! Fuzz target `brotli` (ADR 0027): hostile streams through `resincore_brotli`. Never panics;
//! the output never passes the limit; `consumed <= input`; a stream that decodes decodes to the
//! same bytes with the limit set to its exact size, and fails with `OutputLimit` one byte below
//! it; appending to a non-empty buffer gives the same bytes after the existing ones.

use libfuzzer_sys::fuzz_target;
use resincore_brotli::{BrotliError, decompress, decompress_into};

/// Output cap so that bombs do not stall the fuzzer.
const MAX_OUT: usize = 1 << 21;

fuzz_target!(|data: &[u8]| {
    let mut out = Vec::new();
    match decompress_into(data, &mut out, MAX_OUT) {
        Ok(consumed) => {
            assert!(consumed <= data.len());
            assert!(out.len() <= MAX_OUT);
            assert_eq!(decompress(data, out.len()).as_deref(), Ok(&out[..]));
            if !out.is_empty() {
                assert_eq!(decompress(data, out.len() - 1), Err(BrotliError::OutputLimit));
            }
            let mut again = vec![7u8; 3];
            assert_eq!(decompress_into(data, &mut again, out.len()), Ok(consumed));
            assert_eq!(&again[3..], &out[..]);
        }
        Err(BrotliError::OutputLimit) => assert!(out.len() <= MAX_OUT),
        Err(_) => {}
    }
});
