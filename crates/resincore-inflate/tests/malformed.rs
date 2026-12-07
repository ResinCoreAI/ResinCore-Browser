//! Hand-written malformed streams: at least one per `InflateError` variant, Huffman-code
//! strictness, truncation, and checksum known values.

mod common;

use common::*;
use resincore_inflate::{Format, InflateError, Inflater, Status, adler32, crc32};

fn raw(data: &[u8]) -> Result<Vec<u8>, InflateError> {
    decode(Format::RawDeflate, data)
}

/// Raw stream: one final fixed-Huffman block built by `f`, then end-of-block.
fn fixed_block(f: impl FnOnce(&mut BitWriter)) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.bits(1, 1).bits(1, 2);
    f(&mut w);
    w.fixed_lit(256);
    w.finish()
}

/// Raw stream: one final dynamic block with the given code lengths; `f` writes the data with
/// the returned literal/length and distance codes, then end-of-block is appended if it exists.
fn dynamic_block(
    lit: &[u8],
    dist: &[u8],
    f: impl FnOnce(&mut BitWriter, &[(u32, u32)], &[(u32, u32)]),
) -> Vec<u8> {
    let mut w = BitWriter::new();
    let (lc, dc) = dynamic_header(&mut w, true, lit, dist);
    f(&mut w, &lc, &dc);
    if let Some(&(c, l)) = lc.get(256).filter(|e| e.1 > 0) {
        w.code(c, l);
    }
    w.finish()
}

/// Literal/length lengths with the given (symbol, length) pairs set, padded to 257 entries.
fn lit_lengths(pairs: &[(usize, u8)]) -> Vec<u8> {
    let n = pairs.iter().map(|p| p.0 + 1).max().unwrap_or(0).max(257);
    let mut v = vec![0u8; n];
    for &(s, l) in pairs {
        v[s] = l;
    }
    v
}

// ---- BadHeader -------------------------------------------------------------------------

#[test]
fn bad_header_zlib() {
    let cases: [&[u8]; 5] = [
        &[0x78, 0x9d],                   // check bits wrong ((cmf*256+flg) % 31 != 0)
        &[0x77, 0x85],                   // CM = 7 (check bits valid)
        &[0x88, 0x98],                   // CINFO = 8 (window > 32 KiB)
        &[0x78, 0xbb, 0, 0, 0, 0, 0, 0], // FDICT set: preset dictionary rejected
        &[0x08, 0x1d],                   // CM = 8, CINFO = 0 is fine ...
    ];
    for c in &cases[..4] {
        assert_eq!(
            decode(Format::Zlib, c),
            Err(InflateError::BadHeader),
            "{c:02x?}"
        );
    }
    // ... and only fails later, for lack of data.
    assert_eq!(
        decode(Format::Zlib, cases[4]),
        Err(InflateError::UnexpectedEof)
    );
}

#[test]
fn bad_header_gzip() {
    let cases: [&[u8]; 4] = [
        &[0x1f, 0x8c],             // second magic byte
        &[0x00],                   // first magic byte, detected without more input
        &[0x1f, 0x8b, 0x07],       // CM = 7
        &[0x1f, 0x8b, 0x08, 0x20], // reserved flag bit
    ];
    for c in cases {
        assert_eq!(
            decode(Format::Gzip, c),
            Err(InflateError::BadHeader),
            "{c:02x?}"
        );
        // Detected as soon as the offending byte arrives, even without end_of_input.
        let mut inf = Inflater::new(Format::Gzip);
        assert_eq!(
            inf.inflate(c, &mut [0; 8], false),
            Err(InflateError::BadHeader)
        );
    }
}

#[test]
fn gzip_name_and_comment_are_capped_at_64k() {
    let body = read("short.l6.deflate");
    let short = read("short.txt");
    let trailer = |v: &mut Vec<u8>| {
        v.extend_from_slice(&body);
        v.extend_from_slice(&crc32(0, &short).to_le_bytes());
        v.extend_from_slice(&(short.len() as u32).to_le_bytes());
    };
    for flag in [0x08u8, 0x10] {
        // 65535 bytes + NUL = 65536: accepted.
        let mut ok = vec![0x1f, 0x8b, 0x08, flag, 0, 0, 0, 0, 0, 0xff];
        ok.extend(std::iter::repeat_n(b'n', 65535));
        ok.push(0);
        trailer(&mut ok);
        assert_eq!(decode(Format::Gzip, &ok), Ok(short.clone()));
        // 65536 bytes + NUL: rejected.
        let mut bad = vec![0x1f, 0x8b, 0x08, flag, 0, 0, 0, 0, 0, 0xff];
        bad.extend(std::iter::repeat_n(b'n', 65536));
        bad.push(0);
        trailer(&mut bad);
        assert_eq!(decode(Format::Gzip, &bad), Err(InflateError::BadHeader));
    }
    // FEXTRA of the maximum length (XLEN = 65535) is accepted.
    let mut extra = vec![0x1f, 0x8b, 0x08, 0x04, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff];
    extra.extend(std::iter::repeat_n(0xAA, 65535));
    trailer(&mut extra);
    assert_eq!(decode(Format::Gzip, &extra), Ok(short));
}

