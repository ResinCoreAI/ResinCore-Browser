//! A compressing PNG writer for test images (reftest and pixels-10 references awaiting
//! review). The shipped encoder in `resincore-gfx` writes stored deflate blocks, which makes a
//! 1280-pixel-wide page about 5 MB per 1000 rows; references in the repository need real
//! compression.
//!
//! Each row is written with the PNG filter (None, Sub or Up) whose output has the smallest
//! sum of absolute values, then deflated with fixed Huffman codes and greedy LZ77 matching (a
//! 3-byte hash with a bounded chain). Output is deterministic: the same pixels always give
//! the same bytes.

/// Largest image side accepted (larger images return `None`).
pub const MAX_SIDE: u32 = 1 << 16;

const WINDOW: usize = 32 * 1024;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
const HASH_BITS: u32 = 15;
/// Chain links followed per position: bounds the work per byte.
const MAX_CHAIN: usize = 32;

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// LSB-first bit writer (deflate order).
struct Bits {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Bits {
    fn put(&mut self, value: u32, count: u32) {
        self.acc |= u64::from(value) << self.n;
        self.n += count;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }

    /// A Huffman code, which deflate stores most significant bit first.
    fn code(&mut self, code: u32, len: u32) {
        let rev = code.reverse_bits() >> (32 - len);
        self.put(rev, len);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            self.out.push(self.acc as u8);
        }
        self.out
    }
}

fn literal(bits: &mut Bits, sym: u32) {
    match sym {
        0..=143 => bits.code(0x30 + sym, 8),
        144..=255 => bits.code(0x190 + sym - 144, 9),
        256..=279 => bits.code(sym - 256, 7),
        _ => bits.code(0xC0 + sym - 280, 8),
    }
}

fn length(bits: &mut Bits, len: usize) {
    let i = LEN_BASE
        .iter()
        .rposition(|&b| usize::from(b) <= len)
        .unwrap_or(0);
    literal(bits, 257 + i as u32);
    let extra = u32::from(LEN_EXTRA[i]);
    if extra > 0 {
        bits.put((len - usize::from(LEN_BASE[i])) as u32, extra);
    }
}

fn distance(bits: &mut Bits, dist: usize) {
    let i = DIST_BASE
        .iter()
        .rposition(|&b| usize::from(b) <= dist)
        .unwrap_or(0);
    bits.code(i as u32, 5);
    let extra = u32::from(DIST_EXTRA[i]);
    if extra > 0 {
        bits.put((dist - usize::from(DIST_BASE[i])) as u32, extra);
    }
}

fn hash(d: &[u8], i: usize) -> usize {
    let v = u32::from(d[i]) | u32::from(d[i + 1]) << 8 | u32::from(d[i + 2]) << 16;
    (v.wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize
}

/// Raw deflate (one final block, fixed Huffman codes) of `data`.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut bits = Bits {
        out: Vec::with_capacity(data.len() / 4 + 16),
        acc: 0,
        n: 0,
    };
    bits.put(1, 1); // final block
    bits.put(1, 2); // fixed Huffman
    let mut head = vec![usize::MAX; 1 << HASH_BITS];
    let mut prev = vec![usize::MAX; WINDOW];
    let insert = |head: &mut [usize], prev: &mut [usize], i: usize| {
        if i + MIN_MATCH <= data.len() {
            let h = hash(data, i);
            prev[i % WINDOW] = head[h];
            head[h] = i;
        }
    };
    let mut i = 0;
    while i < data.len() {
        let mut best = (0usize, 0usize);
        if i + MIN_MATCH <= data.len() {
            let mut cand = head[hash(data, i)];
            let limit = (data.len() - i).min(MAX_MATCH);
            let mut chain = 0;
            while cand != usize::MAX && i - cand <= WINDOW && chain < MAX_CHAIN {
                let n = data[cand..]
                    .iter()
                    .zip(&data[i..i + limit])
                    .take_while(|(a, b)| a == b)
                    .count();
                if n > best.0 {
                    best = (n, i - cand);
                    if n == limit {
                        break;
                    }
                }
                let next = prev[cand % WINDOW];
                if next == usize::MAX || next >= cand {
                    break;
                }
                cand = next;
                chain += 1;
            }
        }
        if best.0 >= MIN_MATCH {
            length(&mut bits, best.0);
            distance(&mut bits, best.1);
            for k in i..i + best.0 {
                insert(&mut head, &mut prev, k);
            }
            i += best.0;
        } else {
            literal(&mut bits, u32::from(data[i]));
            insert(&mut head, &mut prev, i);
            i += 1;
        }
    }
    literal(&mut bits, 256);
    bits.finish()
}

fn crc32(chunks: &[&[u8]]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for chunk in chunks {
        for &b in *chunk {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    0xEDB8_8320 ^ (crc >> 1)
                } else {
                    crc >> 1
                };
            }
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += u32::from(x);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[kind, data]).to_be_bytes());
}

/// An 8-bit RGBA PNG of `width` x `height` pixels from `rgba` (straight alpha, rows top to
/// bottom). `None` if a side is 0 or above [`MAX_SIDE`] or `rgba` has the wrong length.
pub fn encode_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return None;
    }
    let row = width as usize * 4;
    if rgba.len() != row * height as usize {
        return None;
    }
    let mut raw = Vec::with_capacity((row + 1) * height as usize);
    let mut cand = [vec![0u8; row], vec![0u8; row], vec![0u8; row]];
    for y in 0..height as usize {
        let cur = &rgba[y * row..(y + 1) * row];
        let up = if y > 0 {
            Some(&rgba[(y - 1) * row..y * row])
        } else {
            None
        };
        for x in 0..row {
            let left = if x >= 4 { cur[x - 4] } else { 0 };
            cand[0][x] = cur[x];
            cand[1][x] = cur[x].wrapping_sub(left);
            cand[2][x] = cur[x].wrapping_sub(up.map_or(0, |u| u[x]));
        }
        let cost = |c: &[u8]| {
            c.iter()
                .map(|&b| u64::from((b as i8).unsigned_abs()))
                .sum::<u64>()
        };
        let (filter, best) = [0u8, 1, 2]
            .iter()
            .map(|&f| (f, cost(&cand[usize::from(f)])))
            .min_by_key(|&(f, c)| (c, f))
            .map(|(f, _)| (f, usize::from(f)))
            .unwrap_or((0, 0));
        // PNG filter types: 0 None, 1 Sub, 2 Up.
        raw.push(filter);
        raw.extend_from_slice(&cand[best]);
    }
    let mut z = vec![0x78, 0x01];
    z.extend_from_slice(&deflate(&raw));
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    for part in z.chunks(1 << 20) {
        chunk(&mut out, b"IDAT", part);
    }
    chunk(&mut out, b"IEND", &[]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_sizes() {
        assert!(encode_rgba(0, 1, &[]).is_none());
        assert!(encode_rgba(2, 1, &[0; 4]).is_none());
        assert!(encode_rgba(1, 1, &[1, 2, 3, 4]).is_some());
    }

    #[test]
    fn repetitive_data_compresses() {
        let data = vec![7u8; 100_000];
        assert!(deflate(&data).len() < 2_000);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
        assert_eq!(crc32(&[b"123456789"]), 0xCBF4_3926);
    }
}
