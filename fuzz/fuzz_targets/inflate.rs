#![no_main]
//! Fuzz target `inflate` (phase-1 design §13).
//!
//! Input: byte 0 picks the format (low 2 bits) and the output buffer size (high 6 bits),
//! byte 1 picks a split point, the rest is the compressed stream. Invariants: no panic,
//! `consumed <= input`, `produced <= output`, `NeedsInput` only once the input is used up, no
//! call without progress, and feeding the stream in two parts through the small buffer gives
//! the same result as feeding it whole through a large buffer.

use libfuzzer_sys::fuzz_target;
use resincore_inflate::{Format, InflateError, Inflater, Status};

/// Output cap so that decompression bombs do not stall the fuzzer.
const MAX_OUT: usize = 1 << 21;

#[derive(Debug, PartialEq, Eq)]
enum End {
    Done,
    Failed(InflateError),
    Capped,
}

fn run(format: Format, chunks: &[&[u8]], out_size: usize) -> (End, Vec<u8>) {
    let mut inf = Inflater::new(format);
    let mut buf = vec![0u8; out_size];
    let mut output = Vec::new();
    for (ci, chunk) in chunks.iter().enumerate() {
        let last = ci + 1 == chunks.len();
        let mut off = 0;
        loop {
            let p = match inf.inflate(&chunk[off..], &mut buf, last) {
                Ok(p) => p,
                Err(e) => {
                    // Errors are sticky.
                    assert_eq!(inf.inflate(&chunk[off..], &mut buf, last), Err(e));
                    return (End::Failed(e), output);
                }
            };
            assert!(p.consumed <= chunk.len() - off);
            assert!(p.produced <= buf.len());
            off += p.consumed;
            output.extend_from_slice(&buf[..p.produced]);
            assert_eq!(inf.total_out(), output.len() as u64);
            if output.len() >= MAX_OUT {
                return (End::Capped, output);
            }
            match p.status {
                Status::Done => return (End::Done, output),
                Status::NeedsInput => {
                    assert!(!last, "NeedsInput with end_of_input");
                    assert_eq!(off, chunk.len(), "NeedsInput with input left");
                    break;
                }
                Status::OutputFull => assert!(p.produced > 0, "OutputFull without output"),
            }
        }
    }
    unreachable!("the last chunk cannot return NeedsInput");
}

fuzz_target!(|data: &[u8]| {
    let [sel, split, rest @ ..] = data else {
        return;
    };
    let format = match sel & 3 {
        0 => Format::Gzip,
        1 => Format::Zlib,
        _ => Format::RawDeflate,
    };
    let out_size = 1 + usize::from(sel >> 2) * 5; // 1..=316
    let k = rest.len() * usize::from(*split) / 255;

    let (whole_end, whole) = run(format, &[rest], 1 << 16);
    let (split_end, parts) = run(format, &[&rest[..k], &rest[k..]], out_size);

    if whole_end == End::Capped || split_end == End::Capped {
        let n = whole.len().min(parts.len());
        assert!(whole[..n] == parts[..n], "capped outputs differ");
        return;
    }
    assert_eq!(whole_end, split_end, "split at {k} changed the outcome");
    match whole_end {
        End::Done => assert!(whole == parts, "split at {k} changed the output"),
        // Output of the failing call is unspecified, so only prefixes must agree.
        _ => {
            let n = whole.len().min(parts.len());
            assert!(whole[..n] == parts[..n], "outputs before the error differ");
        }
    }
});