// ---- BadBlockType ----------------------------------------------------------------------

#[test]
fn bad_block_type() {
    assert_eq!(raw(&[0x07]), Err(InflateError::BadBlockType)); // final, type 3
    assert_eq!(raw(&[0x06]), Err(InflateError::BadBlockType)); // non-final, type 3
    // Type 3 after a valid non-final stored block.
    assert_eq!(
        raw(&[0x00, 0x01, 0x00, 0xfe, 0xff, b'x', 0x07]),
        Err(InflateError::BadBlockType)
    );
}

// ---- BadStoredLength -------------------------------------------------------------------

#[test]
fn bad_stored_length() {
    assert_eq!(
        raw(&[0x01, 0x05, 0x00, 0x00, 0x00, 1, 2, 3, 4, 5]),
        Err(InflateError::BadStoredLength)
    );
    assert_eq!(
        raw(&[0x01, 0x05, 0x00, 0xfa, 0xfe]),
        Err(InflateError::BadStoredLength)
    );
    // Correct complement: fine.
    assert_eq!(
        raw(&[0x01, 0x03, 0x00, 0xfc, 0xff, b'a', b'b', b'c']),
        Ok(b"abc".to_vec())
    );
    // Zero-length stored block.
    assert_eq!(raw(&[0x01, 0x00, 0x00, 0xff, 0xff]), Ok(Vec::new()));
}

// ---- BadCodeLengths and Huffman strictness ---------------------------------------------

#[test]
fn bad_code_lengths_counts() {
    // HLIT = 287 (> 286).
    let mut w = BitWriter::new();
    w.bits(1, 1).bits(2, 2).bits(30, 5).bits(0, 5).bits(0, 4);
    assert_eq!(raw(&w.finish()), Err(InflateError::BadCodeLengths));
    // HDIST = 31 (> 30).
    let mut w = BitWriter::new();
    w.bits(1, 1).bits(2, 2).bits(0, 5).bits(30, 5).bits(0, 4);
    assert_eq!(raw(&w.finish()), Err(InflateError::BadCodeLengths));
}

#[test]
fn bad_code_length_code() {
    // Over-subscribed code-length code: three 1-bit codes.
    let mut clen = [0u8; 19];
    clen[0] = 1;
    clen[1] = 1;
    clen[2] = 1;
    let mut w = BitWriter::new();
    w.bits(1, 1).bits(2, 2).bits(0, 5).bits(0, 5).bits(15, 4);
    for &s in &CLEN_ORDER {
        w.bits(u32::from(clen[s]), 3);
    }
    w.bits(0, 16);
    assert_eq!(raw(&w.finish()), Err(InflateError::BadCodeLengths));

    // Incomplete code-length code (a single 1-bit code).
    let mut w = BitWriter::new();
    w.bits(1, 1).bits(2, 2).bits(0, 5).bits(0, 5).bits(0, 4);
    w.bits(0, 3).bits(0, 3).bits(0, 3).bits(1, 3); // 16, 17, 18 unused; 0 has length 1
    w.bits(0, 16);
    assert_eq!(raw(&w.finish()), Err(InflateError::BadCodeLengths));
}

