//! Shared helpers for the resincore-inflate integration tests.
#![allow(dead_code)]

use resincore_inflate::{Format, InflateError, Inflater, Status};
use std::path::PathBuf;

/// Directory holding the fixtures.
pub fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data")
}

/// Read a fixture by file name.
pub fn read(name: &str) -> Vec<u8> {
    let p = data_dir().join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

/// Format implied by a fixture's extension.
pub fn format_of(name: &str) -> Option<Format> {
    if name.ends_with(".gz") {
        Some(Format::Gzip)
    } else if name.ends_with(".zlib") {
        Some(Format::Zlib)
    } else if name.ends_with(".deflate") {
        Some(Format::RawDeflate)
    } else {
        None
    }
}

/// The 64 KiB long-repeat plaintext (same recipe as `gen.py`).
pub fn repeat_plain() -> Vec<u8> {
    let pat = b"Patina repeats itself. "; // fixture bytes from before the rename: the .gz files were made from them
    (0..65536).map(|i| pat[i % pat.len()]).collect()
}

fn lz_copy(v: &mut Vec<u8>, len: usize, dist: usize) {
    for _ in 0..len {
        let b = v[v.len() - dist];
        v.push(b);
    }
}

/// Plaintext of the hand-made distance-32768 stream (replays `DIST_OPS` of `gen.py`).
pub fn dist32768_plain() -> Vec<u8> {
    let mut v = vec![b'A', b'B'];
    for _ in 0..127 {
        lz_copy(&mut v, 258, 1);
    }
    lz_copy(&mut v, 258, 32768);
    v.push(b'Z');
    lz_copy(&mut v, 3, 32768);
    lz_copy(&mut v, 258, 32768);
    v
}

/// Expected plaintext for a compressed fixture name.
pub fn expected_for(name: &str) -> Vec<u8> {
    if name == "two_members.gz" {
        return read("short.txt"); // only the first member is decoded
    }
    let stem = name.split('.').next().unwrap_or("");
    match stem {
        "empty" => read("empty.bin"),
        "one" => read("one.bin"),
        "random" => read("random.bin"),
        "short" => read("short.txt"),
        "text" => read("text.txt"),
        "repeat" => repeat_plain(),
        "dist32768" => dist32768_plain(),
        _ => panic!("no expected plaintext for {name}"),
    }
}

/// All compressed fixtures except the bomb, sorted by name.
pub fn fixtures() -> Vec<(String, Format, Vec<u8>)> {
    let mut v: Vec<_> = std::fs::read_dir(data_dir())
        .expect("read tests/data")
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n != "bomb.gz")
        .filter_map(|n| format_of(&n).map(|f| (n, f)))
        .map(|(n, f)| {
            let d = read(&n);
            (n, f, d)
        })
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(v.len() >= 60, "fixtures missing: found {}", v.len());
    v
}

/// What a full decode produced.
#[derive(Debug, PartialEq, Eq)]
pub struct Decoded {
    pub output: Vec<u8>,
    pub consumed: u64,
}

/// Decode `chunks` in order (the last one with `end_of_input`), using an output buffer of
/// `out_size(chunk_index)` bytes. Checks the API contract on every call.
pub fn decode_chunks_with(
    format: Format,
    chunks: &[&[u8]],
    out_size: impl Fn(usize) -> usize,
) -> Result<Decoded, InflateError> {
    let mut inf = Inflater::new(format);
    let mut output = Vec::new();
    let mut consumed = 0u64;
    let empty: [&[u8]; 1] = [&[]];
    let chunks = if chunks.is_empty() {
        &empty[..]
    } else {
        chunks
    };
    let mut buf = vec![0u8; 1 << 16];
    for (ci, chunk) in chunks.iter().enumerate() {
        let last = ci + 1 == chunks.len();
        let size = out_size(ci).min(buf.len());
        let mut off = 0;
        loop {
            let p = inf.inflate(&chunk[off..], &mut buf[..size], last)?;
            assert!(p.consumed <= chunk.len() - off, "consumed beyond input");
            assert!(p.produced <= size, "produced beyond output");
            off += p.consumed;
            consumed += p.consumed as u64;
            output.extend_from_slice(&buf[..p.produced]);
            assert_eq!(inf.total_in(), consumed);
            assert_eq!(inf.total_out(), output.len() as u64);
            match p.status {
                Status::Done => {
                    // Done is sticky and consumes nothing more.
                    let again = inf.inflate(&chunk[off..], &mut buf[..size], last)?;
                    assert_eq!((again.consumed, again.produced), (0, 0));
                    assert_eq!(again.status, Status::Done);
                    return Ok(Decoded { output, consumed });
                }
                Status::NeedsInput => {
                    assert!(!last, "NeedsInput with end_of_input");
                    assert_eq!(off, chunk.len(), "NeedsInput before input was used up");
                    break;
                }
                Status::OutputFull => {
                    assert!(
                        size == 0 || p.produced > 0 || p.consumed > 0,
                        "OutputFull without progress"
                    );
                    assert!(size > 0, "zero-size output buffer");
                }
            }
        }
    }
    unreachable!("last chunk returned NeedsInput");
}

