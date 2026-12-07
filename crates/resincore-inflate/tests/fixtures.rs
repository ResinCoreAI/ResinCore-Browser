//! Byte-exact fixture decoding and streaming (split-point) equivalence.

mod common;

use common::*;
use resincore_inflate::{Format, Inflater, Status};

/// Fixtures whose plaintext is small enough for exhaustive split tests with 1-byte output.
fn small(name: &str, data: &[u8]) -> bool {
    data.len() <= 1024 && expected_for(name).len() <= 40 * 1024
}

#[test]
fn fixtures_decode_byte_exact() {
    for (name, format, data) in fixtures() {
        let want = expected_for(&name);
        let got =
            decode_chunks(format, &[&data], 1 << 16).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(got.output == want, "{name}: output differs");
        if name != "two_members.gz" {
            assert_eq!(got.consumed, data.len() as u64, "{name}: consumed");
        }
    }
}

#[test]
fn fixture_set_is_complete() {
    let names: Vec<String> = fixtures().into_iter().map(|f| f.0).collect();
    for want in [
        "empty.l0.gz",
        "one.l9.deflate",
        "text.l0.zlib",
        "text.l1.gz",
        "text.l6.deflate",
        "text.l9.zlib",
        "random.l6.gz",
        "repeat.l9.gz",
        "dist32768.deflate",
        "dist32768.zlib",
        "dist32768.gz",
        "text.l6.allflags.gz",
        "two_members.gz",
    ] {
        assert!(names.iter().any(|n| n == want), "missing fixture {want}");
    }
}

#[test]
fn byte_at_a_time_with_one_byte_output() {
    for (name, format, data) in fixtures() {
        let want = expected_for(&name);
        let chunks: Vec<&[u8]> = data.chunks(1).collect();
        let got = decode_chunks(format, &chunks, 1).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(got.output == want, "{name}: output differs");
    }
}

#[test]
fn every_split_point_with_one_byte_output() {
    let mut tested = 0;
    for (name, format, data) in fixtures() {
        if !small(&name, &data) {
            continue;
        }
        let want = expected_for(&name);
        for k in 0..=data.len() {
            let (a, b) = data.split_at(k);
            let got = decode_chunks(format, &[a, b], 1)
                .unwrap_or_else(|e| panic!("{name} split at {k}: {e:?}"));
            assert!(got.output == want, "{name} split at {k}: output differs");
        }
        tested += 1;
    }
    assert!(tested >= 40, "only {tested} fixtures were small enough");
}

#[test]
fn split_points_large_fixtures_one_byte_output_at_split() {
    // Large plaintexts: a big output buffer up to 64 input bytes before the split point, a
    // 1-byte output buffer from there across the split, then a big buffer again. The split
    // thus lands on whatever internal state the 1-byte path reached. About 200 split points
    // per fixture keep debug builds fast; `byte_at_a_time_with_one_byte_output` and
    // `seeded_random_splits` cover the remaining boundaries.
    for (name, format, data) in fixtures() {
        if small(&name, &data) || data.len() > 8 * 1024 {
            continue;
        }
        let want = expected_for(&name);
        for k in (0..=data.len()).step_by(data.len() / 200 + 1) {
            let lead = k.saturating_sub(64);
            let chunks = [&data[..lead], &data[lead..k], &data[k..]];
            let got = decode_chunks_with(format, &chunks, |ci| if ci == 1 { 1 } else { 1 << 16 })
                .unwrap_or_else(|e| panic!("{name} split at {k}: {e:?}"));
            assert!(got.output == want, "{name} split at {k}: output differs");
        }
    }
}