#[test]
fn bad_repeat_codes() {
    // Code-length code: 16 -> 1 bit, 0 -> 2 bits, 1 -> 2 bits (complete).
    let mut clen = [0u8; 19];
    clen[16] = 1;
    clen[0] = 2;
    clen[1] = 2;
    // Repeat-previous (16) as the very first length.
    let mut w = BitWriter::new();
    dynamic_header_raw(&mut w, true, 257, 1, &clen, &[(16, 0)]);
    w.bits(0, 16);
    assert_eq!(raw(&w.finish()), Err(InflateError::BadCodeLengths));

    // Zero-run (18, 138 zeros) twice overflows HLIT + HDIST = 258.
    let mut clen = [0u8; 19];
    clen[18] = 1;
    clen[1] = 1;
    let mut w = BitWriter::new();
    dynamic_header_raw(&mut w, true, 257, 1, &clen, &[(18, 127), (18, 127)]);
    w.bits(0, 16);
    assert_eq!(raw(&w.finish()), Err(InflateError::BadCodeLengths));

    // Repeat running past the end (16 with 6 copies when 3 remain).
    let mut clen = [0u8; 19];
    clen[16] = 1;
    clen[0] = 2;
    clen[1] = 2;
    let mut syms = vec![(1, 0)];
    syms.extend(std::iter::repeat_n((0, 0), 254)); // 255 lengths so far
    syms.push((16, 3)); // 6 more: 261 > 258
    let mut w = BitWriter::new();
    dynamic_header_raw(&mut w, true, 257, 1, &clen, &syms);
    w.bits(0, 16);
    assert_eq!(raw(&w.finish()), Err(InflateError::BadCodeLengths));
}

#[test]
fn repeat_codes_may_cross_from_literal_to_distance_lengths() {
    // RFC 1951: the HLIT + HDIST code lengths form one sequence, so a repeat may start in the
    // literal/length part and continue into the distance part.
    let mut clen = [0u8; 19];
    for s in [0, 1, 16, 18] {
        clen[s] = 2;
    }
    let syms = [
        (18, 97 - 11),  // lengths[0..97] = 0
        (1, 0),         // lengths[97] ('a') = 1
        (18, 138 - 11), // lengths[98..236] = 0
        (18, 20 - 11),  // lengths[236..256] = 0
        (1, 0),         // lengths[256] (end of block) = 1
        (0, 0),         // lengths[257] = 0 (last literal/length entry, HLIT = 258)
        (16, 0),        // repeat it 3 times: all three distance lengths (HDIST = 3) = 0
    ];
    let mut w = BitWriter::new();
    dynamic_header_raw(&mut w, true, 258, 3, &clen, &syms);
    w.code(0, 1).code(0, 1).code(1, 1); // 'a' = 0, end of block = 1
    assert_eq!(raw(&w.finish()), Ok(b"aa".to_vec()));
}

#[test]
fn incomplete_or_oversubscribed_literal_codes() {
    let cases = [
        lit_lengths(&[(97, 1), (256, 2)]),           // incomplete
        lit_lengths(&[(97, 1), (98, 1), (256, 1)]),  // over-subscribed
        lit_lengths(&[(256, 1)]),                    // single code (incomplete)
        lit_lengths(&[(97, 1), (98, 1)]),            // no end-of-block code
        lit_lengths(&[(97, 2), (98, 2), (256, 15)]), // incomplete with a long code
    ];
    for lit in cases {
        let data = dynamic_block(&lit, &[1, 1], |_, _, _| {});
        assert_eq!(raw(&data), Err(InflateError::BadCodeLengths));
    }
}

#[test]
fn distance_code_strictness() {
    let lit = lit_lengths(&[(97, 1), (256, 2), (257, 2)]);
    // Incomplete distance codes other than the RFC 1951 single 1-bit code are rejected.
    for dist in [&[2u8][..], &[1, 2], &[2, 2, 2], &[1, 1, 1]] {
        let data = dynamic_block(&lit, dist, |_, _, _| {});
        assert_eq!(raw(&data), Err(InflateError::BadCodeLengths), "{dist:?}");
    }
}

#[test]
fn single_one_bit_distance_code_is_allowed() {
    let lit = lit_lengths(&[(97, 1), (256, 2), (257, 2)]);
    // Distance symbol 0 (distance 1) with a 1-bit code; HDIST = 1.
    let data = dynamic_block(&lit, &[1], |w, lc, dc| {
        w.code(lc[97].0, lc[97].1);
        w.code(lc[257].0, lc[257].1); // length 3
        w.code(dc[0].0, dc[0].1); // distance 1
    });
    assert_eq!(raw(&data), Ok(b"aaaa".to_vec()));
    // Distance symbol 1 (distance 2) as the only code.
    let data = dynamic_block(&lit, &[0, 1], |w, lc, dc| {
        w.code(lc[97].0, lc[97].1);
        w.code(lc[97].0, lc[97].1);
        w.code(lc[257].0, lc[257].1);
        w.code(dc[1].0, dc[1].1);
    });
    assert_eq!(raw(&data), Ok(b"aaaaa".to_vec()));
    // Using the unused 1-bit pattern of that distance code is an invalid symbol.
    let data = dynamic_block(&lit, &[1], |w, lc, _| {
        w.code(lc[97].0, lc[97].1);
        w.code(lc[257].0, lc[257].1);
        w.bits(0xffff, 16); // distance code 1... matches nothing
    });
    assert_eq!(raw(&data), Err(InflateError::BadSymbol));
}