/// [`decode_chunks_with`] with a fixed output buffer size.
pub fn decode_chunks(
    format: Format,
    chunks: &[&[u8]],
    out_size: usize,
) -> Result<Decoded, InflateError> {
    decode_chunks_with(format, chunks, |_| out_size)
}

/// Decode a whole input with a 64 KiB output buffer.
pub fn decode(format: Format, data: &[u8]) -> Result<Vec<u8>, InflateError> {
    decode_chunks(format, &[data], 1 << 16).map(|d| d.output)
}

/// SplitMix64: small deterministic PRNG for seeded split tests.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform-ish value in `lo..=hi`.
    pub fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + (self.next() % (hi - lo + 1) as u64) as usize
    }
}

/// LSB-first bit packer for hand-made DEFLATE streams.
#[derive(Default)]
pub struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl BitWriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Write the low `count` bits of `value`, least significant first.
    pub fn bits(&mut self, value: u32, count: u32) -> &mut Self {
        self.acc |= u64::from(value) << self.n;
        self.n += count;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
        self
    }

    /// Write a Huffman code (most significant bit first).
    pub fn code(&mut self, code: u32, len: u32) -> &mut Self {
        let rev = code.reverse_bits() >> (32 - len);
        self.bits(rev, len)
    }

    /// Write raw bytes (the writer must be byte-aligned).
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        assert_eq!(self.n, 0);
        self.out.extend_from_slice(b);
        self
    }

    /// Pad to a byte boundary and return the bytes.
    pub fn finish(&mut self) -> Vec<u8> {
        if self.n > 0 {
            self.out.push(self.acc as u8);
            self.acc = 0;
            self.n = 0;
        }
        std::mem::take(&mut self.out)
    }

    /// Fixed-Huffman literal/length symbol.
    pub fn fixed_lit(&mut self, sym: u32) -> &mut Self {
        match sym {
            0..=143 => self.code(0x30 + sym, 8),
            144..=255 => self.code(0x190 + sym - 144, 9),
            256..=279 => self.code(sym - 256, 7),
            _ => self.code(0xC0 + sym - 280, 8),
        }
    }

    /// Fixed-Huffman distance symbol (5 bits, no extra bits written).
    pub fn fixed_dist(&mut self, sym: u32) -> &mut Self {
        self.code(sym, 5)
    }
}

/// Per-symbol (code, length) pairs; length 0 = no code.
pub type Codes = Vec<(u32, u32)>;

/// Canonical Huffman codes (code, length) for per-symbol lengths.
pub fn canonical(lengths: &[u8]) -> Codes {
    let mut count = [0u32; 16];
    for &l in lengths {
        count[usize::from(l)] += 1;
    }
    count[0] = 0;
    let mut next = [0u32; 16];
    let mut code = 0;
    for len in 1..16 {
        code = (code + count[len - 1]) << 1;
        next[len] = code;
    }
    lengths
        .iter()
        .map(|&l| {
            if l == 0 {
                (0, 0)
            } else {
                let c = next[usize::from(l)];
                next[usize::from(l)] += 1;
                (c, u32::from(l))
            }
        })
        .collect()
}

/// Order of code-length code lengths in a dynamic header.
pub const CLEN_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// Write a dynamic block header with explicit HLIT/HDIST, code-length code lengths, and a
/// sequence of (code-length symbol, extra value) pairs.
pub fn dynamic_header_raw(
    w: &mut BitWriter,
    last: bool,
    hlit: u32,
    hdist: u32,
    clen_lengths: &[u8; 19],
    clen_syms: &[(u32, u32)],
) {
    w.bits(u32::from(last), 1).bits(2, 2);
    w.bits(hlit - 257, 5).bits(hdist - 1, 5).bits(15, 4); // HCLEN = 19
    for &s in &CLEN_ORDER {
        w.bits(u32::from(clen_lengths[s]), 3);
    }
    let codes = canonical(clen_lengths);
    for &(sym, extra) in clen_syms {
        let (c, l) = codes[sym as usize];
        assert!(l > 0, "code-length symbol {sym} has no code");
        w.code(c, l);
        match sym {
            16 => w.bits(extra, 2),
            17 => w.bits(extra, 3),
            18 => w.bits(extra, 7),
            _ => w,
        };
    }
}

/// Write a dynamic block header for the given literal/length and distance code lengths
/// (each length sent literally with a flat 4-bit code-length code). Returns the codes.
pub fn dynamic_header(w: &mut BitWriter, last: bool, lit: &[u8], dist: &[u8]) -> (Codes, Codes) {
    let mut clen = [0u8; 19];
    clen[..16].fill(4);
    let syms: Vec<(u32, u32)> = lit.iter().chain(dist).map(|&l| (u32::from(l), 0)).collect();
    dynamic_header_raw(w, last, lit.len() as u32, dist.len() as u32, &clen, &syms);
    (canonical(lit), canonical(dist))
}
