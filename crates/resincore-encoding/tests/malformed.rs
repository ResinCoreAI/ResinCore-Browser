//! Malformed UTF-8 / UTF-16 case tables, fed whole and split at every byte position
//! (phase-1 design §5.4 items 3 and 5, §3 rule 6).

use std::path::Path;

use resincore_encoding::{Encoding, UTF_8, UTF_16BE, UTF_16LE};

struct Case {
    line: usize,
    encoding: &'static Encoding,
    bytes: Vec<u8>,
    expected: String,
}

fn hex_list(s: &str, line: usize) -> Vec<u32> {
    s.split_whitespace()
        .map(|h| {
            u32::from_str_radix(h, 16).unwrap_or_else(|_| panic!("line {line}: bad hex {h:?}"))
        })
        .collect()
}

fn load(file: &str, utf16: bool) -> Vec<Case> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(file);
    let text = std::fs::read_to_string(&path).expect("case file");
    let mut cases = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = n + 1;
        if raw.trim().is_empty() || raw.starts_with('#') {
            continue;
        }
        let (input, output) = raw
            .split_once('→')
            .unwrap_or_else(|| panic!("{file}:{line}: missing →"));
        let mut input = input.trim();
        let mut encoding = &UTF_8;
        if utf16 {
            let (tag, rest) = input.split_once(' ').unwrap_or((input, ""));
            encoding = match tag {
                "LE" => &UTF_16LE,
                "BE" => &UTF_16BE,
                _ => panic!("{file}:{line}: expected LE or BE"),
            };
            input = rest;
        }
        let bytes = hex_list(input, line)
            .into_iter()
            .map(|b| u8::try_from(b).expect("byte"))
            .collect();
        let expected = hex_list(output, line)
            .into_iter()
            .map(|c| char::from_u32(c).expect("scalar value"))
            .collect();
        cases.push(Case {
            line,
            encoding,
            bytes,
            expected,
        });
    }
    cases
}

/// Decode `chunks` with one streaming decoder; checks the `max_utf8_len` bound per call.
fn feed(encoding: &'static Encoding, chunks: &[&[u8]]) -> (String, bool) {
    let mut d = encoding.new_decoder();
    let mut out = String::new();
    let mut replaced = false;
    for (i, chunk) in chunks.iter().enumerate() {
        let before = out.len();
        let bound = d.max_utf8_len(chunk.len());
        replaced |= d.decode_to_string(chunk, &mut out, i + 1 == chunks.len());
        assert!(out.len() - before <= bound, "max_utf8_len {bound} exceeded");
    }
    if chunks.is_empty() {
        replaced |= d.decode_to_string(&[], &mut out, true);
    }
    (out, replaced)
}

fn check(file: &str, cases: &[Case]) -> usize {
    let mut runs = 0;
    for c in cases {
        let id = format!("{file}:{} ({})", c.line, c.encoding.name());
        let has_fffd = c.expected.contains('\u{FFFD}');

        let (whole, replaced) = c.encoding.decode(&c.bytes);
        assert_eq!(whole, c.expected, "{id}: decode");
        assert_eq!(replaced, has_fffd, "{id}: decode flag");

        // Two chunks, split at every position (0 and len included).
        for at in 0..=c.bytes.len() {
            let (a, b) = c.bytes.split_at(at);
            let (out, replaced) = feed(c.encoding, &[a, b]);
            assert_eq!(out, c.expected, "{id}: split at {at}");
            assert_eq!(replaced, has_fffd, "{id}: split at {at} flag");
            runs += 1;
        }
        // One byte per call, then an empty final chunk.
        let mut singles: Vec<&[u8]> = c.bytes.chunks(1).collect();
        singles.push(&[]);
        let (out, replaced) = feed(c.encoding, &singles);
        assert_eq!(out, c.expected, "{id}: byte by byte");
        assert_eq!(replaced, has_fffd, "{id}: byte by byte flag");
        // Three chunks for short inputs: every pair of split points.
        if c.bytes.len() <= 16 {
            for i in 0..=c.bytes.len() {
                for j in i..=c.bytes.len() {
                    let (out, _) =
                        feed(c.encoding, &[&c.bytes[..i], &c.bytes[i..j], &c.bytes[j..]]);
                    assert_eq!(out, c.expected, "{id}: split at {i},{j}");
                    runs += 1;
                }
            }
        }
    }
    runs
}

#[test]
fn utf8_malformed() {
    let cases = load("utf8-malformed.txt", false);
    assert!(cases.len() >= 60, "only {} cases", cases.len());
    let runs = check("utf8-malformed.txt", &cases);
    eprintln!("utf8-malformed: {} cases, {runs} split runs", cases.len());
}

#[test]
fn utf16_malformed() {
    let cases = load("utf16-malformed.txt", true);
    assert!(cases.len() >= 35, "only {} cases", cases.len());
    let runs = check("utf16-malformed.txt", &cases);
    eprintln!("utf16-malformed: {} cases, {runs} split runs", cases.len());
}

#[test]
fn bom_removal_at_every_split() {
    let cases: [(&'static Encoding, &[u8], &str); 4] = [
        (&UTF_8, b"\xEF\xBB\xBF\xEF\xBB\xBFa", "\u{FEFF}a"),
        (&UTF_8, b"\xEF\xBB\x41", "\u{FFFD}A"),
        (&UTF_16LE, b"\xFF\xFE\xFF\xFEa\x00", "\u{FEFF}a"),
        (&UTF_16BE, b"\xFE\xFF\x00a", "a"),
    ];
    for (enc, bytes, want) in cases {
        for at in 0..=bytes.len() {
            let mut d = enc.new_decoder_with_bom_removal();
            let mut out = String::new();
            d.decode_to_string(&bytes[..at], &mut out, false);
            d.decode_to_string(&bytes[at..], &mut out, true);
            assert_eq!(out, want, "{} split at {at}", enc.name());
        }
    }
}

/// Pseudo-random input (fixed seed) in long random splits equals whole-input decoding.
#[test]
fn seeded_random_splits() {
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for &enc in Encoding::all() {
        for _ in 0..20 {
            let len = (next() % 600) as usize;
            // Bias towards UTF-8-looking bytes so multi-byte paths are exercised.
            let bytes: Vec<u8> = (0..len)
                .map(|_| match next() % 4 {
                    0 => (next() % 0x80) as u8,
                    1 => 0x80 | (next() % 0x40) as u8,
                    2 => 0xC0 | (next() % 0x38) as u8,
                    _ => next() as u8,
                })
                .collect();
            let (whole, whole_replaced) = enc.decode(&bytes);
            let mut d = enc.new_decoder();
            let mut out = String::new();
            let mut replaced = false;
            let mut rest = &bytes[..];
            while !rest.is_empty() {
                let take = ((next() % 9) as usize).min(rest.len());
                let (a, b) = rest.split_at(take);
                let bound = d.max_utf8_len(a.len());
                let before = out.len();
                replaced |= d.decode_to_string(a, &mut out, false);
                assert!(out.len() - before <= bound);
                rest = b;
            }
            let bound = d.max_utf8_len(0);
            let before = out.len();
            replaced |= d.decode_to_string(&[], &mut out, true);
            assert!(out.len() - before <= bound);
            assert_eq!(out, whole, "{}", enc.name());
            assert_eq!(replaced, whole_replaced, "{}", enc.name());
        }
    }
}