#[test]
fn no_distance_codes_is_allowed_for_literal_only_blocks() {
    let lit = lit_lengths(&[(97, 1), (256, 1)]);
    let data = dynamic_block(&lit, &[0], |w, lc, _| {
        w.code(lc[97].0, lc[97].1);
        w.code(lc[97].0, lc[97].1);
    });
    assert_eq!(raw(&data), Ok(b"aa".to_vec()));
    // A length symbol in such a block has no distance code to follow.
    let lit = lit_lengths(&[(97, 1), (256, 2), (257, 2)]);
    let data = dynamic_block(&lit, &[0], |w, lc, _| {
        w.code(lc[97].0, lc[97].1);
        w.code(lc[257].0, lc[257].1);
        w.bits(0xffff, 16);
    });
    assert_eq!(raw(&data), Err(InflateError::BadSymbol));
}

// ---- BadSymbol -------------------------------------------------------------------------

#[test]
fn bad_symbol_reserved_codes() {
    // Fixed literal/length symbols 286 and 287.
    for sym in [286, 287] {
        let data = fixed_block(|w| {
            w.fixed_lit(u32::from(b'x'));
            w.fixed_lit(sym);
            w.bits(0, 16);
        });
        assert_eq!(raw(&data), Err(InflateError::BadSymbol), "lit {sym}");
    }
    // Fixed distance symbols 30 and 31.
    for dsym in [30, 31] {
        let data = fixed_block(|w| {
            w.fixed_lit(u32::from(b'x'));
            w.fixed_lit(257);
            w.fixed_dist(dsym);
            w.bits(0, 16);
        });
        assert_eq!(raw(&data), Err(InflateError::BadSymbol), "dist {dsym}");
    }
}

// ---- BadDistance -----------------------------------------------------------------------

#[test]
fn bad_distance_before_stream_start() {
    // A match as the first symbol.
    let data = fixed_block(|w| {
        w.fixed_lit(257);
        w.fixed_dist(0);
    });
    assert_eq!(raw(&data), Err(InflateError::BadDistance));
    // Distance 2 after one byte.
    let data = fixed_block(|w| {
        w.fixed_lit(u32::from(b'x'));
        w.fixed_lit(257);
        w.fixed_dist(1);
    });
    assert_eq!(raw(&data), Err(InflateError::BadDistance));
    // Distance 1 after one byte is fine.
    let data = fixed_block(|w| {
        w.fixed_lit(u32::from(b'x'));
        w.fixed_lit(257);
        w.fixed_dist(0);
    });
    assert_eq!(raw(&data), Ok(b"xxxx".to_vec()));
    // Distance 32768 after 32767 bytes ('a' + 127 * 258): one byte short.
    let data = fixed_block(|w| {
        w.fixed_lit(u32::from(b'a'));
        for _ in 0..127 {
            w.fixed_lit(285).fixed_dist(0); // length 258, distance 1
        }
        w.fixed_lit(257).fixed_dist(29).bits(8191, 13); // length 3, distance 32768
    });
    assert_eq!(raw(&data), Err(InflateError::BadDistance));
    // One more byte first and the same match is valid.
    let data = fixed_block(|w| {
        w.fixed_lit(u32::from(b'a'));
        w.fixed_lit(u32::from(b'b'));
        for _ in 0..127 {
            w.fixed_lit(285).fixed_dist(0);
        }
        w.fixed_lit(257).fixed_dist(29).bits(8191, 13);
    });
    let out = raw(&data).expect("distance 32768 after 32768 bytes");
    assert_eq!(out.len(), 32771);
    assert_eq!(&out[32768..], b"abb");
}

// ---- ChecksumMismatch / LengthMismatch ---------------------------------------------------

