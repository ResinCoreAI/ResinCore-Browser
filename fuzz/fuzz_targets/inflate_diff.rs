#![no_main]
//! Fuzz target `inflate_diff` (phase-1 design §13): differential test against the reference
//! decoder `miniz_oxide` (a dependency of `fuzz/` only, ADR 0011 build/test tool).
//!
//! Input: bit 0 of byte 0 picks zlib (1) or raw DEFLATE (0); the rest is the stream. Both
//! decoders must agree on success/failure, and on the output when both succeed.
//!
//! Intended differences, normalized below:
//! - resincore-inflate rejects incomplete Huffman codes (except the single 1-bit distance code
//!   and the empty distance code of RFC 1951 §3.2.7) and HLIT > 286 / HDIST > 30 with
//!   `BadCodeLengths`; miniz_oxide accepts any code with at most one used symbol. So
//!   "resincore `BadCodeLengths`, miniz success" is allowed.
//! - Either side hitting the output cap skips the comparison of outcomes (outputs must
//!   still agree on their common prefix).

use libfuzzer_sys::fuzz_target;
use miniz_oxide::inflate::{
    TINFLStatus, decompress_to_vec_with_limit, decompress_to_vec_zlib_with_limit,
};
use resincore_inflate::{Format, InflateError, Inflater, Status};

/// Output cap for both decoders.
const LIMIT: usize = 1 << 21;

enum Outcome {
    Ok(Vec<u8>),
    Err(InflateError),
    Capped(Vec<u8>),
}

enum Reference {
    Ok(Vec<u8>),
    Err(TINFLStatus),
    Capped(Vec<u8>),
}

fn resincore(format: Format, data: &[u8]) -> Outcome {
    let mut inf = Inflater::new(format);
    let mut out = Vec::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut off = 0;
    loop {
        match inf.inflate(&data[off..], &mut buf, true) {
            Ok(p) => {
                off += p.consumed;
                out.extend_from_slice(&buf[..p.produced]);
                if out.len() > LIMIT {
                    return Outcome::Capped(out);
                }
                if p.status == Status::Done {
                    return Outcome::Ok(out);
                }
            }
            Err(e) => return Outcome::Err(e),
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let [sel, rest @ ..] = data else {
        return;
    };
    let zlib = sel & 1 == 1;
    let format = if zlib { Format::Zlib } else { Format::RawDeflate };
    let ours = resincore(format, rest);
    let theirs = match if zlib {
        decompress_to_vec_zlib_with_limit(rest, LIMIT)
    } else {
        decompress_to_vec_with_limit(rest, LIMIT)
    } {
        Ok(v) => Reference::Ok(v),
        Err(e) if e.status == TINFLStatus::HasMoreOutput => Reference::Capped(e.output),
        Err(e) => Reference::Err(e.status),
    };

    match (ours, theirs) {
        (Outcome::Ok(a), Reference::Ok(b)) => {
            assert!(a == b, "both succeeded with different output")
        }
        (Outcome::Err(_), Reference::Err(_)) => {}
        // Intended: stricter on incomplete Huffman codes and symbol counts.
        (Outcome::Err(InflateError::BadCodeLengths), Reference::Ok(_)) => {}
        (Outcome::Ok(_), Reference::Err(s)) => {
            panic!("resincore accepted a stream miniz_oxide rejects ({s:?})")
        }
        (Outcome::Err(e), Reference::Ok(_)) => {
            panic!("resincore rejected ({e:?}) a stream miniz_oxide accepts")
        }
        // At least one side stopped at the cap: only the common output prefix is comparable.
        (Outcome::Capped(a) | Outcome::Ok(a), Reference::Capped(b) | Reference::Ok(b)) => {
            let n = a.len().min(b.len());
            assert!(a[..n] == b[..n], "outputs differ before the cap");
        }
        (Outcome::Capped(_), Reference::Err(_)) | (Outcome::Err(_), Reference::Capped(_)) => {}
    }
});