#[test]
fn seeded_random_splits() {
    for (name, format, data) in fixtures() {
        let want = expected_for(&name);
        for seed in 0..12u64 {
            let mut rng = Rng(seed.wrapping_mul(0x1234_5678_9abc_def1) ^ data.len() as u64);
            let mut chunks: Vec<&[u8]> = Vec::new();
            let mut rest = &data[..];
            while !rest.is_empty() {
                let max = if rng.range(0, 3) == 0 { 4096 } else { 64 };
                let n = rng.range(0, max).min(rest.len());
                let (a, b) = rest.split_at(n);
                chunks.push(a);
                rest = b;
            }
            let sizes: Vec<usize> = (0..chunks.len().max(1))
                .map(|_| match rng.range(0, 3) {
                    0 => 1,
                    1 => rng.range(1, 300),
                    _ => rng.range(1, 70_000),
                })
                .collect();
            let got = decode_chunks_with(format, &chunks, |ci| sizes[ci])
                .unwrap_or_else(|e| panic!("{name} seed {seed}: {e:?}"));
            assert!(got.output == want, "{name} seed {seed}: output differs");
        }
    }
}

#[test]
fn empty_chunks_are_harmless() {
    let data = read("short.l9.gz");
    let mut chunks: Vec<&[u8]> = Vec::new();
    for c in data.chunks(5) {
        chunks.push(&[]);
        chunks.push(c);
    }
    let got = decode_chunks(Format::Gzip, &chunks, 3).expect("decode");
    assert_eq!(got.output, read("short.txt"));
}

#[test]
fn zero_length_output_still_parses_headers() {
    let data = read("text.l6.gz");
    let mut inf = Inflater::new(Format::Gzip);
    let p = inf.inflate(&data, &mut [], false).expect("inflate");
    assert_eq!(p.status, Status::OutputFull);
    assert_eq!(p.produced, 0);
    assert!(p.consumed > 0 && p.consumed < data.len());
    let mut out = vec![0u8; 20_000];
    let q = inf
        .inflate(&data[p.consumed..], &mut out, true)
        .expect("inflate");
    assert_eq!(q.status, Status::Done);
    assert_eq!(&out[..q.produced], &read("text.txt")[..]);
    assert_eq!(p.consumed + q.consumed, data.len());
}

#[test]
fn exact_size_output_reports_done() {
    // An output buffer exactly the plaintext size: the trailer is still read in the same
    // call, so the status is Done rather than OutputFull.
    for name in [
        "text.l6.zlib",
        "text.l0.gz",
        "dist32768.deflate",
        "repeat.l9.gz",
    ] {
        let data = read(name);
        let want = expected_for(name);
        let mut out = vec![0u8; want.len()];
        let mut inf = Inflater::new(format_of(name).unwrap());
        let p = inf.inflate(&data, &mut out, true).expect("inflate");
        assert_eq!(p.status, Status::Done, "{name}");
        assert_eq!(p.produced, want.len(), "{name}");
        assert_eq!(p.consumed, data.len(), "{name}");
        assert!(out == want, "{name}");
    }
}

#[test]
fn trailing_bytes_are_left_unconsumed() {
    let short = read("short.txt");
    for name in [
        "short.l6.deflate",
        "short.l6.zlib",
        "short.l6.gz",
        "short.l0.deflate",
    ] {
        let mut data = read(name);
        let len = data.len();
        data.extend_from_slice(b"TRAILING GARBAGE");
        for out_size in [1, 7, 1 << 16] {
            let got = decode_chunks(format_of(name).unwrap(), &[&data], out_size).expect(name);
            assert_eq!(got.output, short, "{name}");
            assert_eq!(got.consumed, len as u64, "{name} out {out_size}");
        }
        // Also when the trailing bytes arrive in a separate call.
        let got =
            decode_chunks(format_of(name).unwrap(), &[&data[..len], &data[len..]], 64).expect(name);
        assert_eq!(got.consumed, len as u64, "{name} split");
    }
}

#[test]
fn gzip_decodes_first_member_only() {
    let data = read("two_members.gz");
    let got = decode_chunks(Format::Gzip, &[&data], 1 << 16).expect("decode");
    assert_eq!(got.output, read("short.txt"));
    assert_eq!(got.consumed, read("short.l6.gz").len() as u64);
}