#[test]
fn checksum_mismatch() {
    for name in [
        "text.l6.zlib",
        "short.l0.zlib",
        "empty.l6.zlib",
        "text.l6.gz",
        "one.l1.gz",
    ] {
        let mut data = read(name);
        let at = if name.ends_with(".gz") {
            data.len() - 8
        } else {
            data.len() - 1
        };
        data[at] ^= 0x01;
        assert_eq!(
            decode(format_of(name).unwrap(), &data),
            Err(InflateError::ChecksumMismatch),
            "{name}"
        );
    }
}

#[test]
fn length_mismatch() {
    for name in ["text.l6.gz", "empty.l0.gz", "repeat.l9.gz"] {
        let mut data = read(name);
        let at = data.len() - 4;
        data[at] ^= 0x80;
        assert_eq!(
            decode(Format::Gzip, &data),
            Err(InflateError::LengthMismatch),
            "{name}"
        );
    }
}

// ---- UnexpectedEof ---------------------------------------------------------------------

#[test]
fn empty_input_is_unexpected_eof() {
    for f in [Format::Gzip, Format::Zlib, Format::RawDeflate] {
        let mut inf = Inflater::new(f);
        let p = inf.inflate(&[], &mut [0; 4], false).expect("no error yet");
        assert_eq!(p.status, Status::NeedsInput);
        assert_eq!(
            inf.inflate(&[], &mut [0; 4], true),
            Err(InflateError::UnexpectedEof)
        );
    }
}

#[test]
fn every_truncation_is_unexpected_eof() {
    for (name, format, data) in fixtures() {
        if data.len() > 1024 || name == "two_members.gz" {
            continue;
        }
        for k in 0..data.len() {
            assert_eq!(
                decode_chunks(format, &[&data[..k]], 4096),
                Err(InflateError::UnexpectedEof),
                "{name} truncated to {k}"
            );
        }
    }
    // A sample of truncations of the larger fixtures (every 97th byte and the last 16).
    for name in [
        "text.l0.gz",
        "text.l6.zlib",
        "text.l9.deflate",
        "random.l6.gz",
    ] {
        let data = read(name);
        let ks = (0..data.len())
            .step_by(97)
            .chain(data.len() - 16..data.len());
        for k in ks {
            assert_eq!(
                decode_chunks(format_of(name).unwrap(), &[&data[..k]], 1 << 16),
                Err(InflateError::UnexpectedEof),
                "{name} truncated to {k}"
            );
        }
    }
}

// ---- Behaviour after an error ----------------------------------------------------------

#[test]
fn errors_are_sticky() {
    let mut inf = Inflater::new(Format::RawDeflate);
    assert_eq!(
        inf.inflate(&[0x07], &mut [0; 4], false),
        Err(InflateError::BadBlockType)
    );
    let good = read("short.l6.deflate");
    assert_eq!(
        inf.inflate(&good, &mut [0; 4096], true),
        Err(InflateError::BadBlockType)
    );
}

#[test]
fn errors_display() {
    let e = InflateError::ChecksumMismatch;
    assert_eq!(e.to_string(), "checksum mismatch");
    let _: &dyn std::error::Error = &e;
}

// ---- Checksums -------------------------------------------------------------------------

#[test]
fn crc32_known_values() {
    assert_eq!(crc32(0, b""), 0);
    assert_eq!(crc32(0, b"123456789"), 0xCBF4_3926);
    assert_eq!(
        crc32(0, b"The quick brown fox jumps over the lazy dog"),
        0x414F_A339
    );
    assert_eq!(crc32(0, &[0xff; 100_000]), 0x68C6_CEC4);
    let seq: Vec<u8> = (0..256_000).map(|i| i as u8).collect();
    assert_eq!(crc32(0, &seq), 0xFC70_AF1A);
    // Chaining at every split of a short input.
    let s = b"The quick brown fox jumps over the lazy dog";
    for k in 0..=s.len() {
        assert_eq!(crc32(crc32(0, &s[..k]), &s[k..]), 0x414F_A339);
    }
}

#[test]
fn adler32_known_values() {
    assert_eq!(adler32(1, b""), 1);
    assert_eq!(adler32(1, b"Wikipedia"), 0x11E6_0398);
    assert_eq!(adler32(1, &[0xff; 100_000]), 0x149A_302C);
    let seq: Vec<u8> = (0..256_000).map(|i| i as u8).collect();
    assert_eq!(adler32(1, &seq), 0xA73B_292F);
    for k in (0..seq.len()).step_by(4999) {
        assert_eq!(adler32(adler32(1, &seq[..k]), &seq[k..]), 0xA73B_292F);
    }
}
